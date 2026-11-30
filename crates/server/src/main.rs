//! Binary entry point for `camelup-server`.

use std::sync::Arc;

use anyhow::Result;
use camelup_server::{
    app::{router, AppState},
    auth::read_or_create_secret,
    config::Config,
    store::Store,
};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("camelup_server=info,warn")),
        )
        .init();

    let config = Config::load()?;
    let secret = read_or_create_secret(&config.secret_file)?;
    let store = Arc::new(Store::open(&config.data_dir)?);
    let state = Arc::new(AppState::new(
        store,
        config.dist_dir.clone(),
        config.password_file.clone(),
        secret,
    ));

    let app = router(state);
    let listener = TcpListener::bind(config.addr).await?;
    tracing::info!(
        addr = %config.addr,
        data = %config.data_dir.display(),
        dist = %config.dist_dir.display(),
        "camelup-server listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
