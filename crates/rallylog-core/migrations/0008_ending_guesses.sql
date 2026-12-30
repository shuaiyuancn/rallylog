-- A CHECK cannot be changed in place, so the table is rebuilt to allow 'label'.
CREATE TABLE new_jobs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id    INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('ingest', 'detect', 'export', 'label')),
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

-- How a hosted model thinks that rallies ended. They are kept apart from the
-- user's answers in `rallies`, and belong to the rally that ends at that time.
CREATE TABLE ending_guesses (
    game_id    INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    end_s      REAL NOT NULL,
    ending     TEXT NOT NULL CHECK (
        ending IN ('winner', 'their_mistake', 'their_winner', 'net', 'out', 'let')
    ),
    confidence REAL NOT NULL,
    reason     TEXT NOT NULL,
    PRIMARY KEY (game_id, end_s)
);
