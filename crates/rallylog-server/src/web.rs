use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::multipart::Field;
use axum::extract::{DefaultBodyLimit, Form, Multipart, Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use maud::{Html as MaudHtml, html};
use rallylog_core::{Game, GameId, Job, JobKind, JobStatus, Store, StoreError};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tracing::error;

use crate::export::Export;
use crate::label::Labels;
use crate::points::Points;
use crate::ui::{Page, Tone, banner, crumbs, duration, layout, time, timeline};
use crate::{AppState, export, label, reports, review, suggest, summary, ui};

const UPLOAD_STYLE: MaudHtml =
    MaudHtml::from_already_escaped_const(include_str!("../assets/upload.css"));
const UPLOAD_SCRIPT: MaudHtml =
    MaudHtml::from_already_escaped_const(include_str!("../assets/upload.js"));

static UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route(
            "/games",
            post(upload_game).layer(DefaultBodyLimit::disable()),
        )
        .route("/games/{id}", get(show_game))
        .route("/games/{id}/title", post(rename_game))
        .route("/games/{id}/summary", get(summary::session_page))
        .route("/summary", get(summary::across_page))
        .route("/games/{id}/review", get(review::page))
        .route("/games/{id}/video", get(review::video))
        .route(
            "/games/{id}/rallies",
            get(review::list_rallies).put(review::save_rallies),
        )
        .route("/games/{id}/court", put(suggest::save_court))
        .route("/games/{id}/suggestions", get(suggest::list))
        .route("/games/{id}/suggestions/{suggestion}", put(suggest::answer))
        .route("/games/{id}/export", post(export::start))
        .route("/games/{id}/labels", post(label::start).get(label::list))
        .route("/games/{id}/export/times.json", get(export::rally_times))
        .route("/games/{id}/export/{name}", get(export::download))
        .route("/assets/icon.svg", get(ui::icon))
        .route("/assets/figtree-latin.woff2", get(ui::font_latin))
        .route("/assets/figtree-latin-ext.woff2", get(ui::font_latin_ext))
        .route("/games/{id}/losses", put(reports::save_losses))
        .route("/reports", get(reports::list_page).post(reports::create))
        .route("/reports/material", get(reports::material))
        .route(
            "/reports/{id}",
            get(reports::report_page).delete(reports::delete),
        )
        .route("/focus/{id}/close", post(reports::close))
        .route("/focus/{id}/reopen", post(reports::reopen))
        .route("/healthz", get(healthz))
        .with_state(state)
}

pub(crate) enum AppError {
    BadRequest(String),
    NotFound(String),
    Internal(String),
}

impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<tokio::task::JoinError> for AppError {
    fn from(err: tokio::task::JoinError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                Html(render_error("Bad Request", &msg).into_string()),
            )
                .into_response(),
            Self::NotFound(msg) => (
                StatusCode::NOT_FOUND,
                Html(render_error("Not Found", &msg).into_string()),
            )
                .into_response(),
            Self::Internal(msg) => {
                error!(error = %msg, "internal server error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(
                        render_error("Internal Server Error", "An unexpected error occurred.")
                            .into_string(),
                    ),
                )
                    .into_response()
            }
        }
    }
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

fn needs_court(store: &Store, game: &Game) -> Result<bool, StoreError> {
    Ok(game.proxy_path.is_some() && store.get_court(game.id)?.is_none())
}

/// The review page, ready for the corners to be dragged into place.
pub(crate) fn corners_url(id: GameId) -> String {
    format!("/games/{}/review#corners", id.0)
}

struct GameSummary {
    game: Game,
    last_job: Option<(JobKind, JobStatus)>,
    /// The video is ready, but nobody has said where the court is.
    needs_court: bool,
    rallies: Vec<summary::Rally>,
    unchecked: usize,
    /// `None` if nothing says who won the rallies.
    points: Option<Points>,
}

async fn index(State(state): State<AppState>) -> Result<Html<String>, AppError> {
    let store = Arc::clone(&state.store);
    let summaries = tokio::task::spawn_blocking(move || -> Result<Vec<GameSummary>, StoreError> {
        let guard = store.lock().expect("store lock poisoned");
        let games = guard.list_games()?;
        let mut out = Vec::with_capacity(games.len());
        let mut tracks = Vec::with_capacity(games.len());
        for game in games {
            let jobs = guard.list_jobs(game.id)?;
            let rallies = summary::rallies(&guard, game.id)?;
            let unchecked = rallies.iter().filter(|r| r.suggested).count();
            let needs_court = needs_court(&guard, &game)?;
            tracks.push(summary::track(&guard, game.id)?);
            out.push(GameSummary {
                game,
                last_job: jobs
                    .iter()
                    .rfind(|j| j.kind != JobKind::Export)
                    .map(|j| (j.kind, j.status)),
                needs_court,
                rallies,
                unchecked,
                points: None,
            });
        }
        // Scoring takes a while, and nothing else should wait for it.
        drop(guard);
        for (entry, track) in out.iter_mut().zip(&tracks) {
            entry.points = Points::new(&entry.rallies, track.as_ref(), None);
        }
        Ok(out)
    })
    .await??;

    Ok(Html(render_index(&summaries).into_string()))
}

struct UploadedVideo {
    tmp_dir: PathBuf,
    ext: String,
    file_stem: Option<String>,
    bytes_written: u64,
}

async fn upload_game(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Redirect, AppError> {
    let mut title: Option<String> = None;
    let mut find_rallies = false;
    let mut uploaded: Option<UploadedVideo> = None;

    let read_result: Result<(), AppError> = async {
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| AppError::BadRequest(format!("invalid multipart payload: {e}")))?
        {
            match field.name() {
                Some("title") => {
                    let text = field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("invalid title field: {e}")))?;
                    title = Some(text);
                }
                Some("find_rallies") => find_rallies = true,
                Some("video") => {
                    if let Some(prev) = uploaded.take() {
                        let _ = tokio::fs::remove_dir_all(&prev.tmp_dir).await;
                    }
                    uploaded = Some(stream_video_field(&state.data_dir, field).await?);
                }
                _ => {}
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = read_result {
        if let Some(prev) = uploaded {
            let _ = tokio::fs::remove_dir_all(&prev.tmp_dir).await;
        }
        return Err(err);
    }

    let Some(uploaded) = uploaded else {
        return Err(AppError::BadRequest("missing video field".to_owned()));
    };

    if uploaded.bytes_written == 0 {
        let _ = tokio::fs::remove_dir_all(&uploaded.tmp_dir).await;
        return Err(AppError::BadRequest("uploaded video is empty".to_owned()));
    }

    let final_title = title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| uploaded.file_stem.clone())
        .unwrap_or_else(|| "Untitled game".to_owned());

    let game_id = finalize_upload(&state, final_title, find_rallies, uploaded).await?;
    Ok(Redirect::to(&format!("/games/{}", game_id.0)))
}

async fn finalize_upload(
    state: &AppState,
    title: String,
    find_rallies: bool,
    uploaded: UploadedVideo,
) -> Result<GameId, AppError> {
    let store = Arc::clone(&state.store);
    let create_result = tokio::task::spawn_blocking(move || -> Result<Game, StoreError> {
        let guard = store.lock().expect("store lock poisoned");
        guard.create_game(&title, "")
    })
    .await;

    let game = match create_result {
        Ok(Ok(game)) => game,
        Ok(Err(err)) => {
            let _ = tokio::fs::remove_dir_all(&uploaded.tmp_dir).await;
            return Err(AppError::from(err));
        }
        Err(err) => {
            let _ = tokio::fs::remove_dir_all(&uploaded.tmp_dir).await;
            return Err(AppError::from(err));
        }
    };

    let games_root = state.data_dir.join("games");
    let final_dir = games_root.join(game.id.0.to_string());
    let move_result: Result<(), AppError> = async {
        tokio::fs::create_dir_all(&games_root)
            .await
            .map_err(|e| AppError::Internal(format!("failed to create games dir: {e}")))?;
        tokio::fs::rename(&uploaded.tmp_dir, &final_dir)
            .await
            .map_err(|e| AppError::Internal(format!("failed to move upload into place: {e}")))?;
        Ok(())
    }
    .await;

    if let Err(err) = move_result {
        let _ = tokio::fs::remove_dir_all(&uploaded.tmp_dir).await;
        delete_game_best_effort(&state.store, game.id).await;
        return Err(err);
    }

    let final_original_path = final_dir.join(format!("original.{}", uploaded.ext));
    let final_original_str = final_original_path.to_string_lossy().into_owned();
    let store = Arc::clone(&state.store);
    let game_id = game.id;
    let finish_result = tokio::task::spawn_blocking(move || -> Result<(), StoreError> {
        let guard = store.lock().expect("store lock poisoned");
        guard.set_game_original_path(game_id, &final_original_str)?;
        if find_rallies {
            guard.set_find_rallies(game_id)?;
        }
        guard.enqueue_job(game_id, JobKind::Ingest)?;
        Ok(())
    })
    .await;

    match finish_result {
        Ok(Ok(())) => Ok(game_id),
        Ok(Err(err)) => {
            let _ = tokio::fs::remove_dir_all(&final_dir).await;
            delete_game_best_effort(&state.store, game_id).await;
            Err(AppError::from(err))
        }
        Err(err) => {
            let _ = tokio::fs::remove_dir_all(&final_dir).await;
            delete_game_best_effort(&state.store, game_id).await;
            Err(AppError::from(err))
        }
    }
}

async fn delete_game_best_effort(store: &Arc<std::sync::Mutex<rallylog_core::Store>>, id: GameId) {
    let store = Arc::clone(store);
    let _ = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let _ = guard.delete_game(id);
    })
    .await;
}

async fn stream_video_field(
    data_dir: &Path,
    mut field: Field<'_>,
) -> Result<UploadedVideo, AppError> {
    let file_name = field.file_name().map(str::to_owned);
    let ext = file_name
        .as_deref()
        .map_or_else(|| "bin".to_owned(), sanitize_extension);
    let file_stem = file_name.as_deref().and_then(|name| {
        Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });

    let tmp_dir = data_dir.join("tmp").join(next_upload_id());
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(|e| AppError::Internal(format!("failed to create upload temp dir: {e}")))?;

    let original_path = tmp_dir.join(format!("original.{ext}"));
    let write_result: Result<u64, AppError> = async {
        let mut file = tokio::fs::File::create(&original_path)
            .await
            .map_err(|e| AppError::Internal(format!("failed to create upload file: {e}")))?;
        let mut total: u64 = 0;
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|e| AppError::BadRequest(format!("failed to read video upload: {e}")))?
        {
            total = total.saturating_add(chunk.len() as u64);
            file.write_all(&chunk)
                .await
                .map_err(|e| AppError::Internal(format!("failed to write video upload: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| AppError::Internal(format!("failed to flush video upload: {e}")))?;
        Ok(total)
    }
    .await;

    match write_result {
        Ok(bytes_written) => Ok(UploadedVideo {
            tmp_dir,
            ext,
            file_stem,
            bytes_written,
        }),
        Err(err) => {
            let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
            Err(err)
        }
    }
}

/// What the page of a game shows.
type GamePage = (Game, bool, Vec<Job>, Export, Option<Labels>);

async fn show_game(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Html<String>, AppError> {
    let found = tokio::task::spawn_blocking(move || -> Result<Option<GamePage>, StoreError> {
        let guard = state.store.lock().expect("store lock poisoned");
        let Some(game) = guard.get_game(GameId(id))? else {
            return Ok(None);
        };
        let needs_court = needs_court(&guard, &game)?;
        let jobs = guard.list_jobs(game.id)?;
        let rallies = guard.list_rallies(game.id)?;
        let guesses = guard.list_ending_guesses(game.id)?;
        drop(guard);
        let labels = Labels::load(&state, &rallies, &guesses, &jobs);
        let export = Export::load(&state, game.id, &rallies, &jobs);
        Ok(Some((game, needs_court, jobs, export, labels)))
    })
    .await??;

    let Some((game, needs_court, jobs, export, labels)) = found else {
        return Err(AppError::NotFound(format!("Game {id} not found.")));
    };

    Ok(Html(
        render_game(&game, needs_court, &jobs, &export, labels.as_ref()).into_string(),
    ))
}

#[derive(Deserialize)]
struct Rename {
    title: String,
}

async fn rename_game(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Form(form): Form<Rename>,
) -> Result<Redirect, AppError> {
    let title = form.title.trim().to_owned();
    if title.is_empty() {
        return Err(AppError::BadRequest(
            "The title cannot be empty.".to_owned(),
        ));
    }
    let store = Arc::clone(&state.store);
    let renamed = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        guard.set_game_title(GameId(id), &title)
    })
    .await?;
    match renamed {
        Err(StoreError::NotFound { .. }) => {
            Err(AppError::NotFound(format!("Game {id} not found.")))
        }
        other => {
            other?;
            Ok(Redirect::to(&format!("/games/{id}")))
        }
    }
}

fn next_upload_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos}-{seq}")
}

fn sanitize_extension(file_name: &str) -> String {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| {
            s.chars()
                .filter(char::is_ascii_alphanumeric)
                .take(10)
                .collect::<String>()
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty());
    ext.unwrap_or_else(|| "bin".to_owned())
}

const WHY_CORNERS: &str = "Without them rallylog cannot find rallies or measure your movement.";

fn is_busy(game: &GameSummary) -> bool {
    matches!(
        game.last_job,
        Some((_, JobStatus::Queued | JobStatus::Running))
    )
}

/// The video itself is ready while rallies are being searched for, so that
/// search is named.
fn status_text(last_job: Option<(JobKind, JobStatus)>) -> String {
    match last_job {
        None => "none".to_owned(),
        Some((JobKind::Ingest, JobStatus::Running)) => "preparing the video".to_owned(),
        Some((JobKind::Detect, JobStatus::Queued | JobStatus::Running)) => {
            "finding rallies".to_owned()
        }
        Some((JobKind::Detect, JobStatus::Failed)) => "done, rally search failed".to_owned(),
        Some((_, status)) => status.as_str().to_owned(),
    }
}

/// Names the games without corners, which are easy to miss in a long list.
fn render_missing_corners(games: &[GameSummary]) -> MaudHtml {
    let missing: Vec<&Game> = games
        .iter()
        .filter(|entry| entry.needs_court && !is_busy(entry))
        .map(|entry| &entry.game)
        .collect();
    if missing.is_empty() {
        return html! {};
    }
    banner(
        Tone::Warning,
        &html! {
            strong {
                (missing.len())
                @if missing.len() == 1 { " game has" } @else { " games have" }
                " no court corners: "
            }
            @for (i, game) in missing.iter().enumerate() {
                @if i > 0 { ", " }
                a href=(corners_url(game.id)) { (game.title) }
            }
            ". " (WHY_CORNERS)
        },
    )
}

fn render_upload() -> MaudHtml {
    html! {
        section {
            h2 { "Add session videos" }
            div #drop {
                svg .icon viewBox="0 0 16 16" aria-hidden="true" {
                    path d="M8 10.5v-8M4.75 5.5 8 2.25 11.25 5.5M2.25 10.5v2a1.25 1.25 0 0 0 1.25 1.25h9a1.25 1.25 0 0 0 1.25-1.25v-2" {}
                }
                p { "Drop videos here, one per game. They upload right away." }
                div {
                    input #files .hide type="file" accept="video/*" multiple;
                    label .button for="files" { "Choose videos" }
                }
                label .check {
                    input #find type="checkbox" checked;
                    span {
                        "Find rallies automatically. "
                        span .note { "Untick this for games you want to mark by hand first." }
                    }
                }
            }
            noscript { p { "Uploading needs JavaScript." } }
            ul #uploads aria-live="polite" {}
        }
    }
}

fn render_row(entry: &GameSummary) -> MaudHtml {
    let url = format!("/games/{}", entry.game.id.0);
    let count = entry.rallies.len();
    let failed = matches!(entry.last_job, Some((_, JobStatus::Failed)));
    let status = status_text(entry.last_job);
    html! {
        tr {
            td .title {
                a href=(url) data-title=(entry.game.title) { (entry.game.title) }
                span .sub { (time(&entry.game.created_at)) }
            }
            @if let Some(points) = &entry.points {
                td .result { (points.standing().word()) }
                td .n { (points.final_points().as_deref().unwrap_or("-")) }
            } @else {
                td .none { "-" }
                td .n .none { "-" }
            }
            td {
                @if is_busy(entry) {
                    span .busy { span .status { (status) } }
                } @else if failed {
                    span .badge { span .status { (status) } }
                } @else if entry.needs_court {
                    a href=(corners_url(entry.game.id)) { "Mark the court corners" }
                } @else {
                    span .status .quiet { (status) }
                }
                @if failed && entry.needs_court {
                    " " a href=(corners_url(entry.game.id)) { "Mark the court corners" }
                }
            }
            td .n .quiet .none[entry.game.duration_s.is_none()] { (duration(entry.game.duration_s)) }
            td .where {
                @if let Some(length) = entry.game.duration_s && count > 0 {
                    (timeline(&entry.rallies, length))
                }
            }
            td .none[count == 0] {
                @if count > 0 {
                    a href=(format!("{url}/summary")) { "Summary of " (count) }
                    @if entry.unchecked > 0 {
                        ", " a href=(format!("{url}/review")) { (entry.unchecked) " to check" }
                    }
                } @else {
                    span .quiet { "None yet" }
                }
            }
        }
    }
}

fn render_index(games: &[GameSummary]) -> MaudHtml {
    // The page asks for this list again until no job is left.
    let busy = games.iter().any(is_busy);
    layout(
        "Games",
        Page::Games,
        &html! {
            style { (UPLOAD_STYLE) }
            h1 .hide { "Games" }
            (render_upload())
            section #games data-busy[busy] {
                h2 { "Games" }
                @if games.is_empty() {
                    div .empty {
                        h3 { "No games uploaded yet" }
                        p { "Add a video above. rallylog makes a small copy to mark and measure rallies in." }
                    }
                } @else {
                    (render_missing_corners(games))
                    div .sheet {
                        table .games {
                            thead {
                                tr {
                                    th { "Game" }
                                    th { "Result" }
                                    th .n { "Points" }
                                    th { "Status" }
                                    th .n { "Duration" }
                                    th { "When rallies were played" }
                                    th { "Rallies" }
                                }
                            }
                            tbody { @for entry in games { (render_row(entry)) } }
                        }
                    }
                }
            }
            script { (UPLOAD_SCRIPT) }
        },
    )
}

/// What stands between the user and a video to mark.
fn render_waiting(jobs: &[Job]) -> MaudHtml {
    match jobs.iter().rfind(|job| job.kind == JobKind::Ingest) {
        Some(job) if job.status == JobStatus::Failed => banner(
            Tone::Failed,
            &html! {
                strong { "The video could not be prepared" }
                @if let Some(error) = &job.error { p .error { (error) } }
                p { "Check that the file plays on your computer, then upload it again." }
            },
        ),
        _ => banner(
            Tone::Info,
            &html! {
                strong { "The video is being prepared. " }
                "Load the page again in a while to mark its rallies."
            },
        ),
    }
}

fn render_details(game: &Game) -> MaudHtml {
    html! {
        section {
            h2 { "Details" }
            div .sheet .pad .stack {
                form method="post" action=(format!("/games/{}/title", game.id.0)) {
                    label for="title" { "Title" }
                    div .row .rename {
                        input #title type="text" name="title" value=(game.title) required;
                        button type="submit" { "Rename" }
                    }
                }
                dl .meta {
                    dt { "Added" }
                    dd { (time(&game.created_at)) }
                    dt { "Duration" }
                    dd { (duration(game.duration_s)) }
                    dt { "Uploaded file" }
                    dd { code { (game.original_path) } }
                    dt { "Small copy" }
                    dd {
                        @if let Some(proxy) = &game.proxy_path { code { (proxy) } } @else { "-" }
                    }
                }
            }
        }
    }
}

fn job_name(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Ingest => "Prepare the video",
        JobKind::Detect => "Find rallies",
        JobKind::Export => "Make the files",
        JobKind::Label => "Ask Gemini",
    }
}

fn render_jobs(jobs: &[Job]) -> MaudHtml {
    html! {
        section {
            h2 { "Jobs" }
            @if jobs.is_empty() {
                p .note { "No jobs." }
            } @else {
                div .sheet {
                    table {
                        thead {
                            tr { th { "Job" } th { "Status" } th { "Error" } th { "Updated" } }
                        }
                        tbody {
                            @for job in jobs {
                                tr {
                                    td { (job_name(job.kind)) }
                                    td {
                                        @match job.status {
                                            JobStatus::Failed => span .badge { span .status { (job.status.as_str()) } },
                                            JobStatus::Running => span .busy { span .status { (job.status.as_str()) } },
                                            _ => span .status { (job.status.as_str()) },
                                        }
                                    }
                                    td {
                                        @if let Some(err) = &job.error {
                                            span .error { (err) }
                                        } @else {
                                            "-"
                                        }
                                    }
                                    td { (time(&job.updated_at)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_game(
    game: &Game,
    needs_court: bool,
    jobs: &[Job],
    export: &Export,
    labels: Option<&Labels>,
) -> MaudHtml {
    layout(
        &game.title,
        Page::Game,
        &html! {
            (crumbs(&[("/", "Games")], &game.title))
            div .head {
                h1 { (game.title) }
                @if game.proxy_path.is_some() {
                    div .row {
                        a .button href=(format!("/games/{}/summary", game.id.0)) { "Summary" }
                        a .button .primary href=(format!("/games/{}/review", game.id.0)) { "Mark rallies" }
                    }
                }
            }
            @if game.proxy_path.is_some() {
                @if needs_court {
                    (banner(Tone::Warning, &html! {
                        strong { "This game has no court corners. " }
                        (WHY_CORNERS) " "
                        a href=(corners_url(game.id)) { "Mark the court corners" }
                    }))
                }
                (export.render(game))
                @if let Some(labels) = labels { (labels.render(game.id)) }
            } @else {
                (render_waiting(jobs))
            }
            (render_details(game))
            (render_jobs(jobs))
        },
    )
}

fn render_error(heading: &str, message: &str) -> MaudHtml {
    layout(
        heading,
        Page::Game,
        &html! {
            div .empty {
                h1 { (heading) }
                p { (message) }
                a .button .primary href="/" { "Go to games" }
            }
        },
    )
}
