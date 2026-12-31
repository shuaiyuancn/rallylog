use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rallylog_core::Ending;
use rallylog_core::{GameId, JobKind, JobStatus, Store};
use rallylog_detect::{Court, Found, Suggestion};
use rallylog_server::{
    Answer, AppState, Detect, Ingest, IngestOutput, Labeler, build_router, run_worker,
    run_worker_once,
};
use tempfile::TempDir;
use tokio::sync::watch;
use tower::ServiceExt;

struct FakeIngest {
    result: Result<f64, String>,
}

impl FakeIngest {
    fn succeeding(duration_s: f64) -> Self {
        Self {
            result: Ok(duration_s),
        }
    }

    fn failing(msg: &str) -> Self {
        Self {
            result: Err(msg.to_owned()),
        }
    }
}

impl Ingest for FakeIngest {
    fn ingest(&self, original: &Path, dir: &Path) -> Result<IngestOutput, String> {
        assert!(original.exists(), "original video should exist on disk");
        match &self.result {
            Ok(duration_s) => {
                let proxy_path = dir.join("proxy.mp4");
                std::fs::write(&proxy_path, b"fake-proxy").map_err(|e| e.to_string())?;
                Ok(IngestOutput {
                    proxy_path,
                    duration_s: *duration_s,
                })
            }
            Err(msg) => Err(msg.clone()),
        }
    }
}

fn test_state(ingest: Arc<dyn Ingest>) -> (TempDir, AppState) {
    let dir = TempDir::new().expect("create temp dir");
    let store = Store::open_in_memory().expect("open in-memory store");
    let state = AppState::new(store, dir.path().to_path_buf(), ingest);
    (dir, state)
}

fn multipart_upload_request(title: &str, filename: &str, video_bytes: &[u8]) -> Request<Body> {
    let boundary = "----rallylog-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"title\"\r\n\r\n\
             {title}\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"video\"; filename=\"{filename}\"\r\n\
             Content-Type: video/mp4\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(video_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    Request::builder()
        .method("POST")
        .uri("/games")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .expect("build request")
}

async fn response_text(resp: axum::response::Response) -> String {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf8 body")
}

#[tokio::test]
async fn healthz_returns_ok() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(10.0)));
    let app = build_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("request succeeded");

    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn upload_creates_game_file_and_queued_job() {
    let (dir, state) = test_state(Arc::new(FakeIngest::succeeding(42.5)));
    let app = build_router(state.clone());

    let video_bytes = b"fake-mp4-video-payload";
    let resp = app
        .clone()
        .oneshot(multipart_upload_request(
            "Tuesday singles",
            "match01.MP4",
            video_bytes,
        ))
        .await
        .expect("upload request");

    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let location = resp
        .headers()
        .get(header::LOCATION)
        .expect("location header")
        .to_str()
        .expect("ascii location");
    assert_eq!(location, "/games/1");

    let (game, jobs) = {
        let guard = state.store.lock().expect("lock store");
        let game = guard
            .get_game(GameId(1))
            .expect("get game")
            .expect("game exists");
        let jobs = guard.list_jobs(game.id).expect("list jobs");
        (game, jobs)
    };

    assert_eq!(game.title, "Tuesday singles");
    let expected_original = dir.path().join("games").join("1").join("original.mp4");
    let original_path = PathBuf::from(&game.original_path);
    assert_eq!(original_path, expected_original);
    assert!(original_path.exists(), "uploaded file should exist on disk");
    assert_eq!(
        std::fs::read(&original_path).expect("read uploaded file"),
        video_bytes
    );

    let tmp_dir = dir.path().join("tmp");
    let tmp_entries: Vec<_> = std::fs::read_dir(&tmp_dir)
        .expect("read tmp dir")
        .collect::<Result<_, _>>()
        .expect("list tmp dir entries");
    assert!(
        tmp_entries.is_empty(),
        "tmp dir should be empty after upload"
    );

    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, JobKind::Ingest);
    assert_eq!(jobs[0].status, JobStatus::Queued);

    let index_resp = app
        .oneshot(
            Request::builder()
                .uri("/")
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("index request");
    assert_eq!(index_resp.status(), StatusCode::OK);
    let body = response_text(index_resp).await;
    assert!(body.contains("Tuesday singles"));
    assert!(body.contains("queued"));
}

#[tokio::test]
async fn worker_marks_job_done_and_sets_media_paths() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(123.4)));
    let app = build_router(state.clone());

    assert!(
        !run_worker_once(&state).await.expect("empty queue"),
        "empty queue should return false"
    );

    let resp = app
        .clone()
        .oneshot(multipart_upload_request("Club match", "game.mov", b"video"))
        .await
        .expect("upload request");
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    let processed = run_worker_once(&state).await.expect("run worker once");
    assert!(processed, "worker should process queued job");

    let (game, jobs) = {
        let guard = state.store.lock().expect("lock store");
        let game = guard
            .get_game(GameId(1))
            .expect("get game")
            .expect("game exists");
        let jobs = guard.list_jobs(game.id).expect("list jobs");
        (game, jobs)
    };

    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, JobStatus::Done);
    assert_eq!(jobs[0].error, None);
    assert_eq!(game.duration_s, Some(123.4));

    let original_dir = PathBuf::from(&game.original_path)
        .parent()
        .expect("parent dir")
        .to_path_buf();
    let expected_proxy = original_dir.join("proxy.mp4");
    assert_eq!(
        game.proxy_path.as_deref(),
        Some(expected_proxy.to_string_lossy().as_ref())
    );
    assert!(expected_proxy.exists());

    let detail_resp = app
        .oneshot(
            Request::builder()
                .uri("/games/1")
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("game page request");
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let html = response_text(detail_resp).await;
    assert!(html.contains("Club match"));
    assert!(html.contains("done"));
    assert!(html.contains("2:03"));
}

#[tokio::test]
async fn failing_ingest_marks_job_failed_and_shows_error_on_game_page() {
    let error_text = "ffmpeg exited with status 1: invalid stream";
    let (_dir, state) = test_state(Arc::new(FakeIngest::failing(error_text)));
    let app = build_router(state.clone());

    let resp = app
        .clone()
        .oneshot(multipart_upload_request("Broken video", "bad.mp4", b"bad"))
        .await
        .expect("upload request");
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    let processed = run_worker_once(&state).await.expect("run worker once");
    assert!(processed);

    let jobs = {
        let guard = state.store.lock().expect("lock store");
        guard.list_jobs(GameId(1)).expect("list jobs")
    };
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, JobStatus::Failed);
    assert_eq!(jobs[0].error.as_deref(), Some(error_text));

    let detail_resp = app
        .oneshot(
            Request::builder()
                .uri("/games/1")
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("game page request");
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let html = response_text(detail_resp).await;
    assert!(html.contains("failed"));
    assert!(html.contains(error_text));
}

#[tokio::test]
async fn unknown_game_returns_404() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(10.0)));
    let app = build_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/games/999")
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("request succeeded");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn worker_stops_promptly_on_shutdown_signal() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(10.0)));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let handle = tokio::spawn(run_worker(state, Duration::from_secs(60), shutdown_rx));
    tokio::task::yield_now().await;

    shutdown_tx.send(true).expect("send shutdown");
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("worker should stop promptly on shutdown")
        .expect("worker task panicked");
}

/// A game whose video is ready, with ten bytes standing in for it.
async fn ready_game() -> (TempDir, axum::Router) {
    let (dir, state) = test_state(Arc::new(FakeIngest::succeeding(60.0)));
    let app = build_router(state.clone());
    app.clone()
        .oneshot(multipart_upload_request("Marked", "game.mp4", b"video"))
        .await
        .expect("upload request");
    run_worker_once(&state).await.expect("run worker once");
    (dir, app)
}

fn get_request(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).expect("request")
}

async fn save(app: &axum::Router, before: &str, after: &str) -> StatusCode {
    let request = Request::put("/games/1/rallies")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            r#"{{"before":{before},"after":{after}}}"#
        )))
        .expect("request");
    app.clone().oneshot(request).await.expect("save").status()
}

async fn saved(app: &axum::Router) -> serde_json::Value {
    let resp = app
        .clone()
        .oneshot(get_request("/games/1/rallies"))
        .await
        .expect("list rallies");
    assert_eq!(resp.status(), StatusCode::OK);
    serde_json::from_str(&response_text(resp).await).expect("json")
}

#[tokio::test]
async fn video_is_served_in_ranges() {
    let (_dir, app) = ready_game().await;
    let mut request = get_request("/games/1/video");
    request
        .headers_mut()
        .insert(header::RANGE, "bytes=5-".parse().expect("header"));
    let resp = app.oneshot(request).await.expect("video request");
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(resp.headers()[header::CONTENT_RANGE], "bytes 5-9/10");
    assert_eq!(response_text(resp).await, "proxy");
}

#[tokio::test]
async fn marks_are_saved_and_stale_pages_cannot_overwrite_them() {
    const ONE: &str = r#"[{"start_s":1.234,"end_s":5.678,"ending":null}]"#;
    const TWO: &str = r#"[{"start_s":1.234,"end_s":5.678,"ending":null},{"start_s":9.0,"end_s":12.5,"ending":"out"}]"#;
    let (_dir, app) = ready_game().await;
    assert_eq!(saved(&app).await, serde_json::json!([]));

    assert_eq!(save(&app, "[]", ONE).await, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, ONE, TWO).await, StatusCode::NO_CONTENT);
    let two: serde_json::Value = serde_json::from_str(TWO).expect("json");
    assert_eq!(saved(&app).await, two);

    // The same save again, as when its answer was lost.
    assert_eq!(save(&app, ONE, TWO).await, StatusCode::NO_CONTENT);
    // A page that never saw the second rally.
    assert_eq!(save(&app, ONE, "[]").await, StatusCode::CONFLICT);
    // Overlapping rallies.
    let overlap = r#"[{"start_s":1,"end_s":5},{"start_s":4,"end_s":6}]"#;
    assert_eq!(save(&app, TWO, overlap).await, StatusCode::BAD_REQUEST);
    assert_eq!(saved(&app).await, two);
}

#[tokio::test]
async fn review_needs_a_ready_video() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(10.0)));
    let app = build_router(state.clone());
    app.clone()
        .oneshot(multipart_upload_request("Marked", "game.mp4", b"video"))
        .await
        .expect("upload request");
    for uri in ["/games/1/review", "/games/1/video", "/games/2/rallies"] {
        let resp = app.clone().oneshot(get_request(uri)).await.expect("get");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
    }

    run_worker_once(&state).await.expect("run worker once");
    let resp = app
        .oneshot(get_request("/games/1/review"))
        .await
        .expect("review page");
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_game_can_be_renamed() {
    let (_dir, app) = ready_game().await;
    let rename = |uri: &str, body: &'static str| {
        Request::post(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request")
    };
    for (uri, body, status) in [
        ("/games/1/title", "title=+", StatusCode::BAD_REQUEST),
        ("/games/9/title", "title=x", StatusCode::NOT_FOUND),
        ("/games/1/title", "title=A+%3Cb%3E", StatusCode::SEE_OTHER),
    ] {
        let resp = app.clone().oneshot(rename(uri, body)).await.expect("post");
        assert_eq!(resp.status(), status, "{uri} {body}");
    }
    let resp = app.oneshot(get_request("/games/1")).await.expect("get");
    assert!(response_text(resp).await.contains("A &lt;b&gt;"));
}

#[tokio::test]
async fn summaries_follow_the_marks() {
    let (_dir, app) = ready_game().await;
    let page = async |uri: &str| {
        let resp = app.clone().oneshot(get_request(uri)).await.expect("get");
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        response_text(resp).await
    };
    assert!(
        page("/games/1/summary")
            .await
            .contains("There are no rallies yet")
    );
    assert!(
        page("/summary")
            .await
            .contains("No session has rallies yet")
    );

    let marks = r#"[{"start_s":2,"end_s":8},{"start_s":20,"end_s":30.5}]"#;
    assert_eq!(save(&app, "[]", marks).await, StatusCode::NO_CONTENT);
    let session = page("/games/1/summary").await;
    assert!(session.contains("/games/1/video#t=20.000,30.500"));
    assert!(session.contains("12.0 s"), "the rest");
    assert!(session.contains("some may be missing here"));
    assert!(page("/summary").await.contains("Marked"));
    assert!(page("/").await.contains(" of 2"));

    let missing = app
        .oneshot(get_request("/games/9/summary"))
        .await
        .expect("get");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

/// Suggests one rally, or fails if the court starts at the left edge.
struct FakeDetect;

impl Detect for FakeDetect {
    fn detect(&self, proxy: &Path, court: &Court) -> Result<Found, String> {
        assert!(proxy.exists(), "the proxy should exist on disk");
        if court.near_left[0] == 0.0 {
            return Err("nobody there".to_owned());
        }
        // Two metres a second to the right, all the time.
        let track = (0..100_u8).map(|i| Some([f64::from(i) / 5.0, 3.0]));
        Ok(Found {
            suggestions: vec![Suggestion {
                start_s: 3.0,
                end_s: 8.5,
                probability: 0.75,
            }],
            track: track.collect(),
        })
    }

    /// The camera stood in the same place if the videos start with the same byte.
    fn same_view(&self, a: &Path, b: &Path) -> Result<bool, String> {
        let first = |proxy: &Path| {
            std::fs::read(proxy.with_file_name("original.mp4"))
                .map(|bytes| bytes[0])
                .map_err(|e| e.to_string())
        };
        Ok(first(a)? == first(b)?)
    }
}

async fn put(app: &axum::Router, uri: &str, body: serde_json::Value) -> StatusCode {
    let request = Request::put(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    app.clone().oneshot(request).await.expect("put").status()
}

async fn suggestions(app: &axum::Router, game: i64) -> serde_json::Value {
    let resp = app
        .clone()
        .oneshot(get_request(&format!("/games/{game}/suggestions")))
        .await
        .expect("list suggestions");
    assert_eq!(resp.status(), StatusCode::OK);
    serde_json::from_str(&response_text(resp).await).expect("json")
}

#[tokio::test]
async fn marking_the_court_leads_to_suggestions() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(60.0)));
    let state = state.with_detect(Arc::new(FakeDetect));
    let app = build_router(state.clone());
    for title in ["First", "Second"] {
        app.clone()
            .oneshot(multipart_upload_request(title, "game.mp4", b"video"))
            .await
            .expect("upload request");
        run_worker_once(&state).await.expect("run worker once");
    }
    let court = |left: f64| {
        serde_json::json!({
            "near_left": [left, 0.95],
            "near_right": [0.9, 0.95],
            "net_right": [0.65, 0.7],
            "net_left": [0.35, 0.7],
        })
    };

    let before = suggestions(&app, 1).await;
    assert_eq!(before["search"], serde_json::Value::Null);
    assert_eq!(before["last_court"], serde_json::Value::Null);

    let uri = "/games/1/court";
    assert_eq!(put(&app, uri, court(0.8)).await, StatusCode::ACCEPTED);
    assert_eq!(put(&app, uri, court(1.5)).await, StatusCode::BAD_REQUEST);
    let missing = put(&app, "/games/9/court", court(0.1)).await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
    assert_eq!(put(&app, uri, court(0.1)).await, StatusCode::ACCEPTED);
    assert_eq!(suggestions(&app, 1).await["search"], "queued");

    assert!(run_worker_once(&state).await.expect("run worker once"));
    let found = suggestions(&app, 1).await;
    assert_eq!(found["search"], "done");
    assert_eq!(found["court"], court(0.1));
    assert_eq!(found["candidates"][0]["start_s"], 3.0);
    assert_eq!(found["candidates"][0]["probability"], 0.75);
    assert_eq!(found["candidates"][0]["rejected"], false);
    // Suggestions are not rallies until the user confirms them.
    assert_eq!(saved(&app).await, serde_json::json!([]));

    let id = &found["candidates"][0]["id"];
    let no = serde_json::json!({"rejected": true});
    let answered = put(&app, &format!("/games/1/suggestions/{id}"), no.clone()).await;
    assert_eq!(answered, StatusCode::NO_CONTENT);
    let other_game = put(&app, &format!("/games/2/suggestions/{id}"), no).await;
    assert_eq!(other_game, StatusCode::NOT_FOUND);
    assert_eq!(
        suggestions(&app, 1).await["candidates"][0]["rejected"],
        true
    );

    // The next game starts from the same corners, and says why a search failed.
    assert_eq!(suggestions(&app, 2).await["last_court"], court(0.1));
    let status = put(&app, "/games/2/court", court(0.0)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    run_worker_once(&state).await.expect("run worker once");
    let failed = suggestions(&app, 2).await;
    assert_eq!(failed["search"], "failed");
    assert_eq!(failed["error"], "nobody there");
    let index = app.oneshot(get_request("/")).await.expect("index");
    assert!(
        response_text(index)
            .await
            .contains("done, rally search failed")
    );
}

#[tokio::test]
async fn rallies_are_found_without_asking() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(60.0)));
    let state = state.with_detect(Arc::new(FakeDetect));
    let app = build_router(state.clone());
    let work = async || while run_worker_once(&state).await.expect("run worker once") {};
    let upload = async |title: &str, video: &str, find: bool| {
        let part = "--b\r\nContent-Disposition: form-data; name=";
        let find = if find {
            format!("{part}\"find_rallies\"\r\n\r\n1\r\n")
        } else {
            String::new()
        };
        let body = format!(
            "{part}\"title\"\r\n\r\n{title}\r\n{find}\
             {part}\"video\"; filename=\"game.mp4\"\r\n\r\n{video}\r\n--b--\r\n"
        );
        let request = Request::post("/games")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(body))
            .expect("request");
        let resp = app.clone().oneshot(request).await.expect("upload");
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        work().await;
    };
    let found = async |game: i64| {
        let list = suggestions(&app, game).await["candidates"].clone();
        list.as_array().expect("array").len()
    };
    let page = async |uri: &str| {
        let resp = app.clone().oneshot(get_request(uri)).await.expect("get");
        response_text(resp).await
    };

    upload("First", "A1", true).await;
    upload("By hand", "A2", false).await;
    upload("Second", "A3", true).await;
    upload("Elsewhere", "B1", true).await;
    let asks = |index: &str| index.matches("Mark the court corners").count();
    // The game marked by hand says so too, or nobody would know.
    let index = page("/").await;
    assert_eq!(asks(&index), 4);
    assert!(!index.contains("class=\"result\""), "nothing to score yet");
    assert!(index.contains("4 games have no court corners"));
    assert!(page("/games/2").await.contains("/games/2/review#corners"));
    let search = &suggestions(&app, 1).await["search"];
    assert_eq!(*search, serde_json::Value::Null);

    // One set of corners serves every game filmed from the same place.
    let court = serde_json::json!({
        "near_left": [0.1, 0.95],
        "near_right": [0.9, 0.95],
        "net_right": [0.65, 0.7],
        "net_left": [0.35, 0.7],
    });
    let status = put(&app, "/games/1/court", court.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    work().await;
    assert_eq!([found(1).await, found(2).await], [1, 0]);
    assert_eq!([found(3).await, found(4).await], [1, 0]);
    assert_eq!(suggestions(&app, 3).await["court"], court);
    let index = page("/").await;
    assert_eq!(asks(&index), 2);
    assert!(index.contains("2 games have no court corners"));
    assert!(!page("/games/1").await.contains("no court corners"));
    assert_eq!(index.matches("1 to check").count(), 2);

    // Later uploads need nothing at all.
    upload("Third", "A4", true).await;
    assert_eq!(found(5).await, 1);

    let summary = "/games/1/summary";
    assert!(page(summary).await.contains("Provisional"));
    let confirmed = r#"[{"start_s":3.0,"end_s":8.5}]"#;
    assert_eq!(save(&app, "[]", confirmed).await, StatusCode::NO_CONTENT);

    // The user's answer to how the rally ended is stored with its times.
    let tagged = r#"[{"start_s":3.0,"end_s":8.5,"ending":"net"}]"#;
    assert_eq!(save(&app, confirmed, tagged).await, StatusCode::NO_CONTENT);
    assert_eq!(saved(&app).await[0]["ending"], "net");
    let outdated = r#"[{"start_s":3.0,"end_s":9.0}]"#;
    assert_eq!(save(&app, confirmed, outdated).await, StatusCode::CONFLICT);
    let index = page("/").await;
    assert!(index.contains("<td class=\"result\">Unfinished</td><td class=\"n\">0–1</td>"));
    let tagged_page = page(summary).await;
    assert!(tagged_page.contains("Lost: you hit the net"));
    assert!(tagged_page.contains("0–1"));
    assert!(!page(summary).await.contains("Provisional"));
    assert!(page("/summary").await.contains("/summary?game=1\""));

    // Movement needs the corners, which the game marked by hand has not got.
    assert!(page(summary).await.contains("11 m"), "5.5 s at 2 m/s");
    assert!(page("/summary").await.contains("2.00 m/s"));
    assert!(page("/games/2/summary").await.contains("no rallies yet"));
}

async fn text_at(app: &axum::Router, uri: &str) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(get_request(uri))
        .await
        .expect("request");
    (resp.status(), response_text(resp).await)
}

async fn ask_for_export(app: &axum::Router) -> StatusCode {
    let request = Request::post("/games/1/export").body(Body::empty());
    app.clone()
        .oneshot(request.expect("request"))
        .await
        .expect("export request")
        .status()
}

#[tokio::test]
async fn confirmed_rallies_are_exported() {
    let (dir, state) = test_state(Arc::new(FakeIngest::succeeding(6.0)));
    let app = build_router(state.clone());
    app.clone()
        .oneshot(multipart_upload_request("Marked", "game.mp4", b"video"))
        .await
        .expect("upload request");
    run_worker_once(&state).await.expect("run worker once");
    assert_eq!(ask_for_export(&app).await, StatusCode::BAD_REQUEST);

    let marks = r#"[{"start_s":1.0,"end_s":2.0},{"start_s":3.0,"end_s":5.0}]"#;
    assert_eq!(save(&app, "[]", marks).await, StatusCode::NO_CONTENT);

    // The stand-in for the video cannot be cut, which the page has to say.
    assert_eq!(ask_for_export(&app).await, StatusCode::SEE_OTHER);
    assert!(
        text_at(&app, "/games/1")
            .await
            .1
            .contains("Making the files")
    );
    run_worker_once(&state).await.expect("run worker once");
    let page = text_at(&app, "/games/1").await.1;
    assert!(page.contains("The files could not be made"));
    let missing = text_at(&app, "/games/1/export/clips.zip").await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);

    let video = dir.path().join("games/1/proxy.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=6:size=160x90:rate=30")
        .args(["-pix_fmt", "yuv420p"])
        .args(["-metadata", "comment=DJI_1.mp4 4.000-10.000"])
        .arg(video)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("skipping the rest: ffmpeg not found in PATH");
        return;
    }
    assert_eq!(ask_for_export(&app).await, StatusCode::SEE_OTHER);
    run_worker_once(&state).await.expect("run worker once");
    let page = text_at(&app, "/games/1").await.1;
    assert!(page.contains("/games/1/export/rallies.mp4"), "{page}");
    assert!(!page.contains("Make files of"));

    let resp = app
        .clone()
        .oneshot(get_request("/games/1/export/clips.zip"))
        .await
        .expect("download");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''Marked%20clips.zip"
    );
    let zip = resp.into_body().collect().await.expect("body").to_bytes();
    let holds = |name: &str| zip.windows(name.len()).any(|part| part == name.as_bytes());
    assert!(holds("Rally 001 at 0m01s.mp4") && holds("Rally 002 at 0m03s.mp4"));

    let (status, times) = text_at(&app, "/games/1/export/times.json").await;
    assert_eq!(status, StatusCode::OK);
    let times: serde_json::Value = serde_json::from_str(&times).expect("json");
    let expected = serde_json::json!({
        "format": "rallylog-rallies",
        "version": 1,
        "title": "Marked",
        "source": "DJI_1.mp4 4.000-10.000",
        "rallies": [{"start_s": 1.0, "end_s": 2.0}, {"start_s": 3.0, "end_s": 5.0}],
    });
    assert_eq!(times, expected);

    // Other marks make the files outdated, but they can still be downloaded.
    let fewer = r#"[{"start_s":1.0,"end_s":2.0}]"#;
    assert_eq!(save(&app, marks, fewer).await, StatusCode::NO_CONTENT);
    let page = text_at(&app, "/games/1").await.1;
    assert!(page.contains("have changed") && page.contains("Make files of"));
}

/// Says that every rally ended with the first answer allowed.
struct FakeLabeler;

impl Labeler for FakeLabeler {
    fn label(&self, clip: &[u8], choices: &[Ending]) -> Result<Answer, String> {
        assert_ne!(clip, b"");
        Ok(Answer {
            ending: choices[0],
            confidence: 0.7,
            reason: "It looked like it.".to_owned(),
        })
    }
}

#[tokio::test]
async fn a_model_is_asked_only_when_the_user_wants_it() {
    let (dir, state) = test_state(Arc::new(FakeIngest::succeeding(60.0)));
    let plain = build_router(state.clone());
    let state = state.with_labeler(Arc::new(FakeLabeler));
    let app = build_router(state.clone());
    let upload = multipart_upload_request("Game", "game.mp4", b"video");
    app.clone().oneshot(upload).await.expect("upload");
    run_worker_once(&state).await.expect("run worker once");
    let marks = r#"[{"start_s":1.0,"end_s":4.0},{"start_s":6.0,"end_s":9.0,"ending":"out"}]"#;
    assert_eq!(save(&app, "[]", marks).await, StatusCode::NO_CONTENT);

    let page = async |app: &axum::Router, uri: &str| {
        let resp = app.clone().oneshot(get_request(uri)).await.expect("get");
        response_text(resp).await
    };
    let ask = async |app: &axum::Router| {
        let request = Request::post("/games/1/labels")
            .body(Body::empty())
            .expect("request");
        app.clone().oneshot(request).await.expect("post").status()
    };
    // Without a key there is nothing to press.
    assert!(!page(&plain, "/games/1").await.contains("Gemini"));
    assert_eq!(ask(&plain).await, StatusCode::BAD_REQUEST);
    // With one, nothing is sent until the user presses the button.
    assert!(
        page(&app, "/games/1")
            .await
            .contains("Send 1 short clip to Gemini")
    );
    assert!(!run_worker_once(&state).await.expect("run worker once"));

    let proxy = std::fs::read_dir(dir.path().join("games/1"))
        .expect("game directory")
        .map(|entry| entry.expect("entry").path())
        .find(|path| path.to_string_lossy().contains("proxy"))
        .expect("the proxy");
    let filmed = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .args(["color=c=gray:size=320x180:rate=10:duration=10", "-f", "mp4"])
        .arg(proxy)
        .status();
    let Ok(status) = filmed else {
        eprintln!("skipping: ffmpeg not found in PATH");
        return;
    };
    assert!(status.success());
    assert_eq!(ask(&app).await, StatusCode::SEE_OTHER);
    assert!(run_worker_once(&state).await.expect("run worker once"));
    let guesses: serde_json::Value =
        serde_json::from_str(&page(&app, "/games/1/labels").await).expect("json");
    assert_eq!(guesses.as_array().expect("array").len(), 1);
    assert_eq!(guesses[0]["ending"], "winner");
    // The user's own marks stay as they are.
    assert_eq!(saved(&app).await[0]["ending"], serde_json::Value::Null);
    assert!(
        page(&app, "/games/1")
            .await
            .contains("Gemini has answered for 1 rally")
    );
    assert!(!page(&app, "/games/1").await.contains("short clip"));
}

#[tokio::test]
async fn pages_bring_their_own_font_and_icon() {
    let (_dir, state) = test_state(Arc::new(FakeIngest::succeeding(60.0)));
    let app = build_router(state);
    let (_, page) = text_at(&app, "/").await;
    for (path, kind) in [
        ("/assets/figtree-latin.woff2", "font/woff2"),
        ("/assets/figtree-latin-ext.woff2", "font/woff2"),
        ("/assets/icon.svg", "image/svg+xml"),
    ] {
        assert!(page.contains(path), "{path}");
        let resp = app.clone().oneshot(get_request(path)).await.expect("get");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], kind);
    }
    assert!(!page.contains("https://"));
}

/// Three games of 24 rallies. The opponent's winners end a third, none and
/// half of them.
async fn three_games() -> (TempDir, axum::Router) {
    let (dir, state) = test_state(Arc::new(FakeIngest::succeeding(600.0)));
    let app = build_router(state.clone());
    for (game, lost_every) in [(1, 3), (2, 100), (3, 2)] {
        app.clone()
            .oneshot(multipart_upload_request(
                &format!("Game {game}"),
                "game.mp4",
                b"video",
            ))
            .await
            .expect("upload request");
        run_worker_once(&state).await.expect("run worker once");
        let marks: Vec<serde_json::Value> = (0..24)
            .map(|i| {
                let ending = if i % lost_every == 1 && lost_every < 100 {
                    "their_winner"
                } else {
                    "winner"
                };
                serde_json::json!({
                    "start_s": 20 * i, "end_s": 20 * i + 6, "ending": ending,
                })
            })
            .collect();
        let body = serde_json::json!({ "before": [], "after": marks });
        let saved = put(&app, &format!("/games/{game}/rallies"), body).await;
        assert_eq!(saved, StatusCode::NO_CONTENT);
    }
    (dir, app)
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &serde_json::Value,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let resp = app.clone().oneshot(request).await.expect("send");
    (resp.status(), response_text(resp).await)
}

async fn material(app: &axum::Router, query: &str) -> serde_json::Value {
    let (status, text) = text_at(app, &format!("/reports/material{query}")).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    serde_json::from_str(&text).expect("json")
}

/// Says that the shuttle went past the player on every lost point.
async fn all_past(app: &axum::Router, game: i64) {
    let found = material(app, &format!("?game={game}")).await;
    let losses: Vec<serde_json::Value> = found["games"][0]["lost_without_detail"]
        .as_array()
        .expect("ends")
        .iter()
        .map(|end| serde_json::json!({ "end_s": end, "went": "past" }))
        .collect();
    let uri = format!("/games/{game}/losses");
    assert_eq!(put(app, &uri, losses.into()).await, StatusCode::NO_CONTENT);
}

fn report(title: &str, games: &[i64], focus: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "title": title,
        "summary": "All about <b>it</b>",
        "games": games,
        "findings": [{
            "text": "You stand still",
            "basis": "watched",
            "clips": [{ "game": games[0], "start_s": 20, "end_s": 26 }],
        }],
        "focus": focus,
    })
}

fn one_focus() -> serde_json::Value {
    serde_json::json!([{
        "title": "Get back <fast>",
        "advice": "Step back",
        "measure": { "went": ["past"] },
    }])
}

#[tokio::test]
async fn a_report_follows_up_the_one_before() {
    let (_dir, app) = three_games().await;
    assert!(text_at(&app, "/reports").await.1.contains("No reports yet"));
    let found = material(&app, "").await;
    assert_eq!(found["games"].as_array().expect("games").len(), 3);
    assert_eq!(found["games"][0]["rallies"][0]["outcome"], "won");
    let first = report("First", &[1], &one_focus());
    let (status, why) = send(&app, "POST", "/reports", &first).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why.contains("game 1 at 26, 86"), "{why}");

    for game in 1..=3 {
        all_past(&app, game).await;
    }
    let (status, made) = send(&app, "POST", "/reports", &first).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert!(made.contains("/reports/1"));

    // The first game is covered now, and says nothing about its own report.
    let found = material(&app, "").await;
    assert_eq!(found["games"].as_array().expect("games").len(), 2);
    let verdict = async |query: &str| {
        let found = material(&app, query).await;
        let one = &found["follow_ups"][0];
        assert_eq!(
            one["before"],
            serde_json::json!({ "count": 8, "total": 24 })
        );
        (one["now"]["count"].clone(), one["verdict"].clone())
    };
    assert_eq!(verdict("?game=1").await, (0.into(), "not_enough".into()));
    assert_eq!(verdict("?game=2").await, (0.into(), "better".into()));
    assert_eq!(verdict("?game=3").await, (12.into(), "too_close".into()));

    let second = report("Second", &[2], &serde_json::json!([]));
    let (status, made) = send(&app, "POST", "/reports", &second).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let (_, page) = text_at(&app, "/reports/2").await;
    assert!(page.contains("Better") && page.contains("33% (8 of 24)"));
    assert!(page.contains("Get back &lt;fast&gt;") && page.contains("&lt;b&gt;it"));
    assert!(page.contains("/games/2/video#t=20.000,26.000"));
    let (_, list) = text_at(&app, "/reports").await;
    assert!(list.contains("1 game is") && list.contains("0% (0 of 24)"));

    // Closed focus points are left alone until they are opened again.
    let nothing = serde_json::Value::Null;
    let (status, _) = send(&app, "POST", "/focus/1/close", &nothing).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let open = async || material(&app, "?game=3").await["follow_ups"].clone();
    assert_eq!(open().await, serde_json::json!([]));
    assert!(text_at(&app, "/reports").await.1.contains("Reopen"));
    send(&app, "POST", "/focus/1/reopen", &nothing).await;
    assert_eq!(open().await.as_array().expect("list").len(), 1);

    let (status, _) = send(&app, "DELETE", "/reports/1", &nothing).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(open().await, serde_json::json!([]));
    assert_eq!(text_at(&app, "/reports/1").await.0, StatusCode::NOT_FOUND);
    assert_eq!(text_at(&app, "/reports/2").await.0, StatusCode::OK);
    let after = material(&app, "?game=1").await;
    assert_eq!(
        after["games"][0]["lost_without_detail"],
        serde_json::json!([])
    );
}

#[tokio::test]
async fn reports_that_make_no_sense_are_refused() {
    let (_dir, app) = three_games().await;
    all_past(&app, 1).await;
    let refused = async |body: serde_json::Value, reason: &str| {
        let (status, why) = send(&app, "POST", "/reports", &body).await;
        assert!(status.is_client_error(), "{body}");
        assert!(why.contains(reason), "{why}");
    };
    let none = serde_json::json!([]);
    refused(report("", &[1], &none), "empty").await;
    refused(report("R", &[1, 1], &none), "twice").await;
    refused(report("R", &[9], &none), "no game 9").await;
    let mut other_clip = report("R", &[1], &none);
    other_clip["findings"][0]["clips"][0]["game"] = 2.into();
    refused(other_clip, "does not cover").await;
    let mut focus = one_focus();
    focus[0]["measure"] = serde_json::json!({ "went": ["unclear"] });
    refused(report("R", &[1], &focus), "nobody could read").await;
    focus[0]["measure"] = serde_json::json!({ "at_least_s": 500 });
    refused(report("R", &[1], &focus), "no points").await;
    focus[0]["measure"] = serde_json::json!({ "wnet": ["net"] });
    refused(report("R", &[1], &focus), "wnet").await;

    // The rally that ends at 6 s was won, and nothing ends at 13 s.
    for end_s in [6, 13] {
        let losses = serde_json::json!([{ "end_s": end_s, "went": "net" }]);
        let (status, _) = send(&app, "PUT", "/games/1/losses", &losses).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let twice =
        serde_json::json!([{ "end_s": 26, "went": "past" }, { "end_s": 26.5, "went": "net" }]);
    let (status, _) = send(&app, "PUT", "/games/1/losses", &twice).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
