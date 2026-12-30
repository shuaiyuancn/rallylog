//! How the player moved during the rallies.
//!
//! The positions are where the feet are in the picture, ten times a second.
//! They wobble by about 5 cm when the player stands still and jump when a leg
//! is missed, so they are smoothed over about a second before anything is
//! measured. More or less smoothing changes the distance by up to a tenth.

use maud::{Html as MaudHtml, html};
use rallylog_detect::FPS;

use crate::summary::{Rally, median, number};

/// Metres from the left sideline and from the baseline.
pub(crate) type Place = [f64; 2];

/// The near half in metres, to the outer lines.
const WIDTH_M: f64 = 6.1;
const LENGTH_M: f64 = 6.7;
const SHORT_SERVICE_M: f64 = 4.72;
/// Frames looked at together to drop jumps, and then to smooth.
const DROP: usize = 5;
const SMOOTH: usize = 7;
/// Frames before and after the start of a rally in which the player is ready.
const BEFORE: usize = 9;
const AFTER: usize = 3;
/// A rally is measured if the player was seen in at least this share of it.
const MIN_SEEN: f64 = 0.7;
/// Going this far from the middle counts as leaving it, and coming this close
/// as being back.
const AWAY_M: f64 = 1.5;
const BACK_M: f64 = 0.75;
/// The heatmap: square cells, from behind the baseline to the net.
const CELL_M: f64 = 0.61;
const COLUMNS: u8 = 10;
const ROWS: u8 = 13;
const BEHIND_M: f64 = 2.0 * CELL_M;

pub(crate) type Track = Vec<Option<Place>>;

/// Reads a track as it is stored, in centimetres.
pub(crate) fn parse(json: &str) -> Result<Track, serde_json::Error> {
    let points: Vec<Option<[i32; 2]>> = serde_json::from_str(json)?;
    Ok(points
        .into_iter()
        .map(|p| p.map(|p| p.map(|cm| f64::from(cm) / 100.0)))
        .collect())
}

pub(crate) fn to_json(track: &[Option<Place>]) -> Result<String, serde_json::Error> {
    #[expect(clippy::cast_possible_truncation, reason = "a court is small")]
    let points: Vec<Option<[i32; 2]>> = track
        .iter()
        .map(|p| p.map(|p| p.map(|m| (m * 100.0).round() as i32)))
        .collect();
    serde_json::to_string(&points)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Run {
    pub distance_m: f64,
    /// Average over the rally, in metres a second.
    pub speed: f64,
    pub top_speed: f64,
    /// Where the player was at the end.
    pub end: Place,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Movement {
    /// One for each rally. `None` where the player was not seen well enough.
    pub runs: Vec<Option<Run>>,
    /// Seconds from the farthest point back to the middle, in order.
    pub returns_s: Vec<f64>,
    /// The player's own middle: the median position in the rallies.
    pub middle: Place,
    places: Vec<Place>,
}

impl Movement {
    /// `None` if the player was not seen well enough in any rally.
    pub(crate) fn new(rallies: &[Rally], track: &[Option<Place>]) -> Option<Self> {
        let path = steady(track)?;
        let paths: Vec<Option<&[Place]>> = rallies
            .iter()
            .map(|rally| {
                let frames = frame(rally.start_s)..(frame(rally.end_s) + 1).min(path.len());
                let seen = track.get(frames.clone())?.iter().flatten().count();
                (frames.len() > 1 && number(seen) >= MIN_SEEN * number(frames.len()))
                    .then(|| &path[frames])
            })
            .collect();
        let places: Vec<Place> = paths.iter().flatten().copied().flatten().copied().collect();
        let middle = [0, 1].map(|axis| {
            let values: Vec<f64> = places.iter().map(|p| p[axis]).collect();
            median(&values)
        });
        let middle = [middle[0]?, middle[1]?];
        Some(Self {
            runs: paths.iter().map(|path| path.map(run)).collect(),
            returns_s: paths
                .iter()
                .flatten()
                .flat_map(|path| returns(path, middle))
                .collect(),
            middle,
            places,
        })
    }

    pub(crate) fn speeds(&self) -> Vec<f64> {
        self.runs.iter().flatten().map(|run| run.speed).collect()
    }

    pub(crate) fn distance_m(&self) -> f64 {
        self.runs.iter().flatten().map(|run| run.distance_m).sum()
    }

    /// Of the time in rallies, how much was spent between these places.
    fn share(&self, from: Place, to: Place) -> f64 {
        let inside = |p: &&Place| (0..2).all(|axis| p[axis] >= from[axis] && p[axis] < to[axis]);
        number(self.places.iter().filter(inside).count()) / number(self.places.len())
    }
}

/// Where the player stood just before `start_s`, if they were seen.
pub(crate) fn before(track: &[Option<Place>], start_s: f64) -> Option<Place> {
    let start = frame(start_s);
    let frames = start.saturating_sub(BEFORE)..(start + AFTER).min(track.len());
    let seen: Vec<Place> = track.get(frames)?.iter().flatten().copied().collect();
    if seen.len() < AFTER {
        return None;
    }
    let middle = |axis: usize| median(&seen.iter().map(|p| p[axis]).collect::<Vec<_>>());
    Some([middle(0)?, middle(1)?])
}

/// The third between the baseline and the short service line (0 is the back
/// one), and whether it is the right half.
pub(crate) fn part(place: Place) -> (usize, bool) {
    let third = SHORT_SERVICE_M / 3.0;
    let row = usize::from(place[1] >= third) + usize::from(place[1] >= 2.0 * third);
    (row, place[0] >= WIDTH_M / 2.0)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "times are checked to be positive and are short"
)]
fn frame(seconds: f64) -> usize {
    (seconds * FPS).round() as usize
}

/// Fills the gaps in a track in a straight line and takes out the noise.
fn steady(track: &[Option<Place>]) -> Option<Vec<Place>> {
    let seen: Vec<(usize, Place)> = track
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, (*p)?)))
        .collect();
    let (first, last) = (seen.first()?.1, seen.last()?.1);
    let mut filled = Vec::with_capacity(track.len());
    let mut next = 0;
    for i in 0..track.len() {
        while next < seen.len() && seen[next].0 < i {
            next += 1;
        }
        filled.push(match (next.checked_sub(1), seen.get(next)) {
            (_, Some((at, place))) if *at == i => *place,
            (Some(before), Some((after, to))) => {
                let (before, from) = seen[before];
                let part = number(i - before) / number(after - before);
                [0, 1].map(|axis| from[axis] + part * (to[axis] - from[axis]))
            }
            (None, _) => first,
            (_, None) => last,
        });
    }
    let calm = around(&filled, DROP, |values| {
        values.sort_unstable_by(f64::total_cmp);
        values[values.len() / 2]
    });
    Some(around(&calm, SMOOTH, |values| {
        values.iter().sum::<f64>() / number(values.len())
    }))
}

/// Replaces every place by what `sum_up` makes of the `size` places around it.
fn around(path: &[Place], size: usize, sum_up: impl Fn(&mut [f64]) -> f64) -> Vec<Place> {
    let reach = size / 2;
    let mut values = Vec::with_capacity(size);
    (0..path.len())
        .map(|i| {
            [0, 1].map(|axis| {
                values.clear();
                let near = i.saturating_sub(reach)..(i + reach + 1).min(path.len());
                values.extend(path[near].iter().map(|p| p[axis]));
                sum_up(&mut values)
            })
        })
        .collect()
}

fn apart(a: Place, b: Place) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn run(path: &[Place]) -> Run {
    let steps: Vec<f64> = path.windows(2).map(|w| apart(w[0], w[1])).collect();
    let distance_m: f64 = steps.iter().sum();
    Run {
        distance_m,
        speed: distance_m / number(steps.len()) * FPS,
        top_speed: steps.iter().copied().fold(0.0, f64::max) * FPS,
        end: path[path.len() - 1],
    }
}

/// How long the player took to come back each time they left the middle. A
/// return that the end of the rally cut short is left out.
fn returns(path: &[Place], middle: Place) -> Vec<f64> {
    let mut out = Vec::new();
    // When the player was farthest away, and how far.
    let mut farthest: Option<(usize, f64)> = None;
    for (i, place) in path.iter().enumerate() {
        let away = apart(*place, middle);
        if let Some((since, _)) = farthest
            && away <= BACK_M
        {
            out.push(number(i - since) / FPS);
            farthest = None;
        } else if away >= farthest.map_or(AWAY_M, |(_, most)| most) {
            farthest = Some((i, away));
        }
    }
    out
}

// ---- Drawing

/// The thirds between the baseline and the short service line, left and right.
/// The feet seldom go past that line, so thirds of the whole half would leave
/// the front one empty.
pub(crate) fn zone_table(movement: &Movement) -> MaudHtml {
    let third = SHORT_SERVICE_M / 3.0;
    let rows = [
        ("Front", 2.0 * third, f64::INFINITY),
        ("Middle", third, 2.0 * third),
        ("Back", f64::NEG_INFINITY, third),
    ];
    let half = WIDTH_M / 2.0;
    let share = |from: Place, to: Place| format!("{:.0}%", 100.0 * movement.share(from, to));
    html! {
        table {
            thead { tr { th { "Part of your half" } th .n { "Left" } th .n { "Right" } } }
            tbody {
                @for (name, from, to) in rows {
                    tr {
                        td { (name) }
                        td .n { (share([f64::NEG_INFINITY, from], [half, to])) }
                        td .n { (share([half, from], [f64::INFINITY, to])) }
                    }
                }
            }
        }
    }
}

/// The near half from above, with the net at the top as in the video.
pub(crate) fn heatmap(movement: &Movement) -> MaudHtml {
    const SCALE: f64 = 50.0;
    const EDGE: f64 = 10.0;
    let px = |v: f64| format!("{v:.1}");
    let x = |m: f64| px(EDGE + m * SCALE);
    let y = |m: f64| px(EDGE + (LENGTH_M - m) * SCALE);
    let cells: Vec<(Place, f64)> = (0..ROWS)
        .flat_map(|row| (0..COLUMNS).map(move |column| (column, row)))
        .map(|(column, row)| {
            let from = [
                f64::from(column) * CELL_M,
                f64::from(row) * CELL_M - BEHIND_M,
            ];
            (from, movement.share(from, from.map(|v| v + CELL_M)))
        })
        .collect();
    let most = cells.iter().map(|(_, share)| *share).fold(0.0, f64::max);
    // The lines: both ends in metres across and along.
    let lines = [
        [0.0, 0.0, WIDTH_M, 0.0],
        [0.0, 0.76, WIDTH_M, 0.76],
        [0.0, SHORT_SERVICE_M, WIDTH_M, SHORT_SERVICE_M],
        [0.0, 0.0, 0.0, LENGTH_M],
        [0.46, 0.0, 0.46, LENGTH_M],
        [WIDTH_M - 0.46, 0.0, WIDTH_M - 0.46, LENGTH_M],
        [WIDTH_M, 0.0, WIDTH_M, LENGTH_M],
        [WIDTH_M / 2.0, 0.0, WIDTH_M / 2.0, SHORT_SERVICE_M],
    ];
    let size = [
        2.0 * EDGE + WIDTH_M * SCALE,
        2.0 * EDGE + (LENGTH_M + BEHIND_M) * SCALE,
    ];
    html! {
        svg .court viewBox=(format!("0 0 {:.0} {:.0}", size[0], size[1])) role="img"
            aria-label="Where you were during rallies. The table has the shares for each part." {
            @for (from, share) in &cells {
                @if *share > 0.0 {
                    rect .cell x=(x(from[0])) y=(y(from[1] + CELL_M))
                        width=(px(CELL_M * SCALE)) height=(px(CELL_M * SCALE))
                        fill-opacity=(format!("{:.3}", share / most)) {
                        title { (format!("{:.1}% of the time", 100.0 * share)) }
                    }
                }
            }
            @for [x1, y1, x2, y2] in lines {
                line x1=(x(x1)) y1=(y(y1)) x2=(x(x2)) y2=(y(y2)) {}
            }
            line .net x1=(x(0.0)) y1=(y(LENGTH_M)) x2=(x(WIDTH_M)) y2=(y(LENGTH_M)) {}
            circle cx=(x(movement.middle[0])) cy=(y(movement.middle[1])) r="6" {
                title { "Your middle" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rally(start_s: f64, end_s: f64) -> Rally {
        Rally {
            start_s,
            end_s,
            suggested: false,
            ending: None,
            guess: None,
        }
    }

    fn near(a: f64, b: f64, off: f64) -> bool {
        (a - b).abs() <= off
    }

    /// Stands at the middle, runs two metres back in a second, waits a second,
    /// comes back in two, and waits again.
    fn there_and_back() -> Track {
        (0..100_u8)
            .map(|i| {
                let t = f64::from(i) / FPS;
                let back = match t {
                    t if t < 4.0 => 0.0,
                    t if t < 5.0 => 2.0 * (t - 4.0),
                    t if t < 6.0 => 2.0,
                    t if t < 8.0 => 8.0 - t,
                    _ => 0.0,
                };
                Some([3.0, 3.0 - back])
            })
            .collect()
    }

    #[test]
    fn a_run_is_measured_despite_gaps_and_jumps() {
        let mut track = there_and_back();
        track[20] = Some([5.5, 3.0]);
        track[44..47].fill(None);
        let movement = Movement::new(&[rally(0.0, 9.9)], &track).expect("movement");
        let run = movement.runs[0].expect("run");
        assert!(near(run.distance_m, 4.0, 0.2), "{run:?}");
        assert!(near(run.speed, 0.4, 0.03), "{run:?}");
        assert!(near(run.top_speed, 2.0, 0.2), "{run:?}");
        assert!(near(movement.middle[1], 3.0, 0.1));
        // From leaving the far point to 75 cm from the middle.
        assert_eq!(movement.returns_s.len(), 1);
        assert!((1.1..=2.4).contains(&movement.returns_s[0]), "{movement:?}");
        assert!(near(movement.share([0.0, -9.0], [9.0, 9.0]), 1.0, 1e-9));
    }

    #[test]
    fn what_was_not_seen_is_not_measured() {
        let mut track = there_and_back();
        track[50..].fill(None);
        let rallies = [rally(0.0, 4.0), rally(5.0, 9.0), rally(20.0, 25.0)];
        let movement = Movement::new(&rallies, &track).expect("movement");
        assert!(movement.runs[0].is_some());
        assert_eq!(movement.runs[1..], [None, None]);
        assert!(Movement::new(&rallies[1..], &track).is_none());
        assert!(Movement::new(&rallies, &[None; 100]).is_none());
        // Never came back before the rally ended.
        let cut = Movement::new(&[rally(0.0, 6.0)], &there_and_back()).expect("movement");
        assert_eq!(cut.returns_s, Vec::<f64>::new());
    }

    #[test]
    fn a_track_survives_storing() {
        let track = vec![Some([3.05, -0.4]), None, Some([0.0, 6.7])];
        let json = to_json(&track).expect("json");
        assert_eq!(json, "[[305,-40],null,[0,670]]");
        assert_eq!(parse(&json).expect("track"), track);
    }
}
