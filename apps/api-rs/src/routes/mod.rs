pub mod api;
pub mod docs;
pub mod mcp;
pub mod public;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::app::AppState;

/// Same bytes and content type as the Bun server.
pub fn text(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")], body).into_response()
}

#[derive(Serialize)]
struct Failure<'a> {
    success: bool,
    error: &'a str,
}

fn failure(status: StatusCode, error: &str) -> Response {
    (status, axum::Json(Failure { success: false, error })).into_response()
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

pub async fn require_api_key(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let token = header_str(request.headers(), "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .map_or("", str::trim);
    // Comparing digests hides how much of a wrong key was right.
    if token.is_empty() || Sha256::digest(token) != Sha256::digest(&state.config.api_key) {
        return failure(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    next.run(request).await
}
