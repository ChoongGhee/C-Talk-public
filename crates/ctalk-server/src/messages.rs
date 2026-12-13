use crate::{attachments, auth::timestamp, http::ApiError, rooms::Room, search};
use ctalk_protocol::{
    AttachmentView, CommandBody, ErrorCode as Code, ImportedAuthor, MentionView, MessageKind, MessageView,
    PollOptionView, PollView, ReactionView, RoomEventBody, Seq,
};
use sqlx::{types::Json, PgConnection};
use std::collections::HashSet;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Stored {
    message_id: Uuid,
    message_seq: i64,
    sender_id: Uuid,
    kind: String,
    system: bool,
    imported_byline: Option<Json<ImportedAuthor>>,
    text: Option<String>,
    reply_to_message_id: Option<Uuid>,
    created_at: OffsetDateTime,
    edited_at: Option<OffsetDateTime>,
    deleted_at: Option<OffsetDateTime>,
    mentions: Json<Vec<MentionView>>,
    reactions: Json<Vec<ReactionView>>,
    poll: Option<Json<PollView>>,
    attachments: Json<Vec<AttachmentView>>,
}

async fn view(db: &mut PgConnection, room: Uuid, id: Uuid) -> Result<MessageView, ApiError> {
    views(db, room, &[id])
        .await?
        .pop()
        .ok_or(ApiError(Code::MessageNotFound))
}

pub async fn views(
    db: &mut PgConnection,
    room: Uuid,
    ids: &[Uuid],
) -> Result<Vec<MessageView>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, Stored>(
        "SELECT m.message_id,m.message_seq,m.sender_id,m.kind,m.system,m.imported_byline,m.text,m.reply_to_message_id,m.created_at,m.edited_at,m.deleted_at,
           COALESCE((SELECT jsonb_agg(jsonb_build_object('userId',COALESCE(user_id,'00000000-0000-0000-0000-000000000000'::uuid),'start',start_offset,'end',end_offset)
                 ORDER BY start_offset) FROM mentions WHERE room_id=m.room_id AND message_id=m.message_id),'[]') AS mentions,
           COALESCE((SELECT jsonb_agg(jsonb_build_object('reactionId',reaction_id,'userIds',users) ORDER BY reaction_id)
                 FROM (SELECT reaction_id,jsonb_agg(user_id ORDER BY user_id) AS users FROM reactions
                       WHERE room_id=m.room_id AND message_id=m.message_id GROUP BY reaction_id) grouped),'[]') AS reactions,
           COALESCE((SELECT jsonb_agg(jsonb_build_object('attachmentId',attachment_id,'name',name,
                 'mediaType',media_type,'sizeBytes',size_bytes::text) ORDER BY ordinal)
                 FROM attachments a WHERE a.room_id=m.room_id AND a.message_id=m.message_id
                   AND m.deleted_at IS NULL),'[]') AS attachments,
           (SELECT jsonb_build_object('title',title,'closedEventSeq',closed_event_seq::text,'anonymous',p.anonymous,
               'multiple',p.multiple,
               'participantCount',CASE WHEN p.multiple THEN (SELECT count(DISTINCT user_id)
                   FROM poll_votes WHERE room_id=m.room_id AND message_id=m.message_id) END,
               'options', (SELECT jsonb_agg(jsonb_build_object('optionId',option_id,'label',label) ORDER BY ordinal)
                   FROM poll_options WHERE room_id=m.room_id AND message_id=m.message_id),
               'votes', CASE WHEN p.anonymous THEN '[]'::jsonb ELSE COALESCE(
                   (SELECT jsonb_agg(jsonb_build_object('userId',user_id,'optionId',option_id) ORDER BY user_id)
                   FROM poll_votes WHERE room_id=m.room_id AND message_id=m.message_id),'[]') END,
               'counts', CASE WHEN p.anonymous THEN COALESCE((SELECT jsonb_object_agg(option_id,total)
                   FROM (SELECT option_id,count(*) AS total FROM poll_votes
                   WHERE room_id=m.room_id AND message_id=m.message_id GROUP BY option_id) tally),'{}') ELSE '{}'::jsonb END)
            FROM polls p WHERE p.room_id=m.room_id AND p.message_id=m.message_id) AS poll
         FROM messages m WHERE m.room_id=$1 AND m.message_id=ANY($2) ORDER BY m.message_seq",
    ).bind(room).bind(ids).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|m| MessageView {
            room_id: room,
            message_id: m.message_id,
            message_seq: Seq(m.message_seq),
            sender_id: m.sender_id,
            kind: match m.kind.as_str() {
                "text" => MessageKind::Text,
                "poll" => MessageKind::Poll,
                _ => MessageKind::Deleted,
            },
            system: m.system,
            imported_byline: m.imported_byline.map(|author| author.0),
            created_at: timestamp(m.created_at),
            edited_at: m.edited_at.map(timestamp),
            deleted_at: m.deleted_at.map(timestamp),
            text: m.text,
            reply_to_message_id: m.reply_to_message_id,
            mentions: m.mentions.0,
            reactions: m.reactions.0,
            poll: m.poll.map(|v| v.0),
            attachments: m.attachments.0,
        })
        .collect())
}

pub async fn system_message(
    db: &mut PgConnection,
    room: Uuid,
    actor: Uuid,
    description: &str,
) -> Result<RoomEventBody, ApiError> {
    let id = Uuid::new_v4();
    let name: String = sqlx::query_scalar("SELECT display_name FROM users WHERE user_id=$1")
        .bind(actor)
        .fetch_one(&mut *db)
        .await?;
    let text = format!("{name} 님이 {description}");
    sqlx::query(
        "INSERT INTO messages (room_id,message_id,message_seq,sender_id,kind,text,search_text,system)
         SELECT room_id,$2,last_message_seq+1,$3,'text',$4,$5,true FROM rooms WHERE room_id=$1",
    )
    .bind(room)
    .bind(id)
    .bind(actor)
    .bind(&text)
    .bind(search::key(&text))
    .execute(&mut *db)
    .await?;
    Ok(RoomEventBody::MessageCreated {
        message: view(db, room, id).await?,
    })
}

pub(crate) fn require_author(sender: Uuid, actor: Uuid) -> Result<(), ApiError> {
    if sender != actor {
        return Err(ApiError(Code::Forbidden));
    }
    Ok(())
}

pub(crate) async fn validate_text(
    db: &mut PgConnection,
    room: &Room,
    text: &str,
    mentions: &[MentionView],
    allow_empty: bool,
) -> Result<(), ApiError> {
    let size = text.chars().count();
    if (!allow_empty && text.trim().is_empty()) || text.contains('\0') || size > 4096 || mentions.len() > 64 {
        return Err(ApiError(Code::InvalidRequest));
    }
    let mut end = 0;
    let mut targets = HashSet::new();
    for mark in mentions {
        if mark.start < end || mark.start >= mark.end || mark.end as usize > size {
            return Err(ApiError(Code::InvalidRequest));
        }
        end = mark.end;
        if mark.user_id.is_nil() {
            if room.direct || !mark.valid_everyone_token(text) {
                return Err(ApiError(Code::InvalidRequest));
            }
        } else {
            targets.insert(mark.user_id);
        }
    }
    if !targets.is_empty() {
        let ids: Vec<_> = targets.iter().copied().collect();
        let eligible: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM room_members WHERE room_id=$1 AND user_id=ANY($2) AND left_at IS NULL",
        ).bind(room.room_id).bind(&ids).fetch_one(db).await?;
        if eligible != targets.len() as i64 {
            return Err(ApiError(Code::InvalidRequest));
        }
    }
    Ok(())
}

async fn store_mentions(
    db: &mut PgConnection,
    room: Uuid,
    id: Uuid,
    mentions: &[MentionView],
) -> Result<(), ApiError> {
    if !mentions.is_empty() {
        let users: Vec<_> = mentions.iter().map(|m| (!m.user_id.is_nil()).then_some(m.user_id)).collect();
        let starts: Vec<_> = mentions.iter().map(|m| m.start as i32).collect();
        let ends: Vec<_> = mentions.iter().map(|m| m.end as i32).collect();
        sqlx::query(
            "INSERT INTO mentions(room_id,message_id,user_id,start_offset,end_offset)
                     SELECT $1,$2,* FROM unnest($3::uuid[],$4::int[],$5::int[])",
        )
        .bind(room)
        .bind(id)
        .bind(users)
        .bind(starts)
        .bind(ends)
        .execute(db)
        .await?;
    }
    Ok(())
}

fn valid_poll(title: &str, options: &[PollOptionView]) -> bool {
    let mut ids = HashSet::new();
    let mut labels = HashSet::new();
    !title.is_empty()
        && !title.contains('\0')
        && title.chars().count() <= 200
        && (2..=12).contains(&options.len())
        && options.iter().all(|option| {
            let label = option.label.trim();
            option.option_id.get_version_num() == 4
                && ids.insert(option.option_id)
                && !label.is_empty()
                && !label.contains('\0')
                && label.chars().count() <= 100
                && labels.insert(label)
        })
}

pub(crate) fn valid_reaction(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub async fn apply(
    db: &mut PgConnection,
    room: &Room,
    actor: Uuid,
    body: &CommandBody,
) -> Result<(Seq, Option<RoomEventBody>), ApiError> {
    use CommandBody::*;
    let rid = room.room_id;
    let id = body
        .message_id()
        .ok_or(ApiError(Code::UnsupportedCommand))?;
    let current = sqlx::query_as::<_, (i64, Uuid, String, bool, bool)>(
        "SELECT message_seq,sender_id,kind,system,imported_byline IS NOT NULL FROM messages WHERE room_id=$1 AND message_id=$2",
    )
    .bind(rid)
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    let multiple = matches!(body, PollCreateMultiple { .. });
    let anonymous_poll = matches!(body, PollCreateAnonymous { .. } | PollCreateMultiple { anonymous: true, .. });
    let creation = multiple || anonymous_poll
        || matches!(body, MessageCreate { .. } | MessageGifCreate { .. } | PollCreate { .. });
    if creation {
        if id.get_version_num() != 4 {
            return Err(ApiError(Code::InvalidRequest));
        }
        if current.is_some() {
            return Err(ApiError(Code::MessageIdConflict));
        }
        let (text, reply, mentions, poll, files) = match body {
            MessageCreate {
                text,
                reply_to_message_id,
                mentions,
                attachment_ids,
                ..
            } => {
                validate_text(db, room, text, mentions, !attachment_ids.is_empty()).await?;
                (
                    Some(text.as_str()),
                    *reply_to_message_id,
                    mentions.as_slice(),
                    None,
                    attachment_ids.as_slice(),
                )
            }
            MessageGifCreate { reply_to_message_id, .. } =>
                (Some(""), *reply_to_message_id, &[][..], None, &[][..]),
            PollCreate { title, options, .. } | PollCreateAnonymous { title, options, .. }
            | PollCreateMultiple { title, options, .. } => {
                if !valid_poll(title.trim(), options) {
                    return Err(ApiError(Code::InvalidRequest));
                }
                (
                    None,
                    None,
                    &[][..],
                    Some((title.trim(), options.as_slice(), anonymous_poll)),
                    &[][..],
                )
            }
            _ => unreachable!(),
        };
        if let Some(parent) = reply {
            let visible: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE room_id=$1 AND message_id=$2 AND deleted_at IS NULL)",
            )
            .bind(rid)
            .bind(parent)
            .fetch_one(&mut *db)
            .await?;
            if !visible {
                return Err(ApiError(Code::MessageNotFound));
            }
        }
        let seq = room.last_message_seq + 1;
        sqlx::query("INSERT INTO messages (room_id,message_id,message_seq,sender_id,kind,text,reply_to_message_id,search_text)
                     VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(rid).bind(id).bind(seq).bind(actor).bind(if poll.is_some() { "poll" } else { "text" })
            .bind(text).bind(reply).bind(text.map(search::key)).execute(&mut *db).await?;
        store_mentions(db, rid, id, mentions).await?;
        attachments::attach(db, rid, actor, id, files).await?;
        if let MessageGifCreate { name, .. } = body {
            attachments::emoji::attach_gif(db, rid, actor, id, name).await?;
        }
        if let Some((title, options, anonymous)) = poll {
            sqlx::query("INSERT INTO polls(room_id,message_id,title,anonymous,multiple) VALUES($1,$2,$3,$4,$5)")
                .bind(rid)
                .bind(id)
                .bind(title)
                .bind(anonymous)
                .bind(multiple)
                .execute(&mut *db)
                .await?;
            for (position, option) in options.iter().enumerate() {
                sqlx::query("INSERT INTO poll_options(room_id,message_id,option_id,label,ordinal) VALUES($1,$2,$3,$4,$5)")
                    .bind(rid).bind(id).bind(option.option_id).bind(option.label.trim()).bind(position as i32)
                    .execute(&mut *db).await?;
            }
        }
        return Ok((
            Seq(seq),
            Some(RoomEventBody::MessageCreated {
                message: view(db, rid, id).await?,
            }),
        ));
    }

    let (seq, sender, kind, system, imported) = current.ok_or(ApiError(Code::MessageNotFound))?;
    if system || (imported && matches!(body, MessageEdit { .. } | MessageDelete { .. })) {
        return Err(ApiError(Code::Forbidden));
    }
    let seq = Seq(seq);
    if matches!(
        body,
        MessageEdit { .. } | MessageDelete { .. } | PollClose { .. }
    ) {
        require_author(sender, actor)?;
    }
    if kind == "deleted" {
        return if matches!(body, MessageDelete { .. }) {
            Ok((seq, None))
        } else {
            Err(ApiError(Code::MessageNotFound))
        };
    }
    let change = match body {
        MessageEdit { text, mentions, .. } => {
            if kind != "text" {
                return Err(ApiError(Code::InvalidRequest));
            }
            // An unchanged edit does not consume a room event sequence.
            let before = view(db, rid, id).await?;
            validate_text(db, room, text, mentions, !before.attachments.is_empty()).await?;
            let same_mentions =
                before.mentions.len() == mentions.len()
                    && before.mentions.iter().zip(mentions).all(|(a, b)| {
                        a.user_id == b.user_id && a.start == b.start && a.end == b.end
                    });
            if before.text.as_deref() == Some(text) && same_mentions {
                return Ok((seq, None));
            }
            sqlx::query("UPDATE messages SET text=$3,search_text=$4,edited_at=statement_timestamp() WHERE room_id=$1 AND message_id=$2")
                .bind(rid).bind(id).bind(text).bind(search::key(text)).execute(&mut *db).await?;
            sqlx::query("DELETE FROM mentions WHERE room_id=$1 AND message_id=$2")
                .bind(rid)
                .bind(id)
                .execute(&mut *db)
                .await?;
            store_mentions(db, rid, id, mentions).await?;
            RoomEventBody::MessageUpdated {
                message: view(db, rid, id).await?,
            }
        }
        MessageDelete { .. } => {
            for statement in [
                "DELETE FROM mentions WHERE room_id=$1 AND message_id=$2",
                "DELETE FROM reactions WHERE room_id=$1 AND message_id=$2",
                "DELETE FROM polls WHERE room_id=$1 AND message_id=$2",
                "UPDATE messages SET kind='deleted',text=NULL,search_text=NULL,reply_to_message_id=NULL,
                    deleted_at=statement_timestamp() WHERE room_id=$1 AND message_id=$2",
            ] {
                sqlx::query(statement)
                    .bind(rid)
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
            }
            RoomEventBody::MessageDeleted {
                message: view(db, rid, id).await?,
            }
        }
        ReactionSet {
            reaction_id,
            active,
            ..
        } => {
            let valid = if let Some(name) = reaction_id.strip_prefix("custom:") {
                crate::attachments::emoji::registered(db, name).await?
            } else {
                valid_reaction(reaction_id)
            };
            if !valid {
                return Err(ApiError(Code::InvalidRequest));
            }
            let statement = if *active {
                "INSERT INTO reactions(room_id,message_id,user_id,reaction_id) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM reactions WHERE room_id=$1 AND message_id=$2 AND user_id=$3 AND reaction_id=$4"
            };
            let changed = sqlx::query(statement)
                .bind(rid)
                .bind(id)
                .bind(actor)
                .bind(reaction_id)
                .execute(&mut *db)
                .await?;
            if changed.rows_affected() == 0 {
                return Ok((seq, None));
            }
            if *active
                && sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM reactions WHERE room_id=$1 AND message_id=$2",
                )
                .bind(rid)
                .bind(id)
                .fetch_one(&mut *db)
                .await?
                    > 512
            {
                return Err(ApiError(Code::InvalidRequest));
            }
            RoomEventBody::ReactionChanged {
                message_id: id,
                user_id: actor,
                reaction_id: reaction_id.clone(),
                active: *active,
                target_author_id: (!imported).then_some(sender),
            }
        }
        PollVote { option_id, .. } | PollChoiceSet { option_id, .. } => {
            let (closed, anonymous, multiple) = sqlx::query_as::<_, (Option<i64>, bool, bool)>(
                "SELECT closed_event_seq,anonymous,multiple FROM polls WHERE room_id=$1 AND message_id=$2",
            )
            .bind(rid)
            .bind(id)
            .fetch_optional(&mut *db)
            .await?
            .ok_or(ApiError(Code::InvalidRequest))?;
            if closed.is_some() {
                return Err(ApiError(Code::PollClosed));
            }
            if multiple != matches!(body, PollChoiceSet { .. })
                || matches!(body, PollChoiceSet { option_id: None, active: true, .. }) {
                return Err(ApiError(Code::InvalidRequest));
            }
            let changed = if let Some(option) = option_id {
                let valid: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM poll_options WHERE room_id=$1 AND message_id=$2 AND option_id=$3)",
                ).bind(rid).bind(id).bind(option).fetch_one(&mut *db).await?;
                if !valid {
                    return Err(ApiError(Code::InvalidRequest));
                }
                let sql = match body {
                    PollChoiceSet { active: false, .. } =>
                        "DELETE FROM poll_votes WHERE room_id=$1 AND message_id=$2 AND user_id=$3 AND option_id=$4",
                    PollChoiceSet { active: true, .. } =>
                        "INSERT INTO poll_votes(room_id,message_id,user_id,option_id,multiple)
                         VALUES($1,$2,$3,$4,true) ON CONFLICT DO NOTHING",
                    _ => "INSERT INTO poll_votes(room_id,message_id,user_id,option_id) VALUES($1,$2,$3,$4)
                          ON CONFLICT(room_id,message_id,user_id) WHERE NOT multiple
                          DO UPDATE SET option_id = EXCLUDED.option_id WHERE poll_votes.option_id <> EXCLUDED.option_id",
                };
                sqlx::query(sql).bind(rid).bind(id).bind(actor).bind(option).execute(&mut *db).await?
            } else {
                sqlx::query(
                    "DELETE FROM poll_votes WHERE room_id=$1 AND message_id=$2 AND user_id=$3",
                )
                .bind(rid)
                .bind(id)
                .bind(actor)
                .execute(&mut *db)
                .await?
            };
            if changed.rows_affected() == 0 {
                return Ok((seq, None));
            }
            if anonymous || multiple {
                RoomEventBody::MessageUpdated { message: view(db, rid, id).await? }
            } else {
                RoomEventBody::PollVoteChanged { message_id: id, user_id: actor, option_id: *option_id }
            }
        }
        PollClose { .. } => {
            if kind != "poll" {
                return Err(ApiError(Code::InvalidRequest));
            }
            let closed = room.last_event_seq + 1;
            let changed = sqlx::query("UPDATE polls SET closed_event_seq=$3 WHERE room_id=$1 AND message_id=$2 AND closed_event_seq IS NULL")
                .bind(rid).bind(id).bind(closed).execute(db).await?;
            if changed.rows_affected() == 0 {
                return Ok((seq, None));
            }
            RoomEventBody::PollClosed {
                message_id: id,
                closed_event_seq: Seq(closed),
            }
        }
        _ => return Err(ApiError(Code::UnsupportedCommand)),
    };
    Ok((seq, Some(change)))
}
