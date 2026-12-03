ALTER TABLE messages ADD COLUMN imported_byline jsonb;

CREATE TABLE history_imports (
    room_id uuid NOT NULL REFERENCES rooms,
    file_sha256 text NOT NULL CHECK (file_sha256 ~ '^[0-9a-f]{64}$'),
    actor_user_id uuid NOT NULL REFERENCES users,
    archive_name text,
    imported_count integer NOT NULL CHECK (imported_count > 0),
    PRIMARY KEY (room_id, file_sha256)
);

CREATE UNIQUE INDEX history_import_archive_request
    ON history_imports (actor_user_id, file_sha256, archive_name)
    WHERE archive_name IS NOT NULL;
