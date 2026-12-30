//! Suggests where the rallies in a game are, from the picture alone.
//!
//! The camera does not move, so whatever differs from the usual picture is
//! something that moved. The largest such shape standing in the near half is
//! the player. Their position and movement, seen over a few seconds, tell play
//! from the walk back to the next serve.

mod court;
mod model;
mod segment;
mod track;

use std::path::Path;

use rallylog_media::{GrayOptions, MediaError, gray_frames};
use thiserror::Error;

pub use court::{Court, InvalidCourt};
pub use segment::Suggestion;
use track::{HEIGHT, Player, Tracker, WIDTH, background};

/// Frames analysed per second.
pub const FPS: f64 = 10.0;
/// Seconds between the pictures that make up the background.
const BACKGROUND_EVERY_S: f64 = 4.0;
/// The player has to be visible in at least this share of the frames.
const MIN_FOUND: f64 = 0.2;

#[derive(Debug, Error)]
pub enum DetectError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("nobody was found on the marked court; check its corners")]
    NoPlayer,
}

/// What was found in a video.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// In order.
    pub suggestions: Vec<Suggestion>,
    /// Where the player's feet were, [`FPS`] times a second: metres from the
    /// left sideline and from the baseline, as measured, without smoothing.
    /// `None` where nobody was seen.
    pub track: Vec<Option<[f64; 2]>>,
}

/// Finds the rallies in a video filmed by a fixed camera, and the player's
/// position all through it.
pub fn detect(video: &Path, court: &Court) -> Result<Found, DetectError> {
    let track = follow(video, court)?;
    Ok(Found {
        suggestions: segment::suggest(&model::features(&track)),
        track: track.iter().map(|p| p.map(|p| p.at)).collect(),
    })
}

/// What the model sees: one row of numbers for every tenth of a second.
#[doc(hidden)]
pub fn features(video: &Path, court: &Court) -> Result<Vec<[f64; model::FEATURES]>, DetectError> {
    Ok(model::features(&follow(video, court)?))
}

fn follow(video: &Path, court: &Court) -> Result<Vec<Option<Player>>, DetectError> {
    let options = GrayOptions {
        width: WIDTH,
        height: HEIGHT,
        fps: 1.0 / BACKGROUND_EVERY_S,
        keyframes_only: true,
    };
    let mut samples = Vec::new();
    gray_frames(video, &options, |frame| samples.push(frame.to_vec()))?;

    let mut tracker = Tracker::new(background(&samples), court);
    drop(samples);
    let options = GrayOptions {
        fps: FPS,
        keyframes_only: false,
        ..options
    };
    gray_frames(video, &options, |frame| tracker.push(frame))?;

    let track = tracker.finish();
    let found = track.iter().flatten().count();
    #[expect(clippy::cast_precision_loss, reason = "frame counts are small")]
    if found == 0 || (found as f64) < MIN_FOUND * track.len() as f64 {
        return Err(DetectError::NoPlayer);
    }
    Ok(track)
}
