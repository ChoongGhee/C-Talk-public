use super::{Applied, Change, NoticeDraft, Result, StoreError};
use crate::NoticeKind;
use ctalk_protocol::{
    CacheRange, MemberReadCursor, MemberView, MessageKind, MessageView, ReactionView, RoomEvent,
    RoomEventBody, RoomSnapshot, RoomSummary, Rooms, Seq, VoteView,
};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

pub(super) fn epoch(tx: &Transaction<'_>) -> Result<Seq> {
    let value: Option<String> = tx
        .query_row(
            "SELECT value FROM local_settings WHERE key='membership_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    value
        .map(Seq::try_from)
        .transpose()
        .map_err(|_| StoreError::Invalid)
        .map(Option::unwrap_or_default)
}

pub(super) fn room(tx: &Transaction<'_>, id: Uuid) -> Result<Option<RoomSummary>> {
    let row: Option<String> = tx
        .query_row(
            "SELECT summary FROM rooms WHERE room_id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub(super) fn save_room(tx: &Transaction<'_>, room: &RoomSummary) -> Result<()> {
    if room.read_state.room_id != room.room_id
        || room.read_state.membership_id != room.membership_id
        || room.read_state.last_read_message_seq > room.head_message_seq
    {
        return Err(StoreError::Invalid);
    }
    tx.execute(
        "INSERT INTO rooms VALUES (?1,?2,?3) ON CONFLICT(room_id) DO UPDATE SET summary=excluded.summary",
        params![room.room_id.to_string(), room.membership_id.to_string(), serde_json::to_string(room)?],
    )?;
    Ok(())
}

pub(super) fn current_cursor(tx: &Transaction<'_>, id: Uuid) -> Result<Option<Seq>> {
    Ok(tx
        .query_row(
            "SELECT last_event_seq FROM room_sync_state WHERE room_id=?1",
            [id.to_string()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map(Seq))
}

fn set_cursor(tx: &Transaction<'_>, id: Uuid, seq: Seq) -> Result<()> {
    tx.execute(
        "INSERT INTO room_sync_state VALUES (?1,?2)
        ON CONFLICT(room_id) DO UPDATE SET last_event_seq=excluded.last_event_seq",
        params![id.to_string(), seq.0],
    )?;
    Ok(())
}

fn inventory(tx: &Transaction<'_>, known_epoch: Seq, incoming: &Rooms) -> Result<Applied> {
    if incoming.membership_version != known_epoch || incoming.membership_version < epoch(tx)? {
        return Err(StoreError::Stale);
    }
    let incoming_ids: HashSet<_> = incoming
        .rooms
        .iter()
        .map(|r| r.room_id.to_string())
        .collect();
    if incoming_ids.len() != incoming.rooms.len() {
        return Err(StoreError::Invalid);
    }
    let mut stmt = tx.prepare("SELECT room_id FROM rooms")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        if !incoming_ids.contains(&id) {
            tx.execute("DELETE FROM rooms WHERE room_id=?1", [id])?;
        }
    }
    for summary in &incoming.rooms {
        let mut view = summary.clone();
        if let Some(old) = room(tx, summary.room_id)? {
            if old.membership_id != summary.membership_id {
                tx.execute(
                    "DELETE FROM rooms WHERE room_id=?1",
                    [summary.room_id.to_string()],
                )?;
            } else {
                if old.import_count != view.import_count {
                    // A bulk import can insert older dates anywhere in the timeline.
                    // Persist invalidation with inventory so a restart also re-fetches the tail.
                    tx.execute("DELETE FROM room_sync_state WHERE room_id=?1", [view.room_id.to_string()])?;
                }
                if old.head_event_seq > view.head_event_seq {
                    view.name = old.name;
                    view.archived = old.archived;
                    if old.announcement.is_some() {
                        view.announcement = old.announcement;
                    }
                    if old.cover.is_some() {
                        view.cover = old.cover;
                    }
                    view.head_event_seq = old.head_event_seq;
                }
                view.head_message_seq = view.head_message_seq.max(old.head_message_seq);
                if old.read_state.last_read_message_seq > view.read_state.last_read_message_seq {
                    view.read_state = old.read_state;
                    view.unread_count = old.unread_count;
                }
                if let (Some(reads), Some(previous)) = (&mut view.member_reads, &old.member_reads) {
                    for reader in reads {
                        if let Some(old) = previous
                            .iter()
                            .find(|old| old.membership_id == reader.membership_id)
                        {
                            reader.last_read_message_seq =
                                reader.last_read_message_seq.max(old.last_read_message_seq);
                        }
                    }
                }
            }
        }
        save_room(tx, &view)?;
    }
    tx.execute(
        "INSERT INTO local_settings VALUES ('membership_version',?1)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [String::from(known_epoch)],
    )?;
    // Names are associated with an active cached membership. Remove names for revoked rooms.
    tx.execute(
        "DELETE FROM users WHERE user_id NOT IN (SELECT user_id FROM room_members)",
        [],
    )?;
    Ok(Applied {
        changed: true,
        gap: false,
        ..Applied::default()
    })
}

fn store_member(tx: &Transaction<'_>, room: Uuid, member: &MemberView) -> Result<()> {
    tx.execute("INSERT INTO users VALUES (?1,?2) ON CONFLICT(user_id) DO UPDATE SET display_name=excluded.display_name",
        params![member.user_id.to_string(),member.display_name])?;
    tx.execute(
        "INSERT INTO room_members VALUES (?1,?2,?3)
        ON CONFLICT(room_id,user_id) DO UPDATE SET view=excluded.view",
        params![
            room.to_string(),
            member.user_id.to_string(),
            serde_json::to_string(member)?
        ],
    )?;
    Ok(())
}

fn save_message(tx: &Transaction<'_>, room: Uuid, message: &MessageView) -> Result<()> {
    if message.room_id != room
        || message.message_seq.0 <= 0
        || (message.kind == MessageKind::Poll) != message.poll.is_some()
        || message.poll.as_ref().is_some_and(|poll| poll.anonymous && !poll.votes.is_empty())
        || (message.kind == MessageKind::Deleted
            && (message.text.is_some()
                || !message.attachments.is_empty()
                || message.reply_to_message_id.is_some()
                || !message.reactions.is_empty()
                || !message.mentions.is_empty()))
    {
        return Err(StoreError::Invalid);
    }
    tx.execute(
        "INSERT INTO messages VALUES (?1,?2,?3,?4)
         ON CONFLICT(room_id,message_id) DO UPDATE SET view=excluded.view
         WHERE messages.message_seq=excluded.message_seq",
        params![
            room.to_string(),
            message.message_id.to_string(),
            message.message_seq.0,
            serde_json::to_string(message)?
        ],
    )
    .and_then(|count| {
        if count == 1 {
            Ok(count)
        } else {
            Err(rusqlite::Error::InvalidQuery)
        }
    })?;
    Ok(())
}

fn get_message(tx: &Transaction<'_>, room: Uuid, id: Uuid) -> Result<Option<MessageView>> {
    let row: Option<String> = tx
        .query_row(
            "SELECT view FROM messages WHERE room_id=?1 AND message_id=?2",
            (room.to_string(), id.to_string()),
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
}

fn validate_range(
    room_id: Uuid,
    messages: &[MessageView],
    range: Option<CacheRange>,
    head: Option<Seq>,
    chronological: bool,
) -> Result<()> {
    if chronological && range.is_none() {
        let mut seen = HashSet::new();
        if messages.iter().any(|m| m.room_id != room_id || m.message_seq.0 <= 0
            || !seen.insert(m.message_seq.0) || head.is_some_and(|h| m.message_seq > h))
            || messages.windows(2).any(|w| (&w[0].created_at,w[0].message_seq) >= (&w[1].created_at,w[1].message_seq)) {
            return Err(StoreError::Invalid);
        }
        return Ok(());
    }
    let expected = messages
        .first()
        .zip(messages.last())
        .map(|(first, last)| CacheRange {
            start_message_seq: first.message_seq,
            end_message_seq: last.message_seq,
        });
    if expected != range
        || messages.iter().any(|m| {
            m.room_id != room_id
                || m.message_seq.0 <= 0
                || head.is_some_and(|head| m.message_seq > head)
        })
        || messages
            .windows(2)
            .any(|w| w[0].message_seq.0.checked_add(1) != Some(w[1].message_seq.0))
    {
        return Err(StoreError::Invalid);
    }
    Ok(())
}

fn snapshot(tx: &Transaction<'_>, snapshot: &RoomSnapshot, allow_rewind: bool) -> Result<()> {
    let id = snapshot.room.room_id;
    let Some(old) = room(tx, id)? else {
        return Err(StoreError::Stale);
    };
    if snapshot.room.membership_id != old.membership_id
        || snapshot.membership_version != epoch(tx)?
        || snapshot.snapshot_event_seq != snapshot.room.head_event_seq
        || (!allow_rewind
            && current_cursor(tx, id)?.is_some_and(|seq| seq > snapshot.snapshot_event_seq))
    {
        return Err(StoreError::Stale);
    }
    validate_range(
        id,
        &snapshot.messages,
        snapshot.covered_range,
        Some(snapshot.room.head_message_seq),
        snapshot.room.import_count > 0,
    )?;
    let key = id.to_string();
    // Room snapshots do not include threads. A skipped event range could contain
    // edits or deletions, so invalidate those projections until the next page read.
    if current_cursor(tx, id)? != Some(snapshot.snapshot_event_seq) {
        tx.execute("DELETE FROM thread_heads WHERE room_id=?1", [&key])?;
    }
    for table in [
        "messages",
        "room_members",
        "recent_events",
        "room_cache_ranges",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE room_id=?"), [&key])?;
    }
    save_room(tx, &snapshot.room)?;
    for member in &snapshot.members {
        store_member(tx, id, member)?;
    }
    for message in &snapshot.messages {
        save_message(tx, id, message)?;
    }
    set_cursor(tx, id, snapshot.snapshot_event_seq)?;
    tx.execute(
        "DELETE FROM pending_messages WHERE state='sent'
        AND json_extract(receipt,'$.roomId')=?1
        AND CAST(json_extract(receipt,'$.eventSeq') AS INTEGER)<=?2",
        params![id.to_string(), snapshot.snapshot_event_seq.0],
    )?;
    Ok(())
}

fn apply_events(
    tx: &Transaction<'_>,
    id: Uuid,
    membership: Uuid,
    events: &[RoomEvent],
    live: bool,
) -> Result<Applied> {
    let Some(mut summary) = room(tx, id)? else {
        return Ok(Applied::default());
    };
    if summary.membership_id != membership {
        return Ok(Applied::default());
    }
    let Some(mut cursor) = current_cursor(tx, id)? else {
        return Ok(Applied {
            gap: !events.is_empty(),
            changed: false,
            ..Applied::default()
        });
    };
    let owner: String = tx.query_row(
        "SELECT value FROM local_settings WHERE key='account'",
        [],
        |row| row.get(0),
    )?;
    let owner: Uuid = owner
        .rsplit_once(':')
        .and_then(|(_, id)| id.parse().ok())
        .ok_or(StoreError::Invalid)?;
    let mut applied = Applied::default();
    for event in events {
        if event.room_id != id || event.event_seq.0 <= 0 {
            return Err(StoreError::Invalid);
        }
        let seen: Option<String> = tx
            .query_row(
                "SELECT event_id FROM recent_events WHERE room_id=?1 AND event_seq=?2",
                params![id.to_string(), event.event_seq.0],
                |r| r.get(0),
            )
            .optional()?;
        if event.event_seq <= cursor {
            if seen.is_some_and(|seen| seen != event.event_id.to_string()) {
                return Err(StoreError::Invalid);
            }
            continue;
        }
        if cursor.0.checked_add(1) != Some(event.event_seq.0) {
            applied.gap = true;
            break;
        }
        project(tx, &mut summary, event, owner)?;
        if live {
            match &event.payload {
                RoomEventBody::MessageCreated { message }
                    if !message.system
                        && message.imported_byline.is_none()
                        && message.sender_id != owner
                        && message.message_seq > summary.read_state.last_read_message_seq =>
                {
                    applied.notices.push(notice(tx, message, owner)?);
                }
                RoomEventBody::RoomUpdated { announcement: Some(announcement), .. } if announcement.notify => {
                    if let (Some(actor), Some(announcement_id), Some(text)) =
                        (event.actor_user_id, announcement.announcement_id, announcement.text.as_deref())
                    {
                        if actor != owner {
                            applied.notices.push(NoticeDraft {
                                message_id: None,
                                message_seq: None,
                                kind: NoticeKind::Announcement(announcement_id),
                                sender: notice_sender(tx, id, actor)?,
                                excerpt: text.chars().take(120).collect(),
                            });
                        }
                    }
                }
                RoomEventBody::ReactionChanged {
                    message_id,
                    user_id,
                    active: true,
                    target_author_id,
                    ..
                } if *user_id != owner => {
                    let message = get_message(tx, id, *message_id)?;
                    let author = target_author_id.or_else(|| {
                        message
                            .as_ref()
                            .filter(|message| {
                                !message.system
                                    && message.imported_byline.is_none()
                                    && message.kind != MessageKind::Deleted
                            })
                            .map(|message| message.sender_id)
                    });
                    if author == Some(owner) {
                        applied.notices.push(NoticeDraft {
                            message_id: Some(*message_id),
                            message_seq: None,
                            kind: NoticeKind::Reaction,
                            sender: notice_sender(tx, id, *user_id)?,
                            excerpt: message
                                .and_then(|message| {
                                    message.text.or_else(|| message.poll.map(|poll| poll.title))
                                })
                                .as_deref()
                                .unwrap_or("내 메시지")
                                .chars()
                                .take(120)
                                .collect(),
                        });
                    }
                }
                _ => {}
            }
        }
        super::pending::apply_event(tx, event)?;
        tx.execute(
            "INSERT INTO recent_events VALUES(?1,?2,?3)",
            params![
                id.to_string(),
                event.event_seq.0,
                event.event_id.to_string()
            ],
        )?;
        cursor = event.event_seq;
        applied.changed = true;
    }
    if applied.changed {
        summary.head_event_seq = summary.head_event_seq.max(cursor);
        save_room(tx, &summary)?;
        set_cursor(tx, id, cursor)?;
        tx.execute(
            "DELETE FROM recent_events WHERE room_id=?1 AND event_seq<=?2",
            params![id.to_string(), cursor.0.saturating_sub(512)],
        )?;
    }
    Ok(applied)
}

fn notice(tx: &Transaction<'_>, message: &MessageView, owner: Uuid) -> Result<NoticeDraft> {
    let kind = if message
        .mentions
        .iter()
        .any(|mention| mention.user_id == owner || mention.user_id.is_nil())
    {
        NoticeKind::Mention
    } else if let Some(id) = message.reply_to_message_id {
        if get_message(tx, message.room_id, id)?.is_some_and(|target| {
            target
                .imported_byline
                .map_or(Some(target.sender_id), |author| author.user_id)
                == Some(owner)
        }) {
            NoticeKind::Reply
        } else {
            NoticeKind::Message
        }
    } else {
        NoticeKind::Message
    };
    let excerpt = message
        .text
        .as_deref()
        .or_else(|| message.poll.as_ref().map(|poll| poll.title.as_str()))
        .unwrap_or_default();
    Ok(NoticeDraft {
        message_id: Some(message.message_id),
        message_seq: Some(message.message_seq),
        kind,
        sender: notice_sender(tx, message.room_id, message.sender_id)?,
        excerpt: excerpt.chars().take(120).collect(),
    })
}

fn notice_sender(tx: &Transaction<'_>, room: Uuid, actor: Uuid) -> Result<String> {
    let sender: Option<String> = tx
        .query_row(
            "SELECT users.display_name FROM users JOIN room_members USING(user_id)
         WHERE room_members.room_id=?1 AND users.user_id=?2",
            (room.to_string(), actor.to_string()),
            |row| row.get(0),
        )
        .optional()?;
    Ok(sender.unwrap_or_else(|| "참여자".into()))
}

fn project(
    tx: &Transaction<'_>,
    summary: &mut RoomSummary,
    event: &RoomEvent,
    owner: Uuid,
) -> Result<()> {
    let room = summary.room_id;
    match &event.payload {
        RoomEventBody::RoomCreated {
            kind,
            name,
            archived,
        } => {
            summary.kind = *kind;
            summary.name = name.clone();
            summary.archived = *archived;
        }
        RoomEventBody::RoomUpdated {
            name,
            archived,
            announcement,
            cover,
            thread_change,
        } => {
            if let Some(change) = thread_change {
                super::threads::project(tx, room, event.event_seq, change)?;
                return Ok(());
            }
            if event.event_seq > summary.head_event_seq {
                summary.name = name.clone();
                summary.archived = *archived;
                if let Some(announcement) = announcement {
                    summary.announcement = Some(ctalk_protocol::RoomAnnouncement {
                        notify: false,
                        ..announcement.clone()
                    });
                }
                if let Some(cover) = cover {
                    summary.cover = Some(cover.clone());
                }
            }
        }
        RoomEventBody::MembersChanged {
            added,
            removed_user_ids,
        } => {
            if event.event_seq > summary.head_event_seq {
                if let Some(reads) = &mut summary.member_reads {
                    reads.retain(|reader| !removed_user_ids.contains(&reader.user_id));
                    for member in added {
                        reads.retain(|reader| {
                            reader.user_id != member.user_id
                                || reader.membership_id == member.membership_id
                        });
                        if !reads
                            .iter()
                            .any(|reader| reader.membership_id == member.membership_id)
                        {
                            reads.push(MemberReadCursor {
                                user_id: member.user_id,
                                membership_id: member.membership_id,
                                last_read_message_seq: Seq(0),
                            });
                        }
                    }
                    reads.sort_unstable_by_key(|reader| reader.user_id);
                }
            }
            for user in removed_user_ids {
                tx.execute(
                    "DELETE FROM room_members WHERE room_id=?1 AND user_id=?2",
                    (room.to_string(), user.to_string()),
                )?;
            }
            for member in added {
                store_member(tx, room, member)?;
            }
        }
        RoomEventBody::MessageCreated { message } => {
            if message.kind == MessageKind::Deleted
                || event.actor_user_id != Some(message.sender_id)
                || get_message(tx, room, message.message_id)?.is_some()
            {
                return Err(StoreError::Invalid);
            }
            if !message.system
                && message.imported_byline.is_none()
                && event.event_seq > summary.head_event_seq
                && message.sender_id != owner
                && message.message_seq > summary.read_state.last_read_message_seq
            {
                summary.unread_count = summary.unread_count.saturating_add(1);
            }
            summary.head_message_seq = summary.head_message_seq.max(message.message_seq);
            save_message(tx, room, message)?;
        }
        RoomEventBody::MessageUpdated { message } | RoomEventBody::MessageDeleted { message } => {
            if message.room_id != room
                || (matches!(event.payload, RoomEventBody::MessageDeleted { .. })
                    != (message.kind == MessageKind::Deleted))
            {
                return Err(StoreError::Invalid);
            }
            if message.kind == MessageKind::Deleted
                && event.event_seq > summary.head_event_seq
                && message.sender_id != owner
                && message.message_seq > summary.read_state.last_read_message_seq
            {
                summary.unread_count = summary.unread_count.saturating_sub(1);
            }
            if get_message(tx, room, message.message_id)?.is_some() {
                save_message(tx, room, message)?;
            }
        }
        RoomEventBody::ReactionChanged {
            message_id,
            user_id,
            reaction_id,
            active,
            ..
        } => {
            if let Some(mut message) = get_message(tx, room, *message_id)? {
                if message.kind == MessageKind::Deleted {
                    return Err(StoreError::Invalid);
                }
                if let Some(reaction) = message
                    .reactions
                    .iter_mut()
                    .find(|r| r.reaction_id == *reaction_id)
                {
                    reaction.user_ids.retain(|id| id != user_id);
                    if *active {
                        reaction.user_ids.push(*user_id);
                    }
                } else if *active {
                    message.reactions.push(ReactionView {
                        reaction_id: reaction_id.clone(),
                        user_ids: vec![*user_id],
                    });
                }
                message
                    .reactions
                    .retain(|reaction| !reaction.user_ids.is_empty());
                save_message(tx, room, &message)?;
            }
        }
        RoomEventBody::PollVoteChanged {
            message_id,
            user_id,
            option_id,
        } => {
            if let Some(mut message) = get_message(tx, room, *message_id)? {
                let poll = message.poll.as_mut().ok_or(StoreError::Invalid)?;
                if poll.closed_event_seq.is_some() || poll.anonymous || poll.multiple {
                    return Err(StoreError::Invalid);
                }
                poll.votes.retain(|vote| vote.user_id != *user_id);
                if let Some(option) = option_id {
                    if !poll.options.iter().any(|entry| entry.option_id == *option) {
                        return Err(StoreError::Invalid);
                    }
                    poll.votes.push(VoteView {
                        user_id: *user_id,
                        option_id: *option,
                    });
                }
                save_message(tx, room, &message)?;
            }
        }
        RoomEventBody::PollClosed {
            message_id,
            closed_event_seq,
        } => {
            if *closed_event_seq != event.event_seq {
                return Err(StoreError::Invalid);
            }
            if let Some(mut message) = get_message(tx, room, *message_id)? {
                let poll = message.poll.as_mut().ok_or(StoreError::Invalid)?;
                if poll.closed_event_seq.is_some() {
                    return Err(StoreError::Invalid);
                }
                poll.closed_event_seq = Some(*closed_event_seq);
                save_message(tx, room, &message)?;
            }
        }
    }
    Ok(())
}

pub(super) fn apply(
    tx: &Transaction<'_>,
    known_epoch: Seq,
    change: &Change,
    dirty: &mut BTreeSet<Uuid>,
) -> Result<Applied> {
    if matches!(change, Change::Inventory(_)) {
        let Change::Inventory(rooms) = change else {
            unreachable!()
        };
        return inventory(tx, known_epoch, rooms);
    }
    if let Change::Directory { etag, snapshot } = change {
        let changed = tx.execute(
            "INSERT INTO directory_cache(singleton,etag,snapshot) VALUES(1,?1,?2)
             ON CONFLICT(singleton) DO UPDATE SET etag=excluded.etag,snapshot=excluded.snapshot
             WHERE directory_cache.etag<>excluded.etag OR directory_cache.snapshot<>excluded.snapshot",
            (etag, serde_json::to_string(snapshot)?),
        )?;
        return Ok(Applied {
            changed: changed != 0,
            ..Applied::default()
        });
    }
    if known_epoch != epoch(tx)? {
        return Err(StoreError::Stale);
    }
    match change {
        Change::Snapshot(view, rewind) => {
            snapshot(tx, view, *rewind)?;
            dirty.insert(view.room.room_id);
        }
        Change::Events {
            room_id,
            membership_id,
            events,
            read_state,
            live,
        } => {
            let mut result = apply_events(tx, *room_id, *membership_id, events, *live)?;
            if result.changed {
                dirty.insert(*room_id);
            }
            if let Some((read, unread)) = read_state {
                if !result.gap {
                    if let Some(mut summary) = room(tx, *room_id)? {
                        if summary.membership_id == *membership_id
                            && read.membership_id == *membership_id
                            && read.last_read_message_seq
                                >= summary.read_state.last_read_message_seq
                        {
                            summary.read_state = read.clone();
                            summary.unread_count = *unread;
                            save_room(tx, &summary)?;
                            result.changed = true;
                        }
                    }
                }
            }
            return Ok(result);
        }
        Change::ThreadPage(page) => return super::threads::save_page(tx, page),
        Change::Page(page) => {
            let Some(summary) = room(tx, page.room_id)? else {
                return Err(StoreError::Stale);
            };
            if summary.membership_id != page.membership_id
                || current_cursor(tx, page.room_id)? != Some(page.as_of_event_seq)
            {
                return Err(StoreError::Stale);
            }
            validate_range(
                page.room_id,
                &page.messages,
                page.covered_range,
                Some(summary.head_message_seq),
                summary.import_count > 0,
            )?;
            for message in &page.messages {
                save_message(tx, page.room_id, message)?;
            }
            dirty.insert(page.room_id);
        }
        Change::Inventory(_) | Change::Directory { .. } | Change::Stop => unreachable!(),
        Change::MemberRead {
            room_id,
            membership_id,
            reader,
        } => {
            let Some(mut summary) = room(tx, *room_id)? else {
                return Ok(Applied::default());
            };
            if summary.membership_id != *membership_id
                || reader.last_read_message_seq > summary.head_message_seq
            {
                return Ok(Applied::default());
            }
            let cursor = summary.member_reads.as_mut().and_then(|reads| {
                reads.iter_mut().find(|current| {
                    current.user_id == reader.user_id
                        && current.membership_id == reader.membership_id
                })
            });
            let Some(cursor) = cursor
                .filter(|current| current.last_read_message_seq < reader.last_read_message_seq)
            else {
                return Ok(Applied::default());
            };
            cursor.last_read_message_seq = reader.last_read_message_seq;
            save_room(tx, &summary)?;
        }
        Change::Stage(entry) => return super::pending::stage(tx, entry),
        Change::Receipt(receipt) => return super::pending::receipt(tx, receipt),
        Change::MarkUnknown => return super::pending::unknown(tx),
    }
    Ok(Applied {
        changed: true,
        gap: false,
        ..Applied::default()
    })
}

pub(super) fn trim_and_ranges(tx: &Transaction<'_>, room: Uuid, limit: usize) -> Result<()> {
    let key = room.to_string();
    let order = if self::room(tx,room)?.is_some_and(|r|r.import_count>0) {
        "json_extract(m.view,'$.createdAt') DESC, m.message_seq DESC"
    } else { "m.message_seq DESC" };
    tx.execute(
        &format!("DELETE FROM messages WHERE room_id=?1 AND message_id IN (
        SELECT m.message_id FROM messages m WHERE m.room_id=?1 AND NOT EXISTS (
            SELECT 1 FROM pending_messages p WHERE p.room_id=m.room_id AND p.message_id=m.message_id
        ) ORDER BY {order} LIMIT -1 OFFSET ?2
    )"),
        params![key, limit as i64],
    )?;
    tx.execute("DELETE FROM room_cache_ranges WHERE room_id=?1", [&key])?;
    let mut stmt =
        tx.prepare("SELECT message_seq FROM messages WHERE room_id=?1 ORDER BY message_seq")?;
    let seqs = stmt
        .query_map([&key], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut range: Option<(i64, i64)> = None;
    let mut save = tx.prepare("INSERT INTO room_cache_ranges VALUES (?1,?2,?3)")?;
    for seq in seqs {
        match range {
            Some((start, end)) if end.checked_add(1) == Some(seq) => range = Some((start, seq)),
            Some((start, end)) => {
                save.execute(params![key, start, end])?;
                range = Some((seq, seq));
            }
            None => range = Some((seq, seq)),
        }
    }
    if let Some((start, end)) = range {
        save.execute(params![key, start, end])?;
    }
    Ok(())
}
