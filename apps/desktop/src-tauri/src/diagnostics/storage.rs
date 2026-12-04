use super::{timestamp, Entry, Event, BUFFER_LIMIT};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;
const FILE_LIMIT: u64 = 10 * MIB;
const TOTAL_LIMIT: u64 = 100 * MIB;
const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_LINE: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Run {
    pub run_id: Uuid,
    pub started_at: u64,
    pub app_version: [u64; 3],
}

#[derive(Deserialize, Serialize)]
struct Row {
    #[serde(flatten)]
    run: Run,
    #[serde(flatten)]
    entry: Entry,
}

pub(super) struct Disk {
    root: PathBuf,
    run: Run,
    segment: u32,
    current: Option<(BufWriter<File>, u64, u64)>,
}

impl Disk {
    pub fn open(root: PathBuf, run: Run) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        trim(&root, timestamp(), 0)?;
        Ok(Self {
            root,
            run,
            segment: 0,
            current: None,
        })
    }

    pub fn write(&mut self, entries: &[Entry]) -> io::Result<()> {
        let result = self.append(entries);
        if result.is_err() {
            self.current = None;
        }
        result
    }

    fn append(&mut self, entries: &[Entry]) -> io::Result<()> {
        for entry in entries.iter().cloned() {
            let mut line = serde_json::to_vec(&Row {
                run: self.run,
                entry,
            })?;
            line.push(b'\n');
            let length = line.len() as u64;
            let now = timestamp();
            if self.current.as_ref().is_none_or(|(_, written, opened)| {
                written + length > FILE_LIMIT || now.saturating_sub(*opened) >= MAX_AGE_MS / 7
            }) {
                self.flush()?;
                self.current = None;
                self.segment += 1;
                trim(&self.root, timestamp(), FILE_LIMIT)?;
                let path = self.root.join(file_name(
                    self.run.started_at,
                    self.run.run_id,
                    self.segment,
                ));
                let file = OpenOptions::new().write(true).create_new(true).open(path)?;
                self.current = Some((BufWriter::new(file), 0, now));
            }
            let (file, written, _) = self.current.as_mut().unwrap();
            file.write_all(&line)?;
            *written += length;
        }
        if let Some((file, _, _)) = &mut self.current {
            file.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if let Some((file, _, _)) = &mut self.current {
            file.flush()?;
            file.get_ref().sync_data()?;
        }
        Ok(())
    }
}

fn file_name(start: u64, id: Uuid, segment: u32) -> String {
    format!("ctalk-{start:013}-{id}-{segment:06}.jsonl")
}

struct Segment {
    path: PathBuf,
    run_id: Uuid,
    started: u64,
    modified: u64,
    size: u64,
    ordinal: u32,
}

fn segments(root: &Path) -> io::Result<Vec<Segment>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some((prefix, ordinal)) = name
            .to_str()
            .and_then(|name| name.strip_prefix("ctalk-"))
            .and_then(|name| name.strip_suffix(".jsonl"))
            .and_then(|name| name.rsplit_once('-'))
        else {
            continue;
        };
        let Some((started, id)) = prefix.split_once('-') else {
            continue;
        };
        let (Ok(started), Ok(run_id), Ok(ordinal)) = (started.parse(), id.parse(), ordinal.parse())
        else {
            continue;
        };
        if name != file_name(started, run_id, ordinal).as_str() {
            continue;
        }
        let metadata = entry.metadata()?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| {
                time.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|value| value.as_millis() as u64)
            })
            .unwrap_or(started);
        result.push(Segment {
            path: entry.path(),
            run_id,
            started,
            modified,
            size: metadata.len(),
            ordinal,
        });
    }
    result.sort_by_key(|item| (item.started, item.run_id, item.ordinal));
    Ok(result)
}

fn trim(root: &Path, now: u64, reserve: u64) -> io::Result<()> {
    let files = segments(root)?;
    let mut size: u64 = files.iter().map(|segment| segment.size).sum();
    for file in files {
        if now.saturating_sub(file.modified) >= MAX_AGE_MS || size + reserve > TOTAL_LIMIT {
            fs::remove_file(file.path)?;
            size -= file.size;
        }
    }
    Ok(())
}

fn active_segments(root: &Path) -> io::Result<impl DoubleEndedIterator<Item = Segment>> {
    let now = timestamp();
    Ok(segments(root)?.into_iter().filter(move |file| {
        now.saturating_sub(file.modified) < MAX_AGE_MS && file.size <= FILE_LIMIT
    }))
}

fn rows(segment: &Segment, mut visit: impl FnMut(Row) -> io::Result<bool>) -> io::Result<u64> {
    let mut reader = BufReader::new(File::open(&segment.path)?);
    let mut line = Vec::new();
    let mut invalid = 0;
    loop {
        line.clear();
        let count = (&mut reader)
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        if count == MAX_LINE || line.last() != Some(&b'\n') {
            // An interrupted or oversized record is incomplete. Ignore the remainder of this segment.
            invalid += 1;
            break;
        }
        match serde_json::from_slice::<Row>(&line) {
            Ok(row)
                if row.run.run_id == segment.run_id && row.run.started_at == segment.started =>
            {
                if !visit(row)? {
                    break;
                }
            }
            _ => invalid += 1,
        }
    }
    Ok(invalid)
}

pub(super) fn runs(root: &Path, current: Uuid) -> io::Result<Vec<Run>> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for file in active_segments(root)?
        .rev()
        .filter(|file| file.run_id != current)
    {
        if seen.contains(&file.run_id) {
            continue;
        }
        rows(&file, |row| {
            result.push(row.run);
            seen.insert(row.run.run_id);
            Ok(false)
        })?;
        if result.len() == 100 {
            break;
        }
    }
    Ok(result)
}

pub(super) fn history(root: &Path, id: Uuid) -> io::Result<Vec<Entry>> {
    let mut result = VecDeque::with_capacity(BUFFER_LIMIT);
    for file in active_segments(root)?.filter(|file| file.run_id == id) {
        rows(&file, |row| {
            if result.len() == BUFFER_LIMIT {
                result.pop_front();
            }
            result.push_back(row.entry);
            Ok(true)
        })?;
    }
    Ok(result.into())
}

fn json_line(output: &mut impl Write, row: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, row)?;
    output.write_all(b"\n")
}

pub(super) fn export(
    root: Option<&Path>,
    downloads: &Path,
    id: Option<Uuid>,
    run: Run,
    recent: &[Entry],
    dropped: u64,
    storage_error: bool,
    options: ExportOptions,
) -> io::Result<PathBuf> {
    let mut file = tempfile::NamedTempFile::new_in(downloads)?;
    let mut output = BufWriter::new(file.as_file_mut());
    let header = serde_json::json!({
            "type": "ctalk_diagnostics",
            "format": 1,
            "exportedAt": timestamp(),
            "exportedWith": run,
            "platform": std::env::consts::OS,
            "osVersion": os_version(),
    });
    match options.format {
        ExportFormat::Jsonl => json_line(&mut output, &header)?,
        ExportFormat::Txt => writeln!(output, "C:Talk diagnostics {header}")?,
        ExportFormat::Csv => output.write_all(
            b"timestamp_utc_ms,run_id,sequence,level,source,module,event,operation_id,request_id,details,local\r\n",
        )?,
    }
    let mut first = None;
    let mut last = None;
    let mut skipped = 0;
    let mut last_current = 0;
    let mut write_row = |mut row: Row| -> io::Result<bool> {
        if row.run.run_id == run.run_id {
            if row.entry.sequence <= last_current {
                return Ok(true);
            }
            last_current = row.entry.sequence;
        }
        let time = row.entry.timestamp;
        first = Some(first.map_or(time, |old: u64| old.min(time)));
        last = Some(last.map_or(time, |old: u64| old.max(time)));
        if row.run.run_id != run.run_id && row.entry.event == Event::DroppedLogs {
            skipped += row.entry.fields.count.unwrap_or_default();
        }
        if !options.include_local {
            row.entry.local = None;
        }
        match options.format {
            ExportFormat::Jsonl => json_line(&mut output, &row)?,
            format => write_text_row(&mut output, &row, format)?,
        }
        Ok(true)
    };
    let mut invalid = 0;
    if let Some(root) = root.filter(|root| root.is_dir()) {
        for file in active_segments(root)?.filter(|file| id.is_none_or(|id| file.run_id == id)) {
            invalid += rows(&file, &mut write_row)?;
        }
    }
    if id.is_none_or(|id| id == run.run_id) {
        for entry in recent.iter().cloned() {
            write_row(Row { run, entry })?;
        }
        skipped += dropped;
    }
    let summary = serde_json::json!({
            "type": "summary", "firstTimestamp": first, "lastTimestamp": last,
            "dropped": skipped, "unreadableRecords": invalid,
            "storageError": storage_error && id.is_none_or(|id| id == run.run_id),
    });
    match options.format {
        ExportFormat::Jsonl => json_line(&mut output, &summary)?,
        ExportFormat::Txt => writeln!(output, "Summary {summary}")?,
        ExportFormat::Csv => csv_row(
            &mut output,
            &[
                "",
                "",
                "",
                "",
                "",
                "LOG",
                "summary",
                "",
                "",
                &summary.to_string(),
                "",
            ],
        )?,
    }
    output.flush()?;
    drop(output);
    let extension = match options.format {
        ExportFormat::Jsonl => "jsonl",
        ExportFormat::Txt => "txt",
        ExportFormat::Csv => "csv",
    };
    let target = downloads.join(format!(
        "ctalk-diagnostics-{}.{}",
        Uuid::new_v4(),
        extension
    ));
    file.persist_noclobber(&target)?;
    Ok(target)
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ExportFormat {
    #[default]
    Jsonl,
    Txt,
    Csv,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ExportOptions {
    format: ExportFormat,
    include_local: bool,
}

fn write_text_row(output: &mut impl Write, row: &Row, format: ExportFormat) -> io::Result<()> {
    let value = serde_json::to_value(&row.entry)?;
    let get = |key| value[key].as_str().unwrap_or_default();
    let data = serde_json::to_value(row.entry.fields)?;
    let fields = data
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| {
            format!(
                "{k}={}",
                v.as_str().map_or_else(|| v.to_string(), str::to_owned)
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let local = row.entry.local.as_deref().unwrap_or_default();
    if matches!(format, ExportFormat::Csv) {
        return csv_row(
            output,
            &[
                &row.entry.timestamp.to_string(),
                &row.run.run_id.to_string(),
                &row.entry.sequence.to_string(),
                get("level"),
                get("source"),
                get("module"),
                get("event"),
                data["operationId"].as_str().unwrap_or_default(),
                data["requestId"].as_str().unwrap_or_default(),
                &fields,
                local,
            ],
        );
    }
    let utc = time::OffsetDateTime::from_unix_timestamp_nanos(
        i128::from(row.entry.timestamp) * 1_000_000,
    )
    .ok()
    .and_then(|time| {
        time.format(&time::format_description::well_known::Rfc3339)
            .ok()
    })
    .unwrap_or_else(|| row.entry.timestamp.to_string());
    writeln!(
        output,
        "{utc} [{}] [CLIENT/{}] {} {fields} {local}",
        get("level"),
        get("module"),
        get("event")
    )
}

fn csv_row(output: &mut impl Write, fields: &[&str]) -> io::Result<()> {
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            output.write_all(b",")?;
        }
        let prefix = if field.trim_start().starts_with(['=', '+', '-', '@'])
            || field.starts_with(['\t', '\r', '\n'])
        {
            "'"
        } else {
            ""
        };
        write!(output, "\"{prefix}{}\"", field.replace('"', "\"\""))?;
    }
    output.write_all(b"\r\n")
}

#[cfg(windows)]
fn os_version() -> Option<[u32; 4]> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .ok()?;
    let build: String = key.get_value("CurrentBuildNumber").ok()?;
    Some([
        key.get_value("CurrentMajorVersionNumber").ok()?,
        key.get_value("CurrentMinorVersionNumber").ok()?,
        build.parse().ok()?,
        key.get_value("UBR").ok()?,
    ])
}

#[cfg(not(windows))]
fn os_version() -> Option<[u32; 4]> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{Fields, Level, Module, Source};

    fn event(sequence: u64) -> Entry {
        Entry {
            timestamp: timestamp(),
            sequence,
            level: Level::Info,
            source: Source::Rust,
            module: Module::App,
            event: Event::AppStarted,
            fields: Fields::default(),
            local: None,
        }
    }

    #[test]
    fn diagnostics_rotates_reads_and_sanitizes_export() {
        let logs = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let run = Run {
            run_id: Uuid::new_v4(),
            started_at: timestamp(),
            app_version: [0, 1, 6],
        };
        let mut disk = Disk::open(logs.path().into(), run).unwrap();
        disk.write(&[event(1)]).unwrap();
        disk.current.as_mut().unwrap().1 = FILE_LIMIT;
        disk.write(&[event(2)]).unwrap();
        disk.flush().unwrap();
        drop(disk);
        let files = segments(logs.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(runs(logs.path(), Uuid::new_v4()).unwrap(), vec![run]);
        assert_eq!(history(logs.path(), run.run_id).unwrap().len(), 2);

        // A local file can be edited after writing. The export reserializes only typed fields.
        let mut tampered: serde_json::Value =
            serde_json::from_str(fs::read_to_string(&files[0].path).unwrap().trim()).unwrap();
        tampered["fields"]["password"] = "synthetic-password-marker".into();
        fs::write(&files[0].path, format!("{tampered}\n")).unwrap();
        let output = export(
            Some(logs.path()),
            downloads.path(),
            Some(run.run_id),
            run,
            &[event(2), event(3)],
            4,
            false,
            ExportOptions::default(),
        )
        .unwrap();
        let output = fs::read_to_string(output).unwrap();
        assert!(!output.contains("synthetic-password-marker"));
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3]["sequence"], 3);
        assert_eq!(lines[4]["dropped"], 4);
        assert!(serde_json::from_str::<crate::diagnostics::FrontendEvent>(
            r#"{"event":"login_clicked","password":"synthetic-password-marker"}"#,
        )
        .is_err());
    }

    #[test]
    fn diagnostics_trims_old_logs_and_reserves_rotation_space() {
        let logs = tempfile::tempdir().unwrap();
        let now = timestamp();
        let id = Uuid::new_v4();
        let expired = logs
            .path()
            .join(file_name(now - MAX_AGE_MS - 60_000, id, 1));
        File::create(&expired)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_millis(now - MAX_AGE_MS - 60_000),
            )
            .unwrap();
        let oldest = logs.path().join(file_name(now - 1000, id, 1));
        File::create(&oldest).unwrap().set_len(FILE_LIMIT).unwrap();
        for ordinal in 1..=9 {
            File::create(logs.path().join(file_name(now, id, ordinal)))
                .unwrap()
                .set_len(FILE_LIMIT)
                .unwrap();
        }
        let foreign = logs.path().join("settings.json");
        fs::write(&foreign, b"{}").unwrap();
        trim(logs.path(), now, FILE_LIMIT).unwrap();
        assert!(!expired.exists());
        assert!(!oldest.exists());
        assert!(foreign.exists());
        assert_eq!(segments(logs.path()).unwrap().len(), 9);
    }
}
