use super::{projection, Applied, Cache, Result, StoreError};
use ctalk_protocol::{
    Seq, Thread, ThreadChange, ThreadMessage, ThreadPage, ThreadTarget, THREAD_PAGE_SIZE,
};
use rusqlite::{params, OptionalExtension, Transaction};
use uuid::Uuid;

// Cache a bounded tail. Older pages are fetched on demand and never overwrite it.
fn save(
    tx: &Transaction<'_>,
    room: Uuid,
    cursor: Seq,
    head: &Thread,
    read: Seq,
    messages: &[ThreadMessage],
) -> Result<bool> {
    let room = room.to_string();
    let id = head.thread_id.to_string();
    let changed = tx.execute(
        "INSERT INTO thread_heads(room_id,thread_id,target,head,as_of,last_read) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(room_id,thread_id) DO UPDATE SET head=excluded.head,as_of=excluded.as_of,
         last_read=max(last_read,excluded.last_read) WHERE as_of<=excluded.as_of",
        params![room,id,serde_json::to_string(&head.target)?,serde_json::to_string(head)?,cursor.0,read.0])?;
    if changed == 0 {
        return Ok(false);
    }
    let floor = head.head_seq.0 - THREAD_PAGE_SIZE as i64;
    tx.execute(
        "DELETE FROM thread_messages WHERE room_id=?1 AND thread_id=?2 AND seq<=?3",
        params![room, id, floor],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO thread_messages VALUES(?1,?2,?3,?4)
         ON CONFLICT(room_id,thread_id,seq) DO UPDATE SET view=excluded.view",
    )?;
    for message in messages.iter().filter(|m| m.seq.0 > floor) {
        if message.seq.0 <= 0 || message.seq > head.head_seq {
            return Err(StoreError::Invalid);
        }
        insert.execute(params![
            room,
            id,
            message.seq.0,
            serde_json::to_string(message)?
        ])?;
    }
    // Bound inactive threads per room too.
    tx.execute("DELETE FROM thread_heads WHERE room_id=?1 AND thread_id IN
        (SELECT thread_id FROM thread_heads WHERE room_id=?1 ORDER BY as_of DESC,rowid DESC LIMIT -1 OFFSET 32)",[room])?;
    Ok(true)
}

pub(super) fn project(
    tx: &Transaction<'_>,
    room: Uuid,
    cursor: Seq,
    change: &ThreadChange,
) -> Result<()> {
    save(
        tx,
        room,
        cursor,
        &change.thread,
        Seq(0),
        std::slice::from_ref(&change.message),
    )?;
    Ok(())
}

pub(super) fn save_page(tx: &Transaction<'_>, page: &ThreadPage) -> Result<Applied> {
    let room = projection::room(tx, page.room_id)?.ok_or(StoreError::Stale)?;
    if room.membership_id != page.membership_id {
        return Err(StoreError::Stale);
    }
    if projection::current_cursor(tx, page.room_id)?
        .is_some_and(|cursor| cursor > page.as_of_event_seq)
    {
        // A newer snapshot can invalidate and remove all heads. Do not recreate one
        // from a response that predates that snapshot.
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_heads WHERE room_id=?1 AND thread_id=?2)",
            params![page.room_id.to_string(), page.thread.thread_id.to_string()],
            |r| r.get(0),
        )?;
        if !known {
            return Err(StoreError::Stale);
        }
    }
    let changed = save(
        tx,
        page.room_id,
        page.as_of_event_seq,
        &page.thread,
        page.last_read_seq,
        &page.messages,
    )?;
    Ok(Applied {
        changed,
        ..Applied::default()
    })
}

impl Cache {
    pub async fn thread_page(
        &self,
        room_id: Uuid,
        target: ThreadTarget,
    ) -> Result<Option<ThreadPage>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = Self::reader(&path)?;
            let tx = db.transaction()?;
            let room = projection::room(&tx, room_id)?.ok_or(StoreError::Stale)?;
            let Some((raw, as_of, last_read)) = tx
                .query_row(
                    "SELECT head,as_of,last_read FROM thread_heads WHERE room_id=?1 AND target=?2",
                    params![room_id.to_string(), serde_json::to_string(&target)?],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(None);
            };
            let thread: Thread = serde_json::from_str(&raw)?;
            let mut stmt = tx.prepare(
                "SELECT view FROM thread_messages WHERE room_id=?1 AND thread_id=?2 ORDER BY seq",
            )?;
            let messages = stmt
                .query_map(
                    params![room_id.to_string(), thread.thread_id.to_string()],
                    |r| r.get::<_, String>(0),
                )?
                .map(|row| Ok(serde_json::from_str::<ThreadMessage>(&row?)?))
                .collect::<Result<Vec<_>>>()?;
            // A first live event after joining may be an edit or a late reply.
            // Never expose a partial projection as a complete page.
            if messages.len() as i64 != thread.head_seq.0.min(THREAD_PAGE_SIZE as i64)
                || last_read > thread.head_seq.0
            {
                return Ok(None);
            }
            let next_before = messages.first().filter(|m| m.seq.0 > 1).map(|m| m.seq);
            Ok(Some(ThreadPage {
                room_id,
                membership_id: room.membership_id,
                as_of_event_seq: Seq(as_of),
                thread,
                last_read_seq: Seq(last_read),
                messages,
                next_before,
            }))
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }
}
