use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use rallylog_core::Store;
use rallylog_server::{AppState, Config, MediaIngest, build_router, run_worker};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    tokio::fs::create_dir_all(&config.data_dir).await?;

    let db_path = config.db_path();
    let store = Store::open(&db_path)?;
    let ingest = Arc::new(MediaIngest::new(config.hwaccel));
    let state = AppState::new(store, config.data_dir.clone(), ingest);

    let worker_handle = tokio::spawn(run_worker(state.clone(), Duration::from_secs(1)));

    let app = build_router(state);
    let listener = TcpListener::bind(config.bind).await?;
    info!(
        bind = %config.bind,
        data_dir = %config.data_dir.display(),
        hwaccel = ?config.hwaccel,
        "rallylog server listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    worker_handle.abort();
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("shutdown signal received");
}
