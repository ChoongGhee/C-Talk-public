CREATE TABLE custom_emoji (
    name text PRIMARY KEY CHECK (name ~ '^[a-z0-9][a-z0-9_-]{1,23}$'),
    media_type text NOT NULL CHECK (media_type IN ('image/png', 'image/gif', 'image/webp')),
    file_key uuid NOT NULL UNIQUE,
    size_bytes integer NOT NULL CHECK (size_bytes BETWEEN 1 AND 262144),
    uploader_id uuid NOT NULL REFERENCES users(user_id)
);
