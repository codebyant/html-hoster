//! Shared state and the full router.

use std::{any::Any, sync::Arc, time::Instant};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::map_response,
    response::Response,
    routing::get,
};
use serde::Serialize;
use tokio::sync::watch;
use tower_http::{
    catch_panic::CatchPanicLayer,
    set_header::SetResponseHeaderLayer,
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;

use crate::{
    config::{AppEnv, Config},
    protection::{Hasher, Throttle},
    routes::{api, docs, mcp, public, text},
    storage::{Storage, StorageError},
};

/// Shared by every request. Cloning it only copies pointers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub(crate) storage: Arc<Storage>,
    pub(crate) hasher: Arc<Hasher>,
    pub(crate) throttle: Arc<Throttle>,
    pub(crate) sessions: mcp::Sessions,
    /// Turns true when the server is stopping.
    pub(crate) shutdown: watch::Receiver<bool>,
    started_at: Instant,
}

impl AppState {
    pub fn new(config: Config, shutdown: watch::Receiver<bool>) -> Result<Self, StorageError> {
        Ok(Self {
            storage: Arc::new(Storage::new(&config.storage)?),
            config: Arc::new(config),
            hasher: Arc::new(Hasher::new()),
            throttle: Arc::default(),
            sessions: mcp::Sessions::default(),
            shutdown,
            started_at: Instant::now(),
        })
    }

    /// Logs a storage problem at startup. The server keeps running, because the cause
    /// may be temporary and `/health` must still answer.
    pub async fn check_storage(&self) {
        match self.storage.check().await {
            Ok(()) => tracing::info!("Storage check passed"),
            Err(err) => tracing::error!("Pages cannot be stored. {}: {err}", err.public_message()),
        }
    }

    /// JSON can escape one byte of HTML as six, plus some room for the other fields.
    /// Never above the 128 MB that Bun allows by default.
    pub(crate) fn max_body_bytes(&self) -> usize {
        const MB: usize = 1024 * 1024;
        (self.config.max_html_bytes as usize).saturating_mul(6).saturating_add(MB).min(128 * MB)
    }
}

pub fn router(state: AppState) -> Router {
    let mut routes = Router::new()
        .route("/health", get(health).fallback(public::serve))
        .merge(api::router(&state))
        .merge(mcp::router(&state));
    if state.config.app_env != AppEnv::Production {
        routes = routes.merge(docs::router());
    }
    let routes = routes.merge(public::router()).with_state(state);

    // axum adds `Allow` outside the layers of `routes`, so wrap the whole router instead.
    Router::new()
        .fallback_service(routes)
        .layer(CatchPanicLayer::custom(|_: Box<dyn Any + Send>| {
            text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }))
        .layer(map_response(drop_allow_header))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-powered-by"),
            HeaderValue::from_static("html-hoster"),
        ))
        .layer(
            TraceLayer::new_for_http()
                // The path only: the query of /mcp/message holds a session id.
                .make_span_with(|request: &Request| {
                    let path = request.uri().path();
                    tracing::info_span!("request", method = %request.method(), path)
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO))
                // Handlers already log the reason of a failure.
                .on_failure(()),
        )
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    mode: &'static str,
    uptime: f64,
}

/// Health check: no auth, always 200.
async fn health(State(state): State<AppState>) -> Json<Health> {
    Json(Health {
        status: "ok",
        mode: state.config.app_env.as_str(),
        uptime: state.started_at.elapsed().as_secs_f64(),
    })
}

/// axum adds `Allow` when a route falls back. The Bun server never sends it.
async fn drop_allow_header(mut response: Response) -> Response {
    response.headers_mut().remove(header::ALLOW);
    response
}
