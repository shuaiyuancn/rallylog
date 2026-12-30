-- Whether rallies are searched for without being asked. Off for the games that
-- are already there, because some of them are to be marked by hand first.
ALTER TABLE games ADD COLUMN find_rallies INTEGER NOT NULL DEFAULT 0 CHECK (find_rallies IN (0, 1));
