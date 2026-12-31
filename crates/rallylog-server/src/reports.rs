//! Reports on how the player plays and what to work on.
//!
//! Somebody outside rallylog watches the lost points and writes the text. The
//! instructions are in `.claude/skills/analyse-play`. rallylog hands out the
//! material, does all the counting, and follows up what earlier reports said
//! to work on.

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{Html, Redirect};
use maud::{Html as MaudHtml, html};
use rallylog_core::{
    Ending, Flank, FocusId, FocusPoint, Game, GameId, Loss, Outcome, Report, ReportId, Side, Store,
    StoreError, Went,
};
use rallylog_detect::FPS;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::measure::{Measure, Played, Rate, Verdict, When, verdict};
use crate::movement::Track;
use crate::review::ApiError;
use crate::suggest::{missing, with_store};
use crate::summary::{Rally, Stats, chosen, clock, rallies, track};
use crate::ui::{Page, Tone, banner, crumbs, layout, time};
use crate::web::AppError;

const STYLE: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/reports.css"));
/// A detail belongs to a rally that ends within this many seconds of it.
const SAME_END_S: f64 = 1.0;
/// Seconds between the places in the material.
const STEP_S: f64 = 0.5;

// ---- What a report is made of

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Basis {
    Measured,
    Watched,
    Coaching,
}

impl Basis {
    const fn words(self) -> &'static str {
        match self {
            Self::Measured => "Measured by rallylog",
            Self::Watched => "Seen in the video",
            Self::Coaching => "General coaching",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Clip {
    game: i64,
    start_s: f64,
    end_s: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Finding {
    text: String,
    basis: Basis,
    #[serde(default)]
    clips: Vec<Clip>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewReport {
    title: String,
    summary: String,
    games: Vec<i64>,
    #[serde(default)]
    findings: Vec<Finding>,
    #[serde(default)]
    focus: Vec<NewFocus>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewFocus {
    title: String,
    advice: String,
    measure: Measure,
    #[serde(default)]
    clips: Vec<Clip>,
}

/// A game as it was when the report was written.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Covered {
    id: i64,
    title: String,
    /// Such as "You won 21–17". `None` without a score, and then the game does
    /// not count for the measures.
    score: Option<String>,
}

/// What became of a focus point of an earlier report.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FollowUp {
    focus: i64,
    title: String,
    measure: Measure,
    before: Rate,
    now: Rate,
    verdict: Verdict,
}

/// The stored part of a report.
#[derive(Debug, Serialize, Deserialize)]
struct Content {
    summary: String,
    games: Vec<Covered>,
    follow_ups: Vec<FollowUp>,
    findings: Vec<Finding>,
    lost: u32,
    /// How many of the lost points nobody could read.
    unclear: u32,
}

/// The stored part of a focus point.
#[derive(Debug, Serialize, Deserialize)]
struct Focus {
    advice: String,
    measure: Measure,
    clips: Vec<Clip>,
    before: Rate,
}

fn read<T: DeserializeOwned>(json: &str) -> Result<T, StoreError> {
    serde_json::from_str(json).map_err(|err| StoreError::InvalidValue {
        column: "content",
        value: err.to_string(),
    })
}

fn write<T: Serialize>(content: &T) -> Result<String, ApiError> {
    serde_json::to_string(content).map_err(|err| ApiError::Internal(err.to_string()))
}

// ---- Games

/// A game with all that a report needs to know about it.
struct Log {
    game: Game,
    rallies: Vec<Rally>,
    track: Option<Track>,
    stats: Option<Stats>,
    losses: Vec<Loss>,
}

impl Log {
    fn load(store: &Store, game: Game) -> Result<Self, StoreError> {
        let rallies = rallies(store, game.id)?;
        let track = track(store, game.id)?;
        Ok(Self {
            stats: Stats::new(&rallies, track.as_ref()),
            losses: store.list_losses(game.id)?,
            game,
            rallies,
            track,
        })
    }

    fn score(&self) -> Option<String> {
        let points = self.stats.as_ref()?.points()?;
        points.final_points()?;
        let (label, score) = points.score();
        Some(format!("{label} {score}"))
    }

    fn outcome(&self, i: usize) -> Option<Outcome> {
        Some(self.stats.as_ref()?.points()?.scored(i).outcome)
    }

    /// The rallies that lost a point. None in a game without a score.
    fn lost(&self) -> impl Iterator<Item = &Rally> {
        let scored = self.score().is_some();
        self.rallies
            .iter()
            .enumerate()
            .filter(move |(i, _)| scored && self.outcome(*i) == Some(Outcome::Lost))
            .map(|(_, rally)| rally)
    }

    /// How the point was lost. The user's own answer wins over what the writer
    /// of a report saw.
    fn loss(&self, rally: &Rally) -> Option<(Went, Option<Flank>)> {
        let off = |loss: &&Loss| (loss.end_s - rally.end_s).abs();
        let seen = self
            .losses
            .iter()
            .filter(|loss| off(loss) <= SAME_END_S)
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .map(|loss| (loss.went, loss.side));
        let own = match rally.ending {
            Some(Ending::Net) => Went::Net,
            Some(Ending::Out) => Went::Out,
            Some(Ending::TheirWinner) => {
                return seen.map(|(went, side)| match went {
                    Went::Net | Went::Out => (Went::Unclear, None),
                    went => (went, side),
                });
            }
            _ => return seen,
        };
        let side = seen
            .filter(|(went, _)| *went == own)
            .and_then(|(_, side)| side);
        Some((own, side))
    }

    /// The lost points nobody has looked at.
    fn unseen(&self) -> Vec<&Rally> {
        self.lost()
            .filter(|rally| self.loss(rally).is_none())
            .collect()
    }

    /// The points that count for the measures.
    fn played(&self) -> Vec<Played> {
        if self.score().is_none() {
            return Vec::new();
        }
        let Some(points) = self.stats.as_ref().and_then(Stats::points) else {
            return Vec::new();
        };
        self.rallies
            .iter()
            .enumerate()
            .filter_map(|(i, rally)| {
                let scored = points.scored(i);
                let lost = match scored.outcome {
                    Outcome::Won => None,
                    Outcome::Lost => Some(self.loss(rally).unwrap_or((Went::Unclear, None))),
                    Outcome::Let | Outcome::Unknown => return None,
                };
                Some(Played {
                    when: match scored.server {
                        Side::Near => When::Serving,
                        Side::Far => When::Receiving,
                    },
                    length_s: rally.length(),
                    lost,
                })
            })
            .collect()
    }

    fn covered(&self) -> Covered {
        Covered {
            id: self.game.id.0,
            title: self.game.title.clone(),
            score: self.score(),
        }
    }
}

fn load(store: &Store, ids: &[i64]) -> Result<Vec<Log>, ApiError> {
    ids.iter()
        .map(|&id| {
            let game = store
                .get_game(GameId(id))?
                .ok_or_else(|| ApiError::Refused(format!("there is no game {id}")))?;
            Ok(Log::load(store, game)?)
        })
        .collect()
}

/// The games with rallies that no report covers yet, the oldest first.
fn uncovered(store: &Store, reports: &[Report]) -> Result<Vec<Game>, StoreError> {
    let covered: HashSet<GameId> = reports.iter().flat_map(|r| r.games.clone()).collect();
    let mut games = Vec::new();
    for game in store.list_games()?.into_iter().rev() {
        if !covered.contains(&game.id) && !rallies(store, game.id)?.is_empty() {
            games.push(game);
        }
    }
    Ok(games)
}

/// Checks the open focus points against these games. A game that a focus point
/// was drawn from says nothing about what came after it.
fn follow_ups(
    points: &[FocusPoint],
    reports: &[Report],
    logs: &[Log],
) -> Result<Vec<FollowUp>, StoreError> {
    points
        .iter()
        .filter(|point| point.closed_at.is_none())
        .map(|point| {
            let focus: Focus = read(&point.content)?;
            let source = reports.iter().find(|r| r.id == point.report_id);
            let played: Vec<Played> = logs
                .iter()
                .filter(|log| source.is_none_or(|r| !r.games.contains(&log.game.id)))
                .flat_map(Log::played)
                .collect();
            let now = focus.measure.rate(&played);
            Ok(FollowUp {
                focus: point.id.0,
                title: point.title.clone(),
                measure: focus.measure,
                before: focus.before,
                now,
                verdict: verdict(focus.before, now),
            })
        })
        .collect()
}

// ---- For the writer

#[derive(Debug, Serialize)]
pub(crate) struct Material {
    games: Vec<GameMaterial>,
    /// How the open focus points stand in these games. Only right once no lost
    /// point is without a detail.
    follow_ups: Vec<FollowUp>,
}

#[derive(Debug, Serialize)]
struct GameMaterial {
    #[serde(flatten)]
    game: Covered,
    uploaded_at: String,
    /// The ends of the lost points that still need a detail.
    lost_without_detail: Vec<f64>,
    rallies: Vec<RallyMaterial>,
}

#[derive(Debug, Serialize)]
struct RallyMaterial {
    start_s: f64,
    end_s: f64,
    /// Nobody has checked its times.
    suggested: bool,
    when: Option<When>,
    outcome: Option<&'static str>,
    sure: bool,
    /// The user's own answer.
    ending: Option<Ending>,
    went: Option<Went>,
    side: Option<Flank>,
    /// Every half second, metres from the left sideline and from the baseline.
    path: Vec<Option<[f64; 2]>>,
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "times are positive and short"
)]
fn path(track: &Track, rally: &Rally) -> Vec<Option<[f64; 2]>> {
    let frame = |s: f64| (s * FPS).round() as usize;
    track
        .iter()
        .take(frame(rally.end_s) + 1)
        .skip(frame(rally.start_s))
        .step_by(frame(STEP_S))
        .copied()
        .collect()
}

fn game_material(log: &Log) -> GameMaterial {
    let points = log.stats.as_ref().and_then(Stats::points);
    GameMaterial {
        game: log.covered(),
        uploaded_at: log.game.created_at.clone(),
        lost_without_detail: log.unseen().iter().map(|r| r.end_s).collect(),
        rallies: log
            .rallies
            .iter()
            .enumerate()
            .map(|(i, rally)| {
                let scored = points.map(|points| points.scored(i));
                let loss = scored
                    .filter(|s| s.outcome == Outcome::Lost)
                    .and_then(|_| log.loss(rally));
                RallyMaterial {
                    start_s: rally.start_s,
                    end_s: rally.end_s,
                    suggested: rally.suggested,
                    when: scored.map(|s| match s.server {
                        Side::Near => When::Serving,
                        Side::Far => When::Receiving,
                    }),
                    outcome: scored.map(|s| s.outcome.as_str()),
                    sure: scored.is_some_and(|s| s.sure),
                    ending: rally.ending,
                    went: loss.map(|(went, _)| went),
                    side: loss.and_then(|(_, side)| side),
                    path: log
                        .track
                        .as_ref()
                        .map_or_default(|track| path(track, rally)),
                }
            })
            .collect(),
    }
}

pub(crate) async fn material(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Material>, ApiError> {
    with_store(&state, move |store| {
        let reports = store.list_reports()?;
        let ids = match chosen(query.as_deref()) {
            Some(ids) => ids,
            None => uncovered(store, &reports)?.iter().map(|g| g.id.0).collect(),
        };
        let logs = load(store, &ids)?;
        Ok(Json(Material {
            games: logs.iter().map(game_material).collect(),
            follow_ups: follow_ups(&store.list_focus_points()?, &reports, &logs)?,
        }))
    })
    .await
}

/// Replaces the details of all lost points of a game.
pub(crate) async fn save_losses(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(losses): Json<Vec<Loss>>,
) -> Result<StatusCode, ApiError> {
    with_store(&state, move |store| {
        let game = store.get_game(GameId(id))?.ok_or(ApiError::NotFound)?;
        let log = Log::load(store, game)?;
        let mut ends = HashSet::new();
        for loss in &losses {
            let known = log
                .lost()
                .find(|rally| (rally.end_s - loss.end_s).abs() <= SAME_END_S);
            let Some(rally) = known else {
                return Err(ApiError::Refused(format!(
                    "no lost point ends at {} s",
                    loss.end_s
                )));
            };
            if !ends.insert(rally.end_s.to_bits()) {
                return Err(ApiError::Refused(format!(
                    "the point that ends at {} s is there twice",
                    rally.end_s
                )));
            }
        }
        store.replace_losses(GameId(id), &losses)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Debug, Serialize)]
pub(crate) struct Created {
    id: i64,
    url: String,
}

impl NewReport {
    /// What is wrong with it, as far as it can be told without the games.
    fn check(&self) -> Result<(), ApiError> {
        let empty = |s: &String| s.trim().is_empty();
        if empty(&self.title)
            || empty(&self.summary)
            || self.findings.iter().any(|f| empty(&f.text))
            || self
                .focus
                .iter()
                .any(|f| empty(&f.title) || empty(&f.advice))
        {
            return Err(ApiError::Invalid("a title or a text is empty"));
        }
        if self.games.is_empty() {
            return Err(ApiError::Invalid("a report needs at least one game"));
        }
        let mut known = HashSet::new();
        if let Some(twice) = self.games.iter().find(|id| !known.insert(**id)) {
            return Err(ApiError::Refused(format!("game {twice} is there twice")));
        }
        for focus in &self.focus {
            focus
                .measure
                .check()
                .map_err(|why| ApiError::Refused(format!("{}: {why}", focus.title)))?;
        }
        let clips = self.findings.iter().flat_map(|f| &f.clips);
        for clip in clips.chain(self.focus.iter().flat_map(|f| &f.clips)) {
            if !known.contains(&clip.game) {
                return Err(ApiError::Refused(format!(
                    "a clip is from game {}, which the report does not cover",
                    clip.game
                )));
            }
            if !(clip.start_s >= 0.0 && clip.start_s < clip.end_s && clip.end_s.is_finite()) {
                return Err(ApiError::Invalid("a clip has to end after it starts"));
            }
        }
        Ok(())
    }
}

fn store_report(store: &Store, report: NewReport) -> Result<ReportId, ApiError> {
    report.check()?;
    let logs = load(store, &report.games)?;
    let unseen: Vec<String> = logs
        .iter()
        .filter_map(|log| {
            let ends: Vec<String> = log.unseen().iter().map(|r| r.end_s.to_string()).collect();
            (!ends.is_empty()).then(|| format!("game {} at {} s", log.game.id.0, ends.join(", ")))
        })
        .collect();
    if !unseen.is_empty() {
        return Err(ApiError::Refused(format!(
            "these lost points have no detail yet: {}",
            unseen.join("; ")
        )));
    }

    let played: Vec<Played> = logs.iter().flat_map(Log::played).collect();
    let focus = report
        .focus
        .into_iter()
        .map(|focus| {
            let before = focus.measure.rate(&played);
            if before.total == 0 {
                return Err(ApiError::Refused(format!(
                    "{}: these games have no points to measure it on",
                    focus.title
                )));
            }
            let content = write(&Focus {
                advice: focus.advice,
                measure: focus.measure,
                clips: focus.clips,
                before,
            })?;
            Ok((focus.title, content))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let lost = |include: fn(Went) -> bool| {
        let count = played
            .iter()
            .filter(|p| p.lost.is_some_and(|(went, _)| include(went)))
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    };
    let content = write(&Content {
        summary: report.summary,
        games: logs.iter().map(Log::covered).collect(),
        follow_ups: follow_ups(&store.list_focus_points()?, &store.list_reports()?, &logs)?,
        findings: report.findings,
        lost: lost(|_| true),
        unclear: lost(|went| went == Went::Unclear),
    })?;
    let games: Vec<GameId> = report.games.into_iter().map(GameId).collect();
    Ok(store.add_report(&report.title, &content, &games, &focus)?)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Json(report): Json<NewReport>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    let id = with_store(&state, move |store| store_report(store, report))
        .await?
        .0;
    let url = format!("/reports/{id}");
    Ok((StatusCode::CREATED, Json(Created { id, url })))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    with_store(&state, move |store| {
        store.delete_report(ReportId(id)).map_err(missing)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

// ---- For the user

async fn set_closed(state: &AppState, id: i64, closed: bool) -> Result<Redirect, ApiError> {
    with_store(state, move |store| {
        store
            .set_focus_closed(FocusId(id), closed)
            .map_err(missing)?;
        Ok(Redirect::to("/reports"))
    })
    .await
}

pub(crate) async fn close(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Redirect, ApiError> {
    set_closed(&state, id, true).await
}

pub(crate) async fn reopen(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Redirect, ApiError> {
    set_closed(&state, id, false).await
}

/// A report or a focus point with its content.
struct Shown<T, C> {
    row: T,
    content: C,
}

type ShownReport = Shown<Report, Content>;
type ShownFocus = Shown<FocusPoint, Focus>;

struct All {
    reports: Vec<ShownReport>,
    focus: Vec<ShownFocus>,
    uncovered: Vec<Game>,
}

async fn all(state: &AppState) -> Result<All, AppError> {
    let store = std::sync::Arc::clone(&state.store);
    let all = tokio::task::spawn_blocking(move || {
        let store = store.lock().expect("store lock poisoned");
        let rows = store.list_reports()?;
        let uncovered = uncovered(&store, &rows)?;
        let reports = rows
            .into_iter()
            .map(|row| {
                let content = read(&row.content)?;
                Ok(Shown { row, content })
            })
            .collect::<Result<_, StoreError>>()?;
        let focus = store
            .list_focus_points()?
            .into_iter()
            .map(|row| {
                let content = read(&row.content)?;
                Ok(Shown { row, content })
            })
            .collect::<Result<_, StoreError>>()?;
        Ok::<_, StoreError>(All {
            reports,
            focus,
            uncovered,
        })
    })
    .await??;
    Ok(all)
}

pub(crate) async fn list_page(State(state): State<AppState>) -> Result<Html<String>, AppError> {
    let all = all(&state).await?;
    Ok(Html(
        layout("Reports", Page::Reports, &render_list(&all)).into_string(),
    ))
}

pub(crate) async fn report_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Html<String>, AppError> {
    let all = all(&state).await?;
    let report = all
        .reports
        .iter()
        .find(|r| r.row.id == ReportId(id))
        .ok_or_else(|| AppError::NotFound(format!("Report {id} not found.")))?;
    let focus: Vec<&ShownFocus> = all
        .focus
        .iter()
        .filter(|f| f.row.report_id == report.row.id)
        .collect();
    Ok(Html(
        layout(
            &report.row.title,
            Page::Reports,
            &render_report(report, &focus),
        )
        .into_string(),
    ))
}

fn clips(list: &[Clip], games: &[Covered]) -> MaudHtml {
    let title = |id: i64| {
        games
            .iter()
            .find(|g| g.id == id)
            .map_or("Game", |g| g.title.as_str())
    };
    html! {
        @if !list.is_empty() {
            p .sub {
                "Clips: "
                @for (i, clip) in list.iter().enumerate() {
                    @if i > 0 { ", " }
                    a href=(format!("/games/{}/video#t={:.3},{:.3}", clip.game, clip.start_s, clip.end_s)) {
                        (title(clip.game)) " at " (clock(clip.start_s))
                    }
                }
            }
        }
    }
}

/// How a focus point has gone from report to report.
fn history(point: &ShownFocus, reports: &[ShownReport]) -> MaudHtml {
    // The newest report comes first in the list.
    let later: Vec<(&ShownReport, &FollowUp)> = reports
        .iter()
        .rev()
        .flat_map(|r| r.content.follow_ups.iter().map(move |f| (r, f)))
        .filter(|(_, f)| f.focus == point.row.id.0)
        .collect();
    let source = reports.iter().find(|r| r.row.id == point.row.report_id);
    html! {
        table {
            thead { tr { th { "Report" } th .n { "Rate" } th { "Since the start" } } }
            tbody {
                tr {
                    td { @if let Some(source) = source { a href=(format!("/reports/{}", source.row.id.0)) { (source.row.title) } } }
                    td .n { (point.content.before.words()) }
                    td { "Start" }
                }
                @for (report, follow_up) in later {
                    tr {
                        td { a href=(format!("/reports/{}", report.row.id.0)) { (report.row.title) } }
                        td .n { (follow_up.now.words()) }
                        td .verdict { (follow_up.verdict.words()) }
                    }
                }
            }
        }
    }
}

fn render_list(all: &All) -> MaudHtml {
    let (open, closed): (Vec<&ShownFocus>, Vec<&ShownFocus>) =
        all.focus.iter().partition(|f| f.row.closed_at.is_none());
    html! {
        style { (STYLE) }
        div .head { h1 { "Reports" } }
        @if !all.uncovered.is_empty() {
            (banner(Tone::Info, &html! {
                strong {
                    (all.uncovered.len())
                    @if all.uncovered.len() == 1 { " game is" } @else { " games are" }
                    " not in a report yet. "
                }
                "To get one, ask Claude in your project to analyse your new games."
            }))
        }
        @if all.reports.is_empty() {
            div .empty {
                h2 { "No reports yet" }
                p { "A report says how you play and what to work on. The next one checks whether that got better." }
            }
        } @else {
            section {
                h2 { "What to work on" }
                @if open.is_empty() { p .note { "Nothing is open." } }
                div .pair {
                    @for point in open {
                        div .sheet .pad .stack {
                            h3 { (point.row.title) }
                            p .text { (point.content.advice) }
                            p .sub { (point.content.measure.words()) "." }
                            div .sheet { (history(point, &all.reports)) }
                            form method="post" action=(format!("/focus/{}/close", point.row.id.0)) {
                                button type="submit" aria-label=(format!("Close: {}", point.row.title)) { "Close" }
                            }
                        }
                    }
                }
            }
            section {
                h2 { "All reports" }
                div .sheet {
                    table {
                        thead { tr { th { "Report" } th .n { "Games" } th { "Written" } } }
                        tbody {
                            @for report in &all.reports {
                                tr {
                                    td { a href=(format!("/reports/{}", report.row.id.0)) { (report.row.title) } }
                                    td .n { (report.content.games.len()) }
                                    td { (time(&report.row.created_at)) }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !closed.is_empty() {
            section {
                h2 { "Closed" }
                div .pair {
                    @for point in closed {
                        div .sheet .pad .stack {
                            h3 { (point.row.title) }
                            p .sub { (point.content.measure.words()) "." }
                            div .sheet { (history(point, &all.reports)) }
                            form method="post" action=(format!("/focus/{}/reopen", point.row.id.0)) {
                                button type="submit" aria-label=(format!("Reopen: {}", point.row.title)) { "Reopen" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_report(report: &ShownReport, focus: &[&ShownFocus]) -> MaudHtml {
    let content = &report.content;
    html! {
        style { (STYLE) }
        (crumbs(&[("/reports", "Reports")], &report.row.title))
        div .head { h1 { (report.row.title) } }
        p .note { "Written " (time(&report.row.created_at)) }
        section { p .text { (content.summary) } }
        @if !content.follow_ups.is_empty() {
            section {
                h2 { "Since the earlier reports" }
                div .sheet {
                    table .follow {
                        thead { tr { th { "What to work on" } th .n { "At the start" } th .n { "These games" } th { "Verdict" } } }
                        tbody {
                            @for f in &content.follow_ups {
                                tr {
                                    td { (f.title) div .sub { (f.measure.words()) "." } }
                                    td .n data-label="At the start" { (f.before.words()) }
                                    td .n data-label="These games" { (f.now.words()) }
                                    td .verdict data-label="Verdict" { (f.verdict.words()) }
                                }
                            }
                        }
                    }
                }
                p .note { "Lower is better. A change is only called better or worse if chance is an unlikely reason for it. A different opponent can still be the reason." }
            }
        }
        @if !focus.is_empty() {
            section {
                h2 { @if content.follow_ups.is_empty() { "What to work on" } @else { "New: what to work on" } }
                div .pair {
                    @for point in focus {
                        div .sheet .pad .stack {
                            h3 { (point.row.title) }
                            p .text { (point.content.advice) }
                            p .sub { (point.content.measure.words()) ": " (point.content.before.words()) "." }
                            (clips(&point.content.clips, &content.games))
                        }
                    }
                }
            }
        }
        @if !content.findings.is_empty() {
            section {
                h2 { "How you play" }
                ul .points {
                    @for finding in &content.findings {
                        li {
                            p .text { (finding.text) }
                            p .sub { (finding.basis.words()) "." }
                            (clips(&finding.clips, &content.games))
                        }
                    }
                }
            }
        }
        section {
            h2 { "Games in this report" }
            div .sheet {
                table {
                    thead { tr { th { "Game" } th { "Score" } } }
                    tbody {
                        @for game in &content.games {
                            tr {
                                td { a href=(format!("/games/{}/summary", game.id)) { (game.title) } }
                                td { (game.score.as_deref().unwrap_or("No score, so not counted")) }
                            }
                        }
                    }
                }
            }
            p .note {
                "How " (content.lost) " lost points ended was read from the video, so expect some mistakes. "
                (content.unclear) " of them could not be read."
            }
        }
    }
}
