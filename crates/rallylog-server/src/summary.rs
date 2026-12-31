//! What the rallies say about one session, and about several.
//!
//! Suggested rallies that the user has not checked count too, and the pages
//! then call their results provisional. A rest is simply the time between two
//! rallies. A missing rally makes one rest
//! too long, which is why the pages show medians and say when a session looks
//! incomplete.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::response::Html;
use maud::{Html as MaudHtml, html};
use rallylog_core::{Ending, Game, GameId, Outcome, Store, StoreError};
use tracing::warn;

use crate::AppState;
use crate::label::guess_at;
use crate::movement::{self, Movement, Track};
use crate::points::{self, Points};
use crate::ui::{Page, Tone, banner, crumbs, layout};
use crate::web::{AppError, corners_url};

const STYLE: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/summary.css"));
const SCRIPT: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/summary.js"));

/// A game to 21 cannot be won in fewer rallies.
const FEWEST_RALLIES: usize = 21;
/// Halves shorter than this say too little to compare.
const FEWEST_IN_HALF: usize = 10;
/// Smaller changes between the halves are left unsaid.
const NOTABLE_CHANGE: f64 = 0.2;
/// How many sessions a comparison between sessions needs before the latest one.
const FEWEST_EARLIER: usize = 3;
/// Upper ends of the length groups, in seconds. The last group is open.
pub(crate) const LENGTH_GROUPS: [f64; 3] = [5.0, 10.0, 20.0];

/// How suggestions compared with the rallies the user marked in two games, each
/// scored by a model trained on the other.
const HOW_GOOD: &str = "In two games marked by hand, about 1 in 20 rallies was missed and about 4 in \
     10 suggestions started or ended more than a second off.";

/// A rally the user marked or confirmed, or a suggestion not checked yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rally {
    pub start_s: f64,
    pub end_s: f64,
    pub suggested: bool,
    /// How it ended, if the user said so.
    pub ending: Option<Ending>,
    /// How a hosted model thinks it ended, if the user did not say.
    pub guess: Option<Ending>,
}

impl Rally {
    pub(crate) fn length(&self) -> f64 {
        self.end_s - self.start_s
    }
}

/// The rallies of a game in order, with the suggestions still to be checked.
pub(crate) fn rallies(store: &Store, id: GameId) -> Result<Vec<Rally>, StoreError> {
    let guesses = store.list_ending_guesses(id)?;
    let marked: Vec<Rally> = store
        .list_rallies(id)?
        .iter()
        .map(|r| Rally {
            start_s: r.start_s,
            end_s: r.end_s,
            suggested: false,
            ending: r.ending,
            guess: match r.ending {
                Some(_) => None,
                None => guess_at(&guesses, r.end_s).map(|g| g.ending),
            },
        })
        .collect();
    let suggested: Vec<Rally> = store
        .list_candidates(id)?
        .iter()
        .filter(|c| !c.rejected)
        .map(|c| Rally {
            start_s: c.start_s,
            end_s: c.end_s,
            suggested: true,
            ending: None,
            guess: None,
        })
        .collect();
    Ok(combine(marked, &suggested))
}

/// Adds the suggestions that no marked rally answers. As on the review page, a
/// rally answers a suggestion if they share over half of the shorter one, and
/// a suggestion gives way to the marks around it.
fn combine(mut rallies: Vec<Rally>, suggested: &[Rally]) -> Vec<Rally> {
    let shared = |a: &Rally, b: &Rally| a.end_s.min(b.end_s) - a.start_s.max(b.start_s);
    let marked = rallies.clone();
    for suggestion in suggested {
        if marked
            .iter()
            .any(|m| shared(m, suggestion) > m.length().min(suggestion.length()) / 2.0)
        {
            continue;
        }
        let middle = f64::midpoint(suggestion.start_s, suggestion.end_s);
        let mut rally = *suggestion;
        for mark in &marked {
            if shared(mark, &rally) <= 0.0 {
                continue;
            }
            if mark.end_s < middle {
                rally.start_s = mark.end_s;
            } else {
                rally.end_s = mark.start_s;
            }
        }
        if rally.length() > 0.0 {
            rallies.push(rally);
        }
    }
    rallies.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    rallies
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Up,
    Down,
}

/// Something measured for every rally whose halves are compared.
struct Compared {
    what: &'static str,
    up: &'static str,
    down: &'static str,
    show: fn(f64) -> String,
    pick: fn(&Stats) -> Option<&Halves>,
}

impl Compared {
    fn word(&self, change: Change) -> &'static str {
        match change {
            Change::Up => self.up,
            Change::Down => self.down,
        }
    }
}

const COMPARED: [Compared; 3] = [
    Compared {
        what: "Rallies",
        up: "longer",
        down: "shorter",
        show: seconds,
        pick: |s| s.length_halves.as_ref(),
    },
    Compared {
        what: "Rests between rallies",
        up: "longer",
        down: "shorter",
        show: seconds,
        pick: |s| s.rest_halves.as_ref(),
    },
    Compared {
        what: "Your average speeds in rallies",
        up: "higher",
        down: "lower",
        show: speed,
        pick: |s| s.speed_halves.as_ref(),
    },
];

#[derive(Debug, Clone, PartialEq)]
struct Halves {
    first: f64,
    second: f64,
}

impl Halves {
    /// The change from the first half to the second, if it is worth a sentence.
    fn notable(&self) -> Option<Change> {
        let change = (self.second - self.first) / self.first;
        if change >= NOTABLE_CHANGE {
            Some(Change::Up)
        } else if change <= -NOTABLE_CHANGE {
            Some(Change::Down)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stats {
    lengths: Vec<f64>,
    /// How many of the rallies are suggestions nobody has checked.
    unchecked: usize,
    play_s: f64,
    median_length_s: f64,
    /// Position in `lengths`.
    longest: usize,
    /// `None` with a single rally.
    median_rest_s: Option<f64>,
    groups: [usize; LENGTH_GROUPS.len() + 1],
    length_halves: Option<Halves>,
    rest_halves: Option<Halves>,
    speed_halves: Option<Halves>,
    /// `None` without a track.
    movement: Option<Movement>,
    /// Who won what. `None` if neither the track nor the user can say.
    points: Option<Points>,
}

impl Stats {
    /// `None` when nothing is marked.
    pub(crate) fn new(rallies: &[Rally], track: Option<&Track>) -> Option<Self> {
        let lengths: Vec<f64> = rallies.iter().map(Rally::length).collect();
        let rests: Vec<f64> = rallies
            .windows(2)
            .map(|w| w[1].start_s - w[0].end_s)
            .collect();
        let longest = (0..lengths.len()).max_by(|&a, &b| lengths[a].total_cmp(&lengths[b]))?;
        let mut groups = [0; LENGTH_GROUPS.len() + 1];
        for length in &lengths {
            groups[LENGTH_GROUPS.iter().filter(|&end| length >= end).count()] += 1;
        }
        let movement = track.and_then(|track| Movement::new(rallies, track));
        Some(Self {
            unchecked: rallies.iter().filter(|r| r.suggested).count(),
            play_s: lengths.iter().sum(),
            median_length_s: median(&lengths)?,
            longest,
            median_rest_s: median(&rests),
            groups,
            length_halves: halves(&lengths),
            rest_halves: halves(&rests),
            speed_halves: movement.as_ref().and_then(|m| halves(&m.speeds())),
            points: Points::new(rallies, track, movement.as_ref()),
            movement,
            lengths,
        })
    }

    fn median_speed(&self) -> Option<f64> {
        median(&self.movement.as_ref()?.speeds())
    }

    fn median_return_s(&self) -> Option<f64> {
        median(&self.movement.as_ref()?.returns_s)
    }

    pub(crate) fn points(&self) -> Option<&Points> {
        self.points.as_ref()
    }

    /// Who won a rally, if that is certain enough to build on.
    pub(crate) fn sure_outcome(&self, i: usize) -> Option<Outcome> {
        self.points.as_ref()?.sure_outcome(i)
    }

    fn won_percent(&self) -> Option<f64> {
        self.points.as_ref()?.all().percent()
    }

    fn incomplete(&self) -> bool {
        self.lengths.len() < FEWEST_RALLIES
    }
}

pub(crate) fn median(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    let upper = *sorted.get(middle)?;
    Some(if sorted.len() % 2 == 1 {
        upper
    } else {
        f64::midpoint(sorted[middle - 1], upper)
    })
}

/// Medians of the first and the last half. The middle value of an odd number
/// belongs to neither.
fn halves(values: &[f64]) -> Option<Halves> {
    let half = values.len() / 2;
    if half < FEWEST_IN_HALF {
        return None;
    }
    let first = median(&values[..half])?;
    let second = median(&values[values.len() - half..])?;
    (first > 0.0).then_some(Halves { first, second })
}

pub(crate) fn number(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::MAX, f64::from)
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / number(values.len())
}

fn seconds(s: f64) -> String {
    format!("{s:.1} s")
}

fn speed(v: f64) -> String {
    format!("{v:.2} m/s")
}

pub(crate) fn percent(share: f64) -> String {
    format!("{share:.0}%")
}

fn metres(m: f64) -> String {
    format!("{m:.0} m")
}

/// A dash where something could not be measured.
fn or_dash(value: Option<f64>, show: fn(f64) -> String) -> String {
    value.map_or_else(|| "-".to_owned(), show)
}

pub(crate) fn clock(s: f64) -> String {
    let total = s.max(0.0).round();
    format!("{:.0}:{:02.0}", (total / 60.0).floor(), total % 60.0)
}

pub(crate) fn group_label(i: usize) -> String {
    match (
        i.checked_sub(1).map(|b| LENGTH_GROUPS[b]),
        LENGTH_GROUPS.get(i),
    ) {
        (None, Some(end)) => format!("Under {end} s"),
        (Some(start), Some(end)) => format!("{start} to {end} s"),
        (Some(start), None) => format!("{start} s or more"),
        (None, None) => "All".to_owned(),
    }
}

/// Opens the browser's own player on just this rally.
pub(crate) fn rally_url(id: GameId, rally: &Rally) -> String {
    format!(
        "/games/{}/video#t={:.3},{:.3}",
        id.0, rally.start_s, rally.end_s
    )
}

// ---- Charts

struct Bar {
    value: f64,
    /// Under the bar. Empty for most bars when there are many.
    label: String,
    title: String,
    url: String,
    unchecked: bool,
}

/// A round distance between grid lines that needs at most four of them.
fn grid_step(max: f64) -> f64 {
    [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0]
        .into_iter()
        .find(|step| max / step <= 4.0)
        .unwrap_or(max / 4.0)
}

fn bar_chart(name: &str, width: f64, bars: &[Bar]) -> MaudHtml {
    const LEFT: f64 = 34.0;
    const TOP: f64 = 10.0;
    const HEIGHT: f64 = 150.0;
    let max = bars.iter().map(|b| b.value).fold(0.0, f64::max);
    let step = grid_step(max);
    let top_value = (max / step).ceil().max(1.0) * step;
    let y = |value: f64| TOP + HEIGHT * (1.0 - value / top_value);
    let slot = (width - LEFT) / number(bars.len().max(1));
    let bar_width = (slot - 2.0).clamp(1.0, 24.0);
    let bottom = TOP + HEIGHT;
    let px = |v: f64| format!("{v:.1}");

    html! {
        svg .chart .long[width > 600.0] viewBox=(format!("0 0 {width} {}", bottom + 22.0)) role="group" aria-label=(name) {
            @for line in (0..=4_u8).map(|i| f64::from(i) * step).filter(|v| *v <= top_value) {
                line x1=(px(LEFT)) x2=(px(width)) y1=(px(y(line))) y2=(px(y(line))) {}
                text x=(px(LEFT - 6.0)) y=(px(y(line) + 4.0)) text-anchor="end" { (line) }
            }
            @for (i, bar) in bars.iter().enumerate() {
                @let x = LEFT + slot * number(i);
                a .item href=(bar.url) aria-label=(bar.title) data-tip=(bar.title) {
                    rect .hit x=(px(x)) y=(px(TOP)) width=(px(slot)) height=(px(HEIGHT)) {}
                    rect .bar .unchecked[bar.unchecked] x=(px(x + (slot - bar_width) / 2.0)) y=(px(y(bar.value)))
                    width=(px(bar_width)) height=(px(bottom - y(bar.value))) rx="2" {}
                }
                text x=(px(x + slot / 2.0)) y=(px(bottom + 16.0)) text-anchor="middle" { (bar.label) }
            }
        }
    }
}

fn legend(unchecked: &str) -> MaudHtml {
    html! {
        p .legend {
            span { span .key {} "Marked or confirmed" }
            span { span .key .unchecked {} (unchecked) }
        }
    }
}

// ---- One session

fn session_sentences(stats: &Stats) -> Vec<String> {
    let mut out = Vec::new();
    for compared in &COMPARED {
        if let Some(halves) = (compared.pick)(stats)
            && let Some(change) = halves.notable()
        {
            out.push(format!(
                "{} were {} in the second half: a median of {}, against {} in the first half.",
                compared.what,
                compared.word(change),
                (compared.show)(halves.second),
                (compared.show)(halves.first)
            ));
        }
    }
    out
}

/// The track of a game, if it was searched since tracks are kept.
pub(crate) fn track(store: &Store, id: GameId) -> Result<Option<Track>, StoreError> {
    let json = store.get_track(id)?;
    Ok(json.and_then(|json| {
        movement::parse(&json)
            .inspect_err(|err| warn!(game_id = id.0, error = %err, "unreadable track"))
            .ok()
    }))
}

pub(crate) async fn session_page(
    State(app): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Html<String>, AppError> {
    let store = Arc::clone(&app.store);
    let (game, found, stats, has_court) = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let Some(game) = guard.get_game(GameId(id))? else {
            return Ok(None);
        };
        let found = rallies(&guard, game.id)?;
        let stats = Stats::new(&found, track(&guard, game.id)?.as_ref());
        let has_court = guard.get_court(game.id)?.is_some();
        Ok::<_, StoreError>(Some((game, found, stats, has_court)))
    })
    .await??
    .ok_or_else(|| AppError::NotFound(format!("Game {id} not found.")))?;

    let body = html! {
        style { (STYLE) }
        (crumbs(&[("/", "Games"), (&format!("/games/{id}"), &game.title)], "Summary"))
        div .head {
            h1 { (game.title) }
            @if game.proxy_path.is_some() {
                a .button href=(format!("/games/{id}/review")) { "Mark rallies" }
            }
        }
        @if let Some(stats) = stats {
            (render_session(&game, &found, &stats))
            @if let Some(points) = &stats.points {
                (points::render(points, game.id))
            }
            @if let Some(movement) = &stats.movement {
                (render_movement(movement, &stats))
            } @else if game.proxy_path.is_some() {
                section {
                    h2 { "Your movement" }
                    p {
                        @if has_court {
                            a href=(format!("/games/{id}/review")) { "Suggest rallies again" }
                        } @else {
                            a href=(corners_url(game.id)) { "Mark the court corners" }
                        }
                        " to see how far and how fast you moved."
                    }
                }
            }
            section {
                h2 { "All rallies" }
                div .sheet { (rally_table(game.id, &found, &stats)) }
            }
            script { (SCRIPT) }
        } @else {
            div .empty {
                h2 { "There are no rallies yet" }
                p { "Mark them by hand, or mark the court corners and let rallylog suggest them." }
                @if game.proxy_path.is_some() {
                    a .button .primary href=(format!("/games/{id}/review")) { "Mark rallies" }
                }
            }
        }
    };
    Ok(Html(
        layout(&format!("Summary: {}", game.title), Page::Game, &body).into_string(),
    ))
}

fn render_session(game: &Game, rallies: &[Rally], stats: &Stats) -> MaudHtml {
    let count = rallies.len();
    let sentences = session_sentences(stats);
    // About ten labels, whatever the number of rallies.
    let label_every = [1, 5, 10, 20, 50]
        .into_iter()
        .find(|n| count / n <= 12)
        .unwrap_or(100);
    let bars: Vec<Bar> = rallies
        .iter()
        .zip(&stats.lengths)
        .enumerate()
        .map(|(i, (rally, length))| Bar {
            value: *length,
            label: if (i + 1) % label_every == 0 {
                (i + 1).to_string()
            } else {
                String::new()
            },
            title: format!(
                "Rally {}: {}, at {}{}",
                i + 1,
                seconds(*length),
                clock(rally.start_s),
                if rally.suggested { ", not checked" } else { "" }
            ),
            unchecked: rally.suggested,
            url: rally_url(game.id, rally),
        })
        .collect();

    html! {
        p .note {
            @if stats.unchecked == 0 { "From rallies you marked or confirmed, between " }
            @else { "Rallies between " }
            (clock(rallies[0].start_s)) " and "
            (clock(rallies[count - 1].end_s))
            @if let Some(duration) = game.duration_s { " of a " (clock(duration)) " video" }
            "."
            @if stats.incomplete() {
                " A full game has at least " (FEWEST_RALLIES) " rallies, so some may be missing here."
            }
        }
        @if stats.unchecked > 0 {
            (banner(Tone::Warning, &html! {
                strong { "Provisional. " }
                (stats.unchecked) " of " (count) " rallies are suggestions you have not checked. "
                (HOW_GOOD) " "
                a href=(format!("/games/{}/review", game.id.0)) { "Check them" }
            }))
        }
        section {
            dl .tiles {
                @if let Some((label, score)) = stats.points.as_ref().map(Points::score) {
                    div { dt { (label) } dd { (score) } }
                }
                div { dt { "Rallies" } dd { (count) } }
                div { dt { "Time in play" } dd { (clock(stats.play_s)) } }
                div { dt { "Median rally" } dd { (seconds(stats.median_length_s)) } }
                div {
                    dt { "Longest rally" }
                    dd {
                        a href=(rally_url(game.id, &rallies[stats.longest])) {
                            (seconds(stats.lengths[stats.longest]))
                        }
                    }
                }
                @if let Some(rest) = stats.median_rest_s {
                    div { dt { "Median rest" } dd { (seconds(rest)) } }
                }
            }
            @if !sentences.is_empty() {
                ul .findings { @for sentence in &sentences { li { (sentence) } } }
            }
        }
        section {
            h2 { "Length of each rally, in seconds" }
            p .note { "In the order they were played. Click a bar to watch the rally." }
            div .sheet .pad {
                (bar_chart("Length of each rally in seconds", 1040.0, &bars))
                @if stats.unchecked > 0 { (legend("Not checked yet")) }
            }
        }
        section {
            h2 { "Short and long rallies" }
            div .sheet {
                table {
                    thead { tr { th { "Length" } th .n { "Rallies" } th .n { "Share" } } }
                    tbody {
                        @for (i, n) in stats.groups.iter().enumerate() {
                            tr {
                                td { (group_label(i)) }
                                td .n { (n) }
                                td .n { (format!("{:.0}%", 100.0 * number(*n) / number(count))) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_movement(movement: &Movement, stats: &Stats) -> MaudHtml {
    let missing = movement.runs.iter().filter(|run| run.is_none()).count();
    html! {
        section {
            h2 { "Your movement" }
            p .note {
                "During rallies only, from where your feet are in the picture. Distances are good for \
             comparing rallies and sessions, not exact."
                @if missing > 0 {
                    " You were out of view too long in " (missing)
                    @if missing == 1 { " rally" } @else { " rallies" } ", not counted here."
                }
            }
            dl .tiles {
                div { dt { "Distance" } dd { (metres(movement.distance_m())) } }
                div { dt { "Median speed" } dd { (or_dash(stats.median_speed(), speed)) } }
                @if let Some(back) = stats.median_return_s() {
                    div { dt { "Back to your middle" } dd { (seconds(back)) } }
                }
            }
            div .pair {
                div .stack {
                    div .sheet .pad { (movement::heatmap(movement)) }
                    p .note { "The net is at the top. The stronger the colour, the more time there." }
                }
                div .stack {
                    div .sheet { (movement::zone_table(movement)) }
                    p .note {
                        "The parts are thirds of the way from the baseline to the short service line. \
                     Front includes everything nearer the net."
                    }
                    p .note {
                        "The yellow dot is your middle: where you were on average. The time back to it \
                     counts from the farthest point of each move over 1.5 m away until you are \
                     within 75 cm again."
                    }
                }
            }
        }
    }
}

fn rally_table(id: GameId, rallies: &[Rally], stats: &Stats) -> MaudHtml {
    let movement = stats.movement.as_ref();
    let run = |i: usize| movement.and_then(|m| m.runs[i]);
    html! {
        table .rallies {
            thead {
                tr {
                    th .n { "Rally" } th .n { "Starts at" } th .n { "Length" } th .n { "Rest after" }
                    @if stats.points.is_some() {
                        th { "Server" } th { "Result" } th .n { "Score" }
                    }
                    @if movement.is_some() {
                        th .n { "Distance" } th .n { "Average speed" } th .n { "Top speed" }
                    }
                }
            }
            tbody {
                @for (i, rally) in rallies.iter().enumerate() {
                    tr .unchecked[rally.suggested] {
                        td .n {
                            @if rally.suggested { span .sub { "not checked " } }
                            a href=(rally_url(id, rally)) { (i + 1) }
                        }
                        td .n { (clock(rally.start_s)) }
                        td .n { (seconds(rally.length())) }
                        td .n {
                            @if let Some(next) = rallies.get(i + 1) { (seconds(next.start_s - rally.end_s)) }
                            @else { "-" }
                        }
                        @if let Some(points) = &stats.points { (points.cells(i)) }
                        @if movement.is_some() {
                            td .n { (or_dash(run(i).map(|r| r.distance_m), metres)) }
                            td .n { (or_dash(run(i).map(|r| r.speed), speed)) }
                            td .n { (or_dash(run(i).map(|r| r.top_speed), |v| format!("{v:.1} m/s"))) }
                        }
                    }
                }
            }
        }
    }
}

// ---- Several sessions

struct Session {
    game: Game,
    stats: Stats,
}

fn across_sentences(sessions: &[&Session]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((latest, earlier)) = sessions.split_last()
        && earlier.len() >= FEWEST_EARLIER
    {
        let lengths: Vec<f64> = earlier.iter().map(|s| s.stats.median_length_s).collect();
        out.push(format!(
            "The median rally in the latest session, {}, was {}. The {} sessions before it averaged {}.",
            latest.game.title,
            seconds(latest.stats.median_length_s),
            earlier.len(),
            seconds(mean(&lengths))
        ));
    }
    for compared in &COMPARED {
        let halves: Vec<&Halves> = sessions
            .iter()
            .filter_map(|s| (compared.pick)(&s.stats))
            .collect();
        for change in [Change::Up, Change::Down] {
            let n = halves
                .iter()
                .filter(|h| h.notable() == Some(change))
                .count();
            if n >= 2 && 2 * n > halves.len() {
                out.push(format!(
                    "{} were at least {:.0}% {} in the second half in {n} of {} sessions.",
                    compared.what,
                    NOTABLE_CHANGE * 100.0,
                    compared.word(change),
                    halves.len()
                ));
            }
        }
    }
    out
}

/// The games asked for with `?game=1&game=2`. `None` means all of them.
pub(crate) fn chosen(query: Option<&str>) -> Option<Vec<i64>> {
    let ids: Vec<i64> = query?
        .split('&')
        .filter_map(|pair| pair.strip_prefix("game=")?.parse().ok())
        .collect();
    (!ids.is_empty()).then_some(ids)
}

pub(crate) async fn across_page(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Html<String>, AppError> {
    let store = Arc::clone(&state.store);
    let (sessions, unmarked) = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let mut sessions = Vec::new();
        let mut unmarked = 0_usize;
        for game in guard.list_games()?.into_iter().rev() {
            match Stats::new(&rallies(&guard, game.id)?, track(&guard, game.id)?.as_ref()) {
                Some(measured) => sessions.push(Session {
                    game,
                    stats: measured,
                }),
                None => unmarked += 1,
            }
        }
        Ok::<_, StoreError>((sessions, unmarked))
    })
    .await??;

    let chosen = chosen(query.as_deref());
    let is_chosen = |s: &Session| chosen.as_ref().is_none_or(|ids| ids.contains(&s.game.id.0));
    let body = html! {
        style { (STYLE) }
        div .head { h1 { "Across sessions" } }
        (render_across(&sessions, unmarked, &is_chosen))
    };
    Ok(Html(
        layout("Across sessions", Page::Across, &body).into_string(),
    ))
}

fn render_across(
    sessions: &[Session],
    unmarked: usize,
    is_chosen: &dyn Fn(&Session) -> bool,
) -> MaudHtml {
    if sessions.is_empty() {
        return html! {
            div .empty {
                h2 { "No session has rallies yet" }
                p { "Once a game has rallies, it is compared with the others here." }
                a .button .primary href="/" { "Go to games" }
            }
        };
    }
    let shown: Vec<&Session> = sessions.iter().filter(|s| is_chosen(s)).collect();
    let unchecked: usize = shown.iter().map(|s| s.stats.unchecked).sum();
    let checked: Vec<String> = sessions
        .iter()
        .filter(|s| s.stats.unchecked == 0)
        .map(|s| format!("game={}", s.game.id.0))
        .collect();
    let rallies: usize = shown.iter().map(|s| s.stats.lengths.len()).sum();
    let play_s: f64 = shown.iter().map(|s| s.stats.play_s).sum();
    // A session with missing rallies would look like a change in play.
    let full: Vec<&Session> = shown
        .iter()
        .copied()
        .filter(|s| !s.stats.incomplete())
        .collect();
    let sentences = across_sentences(&full);
    html! {
        p .note {
            "In the order the videos were uploaded."
            @if unmarked > 0 {
                " Not included: " (unmarked) @if unmarked == 1 { " session" } @else { " sessions" }
                " without rallies."
            }
        }
        @if unchecked > 0 {
            (banner(Tone::Warning, &html! {
                strong { "Provisional. " }
                (unchecked) " of " (rallies) " rallies are suggestions you have not checked. " (HOW_GOOD)
                @if !checked.is_empty() {
                    " " a href=(format!("/summary?{}", checked.join("&"))) { "Show only fully checked sessions" }
                }
            }))
        }
        section {
            dl .tiles {
                div { dt { "Sessions" } dd { (shown.len()) } }
                div { dt { "Rallies" } dd { (rallies) } }
                div { dt { "Time in play" } dd { (clock(play_s)) } }
            }
            @if !sentences.is_empty() {
                ul .findings { @for sentence in &sentences { li { (sentence) } } }
            }
            @if full.len() < FEWEST_EARLIER + 1 {
                p .note { "Once " (FEWEST_EARLIER + 1) " sessions have at least " (FEWEST_RALLIES) " rallies each, the latest is compared with the earlier ones." }
            }
        }
        (across_charts(sessions, is_chosen))
        (points::render_across(&shown.iter().filter_map(|s| s.stats.points.as_ref()).collect::<Vec<_>>()))
        (session_table(sessions, is_chosen))
        script { (SCRIPT) }
    }
}

/// One bar for each session, in one chart for each measure.
fn across_charts(sessions: &[Session], is_chosen: &dyn Fn(&Session) -> bool) -> MaudHtml {
    let bars = |value: fn(&Stats) -> Option<f64>, show: fn(f64) -> String| -> Vec<Bar> {
        sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| is_chosen(s))
            .filter_map(|(i, s)| {
                let value = value(&s.stats)?;
                Some(Bar {
                    value,
                    label: (i + 1).to_string(),
                    title: format!("{}: {}", s.game.title, show(value)),
                    unchecked: s.stats.unchecked > 0,
                    url: format!("/games/{}/summary", s.game.id.0),
                })
            })
            .collect()
    };
    let any = |has: fn(&Stats) -> bool| sessions.iter().any(|s| is_chosen(s) && has(&s.stats));

    html! {
        section {
            h2 { "From session to session" }
            div .pair {
                div .sheet .pad .stack {
                    h3 { "Median rally, in seconds" }
                    (bar_chart("Median rally in seconds, by session", 420.0, &bars(|s| Some(s.median_length_s), seconds)))
                }
                div .sheet .pad .stack {
                    h3 { "Median rest, in seconds" }
                    (bar_chart("Median rest in seconds, by session", 420.0, &bars(|s| s.median_rest_s, seconds)))
                }
                @if any(|s| s.won_percent().is_some()) {
                    div .sheet .pad .stack {
                        h3 { "Points won, in percent" }
                        (bar_chart("Points won in percent, by session", 420.0, &bars(Stats::won_percent, percent)))
                    }
                }
                @if any(|s| s.movement.is_some()) {
                    div .sheet .pad .stack {
                        h3 { "Median speed in rallies, in m/s" }
                        (bar_chart("Median speed in metres a second, by session", 420.0, &bars(Stats::median_speed, speed)))
                    }
                    div .sheet .pad .stack {
                        h3 { "Time back to your middle, in seconds" }
                        (bar_chart("Median time back to the middle in seconds, by session", 420.0, &bars(Stats::median_return_s, seconds)))
                    }
                }
            }
            @if any(|s| s.unchecked > 0) { (legend("Not fully checked yet")) }
        }
    }
}

fn session_table(sessions: &[Session], is_chosen: &dyn Fn(&Session) -> bool) -> MaudHtml {
    html! {
        section {
            h2 { "All sessions" }
            form .stack method="get" action="/summary" {
                div .sheet {
                    table {
                        thead {
                            tr {
                                th { "Include" } th .n { "No." } th { "Session" } th .n { "Rallies" }
                                th .n { "To check" } th .n { "Score" } th .n { "Points won" } th .n { "In play" } th .n { "Median rally" } th .n { "Longest" } th .n { "Median rest" }
                                th .n { "Distance" } th .n { "Median speed" } th .n { "Back to middle" }
                            }
                        }
                        tbody {
                            @for (i, s) in sessions.iter().enumerate() {
                                tr {
                                    td {
                                        input type="checkbox" name="game" value=(s.game.id.0)
                                        checked[is_chosen(s)] aria-label=(format!("Include {}", s.game.title));
                                    }
                                    td .n { (i + 1) }
                                    td {
                                        a href=(format!("/games/{}/summary", s.game.id.0)) { (s.game.title) }
                                        @if s.stats.incomplete() { span .sub { " (some rallies may be missing)" } }
                                    }
                                    td .n { (s.stats.lengths.len()) }
                                    td .n { (s.stats.unchecked) }
                                    td .n { (s.stats.points.as_ref().map_or_else(|| "-".to_owned(), |p| p.score().1)) }
                                    td .n { (or_dash(s.stats.won_percent(), percent)) }
                                    td .n { (clock(s.stats.play_s)) }
                                    td .n { (seconds(s.stats.median_length_s)) }
                                    td .n { (seconds(s.stats.lengths[s.stats.longest])) }
                                    td .n { (or_dash(s.stats.median_rest_s, seconds)) }
                                    td .n { (or_dash(s.stats.movement.as_ref().map(Movement::distance_m), metres)) }
                                    td .n { (or_dash(s.stats.median_speed(), speed)) }
                                    td .n { (or_dash(s.stats.median_return_s(), seconds)) }
                                }
                            }
                        }
                    }
                }
                div { button type="submit" { "Show only the ticked sessions" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rallies from (length, rest after) pairs.
    fn rallies(times: &[(f64, f64)]) -> Vec<Rally> {
        let mut t = 10.0;
        times
            .iter()
            .map(|(length, rest)| {
                let start_s = t;
                t += length + rest;
                Rally {
                    start_s,
                    end_s: start_s + length,
                    suggested: false,
                    ending: None,
                    guess: None,
                }
            })
            .collect()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn a_session_is_measured_from_its_marks() {
        assert!(Stats::new(&[], None).is_none());
        let stats = Stats::new(
            &rallies(&[(4.0, 10.0), (25.0, 60.0), (7.0, 12.0), (5.0, 0.0)]),
            None,
        )
        .expect("stats");
        assert!(near(stats.play_s, 41.0));
        assert!(near(stats.median_length_s, 6.0));
        assert!(near(stats.median_rest_s.expect("rest"), 12.0));
        assert_eq!(stats.longest, 1);
        assert_eq!(stats.groups, [1, 2, 0, 1]);
        assert!(stats.incomplete());
        assert_eq!(session_sentences(&stats), Vec::<String>::new());

        let one = Stats::new(&rallies(&[(4.0, 0.0)]), None).expect("stats");
        assert_eq!(one.median_rest_s, None);
    }

    #[test]
    fn halves_are_compared_only_with_enough_rallies_and_change() {
        let mut times = vec![(6.0, 10.0); 11];
        times.extend([(6.5, 15.0); 11]);
        let stats = Stats::new(&rallies(&times), None).expect("stats");
        assert_eq!(
            session_sentences(&stats),
            ["Rests between rallies were longer in the second half: \
                 a median of 15.0 s, against 10.0 s in the first half."]
        );
        assert!(
            Stats::new(&rallies(&times[2..20]), None)
                .expect("stats")
                .rest_halves
                .is_none()
        );
    }

    #[test]
    fn sessions_are_compared_from_four_on() {
        let session = |id: i64, length: f64| Session {
            game: Game {
                id: GameId(id),
                title: format!("S{id}"),
                original_path: String::new(),
                proxy_path: None,
                duration_s: None,
                created_at: String::new(),
                find_rallies: false,
            },
            stats: Stats::new(&rallies(&[(length, 10.0); 21]), None).expect("stats"),
        };
        let all = [
            session(1, 5.0),
            session(2, 6.0),
            session(3, 7.0),
            session(4, 9.0),
        ];
        let refs: Vec<&Session> = all.iter().collect();
        assert_eq!(across_sentences(&refs[..3]), Vec::<String>::new());
        assert_eq!(
            across_sentences(&refs),
            ["The median rally in the latest session, S4, was 9.0 s. \
                 The 3 sessions before it averaged 6.0 s."]
        );
    }

    #[test]
    fn unanswered_suggestions_join_the_marks() {
        let rally = |start_s, end_s, suggested| Rally {
            start_s,
            end_s,
            suggested,
            ending: None,
            guess: None,
        };
        let marked = vec![rally(10.0, 20.0, false), rally(40.0, 50.0, false)];
        let suggested = [
            rally(1.0, 5.0, true),
            rally(12.0, 24.0, true), // answered by the first mark
            rally(18.0, 30.0, true), // starts during it
            rally(35.0, 42.0, true), // ends during the second
        ];
        assert_eq!(
            combine(marked, &suggested),
            [
                rally(1.0, 5.0, true),
                rally(10.0, 20.0, false),
                rally(20.0, 30.0, true),
                rally(35.0, 40.0, true),
                rally(40.0, 50.0, false),
            ]
        );
    }

    #[test]
    fn small_helpers() {
        assert_eq!(chosen(None), None);
        assert_eq!(chosen(Some("")), None);
        assert_eq!(chosen(Some("game=3&x=1&game=5&game=a")), Some(vec![3, 5]));
        assert_eq!(clock(59.7), "1:00");
        assert_eq!(clock(125.0), "2:05");
        assert_eq!(group_label(0), "Under 5 s");
        assert_eq!(group_label(1), "5 to 10 s");
        assert_eq!(group_label(3), "20 s or more");
        assert!(near(grid_step(41.0), 20.0));
        assert!(near(grid_step(8.0), 2.0));
    }
}
