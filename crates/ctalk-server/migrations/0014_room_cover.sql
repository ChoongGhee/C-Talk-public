ALTER TABLE rooms ADD COLUMN cover_jpeg TEXT
    CHECK (octet_length(cover_jpeg) <= 6144);
