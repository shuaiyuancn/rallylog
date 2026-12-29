use crate::court::{Court, Homography};

pub(crate) const WIDTH: usize = 320;
pub(crate) const HEIGHT: usize = 180;

/// How much brighter or darker than the background a moved pixel is.
const DIFFERS: u8 = 22;
/// The same between two frames in a row.
const CHANGED: u8 = 18;
/// What counts as a person, in pixels.
const MIN_PERSON_HEIGHT: usize = 18;
const MAX_PERSON_WIDTH: usize = 90;
const MIN_PERSON_AREA: usize = 80;
/// How far outside the half court, in metres, the feet may be.
const ACROSS_M: std::ops::Range<f64> = -0.7..6.6;
const ALONG_M: std::ops::Range<f64> = -1.2..6.9;

/// Where the player is in one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Player {
    /// Metres from the left sideline and from the baseline.
    pub at: [f64; 2],
    /// Width of the shape divided by its height. A lunge is wide.
    pub aspect: f64,
    /// Share of the shape that changed since the last frame.
    pub motion: f64,
}

/// The usual picture: the median of the samples for every pixel.
pub(crate) fn background(samples: &[Vec<u8>]) -> Vec<u8> {
    let mut values = Vec::with_capacity(samples.len());
    (0..WIDTH * HEIGHT)
        .map(|i| {
            values.clear();
            values.extend(samples.iter().map(|sample| sample[i]));
            if values.is_empty() {
                return 0;
            }
            let middle = values.len() / 2;
            *values.select_nth_unstable(middle).1
        })
        .collect()
}

pub(crate) struct Tracker {
    background: Vec<u8>,
    to_metres: Homography,
    previous: Option<Vec<u8>>,
    track: Vec<Option<Player>>,
}

struct Shape {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
    pixels: Vec<usize>,
}

impl Tracker {
    pub(crate) fn new(background: Vec<u8>, court: &Court) -> Self {
        Self {
            background,
            to_metres: court.metres(),
            previous: None,
            track: Vec::new(),
        }
    }

    pub(crate) fn finish(self) -> Vec<Option<Player>> {
        self.track
    }

    pub(crate) fn push(&mut self, frame: &[u8]) {
        let moved: Vec<bool> = frame
            .iter()
            .zip(&self.background)
            .map(|(a, b)| a.abs_diff(*b) > DIFFERS)
            .collect();
        let player = shapes(close(&moved))
            .into_iter()
            .filter_map(|shape| Some((self.feet(&shape)?, shape)))
            .max_by_key(|(_, shape)| shape.pixels.len())
            .map(|(at, shape)| self.describe(frame, at, &shape));
        self.track.push(player);
        self.previous = Some(frame.to_vec());
    }

    /// Where a person-sized shape stands, if that is on the near half.
    fn feet(&self, shape: &Shape) -> Option<[f64; 2]> {
        if shape.bottom - shape.top < MIN_PERSON_HEIGHT
            || shape.right - shape.left > MAX_PERSON_WIDTH
            || shape.pixels.len() < MIN_PERSON_AREA
        {
            return None;
        }
        let mut columns: Vec<usize> = shape
            .pixels
            .iter()
            .filter(|&&i| i / WIDTH + 3 >= shape.bottom)
            .map(|i| i % WIDTH)
            .collect();
        columns.sort_unstable();
        columns.dedup();
        let x = columns.iter().map(|&x| number(x)).sum::<f64>() / number(columns.len());
        let at = self
            .to_metres
            .map(x / number(WIDTH), number(shape.bottom) / number(HEIGHT));
        (ACROSS_M.contains(&at[0]) && ALONG_M.contains(&at[1])).then_some(at)
    }

    fn describe(&self, frame: &[u8], at: [f64; 2], shape: &Shape) -> Player {
        let height = number(shape.bottom - shape.top);
        let changed = self.previous.as_ref().map_or(0, |previous| {
            (shape.top.saturating_sub(4)..(shape.bottom + 2).min(HEIGHT))
                .flat_map(|y| {
                    (shape.left.saturating_sub(6)..(shape.right + 6).min(WIDTH))
                        .map(move |x| y * WIDTH + x)
                })
                .filter(|&i| frame[i].abs_diff(previous[i]) > CHANGED)
                .count()
        });
        Player {
            at,
            aspect: number(shape.right - shape.left) / height,
            motion: number(changed) / (height * height),
        }
    }
}

#[expect(clippy::cast_precision_loss, reason = "pixel counts are small")]
fn number(value: usize) -> f64 {
    value as f64
}

/// Closes gaps of up to four rows and two columns, so that a leg or an arm
/// stays part of the body.
fn close(mask: &[bool]) -> Vec<bool> {
    let grown = spread(mask, true);
    spread(&grown, false)
}

/// Sets every pixel that has a pixel equal to `value` in the 3 by 5 block
/// around it to `value`. Outside the picture counts as unmoved.
fn spread(mask: &[bool], value: bool) -> Vec<bool> {
    let pass = |mask: &[bool], reach: usize, vertical: bool| -> Vec<bool> {
        let (size, step) = if vertical {
            (HEIGHT, WIDTH)
        } else {
            (WIDTH, 1)
        };
        (0..mask.len())
            .map(|i| {
                let place = if vertical { i / WIDTH } else { i % WIDTH };
                let before = reach.min(place);
                let after = reach.min(size - 1 - place);
                let cut = before < reach || after < reach;
                let first = i - before * step;
                let hit = (0..=before + after).any(|k| mask[first + k * step] == value)
                    || (cut && !value);
                hit == value
            })
            .collect()
    };
    pass(&pass(mask, 1, false), 2, true)
}

/// Splits the mask into connected shapes.
fn shapes(mut mask: Vec<bool>) -> Vec<Shape> {
    let mut found = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] {
            continue;
        }
        mask[start] = false;
        let mut shape = Shape {
            left: WIDTH,
            right: 0,
            top: HEIGHT,
            bottom: 0,
            pixels: vec![start],
        };
        let mut next = 0;
        while let Some(&i) = shape.pixels.get(next) {
            next += 1;
            let (x, y) = (i % WIDTH, i / WIDTH);
            shape.left = shape.left.min(x);
            shape.right = shape.right.max(x + 1);
            shape.top = shape.top.min(y);
            shape.bottom = shape.bottom.max(y + 1);
            for (exists, j) in [
                (x > 0, i.wrapping_sub(1)),
                (x + 1 < WIDTH, i + 1),
                (y > 0, i.wrapping_sub(WIDTH)),
                (y + 1 < HEIGHT, i + WIDTH),
            ] {
                if exists && mask[j] {
                    mask[j] = false;
                    shape.pixels.push(j);
                }
            }
        }
        found.push(shape);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::court::EXAMPLE;

    fn picture(boxes: &[(usize, usize, usize, usize)]) -> Vec<u8> {
        let mut frame = vec![200; WIDTH * HEIGHT];
        for &(left, top, width, height) in boxes {
            for y in top..top + height {
                frame[y * WIDTH + left..y * WIDTH + left + width].fill(40);
            }
        }
        frame
    }

    fn track(frames: &[Vec<u8>]) -> Vec<Option<Player>> {
        let mut tracker = Tracker::new(picture(&[]), &EXAMPLE);
        for frame in frames {
            tracker.push(frame);
        }
        tracker.finish()
    }

    #[test]
    fn the_background_is_what_most_samples_show() {
        let empty = picture(&[]);
        let samples = [
            empty.clone(),
            picture(&[(100, 100, 20, 50)]),
            empty.clone(),
            picture(&[(200, 100, 20, 50)]),
            empty.clone(),
        ];
        assert_eq!(background(&samples), empty);
    }

    #[test]
    fn finds_the_player_on_the_near_half_only() {
        let player = (150, 100, 16, 50);
        let far_player = (155, 70, 8, 22);
        let next_court = (300, 90, 15, 60);
        let found = track(&[picture(&[player, far_player, next_court])]);
        let at = found[0].expect("the player is visible").at;
        assert!((2.0..4.0).contains(&at[0]) && (0.0..4.0).contains(&at[1]));

        assert_eq!(track(&[picture(&[far_player, next_court])]), [None]);
        assert_eq!(track(&[picture(&[])]), [None]);
    }

    #[test]
    fn a_gap_at_the_waist_does_not_split_the_player() {
        let found = track(&[picture(&[(150, 100, 16, 24), (150, 127, 16, 23)])]);
        let player = found[0].expect("the player is visible");
        assert!((player.aspect - 16.0 / 50.0).abs() < 1e-9);
    }

    #[test]
    fn standing_still_is_no_motion() {
        let here = picture(&[(150, 100, 16, 50)]);
        let there = picture(&[(158, 100, 16, 50)]);
        let motion: Vec<f64> = track(&[here.clone(), here, there])
            .iter()
            .map(|player| player.expect("the player is visible").motion)
            .collect();
        assert!(motion[0].abs() < 1e-9 && motion[1].abs() < 1e-9 && motion[2] > 0.1);
    }

    #[test]
    fn a_shape_cut_off_by_the_edge_is_handled() {
        track(&[picture(&[(0, 0, 20, 60), (300, 120, 20, 60)])]);
    }
}
