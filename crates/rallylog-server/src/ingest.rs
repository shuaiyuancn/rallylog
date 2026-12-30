use std::path::{Path, PathBuf};

use rallylog_detect::{Court, Suggestion};
use rallylog_media::{Hwaccel, ProxyOptions};

#[derive(Debug, Clone, PartialEq)]
pub struct IngestOutput {
    pub proxy_path: PathBuf,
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
        if info.is_proxy {
            return Ok(IngestOutput {
                proxy_path: original.to_path_buf(),
                duration_s: info.duration_s,
            });
        }

        let proxy_path = dir.join("proxy.mp4");
        let opts = ProxyOptions {
            hwaccel: self.hwaccel,
            ..ProxyOptions::default()
        };
        rallylog_media::make_proxy(original, &proxy_path, &opts)
            .map_err(|e| format!("proxy failed: {e}"))?;

        Ok(IngestOutput {
            proxy_path,
            duration_s: info.duration_s,
        })
    }
}

/// Finds rallies in a proxy.
pub trait Detect: Send + Sync {
    fn detect(&self, proxy: &Path, court: &Court) -> Result<Vec<Suggestion>, String>;

    /// Whether the camera stood in the same place for both proxies.
    fn same_view(&self, a: &Path, b: &Path) -> Result<bool, String>;
}

#[derive(Debug, Clone, Copy)]
pub struct LocalDetect;

impl Detect for LocalDetect {
    fn detect(&self, proxy: &Path, court: &Court) -> Result<Vec<Suggestion>, String> {
        rallylog_detect::detect(proxy, court).map_err(|e| e.to_string())
    }

    fn same_view(&self, a: &Path, b: &Path) -> Result<bool, String> {
        crate::view::same_view(a, b).map_err(|e| e.to_string())
    }
}
