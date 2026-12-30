-- A CHECK cannot be changed in place, so the table is rebuilt to allow 'detect'.
CREATE TABLE new_jobs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id    INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('ingest', 'detect')),
    status     TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
    error      TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
INSERT INTO new_jobs SELECT id, game_id, kind, status, error, created_at, updated_at FROM jobs;
DROP TABLE jobs;
ALTER TABLE new_jobs RENAME TO jobs;
CREATE INDEX idx_jobs_status_id ON jobs(status, id);
CREATE INDEX idx_jobs_game_id ON jobs(game_id, id);

-- The corners of the near half as JSON, once the user has marked them.
ALTER TABLE games ADD COLUMN court TEXT;

-- Suggested rallies. `rallies` holds only what the user marked or confirmed; a
-- suggestion is confirmed when a rally there covers it.
CREATE TABLE rally_candidates (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id     INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    start_s     REAL NOT NULL,
    end_s       REAL NOT NULL,
    probability REAL NOT NULL,
    rejected    INTEGER NOT NULL DEFAULT 0 CHECK (rejected IN (0, 1))
);
CREATE INDEX idx_rally_candidates_game_id ON rally_candidates(game_id, start_s);
