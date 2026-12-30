-- Where the player was all through a game, as JSON: one [across, along] pair in
-- centimetres for every tenth of a second, or null where nobody was seen.
CREATE TABLE tracks (
    game_id INTEGER PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
    points  TEXT NOT NULL
);
