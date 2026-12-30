use std::sync::LazyLock;

use serde::Deserialize;

use crate::track::Player;

/// Seconds around each moment that its features average over, in tenths.
const WINDOWS: [(isize, isize); 6] = [(-40, -20), (-20, -8), (-8, 0), (0, 8), (8, 20), (20, 40)];
const SERIES: usize = 5;
pub const FEATURES: usize = SERIES * WINDOWS.len() + 4;

/// The middle of the near half in metres.
const MIDDLE_M: [f64; 2] = [3.0, 3.0];

/// Written by `training/train.py`.
static MODEL: LazyLock<Model> = LazyLock::new(|| {
    serde_json::from_str(include_str!("model.json")).expect("model.json matches the code")
});

#[derive(Deserialize)]
pub(crate) struct Model {
    play: Trees,
    start: Trees,
    end: Trees,
    pub(crate) accept: Accept,
}

/// Gradient-boosted decision trees that answer yes or no.
#[derive(Deserialize)]
struct Trees {
    base: f64,
    trees: Vec<Vec<Node>>,
}

/// Feature, threshold, node if at most the threshold, node if above, value.
/// A leaf leads to node 0.
#[derive(Deserialize)]
struct Node(usize, f64, usize, usize, f64);

/// Turns what is known about a whole suggestion into the chance that it is
/// accepted as one rally, without a change.
#[derive(Deserialize)]
pub(crate) struct Accept {
    base: f64,
    weights: [f64; 4],
}

/// The chance that a moment is in a rally, and that a rally starts or ends there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    pub play: f64,
    pub start: f64,
    pub end: f64,
}

pub(crate) fn model() -> &'static Model {
    &MODEL
}

impl Model {
    pub(crate) fn moment(&self, row: &[f64; FEATURES]) -> Moment {
        Moment {
            play: self.play.chance(row),
            start: self.start.chance(row),
            end: self.end.chance(row),
        }
    }
}

impl Trees {
    fn chance(&self, row: &[f64; FEATURES]) -> f64 {
        sigmoid(self.base + self.trees.iter().map(|tree| leaf(tree, row)).sum::<f64>())
    }
}

fn leaf(tree: &[Node], row: &[f64; FEATURES]) -> f64 {
    let mut at = 0;
    loop {
        let Node(feature, threshold, left, right, value) = tree[at];
        if left == 0 {
            return value;
        }
        at = if row[feature] <= threshold {
            left
        } else {
            right
        };
    }
}

impl Accept {
    pub(crate) fn chance(&self, evidence: [f64; 4]) -> f64 {
        let sum: f64 = self.weights.iter().zip(evidence).map(|(w, e)| w * e).sum();
        sigmoid(self.base + sum)
    }
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// `track` must have the player in at least one frame.
pub(crate) fn features(track: &[Option<Player>]) -> Vec<[f64; FEATURES]> {
    let fill = |value: fn(&Player) -> f64| fill(track.iter().map(|p| p.as_ref().map(value)));
    let across = smooth(&fill(|p| p.at[0]), 5);
    let along = smooth(&fill(|p| p.at[1]), 5);
    let motion = fill(|p| p.motion);
    let speed: Vec<f64> = slope(&across)
        .iter()
        .zip(slope(&along))
        .map(|(x, y)| x.hypot(y) * 10.0)
        .collect();
    let activity: Vec<f64> = smooth(&motion, 7)
        .iter()
        .zip(smooth(&speed, 7))
        .map(|(m, s)| (m * 4.0).max(s / 2.0))
        .collect();

    let away = |place: &[f64], middle: f64| place.iter().map(|v| (v - middle).abs()).collect();
    let series: [Vec<f64>; SERIES] = [
        motion.iter().map(|m| (m * 4.0).min(3.0)).collect(),
        speed.iter().map(|s| s.min(5.0)).collect(),
        fill(|p| p.aspect),
        away(&along, MIDDLE_M[1]),
        away(&across, MIDDLE_M[0]),
    ];

    (0..track.len())
        .map(|i| {
            let mut row = [0.0; FEATURES];
            let means = series
                .iter()
                .flat_map(|values| WINDOWS.map(|(from, to)| mean(values, i, from, to)));
            let before = |n: usize| {
                let part = &activity[i.saturating_sub(n)..=i];
                part.iter().copied().fold(f64::INFINITY, f64::min)
            };
            let after = |n: usize| {
                let part = &activity[i..(i + n).min(activity.len())];
                part.iter().copied().fold(0.0, f64::max)
            };
            let bursts = [before(10), before(30), after(10), after(20)];
            for (cell, value) in row.iter_mut().zip(means.chain(bursts)) {
                *cell = value;
            }
            row
        })
        .collect()
}

/// Draws a straight line over the frames where the player was not found.
fn fill(values: impl Iterator<Item = Option<f64>>) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    let mut last: Option<f64> = None;
    let mut missing = 0_u32;
    for value in values {
        let Some(value) = value else {
            missing += 1;
            continue;
        };
        let from = last.unwrap_or(value);
        let step = (value - from) / f64::from(missing + 1);
        out.extend((1..=missing).map(|k| from + step * f64::from(k)));
        out.push(value);
        last = Some(value);
        missing = 0;
    }
    out.extend((0..missing).map(|_| last.unwrap_or(0.0)));
    out
}

/// Mean of the values from `i + from` to `i + to`, repeating the first and last
/// value beyond the ends.
fn mean(values: &[f64], i: usize, from: isize, to: isize) -> f64 {
    let mut sum = 0.0;
    let mut count = 0.0;
    for offset in from..=to {
        sum += values[i.saturating_add_signed(offset).min(values.len() - 1)];
        count += 1.0;
    }
    sum / count
}

/// Moving average over `width` values, which has to be odd.
fn smooth(values: &[f64], width: isize) -> Vec<f64> {
    (0..values.len())
        .map(|i| mean(values, i, -(width / 2), width / 2))
        .collect()
}

/// Change per frame.
fn slope(values: &[f64]) -> Vec<f64> {
    let last = values.len() - 1;
    (0..values.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(1), (i + 1).min(last));
            if b - a == 2 {
                (values[b] - values[a]) / 2.0
            } else {
                values[b] - values[a]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    #[test]
    fn missing_frames_are_filled_in() {
        let filled = fill([None, Some(1.0), None, None, Some(4.0), None].into_iter());
        assert!(close(&filled, &[1.0, 1.0, 2.0, 3.0, 4.0, 4.0]));
    }

    #[test]
    fn averages_and_slopes_hold_at_the_ends() {
        assert!(close(&smooth(&[0.0, 3.0, 6.0], 3), &[1.0, 3.0, 5.0]));
        assert!(close(&slope(&[0.0, 1.0, 4.0]), &[1.0, 2.0, 3.0]));
        assert!(close(&slope(&[7.0]), &[0.0]));
    }

    #[test]
    fn trees_follow_their_thresholds() {
        let tree = [
            Node(1, 0.5, 1, 2, 0.0),
            Node(0, 0.0, 0, 0, -3.0),
            Node(0, 0.0, 0, 0, 3.0),
        ];
        let mut row = [0.0; FEATURES];
        assert!((leaf(&tree, &row) + 3.0).abs() < 1e-9);
        row[1] = 0.6;
        assert!((leaf(&tree, &row) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn the_stored_model_fits_the_features() {
        for trees in [&model().play, &model().start, &model().end] {
            for tree in &trees.trees {
                for (i, &Node(feature, _, left, right, _)) in tree.iter().enumerate() {
                    assert!(feature < FEATURES);
                    assert!(left < tree.len() && right < tree.len());
                    // Branches only lead forward, so every walk ends.
                    assert!(left == 0 || (left > i && right > i));
                }
            }
        }
    }
}
