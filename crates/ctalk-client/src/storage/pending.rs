use ctalk_protocol::{Command, CommandBody, CommandReceipt, Outcome};
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Applied, Result, StoreError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pending,
    Sent,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub command: Command,
    pub user_id: Uuid,
    pub membership_id: Option<Uuid>,
    pub created_at: String,
    pub delivery: Delivery,
    pub receipt: Option<CommandReceipt>,
}

pub(super) fn decode(payload: String, state: String, receipt: Option<String>) -> Result<Pending> {
    let mut row: Pending = serde_json::from_str(&payload)?;
    row.delivery = match state.as_str() {
        "pending" => Delivery::Pending,
        "unknown" => Delivery::Unknown,
        "sent" => Delivery::Sent,
        "failed" => Delivery::Failed,
        _ => return Err(StoreError::Invalid),
    };
    row.receipt = receipt
        .map(|value| serde_json::from_str(&value))
        .transpose()?;
    Ok(row)
}
pub(super) fn stage(tx: &Transaction<'_>, entry: &Pending) -> Result<Applied> {
    if let Some(id) = entry.command.room_id {
        let room = super::projection::room(tx, id)?.ok_or(StoreError::Stale)?;
        if Some(room.membership_id) != entry.membership_id {
            return Err(StoreError::Stale);
        }
    }
    let changed = tx.execute("INSERT INTO pending_messages(command_id,room_id,message_id,state,payload)
        VALUES(?1,?2,?3,'pending',?4) ON CONFLICT(command_id) DO UPDATE SET state='pending'
        WHERE json_extract(pending_messages.payload,'$.command')=json_extract(excluded.payload,'$.command')
          AND json_extract(pending_messages.payload,'$.membershipId') IS json_extract(excluded.payload,'$.membershipId')",
        params![entry.command.command_id.to_string(),entry.command.room_id.map(|id|id.to_string()),
        entry.command.body.message_id().map(|id|id.to_string()),serde_json::to_string(entry)?])?;
    if changed == 0 {
        return Err(StoreError::Invalid);
    }
    Ok(Applied {
        changed: true,
        gap: false,
        ..Applied::default()
    })
}
pub(super) fn unknown(tx: &Transaction<'_>) -> Result<Applied> {
    let count = tx.execute(
        "UPDATE pending_messages SET state='unknown' WHERE state='pending'",
        [],
    )?;
    Ok(Applied {
        changed: count != 0,
        gap: false,
        ..Applied::default()
    })
}
pub(super) fn receipt(tx: &Transaction<'_>, receipt: &CommandReceipt) -> Result<Applied> {
    let id = receipt.command_id.to_string();
    let old: Option<String> = tx
        .query_row(
            "SELECT payload FROM pending_messages WHERE command_id=?1",
            [&id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(old) = old else {
        return Ok(Applied::default());
    };
    let pending: Pending = serde_json::from_str(&old)?;
    let departed = matches!(pending.command.body, CommandBody::RoomLeave {})
        && receipt.outcome == Outcome::Committed
        && receipt.room_id.is_none();
    if !departed && pending.command.room_id.is_some() && pending.command.room_id != receipt.room_id
        || pending.command.body.message_id() != receipt.message_id
        || (!departed
            && receipt.outcome == Outcome::Committed
            && pending.membership_id.is_some()
            && pending.membership_id != receipt.membership_id)
    {
        return Err(StoreError::Invalid);
    }
    if receipt.outcome == Outcome::Rejected {
        let changed = tx.execute(
            "UPDATE pending_messages SET state='failed',receipt=?2
             WHERE command_id=?1 AND (state<>'failed' OR receipt IS NOT ?2)",
            params![id, serde_json::to_string(receipt)?],
        )?;
        return Ok(Applied {
            changed: changed != 0,
            gap: false,
            ..Applied::default()
        });
    }
    if let (Some(room), CommandBody::ThreadReadAdvance { thread_id, last_read_seq }) =
        (receipt.room_id, &pending.command.body)
    {
        tx.execute("UPDATE thread_heads SET last_read=max(last_read,?3) WHERE room_id=?1 AND thread_id=?2",
            params![room.to_string(), thread_id.to_string(), last_read_seq.0])?;
    }
    if let Some(read) = &receipt.read_state {
        if let Some(mut room) = super::projection::room(tx, read.room_id)? {
            if room.membership_id == read.membership_id
                && read.last_read_message_seq >= room.read_state.last_read_message_seq
                && read.last_read_message_seq <= room.head_message_seq
            {
                if let Some(unread) = receipt
                    .unread_count
                    .filter(|_| receipt.read_head_message_seq == Some(room.head_message_seq))
                {
                    room.unread_count = unread;
                } else if read.last_read_message_seq == room.head_message_seq {
                    room.unread_count = 0;
                }
                room.read_state = read.clone();
                super::projection::save_room(tx, &room)?;
            }
        }
    }
    let applied = match (receipt.room_id, receipt.event_seq) {
        (Some(room), Some(seq)) => {
            super::projection::current_cursor(tx, room)?.is_some_and(|cursor| cursor >= seq)
        }
        (_, None) => true,
        _ => return Err(StoreError::Invalid),
    };
    let changed = if applied {
        tx.execute("DELETE FROM pending_messages WHERE command_id=?1", [id])?
    } else {
        tx.execute(
            "UPDATE pending_messages SET state='sent',receipt=?2
             WHERE command_id=?1 AND (state<>'sent' OR receipt IS NOT ?2)",
            params![id, serde_json::to_string(receipt)?],
        )?
    };
    Ok(Applied {
        changed: changed != 0,
        gap: false,
        ..Applied::default()
    })
}
pub(super) fn apply_event(tx: &Transaction<'_>, event: &ctalk_protocol::RoomEvent) -> Result<()> {
    if let (Some(command), Some(actor)) = (event.command_id, event.actor_user_id) {
        tx.execute(
            "DELETE FROM pending_messages WHERE command_id=?1
            AND json_extract(payload,'$.userId')=?2 AND (room_id IS NULL OR room_id=?3)",
            params![
                command.to_string(),
                actor.to_string(),
                event.room_id.to_string()
            ],
        )?;
    } else if event.payload.is_anonymous_poll_update() {
        // Only this device's authenticated ACK can link one of its commands to the public result.
        tx.execute(
            "DELETE FROM pending_messages WHERE room_id=?1 AND state='sent'
             AND json_extract(receipt,'$.eventId')=?2",
            params![event.room_id.to_string(), event.event_id.to_string()],
        )?;
    }
    Ok(())
}
