CREATE TABLE users (
    user_id uuid PRIMARY KEY,
    login text NOT NULL UNIQUE CHECK (octet_length(login) BETWEEN 1 AND 128),
    display_name text NOT NULL CHECK (octet_length(display_name) BETWEEN 1 AND 256),
    password_hash text NOT NULL,
    role text NOT NULL CHECK (role IN ('USER', 'ADMIN')),
    disabled_at timestamptz,
    membership_version bigint NOT NULL DEFAULT 0 CHECK (membership_version >= 0)
);

CREATE TABLE sessions (
    session_id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(user_id),
    token_digest bytea NOT NULL UNIQUE CHECK (octet_length(token_digest) = 32),
    client_instance_id uuid NOT NULL,
    expires_at timestamptz NOT NULL,
    absolute_expires_at timestamptz NOT NULL CHECK (absolute_expires_at >= expires_at),
    revoked_at timestamptz
);

CREATE UNIQUE INDEX sessions_one_open_per_user
    ON sessions (user_id) WHERE revoked_at IS NULL;
