//! The requests the review page makes about suggested rallies.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rallylog_core::{CandidateId, GameId, JobKind, JobStatus, RallyCandidate, Store, StoreError};
use rallylog_detect::Court;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::review::ApiError;

#[derive(Debug, Serialize)]
pub(crate) struct Suggestions {
    /// The last search for rallies: `queued`, `running`, `done` or `failed`.
    search: Option<&'static str>,
    error: Option<String>,
    court: Option<Court>,
    /// Where the court was in the newest other game, as a first guess.
    last_court: Option<Court>,
    candidates: Vec<RallyCandidate>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Answer {
    rejected: bool,
}

pub(crate) async fn with_store<T: Send + 'static>(
    state: &AppState,
    work: impl FnOnce(&Store) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = Arc::clone(&state.store);
    tokio::task::spawn_blocking(move || work(&store.lock().expect("store lock poisoned"))).await?
}

pub(crate) fn missing(err: StoreError) -> ApiError {
    match err {
        StoreError::NotFound { .. } => ApiError::NotFound,
        err => err.into(),
    }
}

fn parse(court: Option<String>) -> Result<Option<Court>, ApiError> {
    court
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(|err| ApiError::Internal(err.to_string()))
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Suggestions>, ApiError> {
    let id = GameId(id);
    with_store(&state, move |store| {
        let court = parse(store.get_court(id).map_err(missing)?)?;
        let search = store
            .list_jobs(id)?
            .into_iter()
            .rfind(|job| job.kind == JobKind::Detect)
            // Without corners, a finished search has only looked for some.
            .filter(|job| court.is_some() || job.status != JobStatus::Done);
        Ok(Json(Suggestions {
            search: search.as_ref().map(|job| job.status.as_str()),
            error: search
                .filter(|job| job.status == JobStatus::Failed)
                .and_then(|job| job.error),
            court,
            last_court: parse(store.latest_court(id)?)?,
            candidates: store.list_candidates(id)?,
        }))
    })
    .await
}

pub(crate) async fn save_court(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(court): Json<Court>,
) -> Result<StatusCode, ApiError> {
    if court.check().is_err() {
        return Err(ApiError::Invalid(
            "the corners do not outline the near half of a court",
        ));
    }
    let json = serde_json::to_string(&court).map_err(|err| ApiError::Internal(err.to_string()))?;
    with_store(&state, move |store| {
        store.set_court(GameId(id), &json).map_err(missing)?;
        Ok(StatusCode::ACCEPTED)
    })
    .await
}

pub(crate) async fn answer(
    State(state): State<AppState>,
    Path((id, suggestion)): Path<(i64, i64)>,
    Json(answer): Json<Answer>,
) -> Result<StatusCode, ApiError> {
    with_store(&state, move |store| {
        store
            .set_candidate_rejected(GameId(id), CandidateId(suggestion), answer.rejected)
            .map_err(missing)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
