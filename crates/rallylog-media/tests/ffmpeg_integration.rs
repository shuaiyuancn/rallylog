use std::path::Path;
use std::process::Command;

use rallylog_media::{ProxyOptions, make_proxy, probe};
use tempfile::tempdir;

fn tool_available(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn write_fixture(path: &Path, with_audio: bool) {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    cmd.args([
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=1:size=1920x1080:rate=60",
    ]);
    if with_audio {
        cmd.args(["-f", "lavfi", "-i", "sine=frequency=1000:duration=1"]);
        cmd.args(["-c:a", "aac"]);
    }
    let status = cmd
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(path)
        .status()
        .expect("spawn ffmpeg to generate fixture");
    assert!(status.success(), "fixture generation failed");
}

fn has_audio_stream(path: &Path) -> bool {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a"])
        .args(["-show_entries", "stream=index", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("spawn ffprobe");
    assert!(out.status.success(), "ffprobe failed");
    !out.stdout.trim_ascii().is_empty()
}

fn check_probe_and_proxy(with_audio: bool) {
    if !tool_available("ffmpeg") || !tool_available("ffprobe") {
        eprintln!("skipping ffmpeg integration test: ffmpeg/ffprobe not found in PATH");
        return;
    }

    let dir = tempdir().expect("create tempdir");
    let input = dir.path().join("input.mp4");
    let proxy = dir.path().join("proxy.mp4");
    write_fixture(&input, with_audio);
    assert_eq!(has_audio_stream(&input), with_audio);

    let info = probe(&input).expect("probe input");
    assert_eq!(info.width, 1920);
    assert_eq!(info.height, 1080);
    assert!((info.fps - 60.0).abs() < 0.5);
    assert!((info.duration_s - 1.0).abs() < 0.5);

    assert!(!info.is_proxy, "1080p60 needs a proxy");

    make_proxy(&input, &proxy, &ProxyOptions::default()).expect("make proxy");
    let proxy_info = probe(&proxy).expect("probe proxy");
    assert_eq!(proxy_info.width, 1280);
    assert_eq!(proxy_info.height, 720);
    assert!((proxy_info.fps - 30.0).abs() < 0.5);
    assert!(proxy_info.is_proxy, "a proxy should not be encoded again");
    assert!(!has_audio_stream(&proxy));
}

#[test]
fn probe_and_proxy_video_only_input() {
    check_probe_and_proxy(false);
}

#[test]
fn probe_and_proxy_drop_audio_when_present() {
    check_probe_and_proxy(true);
}
