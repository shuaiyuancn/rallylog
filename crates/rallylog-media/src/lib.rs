use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

const FFMPEG: &str = "ffmpeg";
const FFPROBE: &str = "ffprobe";
const VAAPI_DEVICE: &str = "/dev/dri/renderD128";

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("required tool not found in PATH: {tool}")]
    ToolMissing { tool: &'static str },

    #[error("{tool} failed (exit code {code:?}): {stderr}")]
    CommandFailed {
        tool: &'static str,
        code: Option<i32>,
        stderr: String,
    },

    #[error("failed to parse ffprobe output: {0}")]
    InvalidProbeOutput(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration_s: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Hwaccel {
    #[default]
    Auto,
    Vaapi,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyOptions {
    pub height: u32,
    pub fps: u32,
    pub hwaccel: Hwaccel,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            height: 720,
            fps: 30,
            hwaccel: Hwaccel::Auto,
        }
    }
}

/// Build the `ffprobe` argument list for probing `input` as JSON.
#[must_use]
pub fn probe_args(input: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-print_format"),
        OsString::from("json"),
        OsString::from("-show_format"),
        OsString::from("-show_streams"),
        input.as_os_str().to_os_string(),
    ]
}

/// Build the `ffmpeg` argument list for writing a video-only analysis proxy.
///
/// When `use_vaapi` is `true`, hardware decode, scaling, and H.264 encode go
/// through VAAPI on `/dev/dri/renderD128`. Otherwise software `libx264` is used.
#[must_use]
pub fn proxy_args(
    input: &Path,
    output: &Path,
    opts: &ProxyOptions,
    use_vaapi: bool,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("-nostdin"),
        OsString::from("-hide_banner"),
        OsString::from("-loglevel"),
        OsString::from("error"),
        OsString::from("-y"),
    ];

    if use_vaapi {
        args.extend([
            OsString::from("-hwaccel"),
            OsString::from("vaapi"),
            OsString::from("-hwaccel_device"),
            OsString::from(VAAPI_DEVICE),
            OsString::from("-hwaccel_output_format"),
            OsString::from("vaapi"),
            OsString::from("-i"),
            input.as_os_str().to_os_string(),
            OsString::from("-an"),
            OsString::from("-vf"),
            OsString::from(format!(
                "fps={},scale_vaapi=w=-2:h={}:format=nv12",
                opts.fps, opts.height
            )),
            OsString::from("-c:v"),
            OsString::from("h264_vaapi"),
            OsString::from("-qp"),
            OsString::from("24"),
            OsString::from("-movflags"),
            OsString::from("+faststart"),
            output.as_os_str().to_os_string(),
        ]);
    } else {
        args.extend([
            OsString::from("-i"),
            input.as_os_str().to_os_string(),
            OsString::from("-an"),
            OsString::from("-vf"),
            OsString::from(format!("fps={},scale=-2:{}", opts.fps, opts.height)),
            OsString::from("-c:v"),
            OsString::from("libx264"),
            OsString::from("-preset"),
            OsString::from("veryfast"),
            OsString::from("-crf"),
            OsString::from("23"),
            OsString::from("-pix_fmt"),
            OsString::from("yuv420p"),
            OsString::from("-movflags"),
            OsString::from("+faststart"),
            output.as_os_str().to_os_string(),
        ]);
    }

    args
}

/// Build the `ffmpeg` argument list for extracting a 16 kHz mono WAV track.
#[must_use]
pub fn audio_args(input: &Path, output_wav: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-nostdin"),
        OsString::from("-hide_banner"),
        OsString::from("-loglevel"),
        OsString::from("error"),
        OsString::from("-y"),
        OsString::from("-i"),
        input.as_os_str().to_os_string(),
        OsString::from("-vn"),
        OsString::from("-ac"),
        OsString::from("1"),
        OsString::from("-ar"),
        OsString::from("16000"),
        OsString::from("-c:a"),
        OsString::from("pcm_s16le"),
        OsString::from("-f"),
        OsString::from("wav"),
        output_wav.as_os_str().to_os_string(),
    ]
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

fn parse_frame_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.trim().parse().ok()?;
        let den: f64 = den_s.trim().parse().ok()?;
        if num <= 0.0 || den <= 0.0 {
            return None;
        }
        let fps = num / den;
        fps.is_finite().then_some(fps)
    } else {
        let fps: f64 = trimmed.parse().ok()?;
        (fps.is_finite() && fps > 0.0).then_some(fps)
    }
}

fn parse_duration(raw: &str) -> Option<f64> {
    let val: f64 = raw.trim().parse().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val)
}

/// Parse the JSON stdout of `ffprobe -print_format json -show_format -show_streams`.
pub fn parse_probe_json(json: &str) -> Result<MediaInfo, MediaError> {
    let parsed: FfprobeOutput = serde_json::from_str(json)
        .map_err(|err| MediaError::InvalidProbeOutput(err.to_string()))?;

    let video = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| MediaError::InvalidProbeOutput("no video stream found".to_owned()))?;

    let width = video
        .width
        .filter(|&w| w > 0)
        .ok_or_else(|| MediaError::InvalidProbeOutput("missing or zero video width".to_owned()))?;
    let height = video
        .height
        .filter(|&h| h > 0)
        .ok_or_else(|| MediaError::InvalidProbeOutput("missing or zero video height".to_owned()))?;

    let fps = video
        .avg_frame_rate
        .as_deref()
        .and_then(parse_frame_rate)
        .or_else(|| video.r_frame_rate.as_deref().and_then(parse_frame_rate))
        .ok_or_else(|| {
            MediaError::InvalidProbeOutput("missing or invalid frame rate".to_owned())
        })?;

    let duration_s = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(parse_duration)
        .or_else(|| video.duration.as_deref().and_then(parse_duration))
        .ok_or_else(|| MediaError::InvalidProbeOutput("missing or invalid duration".to_owned()))?;

    let has_audio = parsed
        .streams
        .iter()
        .any(|s| s.codec_type.as_deref() == Some("audio"));

    Ok(MediaInfo {
        duration_s,
        width,
        height,
        fps,
        has_audio,
    })
}

fn run_tool(tool: &'static str, args: &[OsString]) -> Result<Vec<u8>, MediaError> {
    let output = Command::new(tool).args(args).output().map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            MediaError::ToolMissing { tool }
        } else {
            MediaError::Io(err)
        }
    })?;

    if !output.status.success() {
        return Err(MediaError::CommandFailed {
            tool,
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    Ok(output.stdout)
}

fn vaapi_available() -> bool {
    Path::new(VAAPI_DEVICE).exists()
}

pub fn probe(input: &Path) -> Result<MediaInfo, MediaError> {
    let stdout = run_tool(FFPROBE, &probe_args(input))?;
    let json = std::str::from_utf8(&stdout)
        .map_err(|err| MediaError::InvalidProbeOutput(err.to_string()))?;
    parse_probe_json(json)
}

pub fn make_proxy(input: &Path, output: &Path, opts: &ProxyOptions) -> Result<(), MediaError> {
    match opts.hwaccel {
        Hwaccel::None => {
            run_tool(FFMPEG, &proxy_args(input, output, opts, false))?;
            Ok(())
        }
        Hwaccel::Vaapi => {
            run_tool(FFMPEG, &proxy_args(input, output, opts, true))?;
            Ok(())
        }
        Hwaccel::Auto => {
            if vaapi_available() {
                match run_tool(FFMPEG, &proxy_args(input, output, opts, true)) {
                    Ok(_) => return Ok(()),
                    Err(MediaError::CommandFailed { .. }) => {}
                    Err(err) => return Err(err),
                }
            }
            run_tool(FFMPEG, &proxy_args(input, output, opts, false))?;
            Ok(())
        }
    }
}

/// Extract a 16 kHz mono WAV audio track from `input`.
pub fn extract_audio(input: &Path, output_wav: &Path) -> Result<(), MediaError> {
    run_tool(FFMPEG, &audio_args(input, output_wav))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn probe_args_builds_json_command() {
        let args = to_strings(&probe_args(Path::new("/data/match.mp4")));
        assert_eq!(
            args,
            vec![
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                "/data/match.mp4",
            ]
        );
    }

    #[test]
    fn proxy_args_software_variant() {
        let opts = ProxyOptions::default();
        let args = to_strings(&proxy_args(
            Path::new("/in/game.mp4"),
            Path::new("/out/proxy.mp4"),
            &opts,
            false,
        ));
        assert_eq!(
            args,
            vec![
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-i",
                "/in/game.mp4",
                "-an",
                "-vf",
                "fps=30,scale=-2:720",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "/out/proxy.mp4",
            ]
        );
    }

    #[test]
    fn proxy_args_vaapi_variant() {
        let opts = ProxyOptions {
            height: 720,
            fps: 30,
            hwaccel: Hwaccel::Vaapi,
        };
        let args = to_strings(&proxy_args(
            Path::new("/in/game.mp4"),
            Path::new("/out/proxy.mp4"),
            &opts,
            true,
        ));
        assert_eq!(
            args,
            vec![
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-hwaccel",
                "vaapi",
                "-hwaccel_device",
                "/dev/dri/renderD128",
                "-hwaccel_output_format",
                "vaapi",
                "-i",
                "/in/game.mp4",
                "-an",
                "-vf",
                "fps=30,scale_vaapi=w=-2:h=720:format=nv12",
                "-c:v",
                "h264_vaapi",
                "-qp",
                "24",
                "-movflags",
                "+faststart",
                "/out/proxy.mp4",
            ]
        );
    }

    #[test]
    fn audio_args_builds_16khz_mono_wav_command() {
        let args = to_strings(&audio_args(
            Path::new("/in/game.mp4"),
            Path::new("/out/audio.wav"),
        ));
        assert_eq!(
            args,
            vec![
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-i",
                "/in/game.mp4",
                "-vn",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-c:a",
                "pcm_s16le",
                "-f",
                "wav",
                "/out/audio.wav",
            ]
        );
    }

    #[test]
    fn parse_probe_fractional_fps_with_audio() {
        let fixture = r#"{
            "streams": [
                {
                    "index": 0,
                    "codec_type": "video",
                    "width": 1920,
                    "height": 1080,
                    "r_frame_rate": "60000/1001",
                    "avg_frame_rate": "60000/1001",
                    "duration": "612.345000"
                },
                {
                    "index": 1,
                    "codec_type": "audio",
                    "sample_rate": "48000",
                    "channels": 2
                },
                {
                    "index": 2,
                    "codec_type": "data"
                }
            ],
            "format": {
                "duration": "612.345000"
            }
        }"#;

        let info = parse_probe_json(fixture).expect("should parse valid ffprobe json");
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
        assert!(info.has_audio);
        assert!((info.duration_s - 612.345).abs() < 1e-6);
        assert!((info.fps - (60000.0 / 1001.0)).abs() < 1e-6);
    }

    #[test]
    fn parse_probe_without_audio_and_fallback_fields() {
        let fixture = r#"{
            "streams": [
                {
                    "index": 0,
                    "codec_type": "video",
                    "width": 1280,
                    "height": 720,
                    "avg_frame_rate": "0/0",
                    "r_frame_rate": "30/1",
                    "duration": "45.5"
                }
            ],
            "format": {
                "duration": "N/A"
            }
        }"#;

        let info = parse_probe_json(fixture).expect("should parse video-only fixture");
        assert_eq!(info.width, 1280);
        assert_eq!(info.height, 720);
        assert!(!info.has_audio);
        assert!((info.duration_s - 45.5).abs() < 1e-6);
        assert!((info.fps - 30.0).abs() < 1e-6);
    }

    #[test]
    fn parse_probe_rejects_missing_video_stream() {
        let fixture = r#"{
            "streams": [
                { "index": 0, "codec_type": "audio" }
            ],
            "format": { "duration": "10.0" }
        }"#;

        let err = parse_probe_json(fixture).expect_err("audio-only should fail");
        assert!(matches!(err, MediaError::InvalidProbeOutput(_)));
    }

    #[test]
    fn parse_probe_rejects_malformed_json() {
        let err = parse_probe_json("{not valid json").expect_err("malformed json should fail");
        assert!(matches!(err, MediaError::InvalidProbeOutput(_)));
    }

    #[test]
    fn parse_probe_rejects_zero_frame_rate() {
        let fixture = r#"{
            "streams": [
                {
                    "codec_type": "video",
                    "width": 1920,
                    "height": 1080,
                    "avg_frame_rate": "0/0",
                    "r_frame_rate": "0/0"
                }
            ],
            "format": { "duration": "10.0" }
        }"#;

        let err = parse_probe_json(fixture).expect_err("0/0 fps should fail");
        assert!(matches!(err, MediaError::InvalidProbeOutput(_)));
    }

    #[test]
    fn run_tool_reports_missing_binary() {
        let err = run_tool("rallylog-nonexistent-tool-xyz", &[])
            .expect_err("missing tool should return ToolMissing");
        assert!(matches!(
            err,
            MediaError::ToolMissing {
                tool: "rallylog-nonexistent-tool-xyz"
            }
        ));
    }
}
