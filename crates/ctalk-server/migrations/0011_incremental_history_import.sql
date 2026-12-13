ALTER TABLE messages ADD COLUMN import_source_message_id uuid;

CREATE UNIQUE INDEX messages_import_source_id
    ON messages (room_id, import_source_message_id)
    WHERE import_source_message_id IS NOT NULL;

CREATE INDEX messages_unkeyed_import_time
    ON messages (room_id, created_at)
    WHERE imported_byline IS NOT NULL AND import_source_message_id IS NULL;

ALTER TABLE history_imports DROP CONSTRAINT history_imports_imported_count_check,
    ADD CONSTRAINT history_imports_imported_count_check CHECK (imported_count >= 0);
