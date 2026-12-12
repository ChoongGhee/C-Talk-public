CREATE TABLE thread_heads (
    room_id TEXT NOT NULL REFERENCES rooms ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    target TEXT NOT NULL,
    head TEXT NOT NULL,
    as_of INTEGER NOT NULL,
    last_read INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(room_id, thread_id),
    UNIQUE(room_id, target)
);
CREATE TABLE thread_messages (
    room_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    view TEXT NOT NULL,
    PRIMARY KEY(room_id, thread_id, seq),
    FOREIGN KEY(room_id, thread_id) REFERENCES thread_heads ON DELETE CASCADE
);
