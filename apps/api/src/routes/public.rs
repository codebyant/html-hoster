//! Public pages, the password prompt, the landing page and static files.

use std::{
    io::ErrorKind,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    time::Instant,
};

use axum::{
    Form, Router,
    extract::{ConnectInfo, DefaultBodyLimit, FromRequest, Multipart, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{header_str, text};
use crate::{
    app::AppState,
    config::AppEnv,
    path::{PagePath, decode_url_path},
    prompt::{self, Message},
    protection::{make_unlock_token, unlock_cookie_name, verify_unlock_token},
    storage::{PageMeta, StorageError},
};

const FAVICON_TAG: &[u8] = br#"<link rel="icon" type="image/svg+xml" href="/assets/logo.svg">"#;
const UNLOCK_SECONDS: u32 = 60 * 60 * 12;
/// Enough for a password form. This route is open to everyone.
const MAX_FORM_BYTES: usize = 64 * 1024;
const PRIVATE_PAGE: [(&str, &str); 2] =
    [("cache-control", "private, no-store"), ("x-robots-tag", "noindex")];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(landing).fallback(serve))
        .route("/assets", get(asset).fallback(serve))
        .route("/assets/", get(asset).fallback(serve))
        .route("/assets/{*file}", get(asset).fallback(serve))
        .route("/i18n/{file}", get(translation).fallback(serve))
        .fallback(serve)
        .layer(DefaultBodyLimit::max(MAX_FORM_BYTES))
}

pub fn redirect(status: StatusCode, location: &str) -> Response {
    match HeaderValue::from_str(location) {
        Ok(location) => (status, [(header::LOCATION, location)]).into_response(),
        Err(_) => text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    }
}

async fn landing(State(state): State<AppState>) -> Response {
    if let Some(target) = &state.config.root_redirect {
        return redirect(StatusCode::MOVED_PERMANENTLY, target);
    }
    if state.config.landing_disabled {
        return file_not_found();
    }
    match tokio::fs::read(state.config.public_dir.join("index.html")).await {
        Ok(html) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response(),
        Err(err) => {
            tracing::warn!("Cannot read the landing page: {err}");
            text(StatusCode::OK, "html-hoster")
        }
    }
}

fn file_not_found() -> Response {
    text(StatusCode::NOT_FOUND, "404 — not found")
}

async fn static_file(file: PathBuf, content_type: &'static str) -> Response {
    match tokio::fs::read(&file).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type)], bytes).into_response(),
        Err(err) => {
            if err.kind() != ErrorKind::NotFound {
                tracing::warn!("Cannot read {}: {err}", file.display());
            }
            file_not_found()
        }
    }
}

async fn asset(State(state): State<AppState>, uri: Uri) -> Response {
    let path = decode_url_path(uri.path());
    let name = Path::new(path.strip_prefix("/assets/").unwrap_or_default());
    // Rejects "..", absolute paths and Windows drive letters.
    if !name.components().all(|part| matches!(part, Component::Normal(_))) {
        return file_not_found();
    }
    let content_type = content_type(name);
    static_file(state.config.public_dir.join("assets").join(name), content_type).await
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|ext| ext.to_str()).unwrap_or_default() {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "css" => "text/css;charset=utf-8",
        "js" => "text/javascript;charset=utf-8",
        "json" => "application/json;charset=utf-8",
        "html" => "text/html;charset=utf-8",
        "txt" => "text/plain;charset=utf-8",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

async fn translation(State(state): State<AppState>, uri: Uri) -> Response {
    let path = decode_url_path(uri.path());
    let file = path.strip_prefix("/i18n/").unwrap_or_default();
    if !file.strip_suffix(".json").is_some_and(is_language_tag) {
        return file_not_found();
    }
    let file = state.config.public_dir.join("i18n").join(file);
    static_file(file, "application/json; charset=utf-8").await
}

/// `pt`, `en`, `pt-BR`, `zh-Hant`...
fn is_language_tag(tag: &str) -> bool {
    let (language, region) = tag.split_once('-').map_or((tag, None), |(l, r)| (l, Some(r)));
    (2..=5).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_lowercase())
        && region.is_none_or(|region| {
            (2..=4).contains(&region.len()) && region.bytes().all(|b| b.is_ascii_alphabetic())
        })
}

/// Serves a page (GET) or takes the password of a protected one (POST).
/// Also the fallback of every other route, as in the Bun server.
pub async fn serve(State(state): State<AppState>, request: Request) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD | Method::POST) {
        return text(StatusCode::NOT_FOUND, "404 Not Found");
    }
    if request.uri().path() == "/" {
        return redirect(StatusCode::MOVED_PERMANENTLY, "/");
    }
    let Ok(path) = PagePath::parse(&decode_url_path(request.uri().path())) else {
        return page_not_found();
    };
    serve_page(&state, &path, request).await.unwrap_or_else(|err| {
        // Fails closed: a page whose protection is unknown is never shown.
        tracing::error!("{err}");
        text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
    })
}

fn page_not_found() -> Response {
    text(StatusCode::NOT_FOUND, "404 — page not found")
}

async fn serve_page(
    state: &AppState,
    path: &PagePath,
    request: Request,
) -> Result<Response, StorageError> {
    let meta = state.storage.stat(path).await?;
    let protected = match meta.as_ref().and_then(|meta| Some((meta, meta.active_hash()?))) {
        Some((meta, hash)) => {
            if let Some(gate) = password_gate(state, path, meta, hash, request).await {
                return Ok(gate);
            }
            true
        }
        // Only password prompts accept a form post.
        None if request.method() == Method::POST => return Ok(page_not_found()),
        None => false,
    };

    let Some(html) = state.storage.read(path).await? else {
        return Ok(page_not_found());
    };
    let mut response = (
        [
            ("content-type", "text/html; charset=utf-8"),
            ("x-content-type-options", "nosniff"),
            ("x-frame-options", "SAMEORIGIN"),
            ("referrer-policy", "no-referrer"),
        ],
        inject_favicon(html),
    )
        .into_response();
    if protected {
        set_private(response.headers_mut());
    }
    Ok(response)
}

fn set_private(headers: &mut HeaderMap) {
    for (name, value) in PRIVATE_PAGE {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

/// Before the first `</head>`, or at the start when there is none.
fn inject_favicon(mut html: Vec<u8>) -> Vec<u8> {
    const HEAD_END: &[u8] = b"</head>";
    let at = html.windows(HEAD_END.len()).position(|part| part == HEAD_END).unwrap_or(0);
    html.splice(at..at, FAVICON_TAG.iter().copied());
    html
}

/// Returns `None` once the visitor may see the page.
async fn password_gate(
    state: &AppState,
    path: &PagePath,
    meta: &PageMeta,
    hash: &str,
    request: Request,
) -> Option<Response> {
    let headers = request.headers();
    let secret = &state.config.unlock_secret;
    let cookie_name = unlock_cookie_name(path);
    if cookies(headers)
        .any(|(name, value)| name == cookie_name && verify_unlock_token(secret, meta, value))
    {
        return None;
    }

    let url = format!("/{path}");
    let language = header_str(headers, "accept-language").unwrap_or_default().to_owned();
    let prompt = |message| {
        let html = prompt::render(&url, &language, message);
        let mut response =
            ([(header::CONTENT_TYPE, "text/html; charset=UTF-8")], html).into_response();
        set_private(response.headers_mut());
        Some(response)
    };

    if request.method() != Method::POST {
        return prompt(None);
    }

    let ip = client_ip(&request);
    if !state.throttle.try_attempt(&ip, path, Instant::now()) {
        return prompt(Some(Message::RateLimited));
    }
    let password = submitted_password(state, request).await.unwrap_or_default();
    if !state.hasher.verify(hash, password).await {
        return prompt(Some(Message::IncorrectPassword));
    }
    state.throttle.clear(&ip, path);

    let secure = if state.config.app_env == AppEnv::Production { " Secure;" } else { "" };
    let token = make_unlock_token(secret, meta);
    let cookie = format!(
        "{cookie_name}={token}; Max-Age={UNLOCK_SECONDS}; Path={url}; HttpOnly;{secure} SameSite=Lax"
    );
    // Post/redirect/get, so a refresh does not resubmit the form.
    let mut response = redirect(StatusCode::SEE_OTHER, &url);
    let cookie = HeaderValue::from_str(&cookie).expect("the cookie is plain ASCII");
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Some(response)
}

fn cookies(headers: &HeaderMap) -> impl Iterator<Item = (&str, &str)> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
}

/// `X-Real-IP` first: Railway and most reverse proxies set it themselves, while the
/// start of `X-Forwarded-For` can be chosen by the visitor.
fn client_ip(request: &Request) -> String {
    let headers = request.headers();
    header_str(headers, "x-real-ip")
        .or_else(|| header_str(headers, "x-forwarded-for")?.split(',').next())
        .map(|ip| ip.trim().to_owned())
        .filter(|ip| !ip.is_empty())
        .or_else(|| {
            let ConnectInfo(address) = request.extensions().get::<ConnectInfo<SocketAddr>>()?;
            Some(address.ip().to_string())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Browsers send the form URL-encoded; multipart is accepted too.
async fn submitted_password(state: &AppState, request: Request) -> Option<String> {
    let content_type = header_str(request.headers(), "content-type").unwrap_or_default();
    if content_type.starts_with("multipart/form-data") {
        let mut form = Multipart::from_request(request, state).await.ok()?;
        while let Some(field) = form.next_field().await.ok()? {
            if field.name() == Some("password") {
                return field.text().await.ok();
            }
        }
        return None;
    }
    let Form(fields) = Form::<Vec<(String, String)>>::from_request(request, state).await.ok()?;
    fields.into_iter().find_map(|(name, value)| (name == "password").then_some(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favicon_goes_before_the_first_head_end() {
        let tag = String::from_utf8_lossy(FAVICON_TAG).into_owned();
        let inject = |html: &str| String::from_utf8(inject_favicon(html.into())).unwrap();
        assert_eq!(inject("<head></head></head>"), format!("<head>{tag}</head></head>"));
        assert_eq!(inject("oi"), format!("{tag}oi"));
        assert_eq!(inject(""), tag);
    }

    #[test]
    fn language_tags() {
        assert!(is_language_tag("pt") && is_language_tag("pt-BR") && is_language_tag("zh-Hant"));
        assert!(!is_language_tag("p") && !is_language_tag("../pt") && !is_language_tag("pt-B"));
    }
}
