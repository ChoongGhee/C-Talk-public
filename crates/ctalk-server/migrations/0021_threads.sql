-- A typed root FK prevents a thread from pointing outside its room.
ALTER TABLE room_announcements ADD UNIQUE (room_id, announcement_id);

CREATE TABLE threads (
    thread_id uuid PRIMARY KEY,
    room_id uuid NOT NULL REFERENCES rooms,
    target_kind text NOT NULL CHECK (target_kind IN ('announcement')),
    target_id uuid NOT NULL,
    UNIQUE (room_id, target_kind, target_id),
    -- Extend the kind constraint and add a typed FK for each future root.
    announcement_id uuid GENERATED ALWAYS AS
        (CASE WHEN target_kind = 'announcement' THEN target_id END) STORED,
    head_seq bigint NOT NULL DEFAULT 0 CHECK (head_seq >= 0),
    message_count bigint NOT NULL DEFAULT 0 CHECK (message_count BETWEEN 0 AND head_seq),
    UNIQUE (room_id, thread_id),
    FOREIGN KEY (room_id, announcement_id) REFERENCES room_announcements(room_id, announcement_id)
);

CREATE TABLE thread_messages (
    thread_id uuid NOT NULL REFERENCES threads,
    seq bigint NOT NULL CHECK (seq > 0),
    message_id uuid NOT NULL,
    sender_id uuid NOT NULL REFERENCES users,
    text text,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    edited_at timestamptz,
    deleted_at timestamptz,
    PRIMARY KEY (thread_id, seq),
    UNIQUE (thread_id, message_id),
    CHECK ((text IS NULL) = (deleted_at IS NOT NULL))
);

CREATE TABLE thread_reads (
    room_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    user_id uuid NOT NULL,
    membership_id uuid NOT NULL,
    last_read_seq bigint NOT NULL CHECK (last_read_seq >= 0),
    PRIMARY KEY (thread_id, membership_id),
    FOREIGN KEY (room_id, thread_id) REFERENCES threads(room_id, thread_id),
    FOREIGN KEY (room_id, user_id, membership_id)
        REFERENCES room_members(room_id, user_id, membership_id) ON DELETE CASCADE
);
CREATE INDEX thread_reads_member ON thread_reads(room_id, user_id);
