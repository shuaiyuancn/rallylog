use serde::{Deserialize, Serialize};

use crate::model::{FEATURES, Moment, model};

/// Shortest and longest rally, in tenths of a second.
const SHORTEST: usize = 9;
const LONGEST: usize = 900;
/// How readily a stretch is suggested. Higher finds more, and more that is not
/// a rally.
const EAGERNESS: f64 = 3.5;
const TENTH_S: f64 = 0.1;

/// A stretch of the video that may be a rally.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub start_s: f64,
    pub end_s: f64,
    /// Chance that this is exactly one rally, with both ends within a second.
    pub probability: f64,
}

pub(crate) fn suggest(rows: &[[f64; FEATURES]]) -> Vec<Suggestion> {
    let moments: Vec<Moment> = rows.iter().map(|row| model().moment(row)).collect();
    stretches(&moments)
        .into_iter()
        .map(|(first, last)| Suggestion {
            start_s: seconds(first),
            end_s: seconds(last),
            probability: model().exact.chance(evidence(&moments[first..=last])),
        })
        .collect()
}

#[expect(clippy::cast_precision_loss, reason = "frame counts are small")]
fn seconds(tenths: usize) -> f64 {
    tenths as f64 / (1.0 / TENTH_S)
}

/// What the probability of a whole suggestion is based on.
fn evidence(moments: &[Moment]) -> [f64; 4] {
    #[expect(clippy::cast_precision_loss, reason = "frame counts are small")]
    let count = moments.len() as f64;
    let play = moments.iter().map(|m| odds(m.play)).sum::<f64>() / count;
    let first = moments.first().map_or(0.0, |m| edge(m.start));
    let last = moments.last().map_or(0.0, |m| edge(m.end));
    [play, first, last, (count * TENTH_S).ln()]
}

fn odds(chance: f64) -> f64 {
    let chance = chance.clamp(1e-3, 1.0 - 1e-3);
    (chance / (1.0 - chance)).ln()
}

fn edge(chance: f64) -> f64 {
    chance.max(5e-3).ln()
}

/// The set of stretches, first and last frame each, that together agree best
/// with what the model says about every moment.
fn stretches(moments: &[Moment]) -> Vec<(usize, usize)> {
    // `play[i]` adds up the evidence for play before frame `i`.
    let mut play = vec![0.0];
    for (i, moment) in moments.iter().enumerate() {
        play.push(play[i] + odds(moment.play) * TENTH_S);
    }

    // The best total for the frames before `end`, and where the stretch that
    // finishes there starts, if one does.
    let mut best = vec![0.0; moments.len() + 1];
    let mut from: Vec<Option<usize>> = vec![None; moments.len() + 1];
    for end in 1..=moments.len() {
        best[end] = best[end - 1];
        let close = play[end] + edge(moments[end - 1].end) + EAGERNESS;
        for start in end.saturating_sub(LONGEST)..(end + 1).saturating_sub(SHORTEST) {
            let total = best[start] - play[start] + edge(moments[start].start) + close;
            if total > best[end] {
                best[end] = total;
                from[end] = Some(start);
            }
        }
    }

    let mut found = Vec::new();
    let mut end = moments.len();
    while end > 0 {
        if let Some(start) = from[end] {
            found.push((start, end - 1));
            end = start;
        } else {
            end -= 1;
        }
    }
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(length: usize, rallies: &[(usize, usize)]) -> Vec<Moment> {
        (0..length)
            .map(|i| {
                let yes = |is: bool| if is { 0.8 } else { 0.02 };
                Moment {
                    play: yes(rallies.iter().any(|&(a, b)| (a..=b).contains(&i))),
                    start: yes(rallies.iter().any(|&(a, _)| a == i)),
                    end: yes(rallies.iter().any(|&(_, b)| b == i)),
                }
            })
            .collect()
    }

    #[test]
    fn finds_clear_rallies_including_back_to_back_ones() {
        let rallies = [(0, 40), (100, 180), (181, 230), (400, 1200)];
        assert_eq!(stretches(&game(1300, &rallies)), rallies);
    }

    #[test]
    fn nothing_to_find() {
        assert_eq!(stretches(&[]), []);
        assert_eq!(stretches(&game(5, &[])), []);
        assert_eq!(stretches(&game(300, &[])), []);
    }
}
