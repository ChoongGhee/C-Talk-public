ALTER TABLE custom_emoji
    ADD COLUMN kind text NOT NULL DEFAULT 'emoji',
    ADD COLUMN content_digest bytea,
    DROP CONSTRAINT custom_emoji_pkey,
    DROP CONSTRAINT custom_emoji_size_bytes_check,
    ADD PRIMARY KEY (kind, name),
    ADD CONSTRAINT custom_content_limits CHECK (
        (kind = 'emoji' AND size_bytes BETWEEN 1 AND 262144)
        OR (kind = 'gif' AND media_type = 'image/gif' AND size_bytes BETWEEN 1 AND 4194304
            AND content_digest IS NOT NULL AND octet_length(content_digest) = 32)
    );

ALTER TABLE attachments
    ALTER COLUMN file_key DROP NOT NULL,
    ADD COLUMN gif_file_key uuid REFERENCES custom_emoji(file_key),
    ADD CONSTRAINT attachment_storage CHECK (
        (file_key IS NOT NULL AND gif_file_key IS NULL)
        OR (file_key IS NULL AND gif_file_key IS NOT NULL AND message_id IS NOT NULL)
    );
