ALTER TABLE polls ADD COLUMN multiple boolean NOT NULL DEFAULT false,
    ADD UNIQUE (room_id, message_id, multiple);
ALTER TABLE poll_votes DROP CONSTRAINT poll_votes_pkey,
    ADD COLUMN multiple boolean NOT NULL DEFAULT false,
    ADD PRIMARY KEY (room_id, message_id, user_id, option_id),
    ADD FOREIGN KEY (room_id, message_id, multiple)
        REFERENCES polls (room_id, message_id, multiple) ON DELETE CASCADE;

CREATE UNIQUE INDEX poll_votes_single ON poll_votes(room_id, message_id, user_id)
    WHERE NOT multiple;
