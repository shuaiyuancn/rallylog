mod export;
pub mod ingest;
mod label;
mod measure;
mod movement;
mod points;
mod reports;
mod review;
mod suggest;
mod summary;
mod ui;
mod view;
pub mod web;
pub mod worker;

use std::env;
use std::net::{AddrParseError, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rallylog_core::Store;
use rallylog_media::Hwaccel;
use thiserror::Error;

pub use ingest::{Detect, Ingest, IngestOutput, LocalDetect, MediaIngest};
pub use label::{Answer, Gemini, Labeler};
pub use web::build_router;
pub use worker::{WorkerError, run_worker, run_worker_once};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid RALLYLOG_BIND value {value:?}: {source}")]
    InvalidBind {
        value: String,
        source: AddrParseError,
    },
    #[error("invalid RALLYLOG_HWACCEL value {0:?} (expected auto, vaapi, or none)")]
    InvalidHwaccel(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub hwaccel: Hwaccel,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let data_dir = env::var("RALLYLOG_DATA_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| PathBuf::from("./data"), PathBuf::from);

        let bind_raw = env::var("RALLYLOG_BIND")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0:8080".to_owned());
        let bind = bind_raw
            .parse::<SocketAddr>()
            .map_err(|source| ConfigError::InvalidBind {
                value: bind_raw,
                source,
            })?;

        let hwaccel_raw = env::var("RALLYLOG_HWACCEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "auto".to_owned());
        let hwaccel = parse_hwaccel(&hwaccel_raw)?;

        Ok(Self {
            data_dir,
            bind,
            hwaccel,
        })
    }

    #[must_use]
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("rallylog.sqlite")
    }
}

fn parse_hwaccel(raw: &str) -> Result<Hwaccel, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(Hwaccel::Auto),
        "vaapi" => Ok(Hwaccel::Vaapi),
        "none" => Ok(Hwaccel::None),
        _ => Err(ConfigError::InvalidHwaccel(raw.to_owned())),
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Mutex<Store>>,
    pub data_dir: PathBuf,
    pub ingest: Arc<dyn Ingest>,
    pub detect: Arc<dyn Detect>,
    /// Says how rallies ended. `None` unless the user has set a key.
    pub labeler: Option<Arc<dyn Labeler>>,
}

impl AppState {
    #[must_use]
    pub fn new(store: Store, data_dir: PathBuf, ingest: Arc<dyn Ingest>) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            data_dir,
            ingest,
            detect: Arc::new(LocalDetect),
            labeler: None,
        }
    }

    /// Finds rallies with `detect` instead of the real detector.
    #[must_use]
    pub fn with_detect(self, detect: Arc<dyn Detect>) -> Self {
        Self { detect, ..self }
    }

    /// Lets the user ask `labeler` how rallies ended.
    #[must_use]
    pub fn with_labeler(self, labeler: Arc<dyn Labeler>) -> Self {
        Self {
            labeler: Some(labeler),
            ..self
        }
    }
}
