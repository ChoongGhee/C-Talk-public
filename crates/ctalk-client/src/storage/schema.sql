CREATE TABLE local_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE users (user_id TEXT PRIMARY KEY, display_name TEXT NOT NULL);
CREATE TABLE rooms (room_id TEXT PRIMARY KEY, membership_id TEXT NOT NULL, summary TEXT NOT NULL);
CREATE TABLE room_members (
    room_id TEXT NOT NULL REFERENCES rooms ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    view TEXT NOT NULL,
    PRIMARY KEY (room_id, user_id)
);
CREATE TABLE messages (
    room_id TEXT NOT NULL REFERENCES rooms ON DELETE CASCADE,
    message_id TEXT NOT NULL,
    message_seq INTEGER NOT NULL CHECK (message_seq > 0),
    view TEXT NOT NULL,
    PRIMARY KEY (room_id, message_id),
    UNIQUE (room_id, message_seq)
);
CREATE TABLE room_sync_state (
    room_id TEXT PRIMARY KEY REFERENCES rooms ON DELETE CASCADE,
    last_event_seq INTEGER NOT NULL CHECK (last_event_seq >= 0)
);
CREATE TABLE recent_events (
    room_id TEXT NOT NULL REFERENCES rooms ON DELETE CASCADE,
    event_seq INTEGER NOT NULL,
    event_id TEXT NOT NULL UNIQUE,
    PRIMARY KEY (room_id, event_seq)
);
CREATE TABLE room_cache_ranges (
    room_id TEXT NOT NULL REFERENCES rooms ON DELETE CASCADE,
    start_message_seq INTEGER NOT NULL,
    end_message_seq INTEGER NOT NULL,
    PRIMARY KEY (room_id, start_message_seq),
    CHECK (start_message_seq <= end_message_seq)
);
CREATE TABLE pending_messages (
    command_id TEXT PRIMARY KEY,
    room_id TEXT REFERENCES rooms ON DELETE CASCADE,
    message_id TEXT,
    state TEXT NOT NULL,
    payload TEXT NOT NULL
);
