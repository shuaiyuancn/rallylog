-- Where the shuttle went on the points the player lost, as seen in the video by
-- whoever writes a report. Kept apart from the user's answers in `rallies`. A
-- row belongs to the rally that ends at that time.
CREATE TABLE losses (
    game_id INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    end_s   REAL NOT NULL,
    went    TEXT NOT NULL CHECK (went IN ('past', 'in_front', 'net', 'out', 'centre', 'unclear')),
    side    TEXT CHECK (side IN ('left', 'right')),
    PRIMARY KEY (game_id, end_s)
);

-- Reports on how the player plays. `content` is JSON, with the numbers as they
-- were when the report was written.
CREATE TABLE reports (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    title      TEXT NOT NULL,
    content    TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE TABLE report_games (
    report_id INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    game_id   INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    PRIMARY KEY (report_id, game_id)
);
CREATE INDEX idx_report_games_game_id ON report_games(game_id);

-- What a report says to work on. Later reports follow up the open ones.
CREATE TABLE focus_points (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    report_id INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    title     TEXT NOT NULL,
    content   TEXT NOT NULL,
    closed_at TEXT
);
CREATE INDEX idx_focus_points_report_id ON focus_points(report_id);
