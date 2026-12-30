//! Tells whether two videos were filmed from the same place, so that the court
//! corners marked in one can be used for the other.

use std::path::Path;

use rallylog_media::{GrayOptions, MediaError, gray_frames};

const WIDTH: usize = 320;
const HEIGHT: usize = 180;
/// Seconds between the pictures that make up the usual picture.
const EVERY_S: f64 = 15.0;
/// Two games from one fixed camera scored 0.997. Moving the picture by one
/// pixel, about 2 cm at the baseline, gave 0.79 and 0.64, and by two pixels
/// 0.62 and 0.36.
const SAME: f64 = 0.6;

pub(crate) fn same_view(a: &Path, b: &Path) -> Result<bool, MediaError> {
    Ok(likeness(&outlines(a)?, &outlines(b)?) >= SAME)
}

/// How much the usual picture changes around every pixel. The lines of the
/// court and the hall stand out, and the lighting matters little.
fn outlines(video: &Path) -> Result<Vec<f64>, MediaError> {
    let options = GrayOptions {
        width: WIDTH,
        height: HEIGHT,
        fps: 1.0 / EVERY_S,
        keyframes_only: true,
    };
    let mut frames = Vec::new();
    gray_frames(video, &options, |frame| frames.push(frame.to_vec()))?;
    Ok(edges(&usual(&frames)))
}

/// The median of the frames for every pixel, which leaves the players out.
fn usual(frames: &[Vec<u8>]) -> Vec<f64> {
    let mut values = Vec::with_capacity(frames.len());
    (0..WIDTH * HEIGHT)
        .map(|i| {
            values.clear();
            values.extend(frames.iter().map(|frame| frame[i]));
            values.sort_unstable();
            values.get(values.len() / 2).map_or(0.0, |v| f64::from(*v))
        })
        .collect()
}

fn edges(picture: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity((WIDTH - 2) * (HEIGHT - 2));
    for y in 1..HEIGHT - 1 {
        for x in 1..WIDTH - 1 {
            let i = y * WIDTH + x;
            out.push(
                (picture[i + 1] - picture[i - 1]).abs()
                    + (picture[i + WIDTH] - picture[i - WIDTH]).abs(),
            );
        }
    }
    out
}

/// The correlation of two pictures: 1 when they are the same, about 0 when they
/// have nothing in common or one of them is blank.
fn likeness(a: &[f64], b: &[f64]) -> f64 {
    let center = |v: &[f64]| -> Vec<f64> {
        let count: f64 = v.iter().map(|_| 1.0).sum();
        let mean = v.iter().sum::<f64>() / count;
        v.iter().map(|x| x - mean).collect()
    };
    let (a, b) = (center(a), center(b));
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let size = (dot(&a, &a) * dot(&b, &b)).sqrt();
    if size > 0.0 { dot(&a, &b) / size } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A court-like grid of thin lines, moved by some pixels.
    fn picture(moved: usize) -> Vec<f64> {
        (0..WIDTH * HEIGHT)
            .map(|i| {
                let (x, y) = (i % WIDTH + moved, i / WIDTH);
                if x % 61 == 0 || y % 47 == 0 {
                    220.0
                } else {
                    80.0
                }
            })
            .collect()
    }

    #[test]
    fn a_moved_camera_is_noticed() {
        let still = edges(&picture(0));
        let darker: Vec<f64> = picture(0).iter().map(|v| v * 0.6).collect();
        assert!(likeness(&still, &edges(&darker)) > 0.99);
        assert!(likeness(&still, &edges(&picture(4))) < SAME);
        assert!(likeness(&still, &edges(&vec![0.0; WIDTH * HEIGHT])) < SAME);
    }
}
