use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

use crate::model::{
    CandidateId, Ending, EndingGuess, Flank, FocusId, FocusPoint, Game, GameId, Job, JobId,
    JobKind, JobStatus, Loss, NewRally, NewRallyCandidate, Outcome, Rally, RallyCandidate, RallyId,
    Report, ReportId, ServeCourt, Side, Went,
};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_drop_audio_path.sql")),
    (3, include_str!("../migrations/0003_rally_candidates.sql")),
    (4, include_str!("../migrations/0004_find_rallies.sql")),
    (5, include_str!("../migrations/0005_tracks.sql")),
    (6, include_str!("../migrations/0006_export_jobs.sql")),
    (7, include_str!("../migrations/0007_endings.sql")),
    (8, include_str!("../migrations/0008_ending_guesses.sql")),
    (9, include_str!("../migrations/0009_reports.sql")),
];

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{entity} {id} not found")]
    NotFound { entity: &'static str, id: i64 },
    #[error("invalid value for {column}: {value}")]
    InvalidValue { column: &'static str, value: String },
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version    INTEGER PRIMARY KEY,
                 applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             );",
        )?;

        for &(version, sql) in MIGRATIONS {
            let applied: Option<i64> = self
                .conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    params![version],
                    |row| row.get(0),
                )
                .optional()?;

            if applied.is_none() {
                let tx = self.conn.unchecked_transaction()?;
                tx.execute_batch(sql)?;
                tx.execute(
                    "INSERT INTO schema_migrations (version) VALUES (?1)",
                    params![version],
                )?;
                tx.commit()?;
            }
        }

        Ok(())
    }

    pub fn create_game(&self, title: &str, original_path: &str) -> Result<Game, StoreError> {
        self.conn
            .query_row(
                "INSERT INTO games (title, original_path)
                 VALUES (?1, ?2)
                 RETURNING id, title, original_path, proxy_path, duration_s, created_at, find_rallies",
                params![title, original_path],
                row_to_game,
            )
            .map_err(StoreError::from)
    }

    pub fn get_game(&self, id: GameId) -> Result<Option<Game>, StoreError> {
        self.conn
            .query_row(
                "SELECT id, title, original_path, proxy_path, duration_s, created_at, find_rallies
                 FROM games
                 WHERE id = ?1",
                params![id.0],
                row_to_game,
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn list_games(&self) -> Result<Vec<Game>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, original_path, proxy_path, duration_s, created_at, find_rallies
             FROM games
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], row_to_game)?;
        let mut games = Vec::new();
        for row in rows {
            games.push(row?);
        }
        Ok(games)
    }

    pub fn set_game_original_path(
        &self,
        id: GameId,
        original_path: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE games
             SET original_path = ?2
             WHERE id = ?1",
            params![id.0, original_path],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn set_game_title(&self, id: GameId, title: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE games SET title = ?2 WHERE id = ?1",
            params![id.0, title],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        Ok(())
    }

    /// Asks for a search for rallies as soon as the court is known.
    pub fn set_find_rallies(&self, id: GameId) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE games SET find_rallies = 1 WHERE id = ?1",
            params![id.0],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn delete_game(&self, id: GameId) -> Result<(), StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM games WHERE id = ?1", params![id.0])?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn set_game_media(
        &self,
        id: GameId,
        proxy_path: Option<&str>,
        duration_s: Option<f64>,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE games
             SET proxy_path = ?2, duration_s = ?3
             WHERE id = ?1",
            params![id.0, proxy_path, duration_s],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn enqueue_job(&self, game_id: GameId, kind: JobKind) -> Result<Job, StoreError> {
        let row = self.conn.query_row(
            "INSERT INTO jobs (game_id, kind, status)
             VALUES (?1, ?2, ?3)
             RETURNING id, game_id, kind, status, error, created_at, updated_at",
            params![game_id.0, kind.as_str(), JobStatus::Queued.as_str()],
            row_to_raw_job,
        )?;
        row.try_into()
    }

    pub fn claim_next_job(&self) -> Result<Option<Job>, StoreError> {
        let raw = self
            .conn
            .query_row(
                "UPDATE jobs
                 SET status = ?1,
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = (
                     SELECT id
                     FROM jobs
                     WHERE status = ?2
                     ORDER BY id ASC
                     LIMIT 1
                 )
                 RETURNING id, game_id, kind, status, error, created_at, updated_at",
                params![JobStatus::Running.as_str(), JobStatus::Queued.as_str()],
                row_to_raw_job,
            )
            .optional()?;

        raw.map(TryInto::try_into).transpose()
    }

    pub fn finish_job(&self, id: JobId) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE jobs
             SET status = ?2,
                 error = NULL,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1",
            params![id.0, JobStatus::Done.as_str()],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "job",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn fail_job(&self, id: JobId, error: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE jobs
             SET status = ?2,
                 error = ?3,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1",
            params![id.0, JobStatus::Failed.as_str(), error],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "job",
                id: id.0,
            });
        }
        Ok(())
    }

    pub fn requeue_running_jobs(&self) -> Result<usize, StoreError> {
        let changed = self.conn.execute(
            "UPDATE jobs
             SET status = ?1,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE status = ?2",
            params![JobStatus::Queued.as_str(), JobStatus::Running.as_str()],
        )?;
        Ok(changed)
    }

    pub fn list_jobs(&self, game_id: GameId) -> Result<Vec<Job>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, game_id, kind, status, error, created_at, updated_at
             FROM jobs
             WHERE game_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![game_id.0], row_to_raw_job)?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row?.try_into()?);
        }
        Ok(jobs)
    }

    pub fn insert_rallies(&self, game_id: GameId, rallies: &[NewRally]) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;

        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM games WHERE id = ?1",
                params![game_id.0],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::NotFound {
                entity: "game",
                id: game_id.0,
            });
        }

        tx.execute("DELETE FROM rallies WHERE game_id = ?1", params![game_id.0])?;

        {
            let mut stmt = tx.prepare(
                "INSERT INTO rallies (game_id, rally_index, start_s, end_s, server, serve_court, outcome, ending)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;

            for rally in rallies {
                stmt.execute(params![
                    game_id.0,
                    rally.index,
                    rally.start_s,
                    rally.end_s,
                    rally.server.map(Side::as_str),
                    rally.serve_court.map(ServeCourt::as_str),
                    rally.outcome.map(Outcome::as_str),
                    rally.ending.map(Ending::as_str),
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn list_rallies(&self, game_id: GameId) -> Result<Vec<Rally>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, game_id, rally_index, start_s, end_s, server, serve_court, outcome, ending
             FROM rallies
             WHERE game_id = ?1
             ORDER BY rally_index ASC",
        )?;
        let rows = stmt.query_map(params![game_id.0], row_to_raw_rally)?;
        let mut rallies = Vec::new();
        for row in rows {
            rallies.push(row?.try_into()?);
        }
        Ok(rallies)
    }

    /// The corners of the near half, as the JSON given to [`Self::set_court`].
    pub fn get_court(&self, id: GameId) -> Result<Option<String>, StoreError> {
        let court = self
            .conn
            .query_row(
                "SELECT court FROM games WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?;
        court.ok_or(StoreError::NotFound {
            entity: "game",
            id: id.0,
        })
    }

    /// The corners of the newest other game that has them.
    pub fn latest_court(&self, except: GameId) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row(
                "SELECT court FROM games
                 WHERE court IS NOT NULL AND id <> ?1
                 ORDER BY id DESC
                 LIMIT 1",
                params![except.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// The corners and video of every other game that has both, newest first.
    pub fn list_courts(&self, except: GameId) -> Result<Vec<(String, String)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT court, proxy_path FROM games
             WHERE court IS NOT NULL AND proxy_path IS NOT NULL AND id <> ?1
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![except.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Stores corners taken from another game. Returns whether they were
    /// needed: corners the user has marked in the meantime stay.
    pub fn adopt_court(&self, id: GameId, court: &str) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE games SET court = ?2 WHERE id = ?1 AND court IS NULL",
            params![id.0, court],
        )?;
        Ok(changed > 0)
    }

    /// Stores the corners and queues a search for rallies with them. Games that
    /// wait for corners get another try too, because these may fit them.
    pub fn set_court(&self, id: GameId, court: &str) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE games SET court = ?2 WHERE id = ?1",
            params![id.0, court],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "game",
                id: id.0,
            });
        }
        // A search that has not started yet will use the new corners.
        tx.execute(
            "INSERT INTO jobs (game_id, kind, status)
             SELECT ?1, ?2, ?3
             WHERE NOT EXISTS (
                 SELECT 1 FROM jobs WHERE game_id = ?1 AND kind = ?2 AND status = ?3
             )",
            params![id.0, JobKind::Detect.as_str(), JobStatus::Queued.as_str()],
        )?;
        tx.execute(
            "INSERT INTO jobs (game_id, kind, status)
             SELECT id, ?1, ?2 FROM games
             WHERE find_rallies = 1 AND court IS NULL AND proxy_path IS NOT NULL
               AND NOT EXISTS (
                 SELECT 1 FROM jobs WHERE game_id = games.id AND kind = ?1 AND status = ?2
             )
             ORDER BY id",
            params![JobKind::Detect.as_str(), JobStatus::Queued.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces the suggestions of a game. Rejected ones stay, and nothing that
    /// overlaps them is suggested again.
    pub fn replace_candidates(
        &self,
        game_id: GameId,
        candidates: &[NewRallyCandidate],
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM rally_candidates WHERE game_id = ?1 AND rejected = 0",
            params![game_id.0],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO rally_candidates (game_id, start_s, end_s, probability)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE NOT EXISTS (
                     SELECT 1 FROM rally_candidates
                     WHERE game_id = ?1 AND rejected = 1 AND start_s < ?3 AND end_s > ?2
                 )",
            )?;
            for candidate in candidates {
                stmt.execute(params![
                    game_id.0,
                    candidate.start_s,
                    candidate.end_s,
                    candidate.probability,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_ending_guess(
        &self,
        game_id: GameId,
        guess: &EndingGuess,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO ending_guesses (game_id, end_s, ending, confidence, reason)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                game_id.0,
                guess.end_s,
                guess.ending.as_str(),
                guess.confidence,
                guess.reason,
            ],
        )?;
        Ok(())
    }

    pub fn list_ending_guesses(&self, game_id: GameId) -> Result<Vec<EndingGuess>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT end_s, ending, confidence, reason FROM ending_guesses
             WHERE game_id = ?1 ORDER BY end_s",
        )?;
        let rows = stmt.query_map(params![game_id.0], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
                row.get(3)?,
            ))
        })?;
        let mut guesses = Vec::new();
        for row in rows {
            let (end_s, ending, confidence, reason) = row?;
            let ending = Ending::parse(&ending).ok_or(StoreError::InvalidValue {
                column: "ending_guesses.ending",
                value: ending,
            })?;
            guesses.push(EndingGuess {
                end_s,
                ending,
                confidence,
                reason,
            });
        }
        Ok(guesses)
    }

    /// Replaces what is known about how the points of a game were lost.
    pub fn replace_losses(&self, game_id: GameId, losses: &[Loss]) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM losses WHERE game_id = ?1", params![game_id.0])?;
        for loss in losses {
            tx.execute(
                "INSERT INTO losses (game_id, end_s, went, side) VALUES (?1, ?2, ?3, ?4)",
                params![
                    game_id.0,
                    loss.end_s,
                    loss.went.as_str(),
                    loss.side.map(Flank::as_str),
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_losses(&self, game_id: GameId) -> Result<Vec<Loss>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT end_s, went, side FROM losses WHERE game_id = ?1 ORDER BY end_s")?;
        let rows = stmt.query_map(params![game_id.0], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut losses = Vec::new();
        for row in rows {
            let (end_s, went, side) = row?;
            losses.push(Loss {
                end_s,
                went: Went::parse(&went).ok_or(StoreError::InvalidValue {
                    column: "losses.went",
                    value: went,
                })?,
                side: side
                    .map(|side| {
                        Flank::parse(&side).ok_or(StoreError::InvalidValue {
                            column: "losses.side",
                            value: side,
                        })
                    })
                    .transpose()?,
            });
        }
        Ok(losses)
    }

    /// Stores a report with its focus points, given as title and content.
    pub fn add_report(
        &self,
        title: &str,
        content: &str,
        games: &[GameId],
        focus: &[(String, String)],
    ) -> Result<ReportId, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO reports (title, content) VALUES (?1, ?2)",
            params![title, content],
        )?;
        let id = tx.last_insert_rowid();
        for game in games {
            tx.execute(
                "INSERT INTO report_games (report_id, game_id) VALUES (?1, ?2)",
                params![id, game.0],
            )?;
        }
        for (title, content) in focus {
            tx.execute(
                "INSERT INTO focus_points (report_id, title, content) VALUES (?1, ?2, ?3)",
                params![id, title, content],
            )?;
        }
        tx.commit()?;
        Ok(ReportId(id))
    }

    /// All reports, the newest first.
    pub fn list_reports(&self) -> Result<Vec<Report>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, title, content, created_at FROM reports ORDER BY id DESC")?;
        let mut reports = stmt
            .query_map([], |row| {
                Ok(Report {
                    id: ReportId(row.get(0)?),
                    title: row.get(1)?,
                    content: row.get(2)?,
                    created_at: row.get(3)?,
                    games: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut stmt = self
            .conn
            .prepare("SELECT game_id FROM report_games WHERE report_id = ?1 ORDER BY game_id")?;
        for report in &mut reports {
            report.games = stmt
                .query_map(params![report.id.0], |row| row.get(0).map(GameId))?
                .collect::<Result<_, _>>()?;
        }
        Ok(reports)
    }

    /// Deletes a report and its focus points.
    pub fn delete_report(&self, id: ReportId) -> Result<(), StoreError> {
        let deleted = self
            .conn
            .execute("DELETE FROM reports WHERE id = ?1", params![id.0])?;
        if deleted == 0 {
            return Err(StoreError::NotFound {
                entity: "report",
                id: id.0,
            });
        }
        Ok(())
    }

    /// The focus points of all reports, the oldest first.
    pub fn list_focus_points(&self) -> Result<Vec<FocusPoint>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, report_id, title, content, closed_at FROM focus_points ORDER BY id",
        )?;
        let points = stmt
            .query_map([], |row| {
                Ok(FocusPoint {
                    id: FocusId(row.get(0)?),
                    report_id: ReportId(row.get(1)?),
                    title: row.get(2)?,
                    content: row.get(3)?,
                    closed_at: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(points)
    }

    /// Closes a focus point, or opens it again.
    pub fn set_focus_closed(&self, id: FocusId, closed: bool) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE focus_points
             SET closed_at = CASE WHEN ?2 THEN strftime('%Y-%m-%dT%H:%M:%fZ', 'now') END
             WHERE id = ?1",
            params![id.0, closed],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "focus point",
                id: id.0,
            });
        }
        Ok(())
    }

    /// Where the player was all through a game, as JSON.
    pub fn get_track(&self, game_id: GameId) -> Result<Option<String>, StoreError> {
        let track = self
            .conn
            .query_row(
                "SELECT points FROM tracks WHERE game_id = ?1",
                params![game_id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(track)
    }

    pub fn set_track(&self, game_id: GameId, points: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO tracks (game_id, points) VALUES (?1, ?2)
             ON CONFLICT (game_id) DO UPDATE SET points = excluded.points",
            params![game_id.0, points],
        )?;
        Ok(())
    }

    pub fn list_candidates(&self, game_id: GameId) -> Result<Vec<RallyCandidate>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, start_s, end_s, probability, rejected
             FROM rally_candidates
             WHERE game_id = ?1
             ORDER BY start_s ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![game_id.0], |row| {
            Ok(RallyCandidate {
                id: CandidateId(row.get(0)?),
                start_s: row.get(1)?,
                end_s: row.get(2)?,
                probability: row.get(3)?,
                rejected: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_candidate_rejected(
        &self,
        game_id: GameId,
        id: CandidateId,
        rejected: bool,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE rally_candidates SET rejected = ?3 WHERE id = ?2 AND game_id = ?1",
            params![game_id.0, id.0, rejected],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "suggestion",
                id: id.0,
            });
        }
        Ok(())
    }
}

fn row_to_game(row: &Row<'_>) -> rusqlite::Result<Game> {
    Ok(Game {
        id: GameId(row.get(0)?),
        title: row.get(1)?,
        original_path: row.get(2)?,
        proxy_path: row.get(3)?,
        duration_s: row.get(4)?,
        created_at: row.get(5)?,
        find_rallies: row.get(6)?,
    })
}

struct RawJob {
    id: i64,
    game_id: i64,
    kind: String,
    status: String,
    error: Option<String>,
    created_at: String,
    updated_at: String,
}

fn row_to_raw_job(row: &Row<'_>) -> rusqlite::Result<RawJob> {
    Ok(RawJob {
        id: row.get(0)?,
        game_id: row.get(1)?,
        kind: row.get(2)?,
        status: row.get(3)?,
        error: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

impl TryFrom<RawJob> for Job {
    type Error = StoreError;

    fn try_from(raw: RawJob) -> Result<Self, Self::Error> {
        let kind = JobKind::parse(&raw.kind).ok_or(StoreError::InvalidValue {
            column: "jobs.kind",
            value: raw.kind,
        })?;
        let status = JobStatus::parse(&raw.status).ok_or(StoreError::InvalidValue {
            column: "jobs.status",
            value: raw.status,
        })?;
        Ok(Self {
            id: JobId(raw.id),
            game_id: GameId(raw.game_id),
            kind,
            status,
            error: raw.error,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
        })
    }
}

struct RawRally {
    id: i64,
    game_id: i64,
    index: u32,
    start_s: f64,
    end_s: f64,
    server: Option<String>,
    serve_court: Option<String>,
    outcome: Option<String>,
    ending: Option<String>,
}

fn row_to_raw_rally(row: &Row<'_>) -> rusqlite::Result<RawRally> {
    Ok(RawRally {
        id: row.get(0)?,
        game_id: row.get(1)?,
        index: row.get(2)?,
        start_s: row.get(3)?,
        end_s: row.get(4)?,
        server: row.get(5)?,
        serve_court: row.get(6)?,
        outcome: row.get(7)?,
        ending: row.get(8)?,
    })
}

impl TryFrom<RawRally> for Rally {
    type Error = StoreError;

    fn try_from(raw: RawRally) -> Result<Self, Self::Error> {
        let server = raw
            .server
            .map(|s| {
                Side::parse(&s).ok_or(StoreError::InvalidValue {
                    column: "rallies.server",
                    value: s,
                })
            })
            .transpose()?;
        let serve_court = raw
            .serve_court
            .map(|s| {
                ServeCourt::parse(&s).ok_or(StoreError::InvalidValue {
                    column: "rallies.serve_court",
                    value: s,
                })
            })
            .transpose()?;
        let outcome = raw
            .outcome
            .map(|s| {
                Outcome::parse(&s).ok_or(StoreError::InvalidValue {
                    column: "rallies.outcome",
                    value: s,
                })
            })
            .transpose()?;
        let ending = raw
            .ending
            .map(|s| {
                Ending::parse(&s).ok_or(StoreError::InvalidValue {
                    column: "rallies.ending",
                    value: s,
                })
            })
            .transpose()?;

        Ok(Self {
            id: RallyId(raw.id),
            game_id: GameId(raw.game_id),
            index: raw.index,
            start_s: raw.start_s,
            end_s: raw.end_s,
            server,
            serve_court,
            outcome,
            ending,
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn open_file_persists_and_migrations_are_idempotent() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("rallylog.sqlite");

        let game_id = {
            let store = Store::open(&db_path).unwrap();
            let game = store
                .create_game("Session 1", "/videos/session1.mp4")
                .unwrap();
            game.id
        };

        // Re-opening should not fail on already-applied migrations and should retain data.
        let store = Store::open(&db_path).unwrap();
        let loaded = store.get_game(game_id).unwrap().unwrap();
        assert_eq!(loaded.title, "Session 1");
        assert_eq!(loaded.original_path, "/videos/session1.mp4");
    }

    #[test]
    fn upgrade_from_v1_drops_audio_path_and_keeps_games() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("v1.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(MIGRATIONS[0].1).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                     version    INTEGER PRIMARY KEY,
                     applied_at TEXT NOT NULL DEFAULT ''
                 );
                 INSERT INTO schema_migrations (version) VALUES (1);
                 INSERT INTO games (title, original_path, proxy_path, audio_path, duration_s)
                 VALUES ('Old', '/v/o.mp4', '/v/p.mp4', '/v/audio.wav', 12.5);",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let game = store.get_game(GameId(1)).unwrap().unwrap();
        assert_eq!(game.title, "Old");
        assert_eq!(game.proxy_path.as_deref(), Some("/v/p.mp4"));
        assert_eq!(game.duration_s, Some(12.5));
    }

    #[test]
    fn create_get_and_list_games_newest_first() {
        let store = Store::open_in_memory().unwrap();

        assert_eq!(store.list_games().unwrap(), Vec::new());
        assert!(store.get_game(GameId(999)).unwrap().is_none());

        let g1 = store.create_game("Game 1", "/v/1.mp4").unwrap();
        let g2 = store.create_game("Game 2", "/v/2.mp4").unwrap();
        let g3 = store.create_game("Game 3", "/v/3.mp4").unwrap();

        assert_eq!(store.get_game(g2.id).unwrap(), Some(g2.clone()));

        let listed = store.list_games().unwrap();
        assert_eq!(listed, vec![g3, g2, g1]);
    }

    #[test]
    fn set_game_media_updates_and_errors_on_missing() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("Game", "/v/orig.mp4").unwrap();
        assert_eq!(game.proxy_path, None);
        assert_eq!(game.duration_s, None);

        store
            .set_game_media(game.id, Some("/v/proxy.mp4"), Some(1234.5))
            .unwrap();

        let updated = store.get_game(game.id).unwrap().unwrap();
        assert_eq!(updated.proxy_path.as_deref(), Some("/v/proxy.mp4"));
        assert_eq!(updated.duration_s, Some(1234.5));

        let err = store.set_game_media(GameId(999), None, None).unwrap_err();
        assert!(matches!(
            err,
            StoreError::NotFound {
                entity: "game",
                id: 999
            }
        ));
    }

    #[test]
    fn claim_next_job_is_fifo_and_never_returns_same_job_twice() {
        let store = Store::open_in_memory().unwrap();
        let g1 = store.create_game("G1", "/v/1.mp4").unwrap();
        let g2 = store.create_game("G2", "/v/2.mp4").unwrap();

        assert!(store.claim_next_job().unwrap().is_none());

        let j1 = store.enqueue_job(g1.id, JobKind::Ingest).unwrap();
        let j2 = store.enqueue_job(g2.id, JobKind::Ingest).unwrap();
        let j3 = store.enqueue_job(g1.id, JobKind::Ingest).unwrap();

        assert_eq!(j1.status, JobStatus::Queued);
        assert_eq!(j2.status, JobStatus::Queued);
        assert_eq!(j3.status, JobStatus::Queued);

        let c1 = store.claim_next_job().unwrap().unwrap();
        assert_eq!(c1.id, j1.id);
        assert_eq!(c1.status, JobStatus::Running);

        let c2 = store.claim_next_job().unwrap().unwrap();
        assert_eq!(c2.id, j2.id);
        assert_eq!(c2.status, JobStatus::Running);

        let c3 = store.claim_next_job().unwrap().unwrap();
        assert_eq!(c3.id, j3.id);
        assert_eq!(c3.status, JobStatus::Running);

        // No more queued jobs remain; none of the running jobs are returned again.
        assert!(store.claim_next_job().unwrap().is_none());
    }

    #[test]
    fn finish_fail_and_list_jobs() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("G1", "/v/1.mp4").unwrap();

        let j1 = store.enqueue_job(game.id, JobKind::Ingest).unwrap();
        let j2 = store.enqueue_job(game.id, JobKind::Ingest).unwrap();

        let claimed1 = store.claim_next_job().unwrap().unwrap();
        assert_eq!(claimed1.id, j1.id);
        store.finish_job(j1.id).unwrap();

        let claimed2 = store.claim_next_job().unwrap().unwrap();
        assert_eq!(claimed2.id, j2.id);
        store.fail_job(j2.id, "ffmpeg exited with code 1").unwrap();

        let jobs = store.list_jobs(game.id).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].id, j1.id);
        assert_eq!(jobs[0].status, JobStatus::Done);
        assert_eq!(jobs[0].error, None);
        assert_eq!(jobs[1].id, j2.id);
        assert_eq!(jobs[1].status, JobStatus::Failed);
        assert_eq!(jobs[1].error.as_deref(), Some("ffmpeg exited with code 1"));

        assert!(matches!(
            store.finish_job(JobId(999)),
            Err(StoreError::NotFound {
                entity: "job",
                id: 999
            })
        ));
        assert!(matches!(
            store.fail_job(JobId(999), "boom"),
            Err(StoreError::NotFound {
                entity: "job",
                id: 999
            })
        ));
    }

    #[test]
    fn requeue_running_jobs_resets_only_running_jobs() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("G1", "/v/1.mp4").unwrap();

        let j_done = store.enqueue_job(game.id, JobKind::Ingest).unwrap();
        let j_failed = store.enqueue_job(game.id, JobKind::Ingest).unwrap();
        let j_running_1 = store.enqueue_job(game.id, JobKind::Ingest).unwrap();
        let j_running_2 = store.enqueue_job(game.id, JobKind::Ingest).unwrap();
        let j_queued = store.enqueue_job(game.id, JobKind::Ingest).unwrap();

        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_done.id);
        store.finish_job(j_done.id).unwrap();

        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_failed.id);
        store.fail_job(j_failed.id, "boom").unwrap();

        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_running_1.id);
        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_running_2.id);

        assert_eq!(store.requeue_running_jobs().unwrap(), 2);
        assert_eq!(store.requeue_running_jobs().unwrap(), 0);

        let jobs = store.list_jobs(game.id).unwrap();
        assert_eq!(jobs[0].status, JobStatus::Done);
        assert_eq!(jobs[1].status, JobStatus::Failed);
        assert_eq!(jobs[2].id, j_running_1.id);
        assert_eq!(jobs[2].status, JobStatus::Queued);
        assert_eq!(jobs[3].id, j_running_2.id);
        assert_eq!(jobs[3].status, JobStatus::Queued);
        assert_eq!(jobs[4].id, j_queued.id);
        assert_eq!(jobs[4].status, JobStatus::Queued);

        // Requeued jobs can be claimed again in FIFO order.
        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_running_1.id);
        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_running_2.id);
        assert_eq!(store.claim_next_job().unwrap().unwrap().id, j_queued.id);
        assert!(store.claim_next_job().unwrap().is_none());
    }

    #[test]
    fn set_game_original_path_and_delete_game() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("G1", "").unwrap();

        store
            .set_game_original_path(game.id, "/data/games/1/original.mp4")
            .unwrap();
        let updated = store.get_game(game.id).unwrap().unwrap();
        assert_eq!(updated.original_path, "/data/games/1/original.mp4");

        store.delete_game(game.id).unwrap();
        assert!(store.get_game(game.id).unwrap().is_none());

        assert!(matches!(
            store.set_game_original_path(game.id, "/x"),
            Err(StoreError::NotFound {
                entity: "game",
                id: 1
            })
        ));
        assert!(matches!(
            store.delete_game(game.id),
            Err(StoreError::NotFound {
                entity: "game",
                id: 1
            })
        ));
    }

    #[test]
    fn insert_rallies_replaces_existing_and_lists_in_order() {
        let store = Store::open_in_memory().unwrap();
        let g1 = store.create_game("G1", "/v/1.mp4").unwrap();
        let g2 = store.create_game("G2", "/v/2.mp4").unwrap();

        assert_eq!(store.list_rallies(g1.id).unwrap(), Vec::new());

        let initial = vec![
            NewRally {
                index: 1,
                start_s: 15.0,
                end_s: 24.5,
                server: Some(Side::Far),
                serve_court: Some(ServeCourt::Left),
                outcome: Some(Outcome::Lost),
                ending: Some(Ending::Net),
            },
            NewRally {
                index: 0,
                start_s: 2.0,
                end_s: 10.5,
                server: Some(Side::Near),
                serve_court: Some(ServeCourt::Right),
                outcome: Some(Outcome::Won),
                ending: None,
            },
        ];
        store.insert_rallies(g1.id, &initial).unwrap();

        // Also insert a rally for g2 to verify replacing g1 doesn't touch g2.
        store
            .insert_rallies(
                g2.id,
                &[NewRally {
                    index: 0,
                    start_s: 1.0,
                    end_s: 5.0,
                    server: None,
                    serve_court: None,
                    outcome: Some(Outcome::Unknown),
                    ending: None,
                }],
            )
            .unwrap();

        let listed = store.list_rallies(g1.id).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].index, 0);
        assert_eq!(listed[0].server, Some(Side::Near));
        assert_eq!(listed[0].serve_court, Some(ServeCourt::Right));
        assert_eq!(listed[0].outcome, Some(Outcome::Won));
        assert_eq!(listed[1].index, 1);
        assert_eq!(listed[1].server, Some(Side::Far));
        assert_eq!(listed[1].serve_court, Some(ServeCourt::Left));
        assert_eq!(listed[1].outcome, Some(Outcome::Lost));
        assert_eq!(listed[0].ending, None);
        assert_eq!(listed[1].ending, Some(Ending::Net));

        // Replace g1's rallies with a new set.
        let replacement = vec![NewRally {
            index: 0,
            start_s: 3.0,
            end_s: 12.0,
            server: Some(Side::Near),
            serve_court: Some(ServeCourt::Right),
            outcome: Some(Outcome::Let),
            ending: None,
        }];
        store.insert_rallies(g1.id, &replacement).unwrap();

        let after = store.list_rallies(g1.id).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].index, 0);
        assert_eq!(after[0].outcome, Some(Outcome::Let));

        // g2's rallies are untouched.
        assert_eq!(store.list_rallies(g2.id).unwrap().len(), 1);

        // Missing game returns NotFound.
        assert!(matches!(
            store.insert_rallies(GameId(999), &replacement),
            Err(StoreError::NotFound {
                entity: "game",
                id: 999
            })
        ));
    }

    #[test]
    fn upgrade_from_v2_keeps_jobs() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("v2.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(MIGRATIONS[0].1).unwrap();
            conn.execute_batch(MIGRATIONS[1].1).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                     version    INTEGER PRIMARY KEY,
                     applied_at TEXT NOT NULL DEFAULT ''
                 );
                 INSERT INTO schema_migrations (version) VALUES (1), (2);
                 INSERT INTO games (title, original_path) VALUES ('Old', '/v/o.mp4');
                 INSERT INTO jobs (id, game_id, kind, status, error)
                 VALUES (7, 1, 'ingest', 'failed', 'boom');",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let jobs = store.list_jobs(GameId(1)).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, JobId(7));
        assert_eq!(jobs[0].error.as_deref(), Some("boom"));
        let detect = store.enqueue_job(GameId(1), JobKind::Detect).unwrap();
        assert_eq!(detect.id, JobId(8));
        store.enqueue_job(GameId(1), JobKind::Export).unwrap();
    }

    #[test]
    fn marking_the_court_queues_one_search() {
        let store = Store::open_in_memory().unwrap();
        let first = store.create_game("G1", "/v/1.mp4").unwrap().id;
        let second = store.create_game("G2", "/v/2.mp4").unwrap().id;
        assert_eq!(store.get_court(first).unwrap(), None);
        assert_eq!(store.latest_court(second).unwrap(), None);

        store.set_court(first, "a").unwrap();
        store.set_court(first, "b").unwrap();
        assert_eq!(store.get_court(first).unwrap().as_deref(), Some("b"));
        assert_eq!(store.latest_court(second).unwrap().as_deref(), Some("b"));
        assert_eq!(store.latest_court(first).unwrap(), None);
        assert_eq!(store.list_jobs(first).unwrap().len(), 1);

        // A search that is already running may have read the old corners.
        store.claim_next_job().unwrap().unwrap();
        store.set_court(first, "c").unwrap();
        assert_eq!(store.list_jobs(first).unwrap().len(), 2);

        assert!(matches!(
            store.set_court(GameId(999), "a"),
            Err(StoreError::NotFound { entity: "game", .. })
        ));
        assert!(store.get_court(GameId(999)).is_err());
    }

    #[test]
    fn new_corners_wake_the_games_that_wait_for_them() {
        let store = Store::open_in_memory().unwrap();
        let game = |find: bool, ready: bool| {
            let id = store.create_game("G", "/v/o.mp4").unwrap().id;
            if find {
                store.set_find_rallies(id).unwrap();
            }
            if ready {
                store.set_game_media(id, Some("/v/p.mp4"), None).unwrap();
            }
            id
        };
        let marked = game(true, true);
        let waiting = game(true, true);
        let by_hand = game(false, true);
        let not_ready = game(true, false);
        assert!(store.get_game(waiting).unwrap().unwrap().find_rallies);
        assert!(!store.get_game(by_hand).unwrap().unwrap().find_rallies);

        store.set_court(marked, "a").unwrap();
        store.set_court(marked, "b").unwrap();
        let jobs = |id| store.list_jobs(id).unwrap().len();
        assert_eq!(
            [marked, waiting, by_hand, not_ready].map(jobs),
            [1, 1, 0, 0]
        );

        let courts = store.list_courts(waiting).unwrap();
        assert_eq!(courts, [("b".to_owned(), "/v/p.mp4".to_owned())]);
        assert!(store.adopt_court(waiting, "b").unwrap());
        assert!(!store.adopt_court(marked, "c").unwrap());
        assert_eq!(store.get_court(marked).unwrap().as_deref(), Some("b"));
        assert!(store.set_find_rallies(GameId(999)).is_err());
    }

    #[test]
    fn a_new_search_replaces_suggestions_but_not_rejections() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("G1", "/v/1.mp4").unwrap().id;
        let other = store.create_game("G2", "/v/2.mp4").unwrap().id;
        let candidate = |start_s, end_s| NewRallyCandidate {
            start_s,
            end_s,
            probability: 0.5,
        };
        let times = || -> Vec<(f64, bool)> {
            let found = store.list_candidates(game).unwrap();
            found.iter().map(|c| (c.start_s, c.rejected)).collect()
        };

        store
            .replace_candidates(game, &[candidate(20.0, 25.0), candidate(1.0, 5.0)])
            .unwrap();
        assert_eq!(times(), [(1.0, false), (20.0, false)]);

        let first = store.list_candidates(game).unwrap()[0].id;
        assert!(store.set_candidate_rejected(other, first, true).is_err());
        store.set_candidate_rejected(game, first, true).unwrap();
        store
            .replace_candidates(game, &[candidate(2.0, 6.0), candidate(30.0, 35.0)])
            .unwrap();
        assert_eq!(times(), [(1.0, true), (30.0, false)]);

        store.set_candidate_rejected(game, first, false).unwrap();
        assert_eq!(times(), [(1.0, false), (30.0, false)]);
    }

    #[test]
    fn deleting_a_report_takes_only_its_focus_points() {
        let store = Store::open_in_memory().unwrap();
        let game = store.create_game("G", "/v/1.mp4").unwrap().id;
        let loss = Loss {
            end_s: 5.0,
            went: Went::InFront,
            side: Some(Flank::Right),
        };
        store.replace_losses(game, &[loss]).unwrap();
        let focus = |name: &str| (name.to_owned(), "{}".to_owned());
        let first = store
            .add_report("First", "{}", &[game], &[focus("a"), focus("b")])
            .unwrap();
        let second = store
            .add_report("Second", "{}", &[game], &[focus("c")])
            .unwrap();
        let titles = || -> Vec<String> {
            let points = store.list_focus_points().unwrap();
            points.into_iter().map(|p| p.title).collect()
        };
        assert_eq!(titles(), ["a", "b", "c"]);
        assert_eq!(store.list_reports().unwrap()[0].id, second);
        assert_eq!(store.list_reports().unwrap()[1].games, [game]);

        let point = store.list_focus_points().unwrap()[2].id;
        store.set_focus_closed(point, true).unwrap();
        assert!(store.list_focus_points().unwrap()[2].closed_at.is_some());
        store.set_focus_closed(point, false).unwrap();
        assert!(store.list_focus_points().unwrap()[2].closed_at.is_none());

        store.delete_report(first).unwrap();
        assert_eq!(titles(), ["c"]);
        assert_eq!(store.list_losses(game).unwrap(), [loss]);
        assert!(store.get_game(game).unwrap().is_some());
        assert!(store.delete_report(first).is_err());
        assert!(store.set_focus_closed(FocusId(999), true).is_err());
    }
}
