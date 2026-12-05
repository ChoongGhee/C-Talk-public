ALTER TABLE users ADD COLUMN avatar_jpeg TEXT
    CHECK (octet_length(avatar_jpeg) <= 6144);
