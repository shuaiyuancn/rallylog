# rallylog plan

rallylog is a Windows command-line tool, written in Rust, that turns a fixed-camera badminton recording into a rally log, statistics and a report showing where points are lost.

## Input and output

Input is one video per game, filmed from behind the baseline with the whole court in frame (1080p/60 from a DJI Action 2 is the reference case).

Output:

- a rallies-only video with dead time removed
- a SQLite database with one row per rally: start, end, winner, ending type, last shot, court zone, confidence
- an HTML report with counts, court heatmaps and links that jump to each rally
- a short written summary of the two or three most common ways points were lost

## Pipeline

1. Ingest. ffmpeg probes the file and writes a 720p/30 proxy plus a mono audio track. All analysis runs on the proxy.
2. Court calibration. The user clicks the four court corners once per video, and the tool computes a homography from image to court coordinates. A vision model can propose the corners later; the click stays as the fallback.
3. Rally segmentation, local. Racket hits show up as sharp audio onsets, and rallies show up as sustained player motion. Combining the two gives rally start and end times with no API cost.
4. Player tracking, local. A pose model in ONNX Runtime finds each player's feet, and the homography maps them to court positions. This gives heatmaps, distance covered and time to return to base.
5. Rally labelling, API. For each rally, the last six seconds go to a video model with a JSON schema: winner, ending type (winner, forced error, unforced error), last shot, zone, confidence, one sentence of reasoning.
6. Review. Labels under a confidence threshold go into a review queue that the user corrects. Corrections are stored and reused as few-shot examples.
7. Report. Aggregate in SQL, render HTML, cut the rallies-only video with ffmpeg.

## Where API models fit

Local models handle per-frame work, because sending every frame to an API is slow and expensive and the default 1 fps sampling misses the shuttle. API models handle the judgments that need understanding of the game.

| Task | Model | Why |
| --- | --- | --- |
| Rally ending labels | Gemini video input | Accepts clips directly and returns structured JSON. At 70 tokens per frame, a six-second clip at 5 fps is about 2,000 input tokens, so an 80-rally game is under 200k. |
| Confidence scoring and routing | Jev (TypeSafe AI) | Returns typed decisions with calibrated probabilities, which is what the review threshold needs. It takes text, so it scores the features and Gemini's label for each rally. |
| Clip labelling, alternative | VideoJev | A video model from the same family. I found no hosted API for it, so it stays an option until one exists. |
| Written summary | Any text model | Reads the aggregated stats and a few sample rallies. |

All model calls go through one `Labeler` trait, so providers can be swapped and compared on the same clips.

## Accuracy check

Before trusting any numbers, hand-label two full games and measure rally boundary F1 and label agreement against them. The same set decides between providers and sets the review threshold.

## Rust stack

These are candidates to confirm in milestone 0: `clap` for the CLI, `ffmpeg-sidecar` to drive ffmpeg, `ort` for ONNX Runtime with DirectML, `rusqlite` for storage, `reqwest` and `serde` for API calls, `askama` or `maud` for the report. A desktop review UI (egui or Tauri) comes after the CLI works.

## Milestones

- M0: repo skeleton, ingest, proxy and audio extraction
- M1: rally segmentation, rallies-only export, manual labelling to CSV
- M2: Gemini labelling, SQLite, HTML report
- M3: court calibration, player tracking, heatmaps
- M4: review queue, Jev confidence routing, comparison across sessions
- M5: shuttle tracking with a TrackNet-style model (experimental, since amateur footage is the known weak case)

## Open questions

- Singles, doubles or both? Doubles makes tracking and labelling much harder.
- Is there a GPU on the analysis machine?
- Is uploading match clips to a third-party API acceptable when other players are in frame?
- Monthly API budget.
