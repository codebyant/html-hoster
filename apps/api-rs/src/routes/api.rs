//! REST API under `/api`. Every route needs the API key.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, FromRequest, Multipart, Request, State, multipart::MultipartError,
    },
    http::{Method, StatusCode, Uri, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, put},
};
use serde_json::{Value, json};

use super::{failure, header_str, public::serve, require_api_key};
use crate::{
    app::AppState,
    config::AppEnv,
    pages::{PageError, is_blank},
    path::{PagePath, PathError, decode_url_path},
    protection::PasswordChange,
};

const PREFIX: &str = "/api/pages";

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Invalid(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Storage(err) => {
                tracing::error!("{err}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        failure(status, &self.to_string())
    }
}

pub fn router(state: &AppState) -> Router<AppState> {
    let one_page = || -> MethodRouter<AppState> {
        put(publish_json).post(publish_file).delete(remove).fallback(serve)
    };
    let auth = || from_fn_with_state(state.clone(), require_api_key);

    let pages = Router::new()
        .route("/api/pages", one_page().get(list))
        .route("/api/pages/", one_page().get(page_meta))
        .route("/api/pages/{*path}", one_page().get(page_meta))
        .layer(DefaultBodyLimit::max(state.max_body_bytes()))
        .layer(auth())
        .layer(from_fn_with_state(state.clone(), block_writes_in_demo));

    pages.route("/api/config", get(server_config).layer(auth()).fallback(serve))
}

async fn block_writes_in_demo(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let is_write =
        matches!(*request.method(), Method::PUT | Method::POST | Method::DELETE | Method::PATCH);
    if state.config.app_env == AppEnv::Demo && is_write {
        return failure(StatusCode::FORBIDDEN, "Write operations are disabled in demo mode");
    }
    next.run(request).await
}

async fn server_config(State(state): State<AppState>) -> Json<Value> {
    Json(state.server_config())
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, PageError> {
    let pages: Vec<_> =
        state.storage.list().await?.into_iter().map(|meta| state.public_meta(meta)).collect();
    Ok(Json(json!({ "pages": pages })))
}

fn raw_page_path(uri: &Uri) -> String {
    let path = decode_url_path(uri.path());
    let raw = path.strip_prefix(PREFIX).unwrap_or_default();
    raw.strip_prefix('/').unwrap_or(raw).to_owned()
}

async fn page_meta(State(state): State<AppState>, uri: Uri) -> Result<Response, PageError> {
    let path = PagePath::parse(&raw_page_path(&uri))?;
    Ok(match state.storage.stat(&path).await? {
        Some(meta) => Json(state.public_meta(meta)).into_response(),
        None => failure(StatusCode::NOT_FOUND, "Page not found"),
    })
}

async fn remove(State(state): State<AppState>, uri: Uri) -> Result<Response, PageError> {
    let path = PagePath::parse(&raw_page_path(&uri))?;
    Ok(if state.storage.remove(&path).await? {
        Json(json!({ "success": true, "path": path.as_str() })).into_response()
    } else {
        failure(StatusCode::NOT_FOUND, "Page not found")
    })
}

fn publish_path(uri: &Uri) -> Result<PagePath, PathError> {
    PagePath::parse_for_publish(&raw_page_path(uri))
}

/// PUT: JSON body with `html` and an optional `password` or `password_hash`.
async fn publish_json(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, PageError> {
    let path = publish_path(request.uri())?;
    let bytes = Bytes::from_request(request, &state).await.map_err(|err| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            state.too_large()
        } else {
            PageError::Invalid("Invalid JSON body".to_owned())
        }
    })?;
    let mut body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| PageError::Invalid("Invalid JSON body".to_owned()))?;
    drop(bytes);

    let html = match body.get_mut("html").map(Value::take) {
        Some(Value::String(html)) if !is_blank(&html) => html,
        _ => {
            return Err(PageError::Invalid("Field 'html' must be a non-empty string".to_owned()));
        }
    };
    state.check_size(&html)?;

    let password = password_change(body.get("password"), body.get("password_hash"))
        .map_err(PageError::Invalid)?;
    Ok(Json(state.publish(&path, html, password).await?).into_response())
}

/// `None` means the field was not sent.
pub fn password_change(
    password: Option<&Value>,
    password_hash: Option<&Value>,
) -> Result<PasswordChange, String> {
    let password_hash = password_hash.filter(|value| !value.is_null());
    match (password, password_hash) {
        (Some(_), Some(_)) => Err("Send either 'password' or 'password_hash', not both".to_owned()),
        (None, Some(hash)) => PasswordChange::set_hash(hash.as_str().unwrap_or_default()),
        (None, None) => Ok(PasswordChange::Keep),
        (Some(Value::Null), None) => Ok(PasswordChange::Remove),
        (Some(Value::String(password)), None) => PasswordChange::set(password),
        (Some(_), None) => Err("'password' must be a string or null".to_owned()),
    }
}

/// POST: multipart form with an HTML `file` and an optional `password`.
async fn publish_file(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, PageError> {
    let path = publish_path(request.uri())?;
    let missing_file =
        || PageError::Invalid("Field 'file' must be an HTML file (multipart/form-data)".to_owned());

    let content_type = header_str(request.headers(), header::CONTENT_TYPE.as_str()).unwrap_or("");
    if content_type.starts_with("application/x-www-form-urlencoded") {
        return Err(missing_file());
    }

    let mut form = Multipart::from_request(request, &state)
        .await
        .map_err(|_| PageError::Invalid("Expected multipart/form-data body".to_owned()))?;

    let form_error = |err: MultipartError| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            state.too_large()
        } else {
            PageError::Invalid("Expected multipart/form-data body".to_owned())
        }
    };
    let mut file: Option<Option<String>> = None;
    let mut password: Option<Option<String>> = None;
    while let Some(field) = form.next_field().await.map_err(form_error)? {
        let is_file = field.file_name().is_some();
        // Like `FormData.get`, only the first field of each name counts.
        match field.name() {
            Some("file") if file.is_none() => {
                let content = field.bytes().await.map_err(form_error)?;
                file = Some(is_file.then(|| decode_text(&content)));
            }
            Some("password") if password.is_none() => {
                let content = field.bytes().await.map_err(form_error)?;
                password = Some((!is_file).then(|| String::from_utf8_lossy(&content).into_owned()));
            }
            _ => {}
        }
    }

    let html = file.flatten().ok_or_else(missing_file)?;
    if is_blank(&html) {
        return Err(PageError::Invalid("Uploaded file is empty".to_owned()));
    }
    state.check_size(&html)?;

    let password = match password.flatten() {
        Some(password) => PasswordChange::set(&password).map_err(PageError::Invalid)?,
        None => PasswordChange::Keep,
    };
    Ok(Json(state.publish(&path, html, password).await?).into_response())
}

fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}
