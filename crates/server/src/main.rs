//! `camelup-server` — the authoritative Camel Up server.
//!
//! Boot order matters: configuration (and therefore the token) is resolved
//! before anything listens. A missing or too-short token is a hard exit, never a
//! degraded mode.

use std::process::ExitCode;

use camelup_server::{app, config::Config, store::Store};

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    init_logging();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // `{err:#}` prints the full anyhow chain; the token value is never
            // part of it.
            eprintln!("camelup-server: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let config = Config::load()?;
    let store = Store::open(&config.data_dir, &config.default_room)?;
    let state = app::AppState::new(
        store,
        config.token.clone(),
        config.dist_dir.clone(),
        &config.default_room,
    );

    tracing::info!(
        addr = %config.addr,
        data = %config.data_dir.display(),
        dist = %config.dist_dir.display(),
        room = %config.default_room,
        "camelup-server starting (token loaded, {} bytes)",
        config.token.len()
    );

    let listener = tokio::net::TcpListener::bind(config.addr).await?;
    axum::serve(listener, app::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;

    let filter = EnvFilter::try_from_env("CAMELUP_LOG")
        .or_else(|_| EnvFilter::try_new("info"))
        .expect("static log filter is valid");
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

async fn shutdown_signal() {
    let interrupt = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!("cannot listen for SIGINT: {err}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!("cannot listen for SIGTERM: {err}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = interrupt => tracing::info!("SIGINT received, shutting down"),
        _ = terminate => tracing::info!("SIGTERM received, shutting down"),
    }
}
