use std::path::{Path, PathBuf};

use rallylog_media::{Hwaccel, ProxyOptions};

#[derive(Debug, Clone, PartialEq)]
pub struct IngestOutput {
    pub proxy_path: PathBuf,
    pub audio_path: Option<PathBuf>,
    pub duration_s: f64,
}

pub trait Ingest: Send + Sync {
    fn ingest(&self, original: &Path, dir: &Path) -> Result<IngestOutput, String>;
}

#[derive(Debug, Clone, Copy)]
pub struct MediaIngest {
    pub hwaccel: Hwaccel,
}

impl MediaIngest {
    #[must_use]
    pub const fn new(hwaccel: Hwaccel) -> Self {
        Self { hwaccel }
    }
}

impl Ingest for MediaIngest {
    fn ingest(&self, original: &Path, dir: &Path) -> Result<IngestOutput, String> {
        let info = rallylog_media::probe(original).map_err(|e| format!("probe failed: {e}"))?;

        let proxy_path = dir.join("proxy.mp4");
        let opts = ProxyOptions {
            hwaccel: self.hwaccel,
            ..ProxyOptions::default()
        };
        rallylog_media::make_proxy(original, &proxy_path, &opts)
            .map_err(|e| format!("proxy failed: {e}"))?;

        let audio_path = if info.has_audio {
            let path = dir.join("audio.wav");
            rallylog_media::extract_audio(original, &path)
                .map_err(|e| format!("audio extract failed: {e}"))?;
            Some(path)
        } else {
            None
        };

        Ok(IngestOutput {
            proxy_path,
            audio_path,
            duration_s: info.duration_s,
        })
    }
}
