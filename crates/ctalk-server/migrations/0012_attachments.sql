CREATE TABLE attachments (
    attachment_id uuid PRIMARY KEY,
    room_id uuid NOT NULL REFERENCES rooms,
    uploader_id uuid NOT NULL,
    membership_id uuid NOT NULL,
    file_key uuid NOT NULL UNIQUE,
    name text NOT NULL CHECK (length(name) > 0),
    media_type text NOT NULL,
    size_bytes bigint NOT NULL CHECK (size_bytes >= 0),
    content_digest bytea NOT NULL CHECK (octet_length(content_digest) = 32),
    message_id uuid,
    ordinal integer CHECK (ordinal BETWEEN 1 AND 10),
    stored_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    FOREIGN KEY (room_id, uploader_id) REFERENCES room_members (room_id, user_id),
    FOREIGN KEY (room_id, message_id) REFERENCES messages (room_id, message_id),
    UNIQUE (room_id, message_id, ordinal),
    CHECK ((message_id IS NULL) = (ordinal IS NULL))
);
