use std::path::Path;
use std::process::Command;

use rallylog_media::{ProxyOptions, cut, make_proxy, probe};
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

#[test]
fn cuts_parts_out_of_a_video() {
    if !tool_available("ffmpeg") || !tool_available("ffprobe") {
        eprintln!("skipping ffmpeg integration test: ffmpeg/ffprobe not found in PATH");
        return;
    }
    let dir = tempdir().expect("create tempdir");
    let input = dir.path().join("input.mp4");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=10:size=320x180:rate=30000/1001")
        .args(["-pix_fmt", "yuv420p"])
        .arg(&input)
        .status()
        .expect("spawn ffmpeg to generate fixture");
    assert!(status.success(), "fixture generation failed");

    let joined = dir.path().join("joined.mp4");
    let ranges = [(0.5, 2.0), (2.0, 2.4), (5.013, 9.999)];
    cut(&input, &ranges, &joined, dir.path()).expect("cut");
    let length = |path: &Path| probe(path).expect("probe").duration_s;
    assert!((length(&joined) - 6.886).abs() < 0.1);
    for (part, (start, end)) in ["001.mp4", "002.mp4", "003.mp4"].iter().zip(ranges) {
        let got = length(&dir.path().join(part));
        assert!((got - (end - start)).abs() < 0.07, "{part}: {got}");
    }
    assert!(!dir.path().join("004.mp4").exists());

    // A single part is not split.
    let one = dir.path().join("one");
    std::fs::create_dir(&one).expect("create directory");
    cut(&input, &ranges[2..], &joined, &one).expect("cut one");
    assert_eq!(std::fs::read_dir(&one).expect("list").count(), 1);
}

#[test]
fn a_proxy_keeps_the_comment_and_cut_parts_do_not() {
    if !tool_available("ffmpeg") || !tool_available("ffprobe") {
        eprintln!("skipping ffmpeg integration test: ffmpeg/ffprobe not found in PATH");
        return;
    }
    let dir = tempdir().expect("create tempdir");
    let input = dir.path().join("input.mp4");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=2:size=320x180:rate=30")
        .args(["-metadata", "comment=DJI_1.mp4 1.000-3.000"])
        .arg(&input)
        .status()
        .expect("spawn ffmpeg to generate fixture");
    assert!(status.success(), "fixture generation failed");

    let output = dir.path().join("output.mp4");
    make_proxy(&input, &output, &ProxyOptions::default()).expect("make proxy");
    let comment = |path: &Path| probe(path).expect("probe").comment;
    assert_eq!(comment(&output).as_deref(), Some("DJI_1.mp4 1.000-3.000"));

    cut(&input, &[(0.5, 1.0)], &output, dir.path()).expect("cut");
    assert_eq!(comment(&output), None);
    assert_eq!(comment(&dir.path().join("001.mp4")), None);
}
