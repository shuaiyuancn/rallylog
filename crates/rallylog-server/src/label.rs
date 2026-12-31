//! Asks a hosted model how rallies ended.
//!
//! This is the only part of rallylog that sends pictures out of the home
//! network. It needs a key in the environment, and it only runs for a game when
//! the user presses the button on its page.

use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::response::Redirect;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use maud::{Html as MaudHtml, html};
use rallylog_core::{Ending, EndingGuess, Game, GameId, Job, JobKind, JobStatus, Outcome, Rally};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::review::ApiError;
use crate::summary::{self, Stats};
use crate::ui::{Tone, banner};
use crate::web::AppError;

const API: &str = "https://generativelanguage.googleapis.com";
const MODEL: &str = "gemini-3.8-flash";
/// Pictures a second that the model looks at. The shuttle is fast.
const FPS: u8 = 5;
/// Seconds of video before and after the end of a rally.
const BEFORE_S: f64 = 6.0;
const AFTER_S: f64 = 2.0;
/// A guess belongs to a rally that ends within this many seconds of it.
const SAME_END_S: f64 = 1.0;
const TIMEOUT: Duration = Duration::from_secs(120);
/// Pauses before trying again when the service is busy.
const PAUSES_S: [u64; 3] = [5, 20, 60];

const QUESTION: &str = "This is the end of a rally in a singles badminton game, filmed by a fixed \
    camera behind the near player. Judge how the rally ended, from the near player's view:\n\
    - winner: the near player won with a shot that the far player could not return\n\
    - their_mistake: the near player won because the far player hit the net or hit out\n\
    - their_winner: the near player lost to a shot that they could not reach or return\n\
    - net: the near player lost by hitting the net\n\
    - out: the near player lost by hitting the shuttle out\n\
    - let: the point was replayed\n\
    Ignore people on other courts. Choose one of the allowed answers, say how sure you are from 0 \
    to 1, and give the reason in one short sentence.";

/// What a model says about one rally.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Answer {
    pub ending: Ending,
    pub confidence: f64,
    pub reason: String,
}

/// A model that watches the end of a rally.
pub trait Labeler: Send + Sync {
    /// `clip` is an MP4 file. The answer has to be one of `choices`.
    fn label(&self, clip: &[u8], choices: &[Ending]) -> Result<Answer, String>;
}

pub struct Gemini {
    key: String,
    url: String,
    agent: ureq::Agent,
    pauses_s: &'static [u64],
}

impl Gemini {
    #[must_use]
    pub fn new(key: String) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false);
        Self {
            key,
            url: format!("{API}/v1beta/models/{MODEL}:generateContent"),
            agent: config.build().into(),
            pauses_s: &PAUSES_S,
        }
    }

    /// The status and the body of the answer.
    fn ask(&self, body: &Value) -> Result<(u16, Value), String> {
        let mut response = self
            .agent
            .post(&self.url)
            .header("x-goog-api-key", &self.key)
            .send_json(body)
            .map_err(|e| format!("Gemini could not be reached: {e}"))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("Gemini's answer could not be read: {e}"))?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }
}

fn request(clip: &[u8], choices: &[Ending]) -> Value {
    let names: Vec<&str> = choices.iter().map(|c| c.as_str()).collect();
    json!({
        "contents": [{
            "role": "user",
            "parts": [
                {
                    "inlineData": { "mimeType": "video/mp4", "data": STANDARD.encode(clip) },
                    "videoMetadata": { "fps": FPS },
                },
                { "text": QUESTION },
            ],
        }],
        "generationConfig": {
            "mediaResolution": "MEDIA_RESOLUTION_HIGH",
            "thinkingConfig": { "thinkingLevel": "LOW" },
            "responseMimeType": "application/json",
            "responseJsonSchema": {
                "type": "object",
                "properties": {
                    "ending": { "type": "string", "enum": names },
                    "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
                    "reason": { "type": "string" },
                },
                "required": ["ending", "confidence", "reason"],
            },
        },
    })
}

fn read(response: &Value, choices: &[Ending]) -> Result<Answer, String> {
    let candidate = &response["candidates"][0];
    let text: String = candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part["text"].as_str())
        .collect();
    let mut answer: Answer = serde_json::from_str(&text).map_err(|_| {
        let why = candidate["finishReason"]
            .as_str()
            .unwrap_or("no reason given");
        format!("Gemini gave no usable answer ({why})")
    })?;
    if !choices.contains(&answer.ending) {
        return Err("Gemini gave an answer that was not allowed".to_owned());
    }
    answer.confidence = answer.confidence.clamp(0.0, 1.0);
    Ok(answer)
}

impl Labeler for Gemini {
    fn label(&self, clip: &[u8], choices: &[Ending]) -> Result<Answer, String> {
        let body = request(clip, choices);
        let mut pauses = self.pauses_s.iter();
        loop {
            let (status, response) = self.ask(&body)?;
            if status == 200 {
                return read(&response, choices);
            }
            if matches!(status, 429 | 500..=599)
                && let Some(pause) = pauses.next()
            {
                sleep(Duration::from_secs(*pause));
                continue;
            }
            let message = response["error"]["message"]
                .as_str()
                .unwrap_or("no message");
            return Err(format!("Gemini answered with error {status}: {message}"));
        }
    }
}

/// The guess about a rally that ends at `end_s`.
pub(crate) fn guess_at(guesses: &[EndingGuess], end_s: f64) -> Option<&EndingGuess> {
    let off = |guess: &EndingGuess| (guess.end_s - end_s).abs();
    guesses
        .iter()
        .filter(|guess| off(guess) <= SAME_END_S)
        .min_by(|a, b| off(a).total_cmp(&off(b)))
}

/// The confirmed rallies that neither the user nor the model has answered.
fn open<'a>(rallies: &'a [Rally], guesses: &[EndingGuess]) -> Vec<&'a Rally> {
    rallies
        .iter()
        .filter(|r| r.ending.is_none() && guess_at(guesses, r.end_s).is_none())
        .collect()
}

fn choices(outcome: Option<Outcome>) -> Vec<Ending> {
    Ending::ALL
        .into_iter()
        .filter(|ending| outcome.is_none_or(|outcome| ending.outcome() == outcome))
        .collect()
}

/// Asks about every open rally of a game. Each answer is stored at once, so
/// that a failure does not lose the ones already paid for.
pub(crate) fn run(state: &AppState, game: &Game) -> Result<(), String> {
    let labeler = state.labeler.as_ref().ok_or("GEMINI_API_KEY is not set")?;
    let proxy = game.proxy_path.as_ref().ok_or("the video is not ready")?;
    let (rallies, guesses, all, track) = {
        let store = state.store.lock().expect("store lock poisoned");
        let load = || {
            Ok::<_, rallylog_core::StoreError>((
                store.list_rallies(game.id)?,
                store.list_ending_guesses(game.id)?,
                summary::rallies(&store, game.id)?,
                summary::track(&store, game.id)?,
            ))
        };
        load().map_err(|e| e.to_string())?
    };
    // Who won is known better from the serves than from the pictures.
    let measured = Stats::new(&all, track.as_ref());
    let winner = |rally: &Rally| {
        let i = all
            .iter()
            .position(|r| r.end_s.total_cmp(&rally.end_s).is_eq())?;
        measured.as_ref()?.sure_outcome(i)
    };
    let directory = state.data_dir.join("games").join(game.id.0.to_string());
    let file = directory.join("ending.mp4");
    let ask = |rally: &Rally| {
        let start = (rally.end_s - BEFORE_S).max(0.0);
        rallylog_media::clip(proxy.as_ref(), start, rally.end_s + AFTER_S, &file)
            .map_err(|e| e.to_string())?;
        let clip = std::fs::read(&file).map_err(|e| e.to_string())?;
        let answer = labeler.label(&clip, &choices(winner(rally)))?;
        let guess = EndingGuess {
            end_s: rally.end_s,
            ending: answer.ending,
            confidence: answer.confidence,
            reason: answer.reason,
        };
        let store = state.store.lock().expect("store lock poisoned");
        store
            .save_ending_guess(game.id, &guess)
            .map_err(|e| e.to_string())
    };
    let result = open(&rallies, &guesses).into_iter().try_for_each(ask);
    let _ = std::fs::remove_file(&file);
    result
}

/// What the page of a game says about the model.
pub(crate) struct Labels {
    open: usize,
    guessed: usize,
    job: Option<Job>,
}

impl Labels {
    /// `None` unless a key is set.
    pub(crate) fn load(
        state: &AppState,
        rallies: &[Rally],
        guesses: &[EndingGuess],
        jobs: &[Job],
    ) -> Option<Self> {
        state.labeler.as_ref()?;
        Some(Self {
            open: open(rallies, guesses).len(),
            guessed: guesses.len(),
            job: jobs.iter().rfind(|j| j.kind == JobKind::Label).cloned(),
        })
    }

    pub(crate) fn render(&self, game: GameId) -> MaudHtml {
        let busy = self
            .job
            .as_ref()
            .is_some_and(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running));
        html! {
            section #labels {
                h2 { "How rallies ended, by Gemini" }
                @if busy {
                    p .busy role="status" { "Asking. Rallies left: " (self.open) ". Load the page again to see how far it is." }
                } @else {
                    @if let Some(error) = self.job.as_ref().and_then(|job| job.error.as_ref()) {
                        (banner(Tone::Failed, &html! { strong { "It stopped early" } p .error { (error) } }))
                    }
                    @if self.guessed > 0 {
                        p {
                            "Gemini has answered for " (self.guessed) @if self.guessed == 1 { " rally. " } @else { " rallies. " }
                            a href=(format!("/games/{}/review", game.0)) { "Check its answers" }
                        }
                    }
                    @if self.open > 0 {
                        p .note {
                            "Optional. This sends the last seconds of each confirmed rally without an "
                            "answer to Google. By its prices from January 2027, a game of 40 rallies "
                            "costs roughly one dollar on your key. Nothing is sent until you press the button."
                        }
                        form method="post" action=(format!("/games/{}/labels", game.0)) {
                            div {
                                button type="submit" { "Send " (self.open) @if self.open == 1 { " short clip" } @else { " short clips" } " to Gemini" }
                            }
                        }
                    } @else if self.guessed == 0 {
                        p .note { "There is no confirmed rally without an answer." }
                    }
                }
            }
        }
    }
}

/// Queues a job that asks the model.
pub(crate) async fn start(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
) -> Result<Redirect, AppError> {
    if state.labeler.is_none() {
        return Err(AppError::BadRequest(
            "GEMINI_API_KEY is not set.".to_owned(),
        ));
    }
    let store = Arc::clone(&state.store);
    tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        let id = GameId(id);
        if guard.get_game(id)?.is_none() {
            return Err(AppError::NotFound(format!("Game {} not found.", id.0)));
        }
        let busy = guard.list_jobs(id)?.iter().any(|job| {
            job.kind == JobKind::Label
                && matches!(job.status, JobStatus::Queued | JobStatus::Running)
        });
        if !busy {
            guard.enqueue_job(id, JobKind::Label)?;
        }
        Ok(())
    })
    .await??;
    Ok(Redirect::to(&format!("/games/{id}#labels")))
}

/// The model's answers, for the review page.
pub(crate) async fn list(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
) -> Result<Json<Vec<EndingGuess>>, ApiError> {
    let store = Arc::clone(&state.store);
    let guesses = tokio::task::spawn_blocking(move || {
        let guard = store.lock().expect("store lock poisoned");
        guard.list_ending_guesses(GameId(id))
    })
    .await??;
    Ok(Json(guesses))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    /// Serves these answers one after the other, and returns what was asked.
    fn service(answers: Vec<(u16, Value)>) -> (Gemini, thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/ask", listener.local_addr().expect("address"));
        let served = thread::spawn(move || {
            let answer = |(status, body): (u16, Value)| {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("header");
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().expect("length");
                    }
                    head += &line;
                }
                let mut asked = vec![0; length];
                reader.read_exact(&mut asked).expect("body");
                let body = body.to_string();
                write!(
                    reader.into_inner(),
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("answer");
                (head, serde_json::from_slice(&asked).expect("json"))
            };
            answers.into_iter().map(answer).collect()
        });
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false);
        let gemini = Gemini {
            url,
            agent: config.build().into(),
            pauses_s: &[0],
            ..Gemini::new("secret".to_owned())
        };
        (gemini, served)
    }

    fn says(text: &str) -> Value {
        json!({ "candidates": [{
            "content": { "parts": [{ "text": "hm", "thought": true }, { "text": text }] },
            "finishReason": "STOP",
        }] })
    }

    #[test]
    fn asks_again_when_busy_and_reads_the_answer() {
        let good = says(r#"{"ending":"net","confidence":0.8,"reason":"It hit the tape."}"#);
        let (gemini, served) = service(vec![(503, Value::Null), (200, good)]);
        let lost = choices(Some(Outcome::Lost));
        let answer = gemini.label(b"clip", &lost).expect("answer");
        assert_eq!(answer.ending, Ending::Net);
        assert_eq!(answer.reason, "It hit the tape.");

        let asked = served.join().expect("served");
        assert_eq!(asked.len(), 2);
        let (head, body) = &asked[1];
        assert!(head.to_lowercase().contains("x-goog-api-key: secret"));
        let parts = &body["contents"][0]["parts"];
        assert_eq!(parts[0]["inlineData"]["data"], "Y2xpcA==");
        let allowed = &body["generationConfig"]["responseJsonSchema"]["properties"]["ending"];
        assert_eq!(allowed["enum"], json!(["their_winner", "net", "out"]));
    }

    #[test]
    fn a_refusal_is_explained_without_the_key() {
        let refusal = json!({ "error": { "message": "API key not valid." } });
        let (gemini, _served) = service(vec![(400, refusal)]);
        let error = gemini.label(b"clip", &Ending::ALL).expect_err("refused");
        assert_eq!(error, "Gemini answered with error 400: API key not valid.");
    }

    #[test]
    fn odd_answers_are_errors() {
        let all = choices(None);
        assert_eq!(all.len(), 6);
        assert!(read(&json!({}), &all).is_err());
        assert!(read(&says("I think it was out"), &all).is_err());
        let won = says(r#"{"ending":"winner","confidence":1,"reason":""}"#);
        assert!(read(&won, &all).is_ok());
        assert!(read(&won, &choices(Some(Outcome::Lost))).is_err());
    }

    #[test]
    fn a_guess_belongs_to_the_nearest_end() {
        let guess = |end_s| EndingGuess {
            end_s,
            ending: Ending::Out,
            confidence: 0.5,
            reason: String::new(),
        };
        let guesses = [guess(10.0), guess(11.5)];
        assert_eq!(guess_at(&guesses, 10.9).map(|g| g.end_s), Some(11.5));
        assert_eq!(guess_at(&guesses, 20.0), None);
    }
}
