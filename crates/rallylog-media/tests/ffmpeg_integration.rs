use std::fs;
use std::process::Command;

use rallylog_media::{ProxyOptions, extract_audio, make_proxy, probe};
use tempfile::tempdir;

fn tool_available(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn probe_proxy_and_extract_audio_end_to_end() {
    if !tool_available("ffmpeg") || !tool_available("ffprobe") {
        eprintln!("skipping ffmpeg integration test: ffmpeg/ffprobe not found in PATH");
        return;
    }

    let dir = tempdir().expect("create tempdir");
    let input = dir.path().join("input.mp4");
    let proxy = dir.path().join("proxy.mp4");
    let audio = dir.path().join("audio.wav");

    let status = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=1920x1080:rate=60",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&input)
        .status()
        .expect("spawn ffmpeg to generate fixture");
    assert!(status.success(), "fixture generation failed");

    let info = probe(&input).expect("probe input");
    assert_eq!(info.width, 1920);
    assert_eq!(info.height, 1080);
    assert!(info.has_audio);
    assert!((info.fps - 60.0).abs() < 0.5);
    assert!((info.duration_s - 1.0).abs() < 0.5);

    make_proxy(&input, &proxy, &ProxyOptions::default()).expect("make proxy");
    let proxy_info = probe(&proxy).expect("probe proxy");
    assert_eq!(proxy_info.width, 1280);
    assert_eq!(proxy_info.height, 720);
    assert!(!proxy_info.has_audio);
    assert!((proxy_info.fps - 30.0).abs() < 0.5);

    extract_audio(&input, &audio).expect("extract audio");
    let wav = fs::read(&audio).expect("read wav");
    assert!(wav.len() > 44, "wav file should contain header and samples");
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
}
