use crate::{
    auth, directory,
    http::{bearer, ApiError},
};
use axum::{
    extract::{
        rejection::{PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    DirectRoomQuery, ErrorCode as Code, MemberReadCursor, MemberView,
    ReadState, RoomAnnouncement, RoomCover, RoomEventBody, RoomKind, RoomRole, RoomSummary, Rooms,
    Seq, UserView,
};
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::HashSet;
use uuid::Uuid;

pub async fn read_snapshot(state: &auth::State) -> Result<Transaction<'_, Postgres>, ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn authenticated_snapshot<'a>(
    state: &'a auth::State,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, auth::Principal), ApiError> {
    let digest = bearer(headers)?;
    let mut tx = read_snapshot(state).await?;
    let user = auth::authenticate(&mut tx, &digest).await?;
    Ok((tx, user))
}

pub async fn directory(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<Vec<UserView>>, ApiError> {
    let mut tx = read_snapshot(&state).await?;
    auth::authenticate(&mut tx, &bearer(&headers)?).await?;
    let users = sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT user_id, display_name, role = 'ADMIN' FROM users WHERE disabled_at IS NULL ORDER BY display_name,user_id",
    ).fetch_all(&mut *tx).await?;
    Ok(Json(
        users
            .into_iter()
            .map(|(user_id, display_name, admin)| UserView {
                user_id,
                display_name,
                role: auth::role(admin),
            })
            .collect(),
    ))
}

#[derive(sqlx::FromRow)]
pub struct Summary {
    room_id: Uuid,
    direct: bool,
    self_chat: bool,
    name: String,
    announcement: Option<String>,
    announcement_id: Option<Uuid>,
    cover_jpeg: Option<String>,
    archived: bool,
    membership_id: Uuid,
    last_event_seq: i64,
    last_message_seq: i64,
    pub min_retained_event_seq: i64,
    last_read: i64,
    unread: i64,
    import_count: i64,
    member_reads: sqlx::types::Json<Vec<MemberReadCursor>>,
}

pub async fn summaries(
    db: &mut PgConnection,
    user: Uuid,
    rooms: Option<&[Uuid]>,
) -> Result<Vec<Summary>, ApiError> {
    Ok(sqlx::query_as::<_, Summary>(
        "SELECT r.room_id, r.kind = 'direct' AS direct, COALESCE(r.direct_low=r.direct_high,false) AS self_chat,
                r.name, r.announcement, current_announcement.announcement_id, r.cover_jpeg, r.archived_at IS NOT NULL AS archived,
                (SELECT count(*) FROM history_imports h WHERE h.room_id=r.room_id AND h.imported_count>0) AS import_count,
                m.membership_id, r.last_event_seq, r.last_message_seq, r.min_retained_event_seq,
                COALESCE(rd.last_read_message_seq,0) AS last_read,
                (SELECT count(*) FROM messages msg WHERE msg.room_id = r.room_id
                   AND msg.message_seq > COALESCE(rd.last_read_message_seq,0)
                   AND msg.sender_id <> $1 AND msg.deleted_at IS NULL
                   AND NOT msg.system AND msg.imported_byline IS NULL) AS unread,
                (SELECT jsonb_agg(jsonb_build_object(
                   'userId', member.user_id, 'membershipId', member.membership_id,
                   'lastReadMessageSeq', COALESCE(seen.last_read_message_seq,0)::text) ORDER BY member.user_id)
                 FROM room_members member LEFT JOIN read_states seen USING (room_id,user_id,membership_id)
                 WHERE member.room_id=r.room_id AND member.left_at IS NULL) AS member_reads
         FROM room_members m JOIN rooms r USING (room_id)
         LEFT JOIN read_states rd USING (room_id,user_id,membership_id)
         LEFT JOIN room_announcements current_announcement ON current_announcement.room_id=r.room_id AND current_announcement.active
         WHERE m.user_id = $1 AND m.left_at IS NULL
           AND ($2::uuid[] IS NULL OR r.room_id = ANY($2)) ORDER BY r.name,r.room_id",
    ).bind(user).bind(rooms).fetch_all(db).await?)
}

impl Summary {
    pub fn room_id(&self) -> Uuid {
        self.room_id
    }

    pub fn into_view(self) -> RoomSummary {
        RoomSummary {
            import_count: self.import_count as u64,
            room_id: self.room_id,
            kind: if self.direct {
                RoomKind::Direct
            } else {
                RoomKind::Group
            },
            self_chat: self.self_chat,
            name: self.name,
            announcement: Some(RoomAnnouncement {
                text: self.announcement,
                announcement_id: self.announcement_id,
                managed: true,
                notify: false,
            }),
            cover: (!self.direct).then_some(RoomCover {
                jpeg: self.cover_jpeg,
            }),
            membership_id: self.membership_id,
            head_event_seq: Seq(self.last_event_seq),
            head_message_seq: Seq(self.last_message_seq),
            archived: self.archived,
            multiple_polls: true,
            everyone_mentions: !self.direct,
            read_state: ReadState {
                room_id: self.room_id,
                membership_id: self.membership_id,
                last_read_message_seq: Seq(self.last_read),
            },
            unread_count: self.unread as u64,
            member_reads: Some(self.member_reads.0),
        }
    }
}

pub async fn summary(
    db: &mut PgConnection,
    user: Uuid,
    room: Uuid,
) -> Result<RoomSummary, ApiError> {
    summaries(db, user, Some(&[room]))
        .await?
        .pop()
        .map(Summary::into_view)
        .ok_or(ApiError(Code::RoomNotFound))
}

pub async fn inventory(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<Rooms>, ApiError> {
    let (mut tx, user) = authenticated_snapshot(&state, &headers).await?;
    let rooms = summaries(&mut tx, user.user_id, None).await?;
    Ok(Json(Rooms {
        membership_version: Seq(user.membership_version),
        rooms: rooms.into_iter().map(Summary::into_view).collect(),
    }))
}

pub async fn direct(
    State(state): State<auth::State>,
    headers: HeaderMap,
    query: Result<Query<DirectRoomQuery>, QueryRejection>,
) -> Result<Json<Option<RoomSummary>>, ApiError> {
    let (mut tx, actor) = authenticated_snapshot(&state, &headers).await?;
    let Query(DirectRoomQuery { peer_user_id }) =
        query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let room = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.room_id FROM rooms r JOIN room_members m USING(room_id)
         WHERE r.direct_low=$1 AND r.direct_high=$2 AND m.user_id=$3 AND m.left_at IS NULL",
    )
    .bind(actor.user_id.min(peer_user_id))
    .bind(actor.user_id.max(peer_user_id))
    .bind(actor.user_id)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(Json(match room {
        Some(id) => Some(summary(&mut tx, actor.user_id, id).await?),
        None => None,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Members {
    room_id: Uuid,
    membership_id: Uuid,
    as_of_event_seq: Seq,
    members: Vec<MemberView>,
}

pub async fn members(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Members>, ApiError> {
    let (mut tx, user) = authenticated_snapshot(&state, &headers).await?;
    let Path(room_id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let (membership_id, seq) = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT m.membership_id, r.last_event_seq FROM room_members m JOIN rooms r USING(room_id)
         WHERE m.room_id = $1 AND m.user_id = $2 AND m.left_at IS NULL",
    )
    .bind(room_id)
    .bind(user.user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError(Code::RoomNotFound))?;
    Ok(Json(Members {
        room_id,
        membership_id,
        as_of_event_seq: Seq(seq),
        members: member_views(&mut tx, room_id).await?,
    }))
}

pub async fn member_views(
    db: &mut PgConnection,
    room_id: Uuid,
) -> Result<Vec<MemberView>, ApiError> {
    let members = sqlx::query_as::<_, (Uuid, Uuid, String, bool)>(
        "SELECT m.user_id,m.membership_id,u.display_name,m.role = 'owner' FROM room_members m
         JOIN users u USING(user_id) WHERE m.room_id = $1 AND m.left_at IS NULL ORDER BY m.user_id",
    )
    .bind(room_id)
    .fetch_all(db)
    .await?;
    Ok(members
        .into_iter()
        .map(|(user_id, membership_id, display_name, owner)| MemberView {
            user_id,
            membership_id,
            display_name,
            room_role: if owner {
                RoomRole::Owner
            } else {
                RoomRole::Member
            },
        })
        .collect())
}

#[derive(sqlx::FromRow)]
pub struct Room {
    pub room_id: Uuid,
    pub direct: bool,
    pub name: String,
    pub archived: bool,
    pub last_message_seq: i64,
    pub last_event_seq: i64,
}

pub async fn lock(db: &mut PgConnection, room_id: Uuid) -> Result<Room, ApiError> {
    sqlx::query_as(
        "SELECT room_id, kind = 'direct' AS direct, name, archived_at IS NOT NULL AS archived,
                last_message_seq,last_event_seq FROM rooms WHERE room_id = $1 FOR UPDATE",
    )
    .bind(room_id)
    .fetch_optional(db)
    .await?
    .ok_or(ApiError(Code::RoomNotFound))
}

pub async fn set_archived(
    db: &mut PgConnection,
    room: &Room,
    archived: bool,
) -> Result<Option<RoomEventBody>, ApiError> {
    if room.archived == archived {
        return Ok(None);
    }
    sqlx::query("UPDATE rooms SET archived_at=CASE WHEN $2 THEN statement_timestamp() ELSE NULL END WHERE room_id=$1")
        .bind(room.room_id).bind(archived).execute(db).await?;
    Ok(Some(RoomEventBody::RoomUpdated {
        thread_change: None,
        name: room.name.clone(),
        archived,
        announcement: None,
        cover: None,
    }))
}

pub async fn rename(
    db: &mut PgConnection,
    room: &Room,
    owner: bool,
    name: &str,
) -> Result<Option<RoomEventBody>, ApiError> {
    if room.direct || !owner {
        return Err(ApiError(Code::Forbidden));
    }
    let name = group_name(name)?;
    if name == room.name {
        return Ok(None);
    }
    sqlx::query("UPDATE rooms SET name=$2 WHERE room_id=$1")
        .bind(room.room_id)
        .bind(name)
        .execute(db)
        .await?;
    Ok(Some(RoomEventBody::RoomUpdated {
        thread_change: None,
        name: name.into(),
        archived: room.archived,
        announcement: None,
        cover: None,
    }))
}

pub async fn set_cover(
    db: &mut PgConnection,
    room: &Room,
    owner: bool,
    jpeg: Option<&str>,
    original: Option<&[u8]>,
) -> Result<Option<RoomEventBody>, ApiError> {
    if room.direct || !owner {
        return Err(ApiError(Code::Forbidden));
    }
    if let Some(jpeg) = jpeg {
        directory::validate_avatar_jpeg(jpeg)?;
    }
    // The original is replaced in the thumbnail transaction. An older client
    // changing or removing the thumbnail clears the original in that same write.
    let updated = sqlx::query(
        "UPDATE rooms SET cover_jpeg=$2, cover_original=$3
         WHERE room_id=$1 AND (cover_jpeg IS DISTINCT FROM $2 OR
             ($3::bytea IS NOT NULL AND cover_original IS DISTINCT FROM $3))",
    )
    .bind(room.room_id)
    .bind(jpeg)
    .bind(original)
    .execute(db)
    .await?;
    Ok(
        (updated.rows_affected() > 0).then(|| RoomEventBody::RoomUpdated {
            thread_change: None,
            name: room.name.clone(),
            archived: room.archived,
            announcement: None,
            cover: Some(RoomCover {
                jpeg: jpeg.map(str::to_owned),
            }),
        }),
    )
}

pub async fn membership(
    db: &mut PgConnection,
    room_id: Uuid,
    user_id: Uuid,
) -> Result<Option<(Uuid, bool)>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT membership_id, role = 'owner' FROM room_members
         WHERE room_id = $1 AND user_id = $2 AND left_at IS NULL",
    )
    .bind(room_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?)
}

pub async fn participants(
    db: &mut PgConnection,
    room_id: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT user_id,membership_id FROM room_members WHERE room_id = $1 AND left_at IS NULL",
    )
    .bind(room_id)
    .fetch_all(db)
    .await?)
}

async fn profiles(db: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<(Uuid, String)>, ApiError> {
    let rows = sqlx::query_as(
        "SELECT user_id,display_name FROM users WHERE user_id = ANY($1) AND disabled_at IS NULL ORDER BY user_id",
    ).bind(ids).fetch_all(db).await?;
    if ids.len() != rows.len() {
        return Err(ApiError(Code::InvalidRequest));
    }
    Ok(rows)
}

async fn add(
    db: &mut PgConnection,
    room: Uuid,
    member: Uuid,
    owner: bool,
    seq: i64,
) -> Result<Uuid, ApiError> {
    let membership = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO room_members(room_id,user_id,membership_id,role,joined_event_seq) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT (room_id,user_id) DO UPDATE
           SET membership_id = EXCLUDED.membership_id, role = EXCLUDED.role,
               joined_event_seq = EXCLUDED.joined_event_seq, left_at = NULL",
    ).bind(room).bind(member).bind(membership).bind(if owner { "owner" } else { "member" }).bind(seq)
        .execute(db).await?;
    Ok(membership)
}

pub async fn create(
    db: &mut PgConnection,
    actor: Uuid,
    kind: RoomKind,
    name: Option<&str>,
    ids: &[Uuid],
) -> Result<(Uuid, Uuid, Option<RoomEventBody>, Vec<Uuid>), ApiError> {
    if ids.is_empty()
        || ids.len() > 59
        || (kind == RoomKind::Group && ids.contains(&actor))
        || !unique(ids.iter().copied())
        || (kind == RoomKind::Direct && (ids.len() != 1 || name.is_some()))
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    let candidates = profiles(db, ids).await?;
    let self_chat = kind == RoomKind::Direct && ids[0] == actor;
    let (name, key, label) = match kind {
        RoomKind::Direct => (
            if self_chat {
                "나와 대화하기"
            } else {
                candidates[0].1.as_str()
            },
            Some((actor.min(ids[0]), actor.max(ids[0]))),
            "direct",
        ),
        RoomKind::Group => (group_name(name.unwrap_or_default())?, None, "group"),
    };
    let room = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO rooms(room_id,kind,name,direct_low,direct_high) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT (direct_low,direct_high) DO NOTHING",
    )
    .bind(room)
    .bind(label)
    .bind(name)
    .bind(key.map(|p| p.0))
    .bind(key.map(|p| p.1))
    .execute(&mut *db)
    .await?;
    if inserted.rows_affected() == 0 {
        let (low, high) = key.ok_or(ApiError(Code::Unavailable))?;
        let (id, membership) = sqlx::query_as::<_, (Uuid, Uuid)>(
            "SELECT r.room_id,m.membership_id FROM rooms r JOIN room_members m USING(room_id)
             WHERE r.direct_low=$1 AND r.direct_high=$2 AND m.user_id=$3 AND m.left_at IS NULL",
        )
        .bind(low)
        .bind(high)
        .bind(actor)
        .fetch_one(db)
        .await?;
        return Ok((id, membership, None, vec![]));
    }
    let membership = add(db, room, actor, true, 1).await?;
    for &id in ids.iter().filter(|&&id| id != actor) {
        add(db, room, id, false, 1).await?;
    }
    let notified = std::iter::once(actor)
        .chain(ids.iter().copied().filter(|&id| id != actor))
        .collect();
    Ok((
        room,
        membership,
        Some(RoomEventBody::RoomCreated {
            kind,
            name: name.into(),
            archived: false,
        }),
        notified,
    ))
}

fn unique(ids: impl Iterator<Item = Uuid>) -> bool {
    let mut seen = HashSet::new();
    ids.into_iter().all(|id| seen.insert(id))
}

pub(crate) fn group_name(name: &str) -> Result<&str, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) || name.chars().count() > 80 {
        return Err(ApiError(Code::InvalidRequest));
    }
    Ok(name)
}

pub(crate) async fn history_archive(
    db: &mut PgConnection,
    actor: Uuid,
    name: &str,
) -> Result<(Uuid, RoomEventBody), ApiError> {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO rooms(room_id,kind,name) VALUES($1,'group',$2)")
        .bind(id)
        .bind(name)
        .execute(&mut *db)
        .await?;
    add(db, id, actor, true, 1).await?;
    sqlx::query("UPDATE users SET membership_version=membership_version+1 WHERE user_id=$1")
        .bind(actor)
        .execute(db)
        .await?;
    Ok((
        id,
        RoomEventBody::RoomCreated {
            kind: RoomKind::Group,
            name: name.into(),
            archived: false,
        },
    ))
}

pub async fn leave(
    db: &mut PgConnection,
    room: &Room,
    actor: Uuid,
    owner: bool,
) -> Result<RoomEventBody, ApiError> {
    if room.direct {
        return Err(ApiError(Code::Forbidden));
    }
    sqlx::query("DELETE FROM thread_reads WHERE room_id=$1 AND user_id=$2")
        .bind(room.room_id)
        .bind(actor)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM read_states WHERE room_id=$1 AND user_id=$2")
        .bind(room.room_id)
        .bind(actor)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "UPDATE room_members SET left_at=statement_timestamp(),role='member'
         WHERE room_id=$1 AND user_id=$2",
    )
    .bind(room.room_id)
    .bind(actor)
    .execute(&mut *db)
    .await?;

    let mut added = Vec::new();
    if owner {
        let successor = sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT m.user_id,m.membership_id,u.display_name FROM room_members m
             JOIN users u USING(user_id) WHERE m.room_id=$1 AND m.left_at IS NULL
             ORDER BY (u.disabled_at IS NOT NULL),m.joined_event_seq,m.user_id LIMIT 1",
        )
        .bind(room.room_id)
        .fetch_optional(&mut *db)
        .await?;
        if let Some((user_id, membership_id, display_name)) = successor {
            sqlx::query("UPDATE room_members SET role='owner' WHERE room_id=$1 AND user_id=$2")
                .bind(room.room_id)
                .bind(user_id)
                .execute(&mut *db)
                .await?;
            added.push(MemberView {
                user_id,
                membership_id,
                display_name,
                room_role: RoomRole::Owner,
            });
        }
    }
    Ok(RoomEventBody::MembersChanged {
        added,
        removed_user_ids: vec![actor],
    })
}

pub async fn update_members(
    db: &mut PgConnection,
    room: &Room,
    actor: Uuid,
    owner: bool,
    additions: &[Uuid],
    removals: &[Uuid],
) -> Result<(Option<RoomEventBody>, Vec<Uuid>), ApiError> {
    if room.direct || !owner || removals.contains(&actor) {
        return Err(ApiError(Code::Forbidden));
    }
    if additions.len() + removals.len() > 120 || !unique(additions.iter().chain(removals).copied())
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    let active: HashSet<_> = participants(db, room.room_id)
        .await?
        .into_iter()
        .map(|(user, _)| user)
        .collect();
    let new_ids: Vec<_> = additions
        .iter()
        .filter(|user| !active.contains(user))
        .copied()
        .collect();
    let removed: Vec<_> = removals
        .iter()
        .filter(|user| active.contains(user))
        .copied()
        .collect();
    if active.len() - removed.len() + new_ids.len() > 60 {
        return Err(ApiError(Code::InvalidRequest));
    }
    if new_ids.is_empty() && removed.is_empty() {
        return Ok((None, vec![]));
    }
    let candidates = profiles(db, &new_ids).await?;
    sqlx::query("DELETE FROM thread_reads WHERE room_id = $1 AND user_id = ANY($2)")
        .bind(room.room_id)
        .bind(&removed)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM read_states WHERE room_id = $1 AND user_id = ANY($2)")
        .bind(room.room_id)
        .bind(&removed)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE room_members SET left_at = statement_timestamp() WHERE room_id = $1 AND user_id = ANY($2)")
        .bind(room.room_id).bind(&removed).execute(&mut *db).await?;
    let mut added = Vec::new();
    for (user_id, display_name) in candidates {
        let membership_id = add(db, room.room_id, user_id, false, room.last_event_seq + 1).await?;
        added.push(MemberView {
            user_id,
            membership_id,
            display_name,
            room_role: RoomRole::Member,
        });
    }
    let notified = new_ids.into_iter().chain(removed.iter().copied()).collect();
    Ok((
        Some(RoomEventBody::MembersChanged {
            added,
            removed_user_ids: removed,
        }),
        notified,
    ))
}
