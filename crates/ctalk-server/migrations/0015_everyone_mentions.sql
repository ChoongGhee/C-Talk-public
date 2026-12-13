-- A NULL target is a room-wide mention. Individual targets retain the room membership FK.
ALTER TABLE mentions ALTER COLUMN user_id DROP NOT NULL;
