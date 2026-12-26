use std::{
    error::Error,
    io::{IsTerminal, stdout},
    net::{Ipv4Addr, SocketAddr},
    process::ExitCode,
    time::Duration,
};

use html_hoster::{
    app::{AppState, router},
    config::Config,
};
use tokio::{net::TcpListener, sync::watch, time::sleep};

/// How long open requests may take to finish after a stop signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().with_target(false).with_ansi(stdout().is_terminal()).init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    let (port, mode) = (config.port, config.app_env.as_str());
    let storage = format!("{:?}", config.storage);

    let (stop, stopping) = watch::channel(false);
    let state = AppState::new(config, stopping.clone())?;
    let app = router(state.clone());
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))
        .await
        .map_err(|err| format!("Cannot listen on port {port}: {err}"))?;
    tracing::info!("html-hoster listening on http://localhost:{port}");
    tracing::info!("Mode: {mode}");
    tracing::info!("Storage: {storage}");
    tokio::spawn(async move { state.check_storage().await });

    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("Shutting down");
        stop.send_replace(true);
    });

    let mut graceful = stopping.clone();
    let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = graceful.wait_for(|stopping| *stopping).await;
        });
    let mut deadline = stopping;
    tokio::select! {
        result = server.into_future() => result?,
        () = async {
            let _ = deadline.wait_for(|stopping| *stopping).await;
            sleep(SHUTDOWN_GRACE).await;
        } => tracing::warn!("Some requests did not finish in time"),
    }
    Ok(())
}

/// Without this, a container ignores SIGTERM and is killed only after a timeout.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("cannot listen for Ctrl+C");
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::terminate()).expect("cannot listen for SIGTERM").recv().await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
