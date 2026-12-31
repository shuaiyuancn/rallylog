//! Files made of the confirmed rallies: one video without the breaks, and one
//! clip for each rally.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html as MaudHtml, html};
use rallylog_core::{Game, GameId, Job, JobKind, JobStatus, Rally, StoreError};
use serde::Serialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::AppState;
use crate::ui::{Tone, banner};
use crate::web::AppError;

const VIDEO: &str = "rallies.mp4";
const CLIPS: &str = "clips.zip";
/// The start and end of the rallies that the files were made of.
const TIMES: &str = "times.json";

/// Loads the page again. A refresh header would only jump to `#export`.
const RELOAD: MaudHtml =
    MaudHtml::from_already_escaped_const("setTimeout(() => location.reload(), 3000);");

/// What the page of a game says about its export.
pub(crate) struct Export {
    rallies: usize,
    job: Option<Job>,
    /// Sizes in bytes of the video and the clips, if they have been made.
    files: Option<(u64, u64)>,
    /// The rallies have changed since the files were made.
    outdated: bool,
}

fn directory(state: &AppState, game: GameId) -> PathBuf {
    let games = state.data_dir.join("games");
    games.join(game.0.to_string()).join("export")
}

fn times(rallies: &[Rally]) -> Vec<(f64, f64)> {
    rallies.iter().map(|r| (r.start_s, r.end_s)).collect()
}

impl Export {
    pub(crate) fn load(state: &AppState, game: GameId, rallies: &[Rally], jobs: &[Job]) -> Self {
        let directory = directory(state, game);
        let size = |name| Some(fs::metadata(directory.join(name)).ok()?.len());
        let made_of: Option<Vec<(f64, f64)>> = fs::read(directory.join(TIMES))
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok());
        Self {
            rallies: rallies.len(),
            job: jobs.iter().rfind(|j| j.kind == JobKind::Export).cloned(),
            files: size(VIDEO).zip(size(CLIPS)),
            outdated: made_of.is_none_or(|made_of| made_of != times(rallies)),
        }
    }

    fn is_busy(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
    }

    pub(crate) fn render(&self, game: &Game) -> MaudHtml {
        let url = format!("/games/{}/export", game.id.0);
        html! {
            section #export {
                h2 { "Download rallies" }
                @if self.is_busy() {
                    script { (RELOAD) }
                    p .busy role="status" { "Making the files. This page shows them when they are ready." }
                } @else {
                    @if let Some(error) = self.job.as_ref().and_then(|job| job.error.as_ref()) {
                        (banner(Tone::Failed, &html! { strong { "The files could not be made" } p .error { (error) } }))
                    }
                    @if let Some((video, clips)) = self.files {
                        ul .links {
                            li { a href=(format!("{url}/{VIDEO}")) { "One video without the breaks" } " " span .sub { (megabytes(video)) } }
                            li { a href=(format!("{url}/{CLIPS}")) { "One clip for each rally, in a zip file" } " " span .sub { (megabytes(clips)) } }
                        }
                        @if self.outdated && self.rallies > 0 {
                            (banner(Tone::Warning, &html! { "The rallies have changed since these files were made." }))
                        }
                    }
                    @if self.rallies > 0 {
                        p {
                            a href=(format!("{url}/times.json")) { "Rally times" }
                            " to drop on the session splitter, which cuts the rallies out of the original recordings"
                        }
                    }
                    @if self.rallies == 0 {
                        p .note { "Mark or confirm some rallies first." }
                    } @else if self.files.is_none() || self.outdated {
                        form method="post" action=(url) {
                            div {
                                button type="submit" { "Make files of the " (self.rallies) " confirmed rallies" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// Queues a job that makes the files.
pub(crate) async fn start(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
) -> Result<Redirect, AppError> {
    let store = Arc::clone(&state.store);
    tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let id = GameId(id);
        if guard.get_game(id)?.is_none() {
            return Err(AppError::NotFound(format!("Game {} not found.", id.0)));
        }
        if guard.list_rallies(id)?.is_empty() {
            return Err(AppError::BadRequest(
                "This game has no confirmed rallies.".to_owned(),
            ));
        }
        // One that is already running may have read other rallies.
        let waiting = guard
            .list_jobs(id)?
            .iter()
            .any(|job| job.kind == JobKind::Export && job.status == JobStatus::Queued);
        if !waiting {
            guard.enqueue_job(id, JobKind::Export)?;
        }
        Ok(())
    })
    .await??;
    Ok(Redirect::to(&format!("/games/{id}#export")))
}

pub(crate) async fn download(
    State(state): State<AppState>,
    UrlPath((id, name)): UrlPath<(i64, String)>,
    request: Request,
) -> Result<Response, AppError> {
    let missing = || AppError::NotFound("There is no such file.".to_owned());
    let label = match name.as_str() {
        VIDEO => "rallies.mp4",
        CLIPS => "clips.zip",
        _ => return Err(missing()),
    };
    let store = Arc::clone(&state.store);
    let game = tokio::task::spawn_blocking(move || -> Result<_, StoreError> {
        let guard = store.lock().expect("store lock poisoned");
        guard.get_game(GameId(id))
    })
    .await??
    .ok_or_else(missing)?;

    let file = directory(&state, game.id).join(&name);
    if !file.is_file() {
        return Err(missing());
    }
    let Ok(response) = ServeFile::new(file).oneshot(request).await;
    let mut response = response.into_response();
    let name = format!("{} {label}", game.title);
    response
        .headers_mut()
        .insert(header::CONTENT_DISPOSITION, attachment(&name));
    Ok(response)
}

/// The confirmed rallies, in the form that the session splitter reads.
#[derive(Serialize)]
struct RallyTimes {
    format: &'static str,
    version: u32,
    title: String,
    /// The parts of the recordings that the video was made of, as the splitter
    /// wrote them.
    source: Option<String>,
    /// In seconds of the uploaded video.
    rallies: Vec<RallyTime>,
}

#[derive(Serialize)]
struct RallyTime {
    start_s: f64,
    end_s: f64,
}

pub(crate) async fn rally_times(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
) -> Result<Response, AppError> {
    let times = tokio::task::spawn_blocking(move || {
        let (game, rallies) = {
            let guard = state.store.lock().expect("store lock poisoned");
            let game = guard
                .get_game(GameId(id))?
                .ok_or_else(|| AppError::NotFound(format!("Game {id} not found.")))?;
            let rallies = guard.list_rallies(game.id)?;
            (game, rallies)
        };
        let source = game.proxy_path.as_ref().and_then(|proxy| {
            rallylog_media::probe(Path::new(proxy))
                .inspect_err(|err| tracing::warn!(id, %err, "cannot read the video's tags"))
                .ok()?
                .comment
        });
        Ok::<_, AppError>(RallyTimes {
            format: "rallylog-rallies",
            version: 1,
            title: game.title,
            source,
            rallies: rallies
                .iter()
                .map(|r| RallyTime {
                    start_s: r.start_s,
                    end_s: r.end_s,
                })
                .collect(),
        })
    })
    .await??;
    let name = attachment(&format!("{} rally times.json", times.title));
    Ok(([(header::CONTENT_DISPOSITION, name)], Json(times)).into_response())
}

/// Makes the browser save the file under this name.
fn attachment(name: &str) -> HeaderValue {
    use std::fmt::Write;

    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}"))
        .expect("only plain ASCII is left")
}

/// Makes the files. The old ones stay until the new ones are complete.
pub(crate) fn make(state: &AppState, game: &Game) -> Result<(), String> {
    let proxy = game.proxy_path.as_ref().ok_or("the video is not ready")?;
    let ranges = {
        let store = state.store.lock().expect("store lock poisoned");
        times(&store.list_rallies(game.id).map_err(|e| e.to_string())?)
    };
    if ranges.is_empty() {
        return Err("there are no confirmed rallies".to_owned());
    }

    let done = directory(state, game.id);
    let work = done.with_extension("new");
    remove(&work)?;
    let result = fill(&work, Path::new(proxy), &ranges).and_then(|()| {
        remove(&done)?;
        fs::rename(&work, &done).map_err(|e| e.to_string())
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&work);
    }
    result
}

fn remove(directory: &Path) -> Result<(), String> {
    match fs::remove_dir_all(directory) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.to_string()),
        _ => Ok(()),
    }
}

fn fill(directory: &Path, proxy: &Path, ranges: &[(f64, f64)]) -> Result<(), String> {
    let parts = directory.join("parts");
    fs::create_dir_all(&parts).map_err(|e| e.to_string())?;
    rallylog_media::cut(proxy, ranges, &directory.join(VIDEO), &parts)
        .map_err(|e| e.to_string())?;
    pack(&parts, ranges, &directory.join(CLIPS)).map_err(|e| e.to_string())?;
    fs::remove_dir_all(&parts).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec(ranges).map_err(|e| e.to_string())?;
    fs::write(directory.join(TIMES), json).map_err(|e| e.to_string())
}

fn pack(parts: &Path, ranges: &[(f64, f64)], output: &Path) -> io::Result<()> {
    let mut zip = ZipWriter::new(File::create(output)?);
    // Video does not get smaller.
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (number, (start, _)) in (1..).zip(ranges) {
        zip.start_file(clip_name(number, *start), options)?;
        let mut part = File::open(parts.join(format!("{number:03}.mp4")))?;
        io::copy(&mut part, &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

/// Names sort in playing order, and say where in the game the rally starts.
fn clip_name(number: u32, start_s: f64) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "times in a video are small and not negative"
    )]
    let start = start_s as u64;
    format!("Rally {number:03} at {}m{:02}s.mp4", start / 60, start % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_sort_in_order() {
        assert_eq!(clip_name(7, 125.9), "Rally 007 at 2m05s.mp4");
        assert_eq!(
            attachment("Tue \"a\"/é.mp4"),
            "attachment; filename*=UTF-8''Tue%20%22a%22%2F%C3%A9.mp4"
        );
    }
}
