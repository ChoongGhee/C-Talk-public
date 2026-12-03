use crate::{auth::timestamp, http::ApiError};
use ctalk_protocol::{AdminError, AdminPage, AdminStatus, ErrorCode, Seq};
use std::{
    collections::VecDeque,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use sysinfo::{Disks, System};
use uuid::Uuid;

const ERROR_LIMIT: usize = 200;

pub struct Monitor {
    started: Instant,
    host: Mutex<Host>,
    errors: Mutex<VecDeque<AdminError>>,
}

#[derive(Default)]
struct Host {
    system: System,
    previous: Option<(Instant, AdminStatus)>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            host: Mutex::default(),
            errors: Mutex::default(),
        }
    }
}

impl Monitor {
    // Call on a blocking thread because the first CPU reading needs two samples.
    pub fn status(&self) -> Result<AdminStatus, ApiError> {
        let mut host = self.host.lock().unwrap();
        if let Some((at, status)) = &host.previous {
            if at.elapsed() < Duration::from_secs(1) {
                return Ok(status.clone());
            }
        } else {
            host.system.refresh_cpu_usage();
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        }
        host.system.refresh_cpu_usage();
        host.system.refresh_memory();
        let binary = std::env::current_exe().map_err(|_| ApiError(ErrorCode::Unavailable))?;
        let disks = Disks::new_with_refreshed_list();
        let disk = disks
            .iter()
            .filter(|disk| on_volume(&binary, disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count())
            .ok_or(ApiError(ErrorCode::Unavailable))?;
        let disk_total = disk.total_space();
        let cpu = host.system.global_cpu_usage();
        if disk_total == 0 || host.system.total_memory() == 0 || !cpu.is_finite() {
            return Err(ApiError(ErrorCode::Unavailable));
        }
        let bytes = |n| Seq(i64::try_from(n).unwrap_or(i64::MAX));
        let status = AdminStatus {
            uptime_seconds: bytes(self.started.elapsed().as_secs()),
            cpu_percent: (cpu.clamp(0.0, 100.0) * 10.0).round() / 10.0,
            ram_used_bytes: bytes(host.system.used_memory()),
            disk_used_bytes: bytes(disk_total.saturating_sub(disk.available_space())),
            disk_total_bytes: bytes(disk_total),
            database_ok: true,
        };
        host.previous = Some((Instant::now(), status.clone()));
        Ok(status)
    }

    pub fn record_error(&self, method: &str, route: &str, status: u16) {
        let mut errors = self.errors.lock().unwrap();
        if errors.len() == ERROR_LIMIT {
            errors.pop_back();
        }
        errors.push_front(AdminError {
            error_id: Uuid::new_v4(),
            occurred_at: timestamp(time::OffsetDateTime::now_utc()),
            method: method.into(),
            route: route.into(),
            status,
        });
    }

    pub fn errors(
        &self,
        cursor: Option<Uuid>,
        limit: usize,
    ) -> Result<AdminPage<AdminError>, ApiError> {
        let errors = self.errors.lock().unwrap();
        let start = match cursor {
            Some(id) => {
                errors
                    .iter()
                    .position(|row| row.error_id == id)
                    .ok_or(ApiError(ErrorCode::InvalidRequest))?
                    + 1
            }
            None => 0,
        };
        let items: Vec<_> = errors.iter().skip(start).take(limit).cloned().collect();
        Ok(AdminPage {
            next_cursor: items
                .last()
                .filter(|_| start + items.len() < errors.len())
                .map(|row| row.error_id.to_string()),
            items,
        })
    }
}

#[cfg(windows)]
fn on_volume(file: &Path, mount: &Path) -> bool {
    let lower = |path: &Path| {
        path.to_string_lossy()
            .trim_start_matches("\\\\?\\")
            .to_lowercase()
    };
    std::path::PathBuf::from(lower(file)).starts_with(lower(mount))
}

#[cfg(not(windows))]
fn on_volume(file: &Path, mount: &Path) -> bool {
    file.starts_with(mount)
}
