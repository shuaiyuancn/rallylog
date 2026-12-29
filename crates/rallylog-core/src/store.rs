use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

use crate::model::{
    Game, GameId, Job, JobId, JobKind, JobStatus, NewRally, Outcome, Rally, RallyId, ServeCourt,
    Side,
};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_drop_audio_path.sql")),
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
                 RETURNING id, title, original_path, proxy_path, duration_s, created_at",
                params![title, original_path],
                row_to_game,
            )
            .map_err(StoreError::from)
    }

    pub fn get_game(&self, id: GameId) -> Result<Option<Game>, StoreError> {
        self.conn
            .query_row(
                "SELECT id, title, original_path, proxy_path, duration_s, created_at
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
            "SELECT id, title, original_path, proxy_path, duration_s, created_at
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
                "INSERT INTO rallies (game_id, rally_index, start_s, end_s, server, serve_court, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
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
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn list_rallies(&self, game_id: GameId) -> Result<Vec<Rally>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, game_id, rally_index, start_s, end_s, server, serve_court, outcome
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
}

fn row_to_game(row: &Row<'_>) -> rusqlite::Result<Game> {
    Ok(Game {
        id: GameId(row.get(0)?),
        title: row.get(1)?,
        original_path: row.get(2)?,
        proxy_path: row.get(3)?,
        duration_s: row.get(4)?,
        created_at: row.get(5)?,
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

        Ok(Self {
            id: RallyId(raw.id),
            game_id: GameId(raw.game_id),
            index: raw.index,
            start_s: raw.start_s,
            end_s: raw.end_s,
            server,
            serve_court,
            outcome,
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
            },
            NewRally {
                index: 0,
                start_s: 2.0,
                end_s: 10.5,
                server: Some(Side::Near),
                serve_court: Some(ServeCourt::Right),
                outcome: Some(Outcome::Won),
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

        // Replace g1's rallies with a new set.
        let replacement = vec![NewRally {
            index: 0,
            start_s: 3.0,
            end_s: 12.0,
            server: Some(Side::Near),
            serve_court: Some(ServeCourt::Right),
            outcome: Some(Outcome::Let),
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
}
