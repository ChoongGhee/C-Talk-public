CREATE TABLE rooms (
    room_id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('direct', 'group')),
    name text NOT NULL,
    direct_low uuid REFERENCES users,
    direct_high uuid REFERENCES users,
    last_message_seq bigint NOT NULL DEFAULT 0 CHECK (last_message_seq >= 0),
    last_event_seq bigint NOT NULL DEFAULT 0 CHECK (last_event_seq >= last_message_seq),
    min_retained_event_seq bigint NOT NULL DEFAULT 1 CHECK (min_retained_event_seq > 0),
    archived_at timestamptz,
    UNIQUE (direct_low, direct_high),
    CHECK ((kind = 'group' AND direct_low IS NULL AND direct_high IS NULL)
        OR (kind = 'direct' AND direct_low IS NOT NULL AND direct_high IS NOT NULL AND direct_low < direct_high))
);

CREATE TABLE room_members (
    room_id uuid NOT NULL REFERENCES rooms,
    user_id uuid NOT NULL REFERENCES users,
    membership_id uuid NOT NULL UNIQUE,
    role text NOT NULL CHECK (role IN ('owner', 'member')),
    joined_event_seq bigint NOT NULL CHECK (joined_event_seq > 0),
    left_at timestamptz,
    PRIMARY KEY (room_id, user_id),
    UNIQUE (room_id, user_id, membership_id)
);
CREATE INDEX room_members_active_user ON room_members (user_id, room_id) WHERE left_at IS NULL;

CREATE TABLE messages (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    message_seq bigint NOT NULL CHECK (message_seq > 0),
    sender_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('text', 'poll', 'deleted')),
    text text,
    reply_to_message_id uuid,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    edited_at timestamptz,
    deleted_at timestamptz,
    PRIMARY KEY (room_id, message_id),
    UNIQUE (room_id, message_seq),
    FOREIGN KEY (room_id, sender_id) REFERENCES room_members (room_id, user_id),
    FOREIGN KEY (room_id, reply_to_message_id) REFERENCES messages (room_id, message_id),
    CHECK ((kind = 'text') = (text IS NOT NULL)),
    CHECK ((kind = 'deleted') = (deleted_at IS NOT NULL))
);

CREATE TABLE mentions (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    user_id uuid NOT NULL,
    start_offset integer NOT NULL CHECK (start_offset >= 0),
    end_offset integer NOT NULL CHECK (end_offset > start_offset),
    PRIMARY KEY (room_id, message_id, start_offset),
    FOREIGN KEY (room_id, user_id) REFERENCES room_members (room_id, user_id),
    FOREIGN KEY (room_id, message_id) REFERENCES messages (room_id, message_id)
);

CREATE TABLE reactions (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    user_id uuid NOT NULL,
    reaction_id text NOT NULL,
    PRIMARY KEY (room_id, message_id, user_id, reaction_id),
    FOREIGN KEY (room_id, user_id) REFERENCES room_members (room_id, user_id),
    FOREIGN KEY (room_id, message_id) REFERENCES messages (room_id, message_id)
);

CREATE TABLE polls (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    title text NOT NULL,
    closed_event_seq bigint CHECK (closed_event_seq > 0),
    PRIMARY KEY (room_id, message_id),
    FOREIGN KEY (room_id, message_id) REFERENCES messages (room_id, message_id)
);
CREATE TABLE poll_options (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    option_id uuid NOT NULL,
    label text NOT NULL,
    ordinal integer NOT NULL CHECK (ordinal BETWEEN 0 AND 11),
    PRIMARY KEY (room_id, message_id, option_id),
    UNIQUE (room_id, message_id, ordinal),
    FOREIGN KEY (room_id, message_id) REFERENCES polls ON DELETE CASCADE
);
CREATE TABLE poll_votes (
    room_id uuid NOT NULL,
    message_id uuid NOT NULL,
    user_id uuid NOT NULL,
    option_id uuid NOT NULL,
    PRIMARY KEY (room_id, message_id, user_id),
    FOREIGN KEY (room_id, message_id, option_id) REFERENCES poll_options ON DELETE CASCADE,
    FOREIGN KEY (room_id, user_id) REFERENCES room_members (room_id, user_id)
);

CREATE TABLE read_states (
    room_id uuid NOT NULL,
    user_id uuid NOT NULL,
    membership_id uuid NOT NULL,
    last_read_message_seq bigint NOT NULL CHECK (last_read_message_seq >= 0),
    updated_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (room_id, user_id),
    FOREIGN KEY (room_id, user_id, membership_id) REFERENCES room_members (room_id, user_id, membership_id)
);

CREATE TABLE room_events (
    room_id uuid NOT NULL REFERENCES rooms,
    event_seq bigint NOT NULL CHECK (event_seq > 0),
    event_id uuid NOT NULL UNIQUE,
    actor_user_id uuid REFERENCES users,
    command_id uuid,
    occurred_at timestamptz NOT NULL,
    kind text NOT NULL,
    data jsonb NOT NULL,
    PRIMARY KEY (room_id, event_seq)
);

CREATE TABLE command_receipts (
    user_id uuid NOT NULL REFERENCES users,
    command_id uuid NOT NULL,
    room_id uuid REFERENCES rooms,
    membership_id uuid,
    request_digest bytea NOT NULL CHECK (octet_length(request_digest) = 32),
    outcome text NOT NULL CHECK (outcome IN ('committed', 'rejected')),
    result jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (user_id, command_id),
    CHECK ((room_id IS NULL) = (membership_id IS NULL))
);
