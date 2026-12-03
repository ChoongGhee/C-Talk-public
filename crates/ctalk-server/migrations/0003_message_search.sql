-- The server backfills legacy rows with the same Unicode normalization as new writes.
ALTER TABLE messages ADD COLUMN search_text text;
ALTER TABLE messages ADD CONSTRAINT messages_search_text_kind
    CHECK (search_text IS NULL OR kind = 'text');
