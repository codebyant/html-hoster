//! Behaviour that is new in this server. `parity/run.ts` covers what it shares with Bun.

use std::{fs, path::Path};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use html_hoster::{
    app::{AppState, router},
    config::Config,
};
use http_body_util::BodyExt;
use tempfile::TempDir;
use tokio::sync::watch;
use tower::ServiceExt;

fn app(dir: &Path) -> Router {
    let config = Config::from_lookup(|name| match name {
        "API_KEY" => Some("k".to_owned()),
        "LOCAL_STORAGE_DIR" => dir.to_str().map(str::to_owned),
        _ => None,
    })
    .unwrap();
    router(AppState::new(config, watch::channel(false).1).unwrap())
}

async fn send(dir: &TempDir, method: &str, uri: &str, body: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", "Bearer k")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = app(dir.path()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn null_body_is_a_client_error() {
    let dir = TempDir::new().unwrap();
    let (status, body) = send(&dir, "PUT", "/api/pages/x", "null").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Field 'html' must be a non-empty string"));
}

#[tokio::test]
async fn corrupt_metadata_never_unlocks_a_page() {
    let dir = TempDir::new().unwrap();
    let page = r#"{"html":"top secret","password":"abcd"}"#;
    assert_eq!(send(&dir, "PUT", "/api/pages/a/b", page).await.0, StatusCode::OK);
    fs::write(dir.path().join("meta/a/b.json"), "{\"path\":").unwrap();

    let (status, body) = send(&dir, "GET", "/a/b", "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!body.contains("top secret"));

    // Keeping the password is impossible, so publishing must say what to do.
    let (status, _) = send(&dir, "PUT", "/api/pages/a/b", r#"{"html":"new"}"#).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let repair = r#"{"html":"new","password":"efgh"}"#;
    assert_eq!(send(&dir, "PUT", "/api/pages/a/b", repair).await.0, StatusCode::OK);
    assert!(send(&dir, "GET", "/a/b", "").await.1.contains("type=\"password\""));
}

#[tokio::test]
async fn protected_html_is_not_written_when_its_metadata_fails() {
    let dir = TempDir::new().unwrap();
    // A file where the `meta` directory should be makes the metadata write fail.
    fs::write(dir.path().join("meta"), "").unwrap();
    let page = r#"{"html":"top secret","password":"abcd"}"#;
    let (status, _) = send(&dir, "PUT", "/api/pages/x", page).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(send(&dir, "GET", "/x", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stored_files_keep_the_original_layout() {
    let dir = TempDir::new().unwrap();
    send(&dir, "PUT", "/api/pages/a/b", r#"{"html":"<p>x</p>"}"#).await;
    assert_eq!(fs::read_to_string(dir.path().join("pages/a/b.html")).unwrap(), "<p>x</p>");
    let meta = fs::read_to_string(dir.path().join("meta/a/b.json")).unwrap();
    assert!(meta.starts_with(r#"{"path":"a/b","updated_at":"2"#) && meta.ends_with("Z\"}"));
    // No temporary files left behind.
    assert_eq!(fs::read_dir(dir.path().join("pages/a")).unwrap().count(), 1);
}
