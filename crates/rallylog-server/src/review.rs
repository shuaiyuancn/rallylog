//! The page where the user marks rallies by hand, and the requests it makes.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use maud::{Html as MaudHtml, html};
use rallylog_core::{Ending, Game, GameId, NewRally, Rally, Store, StoreError};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::AppState;
use crate::ui::{Page, crumbs, layout};
use crate::web::AppError;

const STYLE: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/review.css"));
const SCRIPT: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/review.js"));

/// Marks closer than this are the same mark. The page rounds to milliseconds.
const SAME_MARK_S: f64 = 0.000_5;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Mark {
    start_s: f64,
    end_s: f64,
    #[serde(default)]
    ending: Option<Ending>,
}

/// An edit made in the browser. `before` is what the page believes is stored,
/// so a page left open in another tab cannot overwrite newer marks.
#[derive(Debug, Deserialize)]
pub(crate) struct SaveMarks {
    before: Vec<Mark>,
    after: Vec<Mark>,
}

pub(crate) enum ApiError {
    NotFound,
    Invalid(&'static str),
    /// Like `Invalid`, with a reason that names what is wrong.
    Refused(String),
    Conflict,
    Internal(String),
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<tokio::task::JoinError> for ApiError {
    fn from(err: tokio::task::JoinError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => (StatusCode::NOT_FOUND, "not found").into_response(),
            Self::Invalid(why) => (StatusCode::BAD_REQUEST, why).into_response(),
            Self::Refused(why) => (StatusCode::BAD_REQUEST, why).into_response(),
            Self::Conflict => {
                (StatusCode::CONFLICT, "the marks were changed elsewhere").into_response()
            }
            Self::Internal(err) => {
                tracing::error!(error = %err, "rally request failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

async fn load_game(state: &AppState, id: i64) -> Result<Game, AppError> {
    let store = Arc::clone(&state.store);
    tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        guard.get_game(GameId(id))
    })
    .await??
    .ok_or_else(|| AppError::NotFound(format!("Game {id} not found.")))
}

pub(crate) async fn video(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    request: Request,
) -> Result<Response, AppError> {
    let proxy = load_game(&state, id)
        .await?
        .proxy_path
        .ok_or_else(|| AppError::NotFound("The video is not ready yet.".to_owned()))?;
    let Ok(response) = ServeFile::new(proxy).oneshot(request).await;
    let mut response = response.into_response();
    if response.status().is_success() {
        // The file keeps the extension it was uploaded with, which may be .mov.
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    }
    Ok(response)
}

pub(crate) async fn list_rallies(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Mark>>, ApiError> {
    let store = Arc::clone(&state.store);
    let rallies = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        stored_rallies(&guard, GameId(id))
    })
    .await??;
    Ok(Json(
        rallies
            .iter()
            .map(|r| Mark {
                start_s: r.start_s,
                end_s: r.end_s,
                ending: r.ending,
            })
            .collect(),
    ))
}

pub(crate) async fn save_rallies(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(edit): Json<SaveMarks>,
) -> Result<StatusCode, ApiError> {
    check(&edit.after).map_err(ApiError::Invalid)?;
    let store = Arc::clone(&state.store);
    tokio::task::spawn_blocking(move || {
        // Held from the comparison to the write, so no other edit gets between.
        let guard = store.lock().expect("store lock poisoned");
        let stored = stored_rallies(&guard, GameId(id))?;
        if same(&stored, &edit.after) {
            // A retry after the answer to the first attempt was lost.
            return Ok(StatusCode::NO_CONTENT);
        }
        if !same(&stored, &edit.before) {
            return Err(ApiError::Conflict);
        }
        guard.insert_rallies(GameId(id), &merge(&stored, &edit.after))?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

fn stored_rallies(store: &Store, id: GameId) -> Result<Vec<Rally>, ApiError> {
    if store.get_game(id)?.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(store.list_rallies(id)?)
}

fn check(marks: &[Mark]) -> Result<(), &'static str> {
    // Written so that NaN fails too.
    if !marks
        .iter()
        .all(|m| m.start_s >= 0.0 && m.end_s > m.start_s)
    {
        return Err("a rally has to end after it starts");
    }
    if marks.windows(2).any(|w| w[1].start_s < w[0].end_s) {
        return Err("rallies have to be in order and cannot overlap");
    }
    Ok(())
}

fn is_at(rally: &Rally, mark: &Mark) -> bool {
    (rally.start_s - mark.start_s).abs() < SAME_MARK_S
        && (rally.end_s - mark.end_s).abs() < SAME_MARK_S
}

fn same(stored: &[Rally], marks: &[Mark]) -> bool {
    stored.len() == marks.len()
        && stored
            .iter()
            .zip(marks)
            .all(|(r, m)| is_at(r, m) && r.ending == m.ending)
}

/// Numbers the marks. A rally whose times did not change keeps its labels.
fn merge(stored: &[Rally], marks: &[Mark]) -> Vec<NewRally> {
    (1..)
        .zip(marks)
        .map(|(index, mark)| {
            let old = stored.iter().find(|r| is_at(r, mark));
            NewRally {
                index,
                start_s: mark.start_s,
                end_s: mark.end_s,
                server: old.and_then(|r| r.server),
                serve_court: old.and_then(|r| r.serve_court),
                outcome: old.and_then(|r| r.outcome),
                ending: mark.ending,
            }
        })
        .collect()
}

fn button(action: &str, label: &str, key: &str) -> MaudHtml {
    html! { button type="button" data-action=(action) { (label) " " kbd { (key) } } }
}

fn main_button(action: &str, label: &str, key: &str) -> MaudHtml {
    html! { button .primary type="button" data-action=(action) { (label) " " kbd { (key) } } }
}

fn marking_controls() -> MaudHtml {
    html! {
        div .controls {
            span .name { "Mark" }
            div .row {
                (main_button("start", "Rally starts", "S"))
                (button("end", "Rally ends", "E"))
                (button("split", "Split here", "X"))
                (button("undo", "Undo", "Ctrl+Z"))
            }
        }
        div .controls {
            span .name { "Selected rally" }
            div .row {
                (button("replay", "Replay", "Enter"))
                (button("set-start", "Start here", "["))
                (button("set-end", "End here", "]"))
                (button("merge", "Join with next", "M"))
                (button("remove", "Delete", "Del"))
            }
        }
    }
}

fn ending_buttons() -> MaudHtml {
    html! {
        div #ending .controls {
            span .name { "You won it" }
            div .row {
                (button("end-winner", "My winner", "1"))
                (button("end-their_mistake", "Their mistake", "2"))
            }
            span .name { "You lost it" }
            div .row {
                (button("end-their_winner", "Their winner", "3"))
                (button("end-net", "I hit the net", "4"))
                (button("end-out", "I hit it out", "5"))
            }
            span .name { "Neither" }
            div .row {
                (button("end-let", "Replayed", "6"))
                (button("end-none", "No answer", "0"))
            }
        }
        div #guessing .controls hidden {
            span .name { "Gemini" }
            div .row {
                span #guess {}
                (button("accept-guess", "Correct", "G"))
            }
        }
    }
}

fn suggestion_controls() -> MaudHtml {
    html! {
        div #answering .controls hidden {
            span .name { "Suggestion" }
            div .row {
                (main_button("confirm", "Correct", "Y"))
                (button("reject", "Not a rally", "N"))
                (button("next", "Next", "J"))
                label {
                    "At least "
                    select #at-least {
                        @for percent in [95, 90, 85, 80, 70] {
                            option value=(percent) selected[percent == 90] { (percent) "%" }
                        }
                    }
                }
                button #confirm-all type="button" data-action="confirm-all" {}
            }
        }
    }
}

fn lines() -> MaudHtml {
    html! {
        div .lines {
            span .sub { "Whole game" }
            div #whole .strip title="The whole game. Click to jump." {}
            span .sub { "This minute" }
            div #near .strip title="One minute around the current position. Click to jump." {}
            div .legend {
                span { span .key .rally {} "Rally" }
                span { span .key .chosen {} "Selected" }
                span { span .key .suggestion {} "Suggested, not checked" }
                span { span .key .open {} "Started, no end yet" }
            }
        }
    }
}

fn hints() -> MaudHtml {
    html! {
        details .keys {
            summary { "More keys" }
            dl {
                dt { kbd { "1" } " to " kbd { "6" } }
                dd { "Say how the selected rally ended, and go to the next one without an answer. On a suggestion they also confirm it." }
                dt { kbd { "T" } }
                dd { "Play the end of the next rally without an answer" }
                dt { kbd { "←" } " " kbd { "→" } }
                dd { "Move 5 seconds. With Shift 1 second, with Ctrl 1 minute." }
                dt { kbd { "," } " " kbd { "." } }
                dd { "Move one frame" }
                dt { kbd { "↑" } " " kbd { "↓" } }
                dd { "Change the speed" }
            }
        }
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Html<String>, AppError> {
    let game = load_game(&state, id).await?;
    let game_url = format!("/games/{id}");
    if game.proxy_path.is_none() {
        return Err(AppError::NotFound(
            "The video is not ready yet. Try again when its job is done.".to_owned(),
        ));
    }

    let body = html! {
        style { (STYLE) }
        div .head {
            div {
                (crumbs(&[("/", "Games"), (&game_url, &game.title)], "Mark rallies"))
                h1 .hide { "Mark rallies: " (game.title) }
            }
            div .row {
                a .button href=(format!("{game_url}#export")) { "Download the rallies" }
                a .button href=(format!("{game_url}/summary")) { "Summary" }
            }
        }
        div #review data-game=(game_url) {
            div .player {
                div .screen {
                    video #video src=(format!("{game_url}/video")) preload="auto" playsinline {}
                    div #court hidden {
                        svg viewBox="0 0 1 1" preserveAspectRatio="none" { polygon {} }
                        @for corner in ["near_left", "near_right", "net_right", "net_left"] {
                            button type="button" data-corner=(corner) aria-label=(corner.replace('_', " ")) {}
                        }
                    }
                }
                div #marking .row hidden {
                    span {
                        "Drag the dots to the corners of the near half: two on the baseline, "
                        "and two on the floor where the outer sidelines meet the net."
                    }
                    button .primary type="button" data-action="save-court" { "Find rallies" }
                    button type="button" data-action="cancel-court" { "Cancel" }
                }
                div .now {
                    (button("play", "Play or pause", "Space"))
                    strong #time { "0:00.0" }
                    span #speed { "1×" }
                    span #message role="status" {}
                    span #saved role="status" { "Loading" }
                }
                (lines())
                div .tools {
                    (suggestion_controls())
                    (marking_controls())
                    (ending_buttons())
                    div .controls {
                        span .name { "Court" }
                        div .row {
                            button #mark-court type="button" data-action="mark-court" disabled { "Suggest rallies" }
                            span #searching .note role="status" {}
                        }
                    }
                }
                (hints())
            }
            div .marks {
                h2 { span #count { "0" } " rallies" }
                p #left .hint {}
                ol #list {}
            }
        }
        script { (SCRIPT) }
    };
    Ok(Html(
        layout(
            &format!("Mark rallies: {}", game.title),
            Page::Review,
            &body,
        )
        .into_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(start_s: f64, end_s: f64) -> Mark {
        Mark {
            start_s,
            end_s,
            ending: None,
        }
    }

    #[test]
    fn marks_must_be_ordered_and_apart() {
        assert!(check(&[]).is_ok());
        assert!(check(&[mark(0.0, 5.0), mark(5.0, 9.0)]).is_ok());
        assert!(check(&[mark(5.0, 5.0)]).is_err());
        assert!(check(&[mark(-1.0, 5.0)]).is_err());
        assert!(check(&[mark(f64::NAN, 5.0)]).is_err());
        assert!(check(&[mark(0.0, 5.0), mark(4.0, 9.0)]).is_err());
        assert!(check(&[mark(6.0, 9.0), mark(0.0, 5.0)]).is_err());
    }
}
