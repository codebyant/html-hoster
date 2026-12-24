//! MCP server over the HTTP+SSE transport used by `mcp-remote`.
//!
//! The client opens `GET /mcp` and keeps it open. The first event tells it where to POST
//! JSON-RPC messages; every answer comes back through the open stream.

use std::{
    collections::HashMap,
    convert::Infallible,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Query, State},
    http::StatusCode,
    middleware::from_fn_with_state,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use futures_util::{FutureExt, Stream, stream};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tracing::{Instrument, Span};
use uuid::Uuid;

use super::{api::password_change, public::serve, require_api_key};
use crate::{
    app::AppState,
    pages::{PageError, is_blank},
    path::PagePath,
};

const PING_INTERVAL: Duration = Duration::from_secs(30);
const QUEUE_SIZE: usize = 32;
const PROTOCOL_VERSIONS: [&str; 5] =
    ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];

const METHOD_NOT_FOUND: i32 = -32601;
const INTERNAL_ERROR: i32 = -32603;

pub fn router(state: &AppState) -> Router<AppState> {
    let auth = || from_fn_with_state(state.clone(), require_api_key);
    Router::new()
        .route("/mcp", get(connect).layer(auth()).fallback(serve))
        .route("/mcp/message", post(receive).layer(auth()).fallback(serve))
        .layer(DefaultBodyLimit::max(state.max_body_bytes()))
}

// ── Sessions ────────────────────────────────────────────────────────────────

type SessionMap = Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>;

#[derive(Clone, Default)]
pub struct Sessions(SessionMap);

impl Sessions {
    fn open(&self) -> Session {
        let id = Uuid::new_v4().to_string();
        let (sender, receiver) = mpsc::channel(QUEUE_SIZE);
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(id.clone(), sender);
        Session { id, receiver, sessions: self.clone() }
    }

    fn sender(&self, id: &str) -> Option<mpsc::Sender<Value>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(id).cloned()
    }
}

struct Session {
    id: String,
    receiver: mpsc::Receiver<Value>,
    sessions: Sessions,
}

/// axum drops the stream when the client leaves, which drops the session with it.
impl Drop for Session {
    fn drop(&mut self) {
        self.sessions.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
    }
}

async fn connect(State(state): State<AppState>) -> impl IntoResponse {
    let session = state.sessions.open();
    let endpoint =
        Event::default().event("endpoint").data(format!("/mcp/message?sessionId={}", session.id));
    let events = session_events(session, endpoint, state.shutdown.clone());
    let ping =
        KeepAlive::new().interval(PING_INTERVAL).event(Event::default().event("ping").data(""));
    Sse::new(events).keep_alive(ping)
}

fn session_events(
    session: Session,
    endpoint: Event,
    shutdown: watch::Receiver<bool>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold(
        (session, Some(endpoint), shutdown),
        |(mut session, mut endpoint, mut shutdown)| async move {
            let event = match endpoint.take() {
                Some(endpoint) => endpoint,
                None => tokio::select! {
                    message = session.receiver.recv() => {
                        Event::default().event("message").data(message?.to_string())
                    }
                    // Open streams would otherwise hold back a graceful shutdown.
                    _ = shutdown.wait_for(|stopping| *stopping) => return None,
                },
            };
            Some((Ok(event), (session, None, shutdown)))
        },
    )
}

async fn receive(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    let fail = |status, error: &str| (status, Json(json!({ "error": error }))).into_response();

    let Some(id) = query.get("sessionId").filter(|id| !id.is_empty()) else {
        return fail(StatusCode::BAD_REQUEST, "Missing sessionId");
    };
    let Some(sender) = state.sessions.sender(id) else {
        return fail(StatusCode::NOT_FOUND, "Session not found or expired");
    };
    let body = match body {
        Ok(body) => body,
        Err(err) if err.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return fail(StatusCode::PAYLOAD_TOO_LARGE, "Message too large");
        }
        Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid JSON body"),
    };
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return fail(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };

    // The answer travels through the SSE stream, so this request ends right away.
    let answer = async move {
        let id = message.get("id").cloned();
        // Without an answer the client would wait forever, even after a bug.
        let answer = AssertUnwindSafe(handle_message(&state, message)).catch_unwind().await;
        let answer = answer
            .unwrap_or_else(|_| id.map(|id| rpc_error(&id, INTERNAL_ERROR, "Internal error")));
        if let Some(answer) = answer
            && sender.send(answer).await.is_err()
        {
            tracing::warn!("The MCP client left before its answer was ready");
        }
    };
    // The span keeps the method and path in whatever this task logs.
    tokio::spawn(answer.instrument(Span::current()));
    StatusCode::ACCEPTED.into_response()
}

// ── JSON-RPC ────────────────────────────────────────────────────────────────

/// Notifications, answers and malformed messages get no reply.
async fn handle_message(state: &AppState, mut message: Value) -> Option<Value> {
    if message.get("jsonrpc")? != "2.0" {
        return None;
    }
    let id = message.get("id").filter(|id| id.is_string() || id.is_i64() || id.is_u64())?.clone();
    let method = message.get("method")?.as_str()?.to_owned();
    let params = message.get_mut("params").map(Value::take).unwrap_or_default();

    let result = match method.as_str() {
        "initialize" => initialize(&params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(&state.config.public_base_url) })),
        "tools/call" => call_tool(state, params).await,
        _ => Err((METHOD_NOT_FOUND, "Method not found")),
    };
    Some(match result {
        Ok(result) => json!({ "result": result, "jsonrpc": "2.0", "id": id }),
        Err((code, message)) => rpc_error(&id, code, message),
    })
}

fn rpc_error(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

type RpcResult = Result<Value, (i32, &'static str)>;

fn initialize(params: &Value) -> RpcResult {
    let requested = params["protocolVersion"]
        .as_str()
        .ok_or((INTERNAL_ERROR, "Invalid params: 'protocolVersion' must be a string"))?;
    let version =
        PROTOCOL_VERSIONS.into_iter().find(|v| *v == requested).unwrap_or(PROTOCOL_VERSIONS[0]);
    Ok(json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "html-hoster", "version": "1.0.0" },
    }))
}

async fn call_tool(state: &AppState, mut params: Value) -> RpcResult {
    let args = params.get_mut("arguments").map(Value::take).unwrap_or_else(|| json!({}));
    let name = params["name"]
        .as_str()
        .ok_or((INTERNAL_ERROR, "Invalid params: 'name' must be a string"))?;
    if !args.is_object() {
        return Err((INTERNAL_ERROR, "Invalid params: 'arguments' must be an object"));
    }
    Ok(match run_tool(state, name, args).await {
        Ok(text) => json!({ "content": [{ "type": "text", "text": text }] }),
        Err(error) => json!({
            "content": [{ "type": "text", "text": format!("Error: {error}") }],
            "isError": true,
        }),
    })
}

// ── Tools ───────────────────────────────────────────────────────────────────

fn pretty(data: &impl Serialize) -> Result<String, String> {
    serde_json::to_string_pretty(data).map_err(|err| err.to_string())
}

fn describe(err: PageError) -> String {
    err.log();
    match err {
        PageError::TooLarge { limit_mb } => format!("HTML exceeds the {limit_mb:.1} MB limit"),
        err => err.to_string(),
    }
}

fn path_argument(args: &Value) -> Result<&str, String> {
    args["path"]
        .as_str()
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "'path' must be a non-empty string".to_owned())
}

fn page_path(args: &Value) -> Result<PagePath, String> {
    PagePath::parse(path_argument(args)?).map_err(|err| err.to_string())
}

async fn run_tool(state: &AppState, name: &str, mut args: Value) -> Result<String, String> {
    match name {
        "publish_page" => {
            let html = match args.get_mut("html").map(Value::take) {
                Some(Value::String(html)) if !is_blank(&html) => html,
                _ => return Err("'html' must be a non-empty string".to_owned()),
            };
            let path = PagePath::parse_for_publish(path_argument(&args)?)
                .map_err(|err| err.to_string())?;
            state.check_size(&html).map_err(describe)?;
            let password = password_change(args.get("password"), None)?;
            pretty(&state.publish(&path, html, password).await.map_err(describe)?)
        }
        "get_page_meta" => {
            let path = page_path(&args)?;
            let meta = state.storage.stat(&path).await.map_err(|err| describe(err.into()))?;
            let meta = meta.ok_or_else(|| format!("Page '{path}' not found"))?;
            pretty(&state.public_meta(meta))
        }
        "delete_page" => {
            let path = page_path(&args)?;
            if !state.storage.remove(&path).await.map_err(|err| describe(err.into()))? {
                return Err(format!("Page '{path}' not found"));
            }
            pretty(&json!({ "success": true, "path": path.as_str() }))
        }
        "list_pages" => {
            let pages = state.storage.list().await.map_err(|err| describe(err.into()))?;
            pretty(&pages.into_iter().map(|meta| state.public_meta(meta)).collect::<Vec<_>>())
        }
        "get_server_config" => pretty(&state.server_config()),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn tools(base_url: &str) -> Value {
    json!([
        {
            "name": "publish_page",
            "description": format!(
                "Publish or replace a static HTML page at a chosen URL path. \
                 Pages are served publicly at {base_url}/<path>."
            ),
            "inputSchema": {
                "type": "object",
                "required": ["path", "html"],
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "URL slug where the page will be served. \
                            Only [a-zA-Z0-9_-] per segment, max 5 segments, separated by /. \
                            Examples: 'my-page', 'landing/client-x'.",
                    },
                    "html": { "type": "string", "description": "Complete HTML document to publish." },
                    "password": {
                        "type": ["string", "null"],
                        "description": "Optional. Set a password visitors must enter to view the page \
                            (4-200 characters). Pass null to remove it. \
                            Omit to keep the page's current password.",
                    },
                },
            },
        },
        {
            "name": "get_page_meta",
            "description": "Get metadata (public URL, last updated) for a published page.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "URL path of the page." },
                },
            },
        },
        {
            "name": "delete_page",
            "description": "Delete a published HTML page.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "URL path of the page to delete." },
                },
            },
        },
        {
            "name": "list_pages",
            "description":
                "List all published pages with their public URLs and last-updated timestamps.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "get_server_config",
            "description": "Return server-side configuration: the maximum allowed HTML file size \
                and the public base URL. Use this before publishing to know the actual size limit \
                enforced by the server.",
            "inputSchema": { "type": "object", "properties": {} },
        },
    ])
}
