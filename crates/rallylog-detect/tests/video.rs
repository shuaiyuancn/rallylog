use std::path::Path;
use std::process::Command;

use rallylog_detect::{Court, DetectError, detect, features};

const COURT: Court = Court {
    near_left: [0.09, 0.95],
    near_right: [0.92, 0.97],
    net_right: [0.65, 0.69],
    net_left: [0.35, 0.69],
};

/// Twenty seconds of a grey hall, with a dark box walking about if `player`.
/// Returns false if ffmpeg is not installed.
fn film(path: &Path, player: bool) -> bool {
    let hall = "color=c=gray:size=1280x720:rate=30:duration=20";
    let person = "color=c=black:size=64x200:rate=30:duration=20";
    let place = if player {
        "overlay=x='600+300*sin(t)':y=420"
    } else {
        "overlay=x=2000:y=0"
    };
    let result = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", hall, "-f", "lavfi", "-i", person])
        .args(["-filter_complex", place, "-g", "30", "-pix_fmt", "yuv420p"])
        .arg(path)
        .status();
    let Ok(status) = result else {
        eprintln!("skipping: ffmpeg not found in PATH");
        return false;
    };
    assert!(status.success(), "fixture generation failed");
    true
}

#[test]
fn reads_a_whole_video() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let video = dir.path().join("game.mp4");
    if !film(&video, true) {
        return;
    }
    let rows = features(&video, &COURT).expect("features");
    assert!((199..=201).contains(&rows.len()), "got {}", rows.len());
    let found = detect(&video, &COURT).expect("detect");
    assert_eq!(found.track.len(), rows.len());
    let across = |i: usize| found.track[i].expect("the player is in view")[0];
    // The box swings right first, and is back on the left after 4.7 s.
    assert!(across(16) > across(47) + 2.0);
    for suggestion in found.suggestions {
        assert!(suggestion.start_s < suggestion.end_s && suggestion.end_s <= 20.0);
        assert!((0.0..=1.0).contains(&suggestion.probability));
    }
}

#[test]
fn an_empty_court_is_an_error() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let video = dir.path().join("empty.mp4");
    if film(&video, false) {
        assert!(matches!(detect(&video, &COURT), Err(DetectError::NoPlayer)));
    }
}
