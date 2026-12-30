use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};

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
    /// The file already is what `make_proxy` would write, so it can be analysed
    /// and played in a browser without re-encoding.
    pub is_proxy: bool,
    /// The comment tag. The session splitter writes there which parts of which
    /// recordings the video was made of. A proxy keeps it.
    pub comment: Option<String>,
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

/// The largest proxy: 720p at 30 fps.
const PROXY_HEIGHT: u32 = 720;
const PROXY_FPS: u32 = 30;

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            height: PROXY_HEIGHT,
            fps: PROXY_FPS,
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
/// It has a keyframe every second, so the review page can seek quickly.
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
            OsString::from("-g"),
            OsString::from(opts.fps.to_string()),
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
            OsString::from("-g"),
            OsString::from(opts.fps.to_string()),
            OsString::from("-movflags"),
            OsString::from("+faststart"),
            output.as_os_str().to_os_string(),
        ]);
    }

    args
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
    codec_name: Option<String>,
    pix_fmt: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    format_name: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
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

    let is_mp4 = parsed
        .format
        .as_ref()
        .and_then(|f| f.format_name.as_deref())
        .is_some_and(|names| names.split(',').any(|name| name == "mp4"));
    // Allow for rounding in the reported rate.
    let is_proxy = is_mp4
        && video.codec_name.as_deref() == Some("h264")
        && video.pix_fmt.as_deref() == Some("yuv420p")
        && height <= PROXY_HEIGHT
        && fps <= f64::from(PROXY_FPS) + 0.1;

    let comment = parsed
        .format
        .and_then(|mut format| format.tags.remove("comment"));

    Ok(MediaInfo {
        duration_s,
        width,
        height,
        fps,
        is_proxy,
        comment,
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

/// Which frames `gray_frames` reads, and how large it makes them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrayOptions {
    pub width: usize,
    pub height: usize,
    pub fps: f64,
    /// Decode keyframes only. Much faster, for when a rough sample is enough.
    pub keyframes_only: bool,
}

/// Build the `ffmpeg` argument list for writing raw 8-bit gray frames to stdout.
#[must_use]
pub fn gray_args(input: &Path, opts: &GrayOptions) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .map(OsString::from)
        .into();
    if opts.keyframes_only {
        args.extend(["-skip_frame", "nokey"].map(OsString::from));
    }
    args.extend([OsString::from("-i"), input.as_os_str().to_os_string()]);
    let filter = format!(
        "fps={},scale={}:{}:flags=area,format=gray",
        opts.fps, opts.width, opts.height
    );
    args.extend(["-an", "-vf", &filter, "-f", "rawvideo", "-"].map(OsString::from));
    args
}

/// Decode `input` and hand every gray frame to `each`, one at a time.
pub fn gray_frames(
    input: &Path,
    opts: &GrayOptions,
    mut each: impl FnMut(&[u8]),
) -> Result<(), MediaError> {
    let mut child = Command::new(FFMPEG)
        .args(gray_args(input, opts))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                MediaError::ToolMissing { tool: FFMPEG }
            } else {
                MediaError::Io(err)
            }
        })?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    // Drained on its own thread, so that a full pipe cannot stall ffmpeg.
    let messages = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).trim().to_owned()
    });

    let mut frame = vec![0; opts.width * opts.height];
    let read = loop {
        match stdout.read_exact(&mut frame) {
            Ok(()) => each(&frame),
            Err(err) if err.kind() == ErrorKind::UnexpectedEof => break Ok(()),
            Err(err) => break Err(err),
        }
    };
    drop(stdout);
    let status = child.wait()?;
    let stderr = messages.join().unwrap_or_default();
    read?;
    if status.success() {
        Ok(())
    } else {
        Err(MediaError::CommandFailed {
            tool: FFMPEG,
            code: status.code(),
            stderr,
        })
    }
}

/// The first frame of a rally, and the first frame after it.
fn frame_ranges(ranges: &[(f64, f64)], fps: f64) -> Vec<(u64, u64)> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "times in a video are small and not negative"
    )]
    let frame = |seconds: f64| (seconds * fps).round() as u64;
    ranges
        .iter()
        .map(|&(start, end)| (frame(start), frame(end).max(frame(start) + 1)))
        .collect()
}

/// Build the `ffmpeg` argument list for joining parts of `input` in `output`.
/// Every part starts with a keyframe, so that it can be split off again.
#[must_use]
pub fn join_args(input: &Path, ranges: &[(f64, f64)], fps: f64, output: &Path) -> Vec<OsString> {
    let frames = frame_ranges(ranges, fps);
    let keep: Vec<String> = frames
        .iter()
        .map(|(first, after)| format!("between(n,{first},{})", after - 1))
        .collect();
    let starts: Vec<String> = joined_starts(&frames)
        .iter()
        .map(|n| format!("eq(n,{n})"))
        .collect();
    let filter = format!("fps={fps},select='{}',setpts=N/({fps}*TB)", keep.join("+"));
    let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]
        .map(OsString::from)
        .into();
    args.push(input.as_os_str().to_os_string());
    // The comment tag is about the whole game, so it would be wrong here.
    args.extend(["-map_metadata", "-1"].map(OsString::from));
    args.extend(["-an", "-vf", &filter, "-r", &fps.to_string()].map(OsString::from));
    args.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"].map(OsString::from));
    let keyframes = format!("expr:{}", starts.join("+"));
    args.extend(["-pix_fmt", "yuv420p", "-force_key_frames", &keyframes].map(OsString::from));
    args.extend(["-movflags", "+faststart"].map(OsString::from));
    args.push(output.as_os_str().to_os_string());
    args
}

/// The frame at which every part starts once they are joined.
fn joined_starts(frames: &[(u64, u64)]) -> Vec<u64> {
    let mut next = 0;
    frames
        .iter()
        .map(|(first, after)| {
            let start = next;
            next += after - first;
            start
        })
        .collect()
}

/// Build the `ffmpeg` argument list for splitting a joined video into its parts
/// again, without encoding. `pattern` is a file name with `%03d` in it.
#[must_use]
pub fn split_args(joined: &Path, ranges: &[(f64, f64)], fps: f64, pattern: &Path) -> Vec<OsString> {
    let cuts: Vec<String> = joined_starts(&frame_ranges(ranges, fps))
        .iter()
        .skip(1)
        .map(u64::to_string)
        .collect();
    let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]
        .map(OsString::from)
        .into();
    args.push(joined.as_os_str().to_os_string());
    args.extend(["-c", "copy", "-f", "segment", "-reset_timestamps", "1"].map(OsString::from));
    args.extend(["-segment_format_options", "movflags=+faststart"].map(OsString::from));
    args.extend(["-segment_start_number", "1"].map(OsString::from));
    if cuts.is_empty() {
        // Without a list, the muxer would cut every two seconds.
        args.extend(["-segment_time", "1000000"].map(OsString::from));
    } else {
        args.extend([OsString::from("-segment_frames"), cuts.join(",").into()]);
    }
    args.push(pattern.as_os_str().to_os_string());
    args
}

/// Build the `ffmpeg` argument list for copying one part of `input`, small and
/// silent.
#[must_use]
pub fn clip_args(input: &Path, start_s: f64, end_s: f64, output: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
        .map(OsString::from)
        .into();
    let length = (end_s - start_s).to_string();
    args.extend(["-ss", &start_s.to_string(), "-t", &length, "-i"].map(OsString::from));
    args.push(input.as_os_str().to_os_string());
    args.extend(["-map_metadata", "-1", "-an", "-c:v", "libx264"].map(OsString::from));
    args.extend(["-preset", "veryfast", "-crf", "24", "-pix_fmt", "yuv420p"].map(OsString::from));
    args.extend(["-movflags", "+faststart"].map(OsString::from));
    args.push(output.as_os_str().to_os_string());
    args
}

/// Copy one part of `input` to `output`. It ends early if the video does.
pub fn clip(input: &Path, start_s: f64, end_s: f64, output: &Path) -> Result<(), MediaError> {
    run_tool(FFMPEG, &clip_args(input, start_s, end_s, output))?;
    Ok(())
}

/// Cut parts of `input`, given as start and end in seconds, out of it: all of
/// them joined in `output`, and each on its own as `001.mp4`, `002.mp4` and so
/// on in the directory `parts`. The parts have to be in order and apart.
pub fn cut(
    input: &Path,
    ranges: &[(f64, f64)],
    output: &Path,
    parts: &Path,
) -> Result<(), MediaError> {
    let fps = probe(input)?.fps;
    run_tool(FFMPEG, &join_args(input, ranges, fps, output))?;
    let pattern = parts.join("%03d.mp4");
    run_tool(FFMPEG, &split_args(output, ranges, fps, &pattern))?;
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
                "-g",
                "30",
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
                "-g",
                "30",
                "-movflags",
                "+faststart",
                "/out/proxy.mp4",
            ]
        );
    }

    #[test]
    fn parse_probe_fractional_fps_ignores_other_streams() {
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
        assert!((info.duration_s - 612.345).abs() < 1e-6);
        assert!((info.fps - (60000.0 / 1001.0)).abs() < 1e-6);
    }

    #[test]
    fn parse_probe_video_only_and_fallback_fields() {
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

    #[test]
    fn parts_are_joined_and_split_at_the_same_frames() {
        let ranges = [(1.0, 2.0), (3.0, 3.5), (4.0, 4.0)];
        let join = to_strings(&join_args(
            Path::new("in.mp4"),
            &ranges,
            30.0,
            Path::new("out.mp4"),
        ))
        .join(" ");
        assert!(join.contains("between(n,30,59)+between(n,90,104)+between(n,120,120)"));
        assert!(join.contains("expr:eq(n,0)+eq(n,30)+eq(n,45)"));

        let split = |ranges| {
            to_strings(&split_args(
                Path::new("out.mp4"),
                ranges,
                30.0,
                Path::new("%03d.mp4"),
            ))
            .join(" ")
        };
        assert!(split(&ranges).contains("-segment_frames 30,45 "));
        assert!(!split(&ranges[..1]).contains("-segment_frames"));
    }
}
