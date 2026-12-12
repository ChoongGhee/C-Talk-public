use crate::{
    auth,
    http::{bearer, json_input, ApiError},
    messages, messaging, rooms, search,
};
use axum::{
    extract::{
        rejection::{JsonRejection, PathRejection},
        FromRequest, Path, Request, State,
    },
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    ErrorCode as Code, HistoryAuthor, HistoryDocument, HistoryFormat, HistoryImportKey,
    HistoryImportRequest, HistoryImportResult, HistoryMessage, HistoryReaction, HistoryTarget,
    ImportedAuthor, HISTORY_MESSAGE_LIMIT, HISTORY_VERSION,
};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{types::Json as DbJson, PgConnection};
use std::collections::{HashMap, HashSet};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

fn validate_key(key: &HistoryImportKey) -> Result<(), ApiError> {
    if key.file_sha256.len() != 64
        || !key
            .file_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    if let HistoryTarget::Archive { name } = &key.target {
        rooms::group_name(name)?;
    }
    Ok(())
}

async fn previous(
    db: &mut PgConnection,
    actor: Uuid,
    key: &HistoryImportKey,
) -> Result<Option<HistoryImportResult>, ApiError> {
    let row = match &key.target {
        HistoryTarget::Existing { room_id } => {
            rooms::membership(db, *room_id, actor)
                .await?
                .ok_or(ApiError(Code::RoomNotFound))?;
            sqlx::query_as::<_, (Uuid, i32)>(
                "SELECT room_id,imported_count FROM history_imports WHERE room_id=$1 AND file_sha256=$2",
            ).bind(room_id).bind(&key.file_sha256).fetch_optional(&mut *db).await?
        }
        HistoryTarget::Archive { name } => {
            sqlx::query_as::<_, (Uuid, i32)>(
                "SELECT room_id,imported_count FROM history_imports
                 WHERE actor_user_id=$1 AND archive_name=$2 AND file_sha256=$3",
            )
            .bind(actor)
            .bind(name.trim())
            .bind(&key.file_sha256)
            .fetch_optional(&mut *db)
            .await?
        }
    };
    if let Some((room_id, count)) = row {
        rooms::membership(db, room_id, actor)
            .await?
            .ok_or(ApiError(Code::RoomNotFound))?;
        return Ok(Some(HistoryImportResult {
            room_id,
            imported_count: count as usize,
            duplicate: true,
        }));
    }
    Ok(None)
}

pub async fn check(
    State(state): State<auth::State>,
    headers: HeaderMap,
    input: Result<Json<HistoryImportKey>, JsonRejection>,
) -> Result<Json<Option<HistoryImportResult>>, ApiError> {
    let (mut tx, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    let key = json_input(input)?;
    validate_key(&key)?;
    Ok(Json(previous(&mut tx, actor.user_id, &key).await?))
}

pub async fn import(
    State(state): State<auth::State>,
    request: Request,
) -> Result<Json<HistoryImportResult>, ApiError> {
    let digest = bearer(request.headers())?;
    auth::authenticate(&mut *state.pool.acquire().await?, &digest).await?;
    let input = json_input(Json::<HistoryImportRequest>::from_request(request, &state).await)?;
    validate_key(&input.key)?;
    let archive = Validated::parse(&input.document)?;

    let _order = state.connections.mutations.lock().await;
    let mut tx = state.pool.begin().await?;
    let actor = auth::lock_account(&mut tx, &digest).await?;
    let restore_peer_reactions = actor.is_admin;
    let actor = actor.user_id;
    if let Some(receipt) = previous(&mut tx, actor, &input.key).await? {
        return Ok(Json(receipt));
    }
    let (room_id, archive_name) = match &input.key.target {
        HistoryTarget::Existing { room_id } => (*room_id, None),
        HistoryTarget::Archive { name } => {
            let (id, created) = rooms::history_archive(&mut tx, actor, name.trim()).await?;
            messaging::record_event(&mut tx, id, actor, None, created).await?;
            (id, Some(name.trim()))
        }
    };
    let mut room = rooms::lock(&mut tx, room_id).await?;
    if room.archived {
        return Err(ApiError(Code::RoomArchived));
    }
    let (_, owner) = rooms::membership(&mut tx, room_id, actor)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    // Older clients did not show an invitation warning. Never expand their audience.
    if !input.invite_user_ids.is_empty() {
        if !owner || room.direct {
            return Err(ApiError(Code::Forbidden));
        }
        let active: HashSet<_> = rooms::participants(&mut tx, room_id)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let ids: HashSet<_> = archive
            .messages
            .iter()
            .filter(|(m, _, _)| !m.system)
            .filter_map(|(m, _, _)| archive.authors[m.author_key.as_str()].user_id)
            .collect();
        if input.invite_user_ids.iter().any(|id| !ids.contains(id)) {
            return Err(ApiError(Code::InvalidRequest));
        }
        let additions: Vec<_> = input
            .invite_user_ids
            .iter()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        if !additions.is_empty() {
            let (event, added) =
                rooms::update_members(&mut tx, &room, actor, owner, &additions, &[]).await?;
            if let Some(event) = event {
                messaging::record_event(&mut tx, room_id, actor, None, event).await?;
                room.last_event_seq += 1;
                sqlx::query("UPDATE users SET membership_version=membership_version+1 WHERE user_id=ANY($1)")
                    .bind(added).execute(&mut *tx).await?;
            }
        }
    }
    let count = append(&mut tx, &room, actor, archive, restore_peer_reactions).await?;
    sqlx::query(
        "INSERT INTO history_imports(room_id,file_sha256,actor_user_id,archive_name,imported_count)
                 VALUES($1,$2,$3,$4,$5)",
    )
    .bind(room_id)
    .bind(&input.key.file_sha256)
    .bind(actor)
    .bind(archive_name)
    .bind(count as i32)
    .execute(&mut *tx)
    .await?;
    if count == 0 && input.invite_user_ids.is_empty() {
        tx.commit().await?;
        return Ok(Json(HistoryImportResult {
            room_id,
            imported_count: 0,
            duplicate: false,
        }));
    }

    let inventory = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT u.user_id,u.membership_version FROM room_members m JOIN users u USING(user_id)
         WHERE m.room_id=$1 AND m.left_at IS NULL",
    )
    .bind(room_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    // A single inventory signal makes clients recover the committed history by REST sync.
    state.connections.broadcast(messaging::Delivery {
        events: Vec::new(),
        participants: Vec::new(),
        inventory,
        read: None,
    });
    Ok(Json(HistoryImportResult {
        room_id,
        imported_count: count,
        duplicate: false,
    }))
}

struct Validated<'a> {
    format: HistoryFormat,
    authors: HashMap<&'a str, &'a ImportedAuthor>,
    messages: Vec<(&'a HistoryMessage, String, Uuid)>,
    ids: HashMap<Uuid, Uuid>,
}

impl Validated<'_> {
    fn byline(&self, message: &HistoryMessage) -> ImportedAuthor {
        let mut author = self.authors[message.author_key.as_str()].clone();
        author.source = Some(match self.format {
            HistoryFormat::Ctalk => author.source.unwrap_or(HistoryFormat::Ctalk),
            format => format,
        });
        author
    }
}

fn fingerprint(
    author: &ImportedAuthor,
    user_id: Option<Uuid>,
    at: &str,
    text: &str,
    system: bool,
) -> [u8; 32] {
    let name = user_id
        .is_none()
        .then(|| author.name.trim().nfc().collect::<String>());
    let identity = (author.source, user_id, name, at, text, system);
    Sha256::digest(serde_json::to_vec(&identity).expect("serializable import identity")).into()
}

async fn skip_existing(
    db: &mut PgConnection,
    room_id: Uuid,
    archive: &mut Validated<'_>,
) -> Result<(), ApiError> {
    let source_ids: Vec<_> = archive.ids.keys().copied().collect();
    let mut exact = HashMap::new();
    if !source_ids.is_empty() {
        let existing: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT message_id,import_source_message_id FROM messages
             WHERE room_id=$1 AND (message_id=ANY($2) OR import_source_message_id=ANY($2))",
        )
        .bind(room_id)
        .bind(&source_ids)
        .fetch_all(&mut *db)
        .await?;
        for &(id, source) in &existing {
            if let Some(source) = source {
                exact.insert(source, id);
            }
        }
        for (id, _) in existing {
            if archive.ids.contains_key(&id) {
                exact.insert(id, id);
            }
        }
    }

    // The exported rows' fallback timestamps have already been normalized to UTC milliseconds.
    let times: Vec<_> = archive.messages.iter().map(|(_, at, _)| at.as_str()).collect();
    let existing: Vec<(Uuid, OffsetDateTime, String, bool, DbJson<ImportedAuthor>)> = sqlx::query_as(
        "SELECT message_id,created_at,text,system,imported_byline FROM messages
         WHERE room_id=$1 AND imported_byline IS NOT NULL AND import_source_message_id IS NULL
           AND kind='text' AND created_at IN (SELECT value::timestamptz FROM unnest($2::text[]) AS t(value))
         ORDER BY message_seq DESC",
    )
    .bind(room_id)
    .bind(times)
    .fetch_all(db)
    .await?;
    let mut claimed: HashSet<_> = exact.values().copied().collect();
    let mut fingerprints: HashMap<_, Vec<_>> = HashMap::new();
    let mut original_names: HashMap<_, Vec<_>> = HashMap::new();
    for (id, at, text, system, DbJson(author)) in existing {
        if !claimed.contains(&id) {
            let at = auth::timestamp(at);
            fingerprints
                .entry(fingerprint(&author, author.user_id, &at, &text, system))
                .or_default()
                .push(id);
            if author
                .source
                .is_some_and(|format| format != HistoryFormat::Ctalk)
            {
                original_names
                    .entry(fingerprint(&author, None, &at, &text, system))
                    .or_default()
                    .push((id, author.user_id));
            }
        }
    }

    let mut appended = Vec::with_capacity(archive.messages.len());
    for (entry, at, id) in std::mem::take(&mut archive.messages) {
        let source = entry.message_id.filter(|_| archive.format == HistoryFormat::Ctalk);
        let known = source.and_then(|source| exact.get(&source).copied());
        let author = archive.byline(entry);
        let matched = known.or_else(|| {
            fingerprints
                .get_mut(&fingerprint(
                    &author,
                    author.user_id,
                    &at,
                    &entry.text,
                    entry.system,
                ))
                .and_then(Vec::pop)
        });
        if let Some(existing) = matched {
            claimed.insert(existing);
            if let Some(source) = source {
                archive.ids.insert(source, existing);
            }
        } else {
            appended.push((entry, at, id));
        }
    }
    // Resolve missing mappings after exact matches, without merging two different mapped users.
    appended.retain(|(entry, at, _)| {
        let author = archive.byline(entry);
        let key = fingerprint(&author, None, at, &entry.text, entry.system);
        let Some(candidates) = original_names.get(&key) else {
            return true;
        };
        let mut available = candidates
            .iter()
            .rev()
            .filter(|(id, user)| !claimed.contains(id) && user.is_some() != author.user_id.is_some());
        let Some(&(id, user)) = available.next() else {
            return true;
        };
        if available.any(|&(_, other)| other != user) {
            return true;
        }
        claimed.insert(id);
        if let Some(source) = entry.message_id.filter(|_| archive.format == HistoryFormat::Ctalk) {
            archive.ids.insert(source, id);
        }
        false
    });
    archive.messages = appended;
    Ok(())
}

impl<'a> Validated<'a> {
    fn parse(doc: &'a HistoryDocument) -> Result<Self, ApiError> {
        if doc.schema_version != HISTORY_VERSION {
            return Err(ApiError(Code::UnsupportedVersion));
        }
        if doc.messages.is_empty()
            || doc.messages.len() > HISTORY_MESSAGE_LIMIT
            || doc.authors.len() > HISTORY_MESSAGE_LIMIT
        {
            return Err(ApiError(Code::InvalidRequest));
        }
        let mut authors = HashMap::new();
        for author in &doc.authors {
            if author.key.len() > 128
                || author.key.is_empty()
                || author.author.name.trim().is_empty()
                || author.author.name.len() > 256
                || author.author.name.chars().any(char::is_control)
                || authors
                    .insert(author.key.as_str(), &author.author)
                    .is_some()
            {
                return Err(ApiError(Code::InvalidRequest));
            }
        }
        let mut ids = HashMap::new();
        let mut messages = Vec::with_capacity(doc.messages.len());
        for entry in &doc.messages {
            if !authors.contains_key(entry.author_key.as_str())
                || entry.text.trim().is_empty()
                || entry.text.contains('\0')
                || entry.text.len() > 65_536
                || entry.reactions.len() > 256
            {
                return Err(ApiError(Code::InvalidRequest));
            }
            let at = OffsetDateTime::parse(&entry.created_at, &Rfc3339)
                .map_err(|_| ApiError(Code::InvalidRequest))?;
            if !(1900..=9999).contains(&at.year()) {
                return Err(ApiError(Code::InvalidRequest));
            }
            let id = Uuid::new_v4();
            if doc.format == HistoryFormat::Ctalk {
                if entry
                    .message_id
                    .is_some_and(|old| ids.insert(old, id).is_some())
                {
                    return Err(ApiError(Code::InvalidRequest));
                }
            }
            messages.push((entry, auth::timestamp(at), id));
        }
        Ok(Self {
            format: doc.format,
            authors,
            messages,
            ids,
        })
    }
}

#[derive(Serialize)]
struct ImportRow<'a> {
    message_id: Uuid,
    message_seq: i64,
    sender_id: Uuid,
    text: &'a str,
    search_text: String,
    created_at: &'a str,
    system: bool,
    imported_byline: ImportedAuthor,
    import_source_message_id: Option<Uuid>,
}

async fn append(
    db: &mut PgConnection,
    room: &rooms::Room,
    actor: Uuid,
    mut archive: Validated<'_>,
    restore_peer_reactions: bool,
) -> Result<usize, ApiError> {
    let room_id = room.room_id;
    let members: HashSet<_> = rooms::participants(db, room_id)
        .await?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let targets: Vec<_> = archive
        .authors
        .values()
        .filter_map(|author| author.user_id)
        .collect();
    let accounts: HashSet<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM users WHERE user_id=ANY($1)")
            .bind(&targets)
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    if targets.iter().any(|target| !accounts.contains(target)) {
        return Err(ApiError(Code::InvalidRequest));
    }
    skip_existing(db, room_id, &mut archive).await?;
    let custom_emoji: HashSet<String> = if archive.ids.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar("SELECT name FROM custom_emoji WHERE kind='emoji'")
            .fetch_all(&mut *db).await?.into_iter().collect()
    };
    for (batch, entries) in archive.messages.chunks(200).enumerate() {
        let rows: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(offset, (entry, at, id))| {
                let sequence = room.last_message_seq + (batch * 200 + offset + 1) as i64;
                ImportRow {
                    message_id: *id,
                    message_seq: sequence,
                    created_at: at,
                    text: &entry.text,
                    search_text: search::key(&entry.text),
                    system: entry.system,
                    sender_id: actor,
                    imported_byline: archive.byline(entry),
                    import_source_message_id: entry.message_id.filter(|_| archive.format == HistoryFormat::Ctalk),
                }
            })
            .collect();
        sqlx::query(
            "INSERT INTO messages(room_id,message_id,message_seq,sender_id,kind,text,search_text,created_at,reply_to_message_id,system,imported_byline,import_source_message_id)
             SELECT $1,message_id,message_seq,sender_id,'text',text,search_text,created_at,NULL,system,imported_byline,import_source_message_id
             FROM jsonb_to_recordset($2) AS m(message_id uuid,message_seq bigint,sender_id uuid,text text,search_text text,
                 created_at timestamptz,system boolean,imported_byline jsonb,import_source_message_id uuid)",
        ).bind(room_id).bind(DbJson(&rows)).execute(&mut *db).await?;
    }

    for (batch, entries) in archive.messages.chunks(200).enumerate() {
        let replies: Vec<_> = entries
            .iter()
            .filter_map(|(entry, _, id)| {
                let reply = archive.ids.get(&entry.reply_to_message_id?)?;
                (*reply != *id).then(|| json!({"message_id":id,"target":reply}))
            })
            .collect();
        if !replies.is_empty() {
            sqlx::query(
                "UPDATE messages m SET reply_to_message_id=r.target
                         FROM jsonb_to_recordset($2) AS r(message_id uuid,target uuid)
                         WHERE m.room_id=$1 AND m.message_id=r.message_id",
            )
            .bind(room_id)
            .bind(DbJson(replies))
            .execute(&mut *db)
            .await?;
        }
        let mut reactions = Vec::new();
        for (entry, _, id) in entries {
            if entry.system {
                continue;
            }
            let mut seen = HashSet::new();
            for reaction in &entry.reactions {
                let valid = reaction.reaction_id.strip_prefix("custom:")
                    .map_or_else(|| messages::valid_reaction(&reaction.reaction_id), |name| custom_emoji.contains(name));
                if archive.ids.is_empty() || !valid {
                    continue;
                }
                for key in &reaction.author_keys {
                    let user = archive
                        .authors
                        .get(key.as_str())
                        .and_then(|author| author.user_id);
                    if let Some(user) = user.filter(|id| members.contains(id) && (restore_peer_reactions || *id == actor)) {
                        if seen.len() < 256 && seen.insert((user, reaction.reaction_id.as_str())) {
                            reactions.push(json!({"message_id":id,"user_id":user,"reaction_id":reaction.reaction_id}));
                        }
                    }
                }
            }
        }
        if !reactions.is_empty() {
            sqlx::query("INSERT INTO reactions(room_id,message_id,user_id,reaction_id)
                         SELECT $1,message_id,user_id,reaction_id
                         FROM jsonb_to_recordset($2) AS r(message_id uuid,user_id uuid,reaction_id text)")
                .bind(room_id).bind(DbJson(reactions)).execute(&mut *db).await?;
        }
        let ids: Vec<_> = entries.iter().map(|(_, _, id)| *id).collect();
        let stored = messages::views(db, room_id, &ids).await?;
        let events: Vec<_> = stored.iter().enumerate().map(|(offset, message)| {
            json!({"event_id":Uuid::new_v4(),"event_seq":room.last_event_seq + (batch * 200 + offset + 1) as i64,
                "data":{"message":message}})
        }).collect();
        sqlx::query("INSERT INTO room_events(room_id,event_seq,event_id,actor_user_id,occurred_at,kind,data)
                     SELECT $1,event_seq,event_id,$2,statement_timestamp(),'message.created',data
                     FROM jsonb_to_recordset($3) AS e(event_id uuid,event_seq bigint,data jsonb)")
            .bind(room_id).bind(actor).bind(DbJson(events)).execute(&mut *db).await?;
    }
    let count = archive.messages.len();
    sqlx::query("UPDATE rooms SET last_message_seq=last_message_seq+$2,last_event_seq=last_event_seq+$2 WHERE room_id=$1")
        .bind(room_id).bind(count as i64).execute(db).await?;
    Ok(count)
}

pub async fn export(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<HistoryDocument>, ApiError> {
    let (mut tx, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path(room_id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let room = rooms::summary(&mut tx, actor.user_id, room_id).await?;
    let people: HashMap<Uuid, String> = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT u.user_id,u.display_name FROM room_members m JOIN users u USING(user_id)
         WHERE m.room_id=$1 ORDER BY u.user_id",
    )
    .bind(room_id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT message_id FROM messages WHERE room_id=$1 ORDER BY message_seq LIMIT $2",
    )
    .bind(room_id)
    .bind(HISTORY_MESSAGE_LIMIT as i64 + 1)
    .fetch_all(&mut *tx)
    .await?;
    if ids.len() > HISTORY_MESSAGE_LIMIT {
        return Err(ApiError(Code::PayloadTooLarge));
    }
    let mut authors = Vec::new();
    let mut keys = HashMap::new();
    let mut key_for = |author: ImportedAuthor| {
        keys.entry((author.name.clone(), author.user_id, author.source))
            .or_insert_with(|| {
                let key = format!("a{}", authors.len() + 1);
                authors.push(HistoryAuthor {
                    key: key.clone(),
                    author,
                });
                key
            })
            .clone()
    };
    let account = |id| ImportedAuthor {
        name: people
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "이전 참여자".into()),
        user_id: Some(id),
        source: None,
    };
    let mut participant_ids: Vec<_> = people.keys().copied().collect();
    participant_ids.sort_unstable();
    for id in participant_ids {
        key_for(account(id));
    }
    let mut entries = Vec::with_capacity(ids.len());
    for batch in ids.chunks(200) {
        for view in messages::views(&mut tx, room_id, batch).await? {
            let byline = view
                .imported_byline
                .unwrap_or_else(|| account(view.sender_id));
            let text = view
                .text
                .filter(|text| !text.trim().is_empty() || view.attachments.is_empty())
                .or_else(|| {
                    (!view.attachments.is_empty()).then(|| {
                        let names: Vec<_> = view.attachments.iter().map(|item| item.name.as_str()).collect();
                        format!("첨부파일: {}", names.join(", "))
                    })
                })
                .or_else(|| {
                    view.poll.map(|poll| {
                        let options = poll
                            .options
                            .into_iter()
                            .map(|option| option.label)
                            .collect::<Vec<_>>();
                        format!("투표: {}\n{}", poll.title, options.join("\n"))
                    })
                })
                .unwrap_or_else(|| "삭제된 메시지".into());
            let reactions = view
                .reactions
                .into_iter()
                .map(|reaction| HistoryReaction {
                    reaction_id: reaction.reaction_id,
                    author_keys: reaction
                        .user_ids
                        .into_iter()
                        .map(|id| key_for(account(id)))
                        .collect(),
                })
                .collect();
            entries.push(HistoryMessage {
                author_key: key_for(byline),
                created_at: view.created_at,
                text,
                system: view.system,
                message_id: Some(view.message_id),
                message_seq: Some(view.message_seq),
                reply_to_message_id: view.reply_to_message_id,
                reactions,
                attachments: view.attachments,
            });
        }
    }
    Ok(Json(HistoryDocument {
        schema_version: HISTORY_VERSION,
        format: HistoryFormat::Ctalk,
        room_name: room.name,
        room_id: Some(room_id),
        authors,
        messages: entries,
    }))
}
