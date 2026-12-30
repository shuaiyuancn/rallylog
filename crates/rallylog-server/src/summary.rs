//! What the rallies say about one session, and about several.
//!
//! Suggested rallies that the user has not checked count too, and the pages
//! then call their results provisional. Only start and end times are used, so a
//! rest is simply the time between two rallies. A missing rally makes one rest
//! too long, which is why the pages show medians and say when a session looks
//! incomplete.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::response::Html;
use maud::{Html as MaudHtml, html};
use rallylog_core::{Game, GameId, Store, StoreError};

use crate::AppState;
use crate::web::{AppError, layout};

const STYLE: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/summary.css"));

/// A game to 21 cannot be won in fewer rallies.
const FEWEST_RALLIES: usize = 21;
/// Halves shorter than this say too little to compare.
const FEWEST_IN_HALF: usize = 10;
/// Smaller changes between the halves are left unsaid.
const NOTABLE_CHANGE: f64 = 0.2;
/// How many sessions a comparison between sessions needs before the latest one.
const FEWEST_EARLIER: usize = 3;
/// Upper ends of the length groups, in seconds. The last group is open.
const LENGTH_GROUPS: [f64; 3] = [5.0, 10.0, 20.0];

/// How suggestions compared with rallies read from still pictures, in two games.
const HOW_GOOD: &str = "In two trial games, about 1 in 10 rallies was missed and about 3 in 10 \
     suggestions started or ended more than a second off.";

/// A rally the user marked or confirmed, or a suggestion not checked yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rally {
    pub start_s: f64,
    pub end_s: f64,
    pub suggested: bool,
}

impl Rally {
    fn length(&self) -> f64 {
        self.end_s - self.start_s
    }
}

/// The rallies of a game in order, with the suggestions still to be checked.
pub(crate) fn rallies(store: &Store, id: GameId) -> Result<Vec<Rally>, StoreError> {
    let marked: Vec<Rally> = store
        .list_rallies(id)?
        .iter()
        .map(|r| Rally {
            start_s: r.start_s,
            end_s: r.end_s,
            suggested: false,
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

#[derive(Debug, Clone, PartialEq)]
struct Halves {
    first: f64,
    second: f64,
}

impl Halves {
    /// The change from the first half to the second, if it is worth a sentence.
    fn notable(&self) -> Option<&'static str> {
        let change = (self.second - self.first) / self.first;
        if change >= NOTABLE_CHANGE {
            Some("longer")
        } else if change <= -NOTABLE_CHANGE {
            Some("shorter")
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Stats {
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
}

impl Stats {
    /// `None` when nothing is marked.
    fn new(rallies: &[Rally]) -> Option<Self> {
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
        Some(Self {
            unchecked: rallies.iter().filter(|r| r.suggested).count(),
            play_s: lengths.iter().sum(),
            median_length_s: median(&lengths)?,
            longest,
            median_rest_s: median(&rests),
            groups,
            length_halves: halves(&lengths),
            rest_halves: halves(&rests),
            lengths,
        })
    }

    fn incomplete(&self) -> bool {
        self.lengths.len() < FEWEST_RALLIES
    }
}

fn median(values: &[f64]) -> Option<f64> {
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

fn number(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::MAX, f64::from)
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / number(values.len())
}

fn seconds(s: f64) -> String {
    format!("{s:.1} s")
}

fn clock(s: f64) -> String {
    let total = s.max(0.0).round();
    format!("{:.0}:{:02.0}", (total / 60.0).floor(), total % 60.0)
}

fn group_label(i: usize) -> String {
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
fn rally_url(id: GameId, rally: &Rally) -> String {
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
    [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0]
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
        svg .chart viewBox=(format!("0 0 {width} {}", bottom + 22.0)) role="group" aria-label=(name) {
            @for line in (0..=4_u8).map(|i| f64::from(i) * step).filter(|v| *v <= top_value) {
                line x1=(px(LEFT)) x2=(px(width)) y1=(px(y(line))) y2=(px(y(line))) {}
                text x=(px(LEFT - 6.0)) y=(px(y(line) + 4.0)) text-anchor="end" { (line) }
            }
            @for (i, bar) in bars.iter().enumerate() {
                @let x = LEFT + slot * number(i);
                a .item href=(bar.url) aria-label=(bar.title) {
                    title { (bar.title) }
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
            span .key {} "Marked or confirmed"
            span .key .unchecked {} (unchecked)
        }
    }
}

// ---- One session

fn session_sentences(stats: &Stats) -> Vec<String> {
    let mut out = Vec::new();
    for (what, halves) in [
        ("Rallies", &stats.length_halves),
        ("Rests between rallies", &stats.rest_halves),
    ] {
        if let Some(halves) = halves
            && let Some(change) = halves.notable()
        {
            out.push(format!(
                "{what} were {change} in the second half: a median of {}, against {} in the first half.",
                seconds(halves.second),
                seconds(halves.first)
            ));
        }
    }
    out
}

pub(crate) async fn session_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Html<String>, AppError> {
    let store = Arc::clone(&state.store);
    let (game, found) = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let Some(game) = guard.get_game(GameId(id))? else {
            return Ok(None);
        };
        let found = rallies(&guard, game.id)?;
        Ok::<_, StoreError>(Some((game, found)))
    })
    .await??
    .ok_or_else(|| AppError::NotFound(format!("Game {id} not found.")))?;

    let body = html! {
        style { (STYLE) }
        p { a href=(format!("/games/{id}")) { "Back to " (game.title) } }
        h2 { "Summary: " (game.title) }
        @if let Some(stats) = Stats::new(&found) {
            (render_session(&game, &found, &stats))
        } @else {
            p { "There are no rallies yet." }
            @if game.proxy_path.is_some() {
                p { a href=(format!("/games/{id}/review")) { "Mark rallies" } }
            }
        }
    };
    Ok(Html(
        layout(&format!("Summary: {}", game.title), &body).into_string(),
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
            p .provisional {
                strong { "Provisional. " }
                (stats.unchecked) " of " (count) " rallies are suggestions you have not checked. "
                (HOW_GOOD) " "
                a href=(format!("/games/{}/review", game.id.0)) { "Check them" }
            }
        }
        dl .tiles {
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
            ul { @for sentence in &sentences { li { (sentence) } } }
        }
        h3 { "Length of each rally, in seconds" }
        p .note { "In the order they were played. Click a bar to watch the rally." }
        (bar_chart("Length of each rally in seconds", 860.0, &bars))
        @if stats.unchecked > 0 { (legend("Not checked yet")) }
        h3 { "Short and long rallies" }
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
        h3 { "All rallies" }
        (rally_table(game.id, rallies))
    }
}

fn rally_table(id: GameId, rallies: &[Rally]) -> MaudHtml {
    html! {
        table {
            thead { tr { th .n { "Rally" } th .n { "Starts at" } th .n { "Length" } th .n { "Rest after" } } }
            tbody {
                @for (i, rally) in rallies.iter().enumerate() {
                    tr {
                        td .n {
                            @if rally.suggested { "not checked " }
                            a href=(rally_url(id, rally)) { (i + 1) }
                        }
                        td .n { (clock(rally.start_s)) }
                        td .n { (seconds(rally.length())) }
                        td .n {
                            @if let Some(next) = rallies.get(i + 1) { (seconds(next.start_s - rally.end_s)) }
                            @else { "-" }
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

type PickHalves = fn(&Stats) -> Option<&Halves>;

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
    let halves: [(&str, PickHalves); 2] = [
        ("Rallies", |s| s.length_halves.as_ref()),
        ("Rests between rallies", |s| s.rest_halves.as_ref()),
    ];
    for (what, pick) in halves {
        let compared: Vec<&Halves> = sessions.iter().filter_map(|s| pick(&s.stats)).collect();
        for change in ["longer", "shorter"] {
            let n = compared
                .iter()
                .filter(|h| h.notable() == Some(change))
                .count();
            if n >= 2 && 2 * n > compared.len() {
                out.push(format!(
                    "{what} were at least {:.0}% {change} in the second half in {n} of {} sessions.",
                    NOTABLE_CHANGE * 100.0,
                    compared.len()
                ));
            }
        }
    }
    out
}

/// The games asked for with `?game=1&game=2`. `None` means all of them.
fn chosen(query: Option<&str>) -> Option<Vec<i64>> {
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
            match Stats::new(&rallies(&guard, game.id)?) {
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
        p { a href="/" { "Back to games" } }
        h2 { "Across sessions" }
        (render_across(&sessions, unmarked, &is_chosen))
    };
    Ok(Html(layout("Across sessions", &body).into_string()))
}

fn render_across(
    sessions: &[Session],
    unmarked: usize,
    is_chosen: &dyn Fn(&Session) -> bool,
) -> MaudHtml {
    if sessions.is_empty() {
        return html! { p { "No session has rallies yet." } };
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
    let bars = |value: fn(&Stats) -> Option<f64>| -> Vec<Bar> {
        sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| is_chosen(s))
            .filter_map(|(i, s)| {
                let value = value(&s.stats)?;
                Some(Bar {
                    value,
                    label: (i + 1).to_string(),
                    title: format!("{}: {}", s.game.title, seconds(value)),
                    unchecked: s.stats.unchecked > 0,
                    url: format!("/games/{}/summary", s.game.id.0),
                })
            })
            .collect()
    };

    html! {
        p .note {
            "In the order the videos were uploaded."
            @if unmarked > 0 {
                " Not included: " (unmarked) @if unmarked == 1 { " session" } @else { " sessions" }
                " without rallies."
            }
        }
        @if unchecked > 0 {
            p .provisional {
                strong { "Provisional. " }
                (unchecked) " of " (rallies) " rallies are suggestions you have not checked. " (HOW_GOOD)
                @if !checked.is_empty() {
                    " " a href=(format!("/summary?{}", checked.join("&"))) { "Show only fully checked sessions" }
                }
            }
        }
        dl .tiles {
            div { dt { "Sessions" } dd { (shown.len()) } }
            div { dt { "Rallies" } dd { (rallies) } }
            div { dt { "Time in play" } dd { (clock(play_s)) } }
        }
        @if !sentences.is_empty() {
            ul { @for sentence in &sentences { li { (sentence) } } }
        }
        @if full.len() < FEWEST_EARLIER + 1 {
            p .note { "Once " (FEWEST_EARLIER + 1) " sessions have at least " (FEWEST_RALLIES) " rallies each, the latest is compared with the earlier ones." }
        }
        div .pair {
            div {
                h3 { "Median rally, in seconds" }
                (bar_chart("Median rally in seconds, by session", 420.0, &bars(|s| Some(s.median_length_s))))
            }
            div {
                h3 { "Median rest, in seconds" }
                (bar_chart("Median rest in seconds, by session", 420.0, &bars(|s| s.median_rest_s)))
            }
        }
        @if unchecked > 0 { (legend("Not fully checked yet")) }
        (session_table(sessions, is_chosen))
    }
}

fn session_table(sessions: &[Session], is_chosen: &dyn Fn(&Session) -> bool) -> MaudHtml {
    html! {
        form method="get" action="/summary" style="max-width: none" {
            div .wide {
                table {
                    thead {
                        tr {
                            th { "Include" } th .n { "No." } th { "Session" } th .n { "Rallies" }
                            th .n { "To check" } th .n { "In play" } th .n { "Median rally" } th .n { "Longest" } th .n { "Median rest" }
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
                                    @if s.stats.incomplete() { " (some rallies may be missing)" }
                                }
                                td .n { (s.stats.lengths.len()) }
                                td .n { (s.stats.unchecked) }
                                td .n { (clock(s.stats.play_s)) }
                                td .n { (seconds(s.stats.median_length_s)) }
                                td .n { (seconds(s.stats.lengths[s.stats.longest])) }
                                td .n { (s.stats.median_rest_s.map_or_else(|| "-".to_owned(), seconds)) }
                            }
                        }
                    }
                }
            }
            div { button type="submit" { "Show only the ticked sessions" } }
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
                }
            })
            .collect()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn a_session_is_measured_from_its_marks() {
        assert!(Stats::new(&[]).is_none());
        let stats = Stats::new(&rallies(&[
            (4.0, 10.0),
            (25.0, 60.0),
            (7.0, 12.0),
            (5.0, 0.0),
        ]))
        .expect("stats");
        assert!(near(stats.play_s, 41.0));
        assert!(near(stats.median_length_s, 6.0));
        assert!(near(stats.median_rest_s.expect("rest"), 12.0));
        assert_eq!(stats.longest, 1);
        assert_eq!(stats.groups, [1, 2, 0, 1]);
        assert!(stats.incomplete());
        assert_eq!(session_sentences(&stats), Vec::<String>::new());

        let one = Stats::new(&rallies(&[(4.0, 0.0)])).expect("stats");
        assert_eq!(one.median_rest_s, None);
    }

    #[test]
    fn halves_are_compared_only_with_enough_rallies_and_change() {
        let mut times = vec![(6.0, 10.0); 11];
        times.extend([(6.5, 15.0); 11]);
        let stats = Stats::new(&rallies(&times)).expect("stats");
        assert_eq!(
            session_sentences(&stats),
            ["Rests between rallies were longer in the second half: \
                 a median of 15.0 s, against 10.0 s in the first half."]
        );
        assert!(
            Stats::new(&rallies(&times[2..20]))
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
            stats: Stats::new(&rallies(&[(length, 10.0); 21])).expect("stats"),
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
