use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rallylog_core::{Game, Job, JobKind, NewRallyCandidate, Store, StoreError};
use thiserror::Error;
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::AppState;

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("blocking task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// Claim and process at most one queued job.
///
/// Returns `Ok(true)` if a job was claimed and processed (whether it succeeded
/// or failed), or `Ok(false)` if the queue was empty.
pub async fn run_worker_once(state: &AppState) -> Result<bool, WorkerError> {
    let store = Arc::clone(&state.store);
    let claimed =
        tokio::task::spawn_blocking(move || -> Result<Option<(Job, Option<Game>)>, StoreError> {
            let guard = store.lock().expect("store lock poisoned");
            let Some(job) = guard.claim_next_job()? else {
                return Ok(None);
            };
            let game = guard.get_game(job.game_id)?;
            Ok(Some((job, game)))
        })
        .await??;

    let Some((job, game)) = claimed else {
        return Ok(false);
    };

    let job_id = job.id;
    let game_id = job.game_id;

    let Some(game) = game else {
        let store = Arc::clone(&state.store);
        tokio::task::spawn_blocking(move || -> Result<(), StoreError> {
            let guard = store.lock().expect("store lock poisoned");
            guard.fail_job(job_id, "game not found")
        })
        .await??;
        warn!(
            job_id = job_id.0,
            game_id = game_id.0,
            "job failed: game not found"
        );
        return Ok(true);
    };

    info!(
        job_id = job_id.0,
        game_id = game_id.0,
        kind = job.kind.as_str(),
        "running job"
    );

    let worker = state.clone();
    let result = tokio::task::spawn_blocking(move || match job.kind {
        JobKind::Ingest => ingest(&worker, &game),
        JobKind::Detect => detect(&worker, &game),
    })
    .await?;

    let store = Arc::clone(&state.store);
    let error_msg = result.as_ref().err().cloned();
    let succeeded = result.is_ok();
    tokio::task::spawn_blocking(move || -> Result<(), StoreError> {
        let guard = store.lock().expect("store lock poisoned");
        match result {
            Ok(save) => {
                save(&guard)?;
                guard.finish_job(job_id)
            }
            Err(err) => guard.fail_job(job_id, &err),
        }
    })
    .await??;

    if succeeded {
        info!(job_id = job_id.0, game_id = game_id.0, "job finished");
    } else {
        warn!(
            job_id = job_id.0,
            game_id = game_id.0,
            error = error_msg.as_deref().unwrap_or(""),
            "job failed"
        );
    }

    Ok(true)
}

/// Stores what a job produced.
type Save = Box<dyn FnOnce(&Store) -> Result<(), StoreError> + Send>;

fn ingest(state: &AppState, game: &Game) -> Result<Save, String> {
    let game_id = game.id;
    let original_path = PathBuf::from(&game.original_path);
    let game_dir = original_path.parent().map_or_else(
        || state.data_dir.join("games").join(game_id.0.to_string()),
        Path::to_path_buf,
    );
    let output = state.ingest.ingest(&original_path, &game_dir)?;
    Ok(Box::new(move |store| {
        let proxy = output.proxy_path.to_string_lossy();
        store.set_game_media(game_id, Some(&proxy), Some(output.duration_s))
    }))
}

fn detect(state: &AppState, game: &Game) -> Result<Save, String> {
    let game_id = game.id;
    let proxy = game.proxy_path.as_ref().ok_or("the video is not ready")?;
    let court = {
        let store = state.store.lock().expect("store lock poisoned");
        store.get_court(game_id).map_err(|e| e.to_string())?
    };
    let court = court.ok_or("the court is not marked")?;
    let court = serde_json::from_str(&court).map_err(|e| e.to_string())?;
    let found: Vec<NewRallyCandidate> = state
        .detect
        .detect(Path::new(proxy), &court)?
        .iter()
        .map(|s| NewRallyCandidate {
            start_s: s.start_s,
            end_s: s.end_s,
            probability: s.probability,
        })
        .collect();
    Ok(Box::new(move |store| {
        store.replace_candidates(game_id, &found)
    }))
}

pub async fn run_worker(
    state: AppState,
    poll_interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        if *shutdown.borrow() {
            info!("worker shutting down");
            return;
        }

        match run_worker_once(&state).await {
            Ok(true) => {}
            Ok(false) => {
                tokio::select! {
                    () = tokio::time::sleep(poll_interval) => {}
                    _ = shutdown.changed() => {
                        info!("worker shutting down");
                        return;
                    }
                }
            }
            Err(err) => {
                error!(error = %err, "worker loop error");
                tokio::select! {
                    () = tokio::time::sleep(poll_interval) => {}
                    _ = shutdown.changed() => {
                        info!("worker shutting down");
                        return;
                    }
                }
            }
        }
    }
}
