use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("not implemented")]
    NotImplemented,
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

pub fn probe(_input: &Path) -> Result<MediaInfo, MediaError> {
    Err(MediaError::NotImplemented)
}

pub fn make_proxy(_input: &Path, _output: &Path, _opts: &ProxyOptions) -> Result<(), MediaError> {
    Err(MediaError::NotImplemented)
}

/// Extract a 16 kHz mono WAV audio track from `input`.
pub fn extract_audio(_input: &Path, _output_wav: &Path) -> Result<(), MediaError> {
    Err(MediaError::NotImplemented)
}
