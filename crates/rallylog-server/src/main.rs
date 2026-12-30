use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use rallylog_core::Store;
use rallylog_server::{AppState, Config, Gemini, MediaIngest, build_router, run_worker};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info};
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
    let requeued = store.requeue_running_jobs()?;
    if requeued > 0 {
        info!(requeued, "requeued stale running jobs from previous run");
    }

    let ingest = Arc::new(MediaIngest::new(config.hwaccel));
    let mut state = AppState::new(store, config.data_dir.clone(), ingest);
    let key = std::env::var("GEMINI_API_KEY").unwrap_or_default();
    if !key.trim().is_empty() {
        info!("a Gemini key is set, so games offer to ask how rallies ended");
        state = state.with_labeler(Arc::new(Gemini::new(key.trim().to_owned())));
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let worker_handle = tokio::spawn(run_worker(
        state.clone(),
        Duration::from_secs(1),
        shutdown_rx.clone(),
    ));

    let signal_tx = shutdown_tx.clone();
    let signal_task = tokio::spawn(async move {
        shutdown_signal().await;
        let _ = signal_tx.send(true);
    });

    let app = build_router(state);
    let listener = TcpListener::bind(config.bind).await?;
    info!(
        bind = %config.bind,
        data_dir = %config.data_dir.display(),
        hwaccel = ?config.hwaccel,
        "rallylog server listening"
    );

    let mut server_shutdown = shutdown_rx;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            while !*server_shutdown.borrow_and_update() {
                if server_shutdown.changed().await.is_err() {
                    break;
                }
            }
        })
        .await?;

    let _ = shutdown_tx.send(true);
    signal_task.abort();
    let _ = worker_handle.await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            error!(error = %err, "failed to install Ctrl+C handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(err) => {
                error!(error = %err, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {
            info!("Ctrl+C received, shutting down");
        }
        () = terminate => {
            info!("SIGTERM received, shutting down");
        }
    }
}
