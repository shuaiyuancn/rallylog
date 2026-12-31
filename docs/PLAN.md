# rallylog plan

rallylog is a Rust service on the home server hs that turns a fixed-camera recording of one half of a badminton court into a rally log, statistics and a report showing where the tracked player loses points.

## Scope

- The camera sees one half of the court, the tracked player's half, from behind the baseline. Nothing in the pipeline depends on the far half or the opponent.
- One player is tracked. Every observation carries a player id and the tracker returns a list of players, so doubles adds rows and a second track without a schema change.
- Where the player's shots land is out of frame. Win and loss are counted from the serve alone: whoever serves the next rally won the previous one. A repeat serve from the same service court is a let and scores nothing. The last rally of a game has no next serve, so its winner is inferred from the running score: the game can only end on a rally won by a player at game point. The user is asked only at 29-29, where both players are at game point, or when the recording stops before the game ends.

## Input and output

Input is one video per game, uploaded in the browser (1080p/60 from a DJI Action 2 is the reference case). Only the picture is used: files without an audio track are accepted, and any audio track is ignored. A file that already is a small copy (MP4, H.264, at most 720 lines and 30 fps) is used as it is, so the full-size original can stay on the PC that recorded it.

Output:

- a rallies-only video with dead time removed
- a SQLite database with one row per rally: start, end, outcome, how it ended, last shot, court zone, confidence
- a web report with counts, a half-court heatmap and links that jump to each rally
- a short written summary of the two or three most common ways points were lost

## Hosting on hs

hs runs Ubuntu 24.04 with 12 cores, 15 GB of RAM, AMD integrated graphics (Lucienne), Docker 29 and 94 GB of free disk.

- rallylog runs as a Docker Compose service: an axum web server and a job worker. Any machine on the network, Windows included, uses it through the browser to upload, calibrate, review and read reports.
- The integrated GPU decodes and encodes video through VAAPI. Model inference runs on the CPU with ONNX Runtime, because the integrated GPU has no practical inference runtime.
- Jobs are queued and may run slower than real time. Pose runs at about 10 fps on a 720p proxy, and tracking one player keeps that affordable.
- Disk is the tight resource. The proxy is deleted once the report is built, and originals follow a retention setting.

## Pipeline

1. Upload and ingest. ffmpeg probes the file and writes a silent 720p/30 proxy, unless the upload already is one. All analysis runs on the proxy.
2. Calibration. The user marks the four corners of the near half once per camera position (two baseline corners and the two points where the sidelines meet the net), and the tool computes a homography from image to half-court coordinates. A new video reuses the corners of an earlier one if the still parts of both pictures match, and otherwise asks for them.
3. Rally segmentation, local. Start and end times come from the video alone, with no API cost. The camera is fixed, so the player is the largest shape inside the calibrated half that differs from the background, and no pose model is needed. Ten times a second, small decision trees score the moment as play, start or end from position, speed, motion and stance. The best-fitting stretches become suggested rallies in `rally_candidates`, each with the probability that the user accepts it as one rally without a change. The model is trained on two games the user marked by hand (`crates/rallylog-detect/training`). Trained on one and tested on the other, it finds 70 of 74 rallies and places 42 of 72 suggestions within a second at both ends. On two further games the user accepted 73 of 81 suggestions unchanged and found their times good enough. Those answers set the probabilities. In cross-validation, 97% of the suggestions given 90% or more had been accepted, and the review page can confirm all of those at once. Only rallies the user marked or confirmed are stored in `rallies`.
4. Player tracking, local. The same background subtraction that finds rallies finds the feet of the person inside the calibrated half, and the homography maps them to court positions, ten a second, stored with the game. This gives the heatmap, distance, speed and time to return to base for each rally and session. Nobody has measured the distances against a tape, so they are for comparing.
5. Rally labelling. The server is local: in singles this player stands by the centre line to serve and about a metre to the side to receive, so the position when a rally starts gives the server and the service court. `rallylog-score` finds the course of the game that explains all rallies best, allowing for lets, a missing rally and players who use the wrong court. On four games it gave 13-21, 21-17, 16-21 and 21-19. The two games marked by hand fit without any exception. Nobody has compared the scores with what the players remember. The user tags how a point ended with one key on the review page (`rallies.ending`), and an answer overrides what was worked out. Gemini can suggest the ending instead. It is off until the user sets `GEMINI_API_KEY` and presses the button on a game's page, because the clips (six seconds before the end of each confirmed rally and two after) leave the home network. It may only choose endings that fit who won. Its answers are kept apart in `ending_guesses`, are marked in the summaries, and take one key to accept. How often it is right has not been measured.
6. Review. Labels under a confidence threshold go into a review queue in the web UI. Corrections are stored and reused as few-shot examples.
7. Report. Aggregate in SQL, render the report, cut the rallies-only video with ffmpeg.
8. Reports on play. When the user asks, Claude watches the lost points in a session on the PC, says where the shuttle went on each (`losses`), and writes a report with things to work on (`reports`, `focus_points`). rallylog does all the counting. A focus point has a measure, such as points lost to a shuttle past the player out of all points on their own serve, and the next report works it out for the new games. It says better or worse only if a 90% interval for the difference leaves out zero. The method is in `.claude/skills/analyse-play`.

## Where API models fit

Local models handle per-frame work, because sending every frame to an API is slow and expensive and the default 1 fps sampling misses the shuttle. With CPU-only inference on hs, API models take every judgment that needs understanding of the game.

| Task | Model | Why |
| --- | --- | --- |
| Rally endings | Gemini video input | Accepts clips directly and returns structured JSON. At 280 tokens per frame, an eight-second clip at 5 fps is about 11,000 input tokens, so a 40-rally game is under 500k. |
| Confidence scoring and routing | Jev (TypeSafe AI) | Returns typed decisions with calibrated probabilities, which is what the review threshold needs. It takes text, so it scores the features and Gemini's label for each rally. |
| Clip labelling, alternative | VideoJev | A video model from the same family. I found no hosted API for it, so it stays an option until one exists. |
| Reports on play | Claude, in a session the user starts | Watches the lost points and writes the text. rallylog needs no key for it. |

The calls about endings go through one `Labeler` trait, so providers can be swapped and compared on the same clips.

## Accuracy check

Before trusting any numbers, hand-label two full games and measure rally boundary F1 and label agreement against them. The same set decides between providers and sets the review threshold.

## Rust stack

These are candidates to confirm in milestone 0: `axum` and `tokio` for the server and worker, the ffmpeg CLI with VAAPI for video, `ort` for ONNX Runtime on CPU, `rusqlite` for storage, `reqwest` and `serde` for API calls, `askama` or `maud` for server-rendered pages.

## Milestones

- M0: repo skeleton, Docker Compose on hs, upload, ingest with a VAAPI proxy
- M1: rally segmentation, in this order:
  1. a review page for marking rallies by hand, whose marks on two full games become the test set
  2. half-court calibration, player tracking and suggestions with probabilities, measured on that set
  3. learned probabilities and bulk confirmation
  4. export of single rallies and of the rallies-only video, made on request from the confirmed rallies in the uploaded 720p copy, and a file with their times, from which the session splitter cuts the full-quality recordings
- Alongside M1: several videos uploaded in one go, rallies searched for without asking (unless switched off for an upload), and summary pages for one session and across sessions. The summaries use the start and end of rallies only (lengths and rests). They include suggestions that are not checked yet and are called provisional until the user has checked them all.
- M2: tags for how points ended, optional Gemini labelling, win/loss from next serve, report
- M3: heatmap, distance covered and time to return to base from the player tracks
- M4: review queue, Jev confidence routing, comparison across sessions
- M5: doubles (second track, per-player stats)
- M6: shuttle tracking with a TrackNet-style model (experimental, since amateur footage is the known weak case)

## Open questions

- I assumed the camera covers the tracked player's own half, filmed from behind. Is that right?
- Does the web UI need to be reachable from outside the home network?
- Monthly API budget.
