//! OpenAPI document and Swagger UI. Only mounted in development and demo modes.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{Html, Response},
    routing::get,
};
use serde_json::Value;

use super::public::{redirect, serve};
use crate::app::AppState;

const OPENAPI: &str = include_str!("../assets/openapi.json");
const SWAGGER_UI: &str = include_str!("../assets/swagger.html");

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/docs", get(|| async { Html(SWAGGER_UI) }).fallback(serve))
        .route("/api/docs/", get(to_docs).fallback(serve))
        .route("/api/docs/openapi.json", get(openapi).fallback(serve))
}

async fn to_docs() -> Response {
    redirect(StatusCode::MOVED_PERMANENTLY, "/api/docs")
}

async fn openapi(State(state): State<AppState>) -> Json<Value> {
    let mut spec = serde_json::from_str(OPENAPI).expect("the bundled OpenAPI document is valid");
    fill_base_url(&mut spec, &state.config.public_base_url);
    Json(spec)
}

fn fill_base_url(value: &mut Value, base_url: &str) {
    match value {
        Value::String(text) if text.contains("{{base_url}}") => {
            *text = text.replace("{{base_url}}", base_url);
        }
        Value::Array(items) => items.iter_mut().for_each(|item| fill_base_url(item, base_url)),
        Value::Object(map) => map.values_mut().for_each(|item| fill_base_url(item, base_url)),
        _ => {}
    }
}
