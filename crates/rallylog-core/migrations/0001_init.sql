CREATE TABLE games (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    title         TEXT NOT NULL,
    original_path TEXT NOT NULL,
    proxy_path    TEXT,
    audio_path    TEXT,
    duration_s    REAL,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE players (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    side    TEXT NOT NULL CHECK (side IN ('near', 'far')),
    label   TEXT NOT NULL
);

CREATE TABLE jobs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id    INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('ingest')),
    status     TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
    error      TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE rallies (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id          INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    rally_index      INTEGER NOT NULL,
    start_s          REAL NOT NULL,
    end_s            REAL NOT NULL,
    server           TEXT CHECK (server IN ('near', 'far')),
    server_player_id INTEGER REFERENCES players(id) ON DELETE SET NULL,
    serve_court      TEXT CHECK (serve_court IN ('right', 'left')),
    outcome          TEXT CHECK (outcome IN ('won', 'lost', 'let', 'unknown')),
    UNIQUE (game_id, rally_index)
);

CREATE INDEX idx_players_game_id ON players(game_id);
CREATE INDEX idx_jobs_status_id ON jobs(status, id);
CREATE INDEX idx_jobs_game_id ON jobs(game_id, id);
CREATE INDEX idx_rallies_game_id ON rallies(game_id, rally_index);
