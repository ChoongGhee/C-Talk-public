CREATE TABLE room_announcements (
    announcement_id uuid PRIMARY KEY,
    room_id uuid NOT NULL REFERENCES rooms,
    ordinal bigint GENERATED ALWAYS AS IDENTITY,
    author_id uuid REFERENCES users,
    source_message_id uuid,
    text text NOT NULL,
    created_at timestamptz,
    active boolean NOT NULL DEFAULT true,
    FOREIGN KEY (room_id, source_message_id) REFERENCES messages (room_id, message_id)
);
CREATE UNIQUE INDEX room_announcements_active ON room_announcements(room_id) WHERE active;
CREATE INDEX room_announcements_history ON room_announcements(room_id, ordinal DESC);

INSERT INTO room_announcements(announcement_id, room_id, text)
SELECT room_id, room_id, announcement FROM rooms WHERE announcement IS NOT NULL;
