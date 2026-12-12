-- Timeline order is independent of delivery sequence. Use wire precision for ties.
CREATE INDEX messages_timeline_order ON messages
    (room_id, (date_trunc('milliseconds', created_at AT TIME ZONE 'UTC')), message_seq);
