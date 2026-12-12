ALTER TABLE users ADD COLUMN avatar_original bytea
    CHECK (avatar_original IS NULL OR (avatar_jpeg IS NOT NULL AND octet_length(avatar_original) BETWEEN 1 AND 10485760));
ALTER TABLE rooms ADD COLUMN cover_original bytea
    CHECK (cover_original IS NULL OR (cover_jpeg IS NOT NULL AND octet_length(cover_original) BETWEEN 1 AND 10485760));
