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
use sqlx::{types::Json as DbJson, PgConnection};
use std::collections::{HashMap, HashSet};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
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
    if !actor.is_admin {
        return Err(ApiError(Code::Forbidden));
    }
    let key = json_input(input)?;
    validate_key(&key)?;
    Ok(Json(previous(&mut tx, actor.user_id, &key).await?))
}

pub async fn import(
    State(state): State<auth::State>,
    request: Request,
) -> Result<Json<HistoryImportResult>, ApiError> {
    let digest = bearer(request.headers())?;
    let actor = auth::authenticate(&mut *state.pool.acquire().await?, &digest).await?;
    if !actor.is_admin {
        return Err(ApiError(Code::Forbidden));
    }
    let input = json_input(Json::<HistoryImportRequest>::from_request(request, &state).await)?;
    validate_key(&input.key)?;
    let archive = Validated::parse(&input.document)?;

    let _order = state.connections.mutations.lock().await;
    let mut tx = state.pool.begin().await?;
    let actor = auth::lock_account(&mut tx, &digest).await?;
    if !actor.is_admin {
        return Err(ApiError(Code::Forbidden));
    }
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
    let room = rooms::lock(&mut tx, room_id).await?;
    if room.archived {
        return Err(ApiError(Code::RoomArchived));
    }
    rooms::membership(&mut tx, room_id, actor)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let count = append(&mut tx, &room, actor, archive).await?;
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
}

async fn append(
    db: &mut PgConnection,
    room: &rooms::Room,
    actor: Uuid,
    archive: Validated<'_>,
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
    for (batch, entries) in archive.messages.chunks(200).enumerate() {
        let rows: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(offset, (entry, at, id))| {
                let sequence = room.last_message_seq + (batch * 200 + offset + 1) as i64;
                let mut author = archive.authors[entry.author_key.as_str()].clone();
                author.source = Some(match archive.format {
                    HistoryFormat::Ctalk => author.source.unwrap_or(HistoryFormat::Ctalk),
                    format => format,
                });
                ImportRow {
                    message_id: *id,
                    message_seq: sequence,
                    created_at: at,
                    text: &entry.text,
                    search_text: search::key(&entry.text),
                    system: entry.system,
                    sender_id: actor,
                    imported_byline: author,
                }
            })
            .collect();
        sqlx::query(
            "INSERT INTO messages(room_id,message_id,message_seq,sender_id,kind,text,search_text,created_at,reply_to_message_id,system,imported_byline)
             SELECT $1,message_id,message_seq,sender_id,'text',text,search_text,created_at,NULL,system,imported_byline
             FROM jsonb_to_recordset($2) AS m(message_id uuid,message_seq bigint,sender_id uuid,text text,search_text text,
                 created_at timestamptz,system boolean,imported_byline jsonb)",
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
                if archive.ids.is_empty() || !messages::valid_reaction(&reaction.reaction_id) {
                    continue;
                }
                for key in &reaction.author_keys {
                    let user = archive
                        .authors
                        .get(key.as_str())
                        .and_then(|author| author.user_id);
                    if let Some(user) = user.filter(|id| members.contains(id)) {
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
