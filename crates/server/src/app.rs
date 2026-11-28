//! The axum app: token gate, API routes, SSE and static wasm hosting.
//!
//! Every route — including `/api/health` and static files — sits behind
//! [`auth`], which accepts `?token=` or the `camelup_token` cookie and answers
//! `401` otherwise. `GET /` with a query token sets the cookie and redirects to
//! the same URL without it, so the browser never keeps the token in the address
//! bar or in `Referer` headers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use camelup_core::{CamelColor, Command, CrazyColor, Die, State as GameState};
use rand::Rng;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::store::{Snapshot, Store, StoreError, StoredEvent};
use crate::token::Token;

/// Name of the auth cookie set on the first `?token=` hit.
pub const COOKIE_NAME: &str = "camelup_token";
/// 30 days, per the contract.
pub const COOKIE_MAX_AGE: u64 = 2_592_000;

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub token: Arc<Token>,
    pub dist_dir: Arc<PathBuf>,
    pub default_room: Arc<str>,
}

impl AppState {
    pub fn new(store: Store, token: Token, dist_dir: PathBuf, default_room: &str) -> Self {
        AppState {
            store: Arc::new(store),
            token: Arc::new(token),
            dist_dir: Arc::new(dist_dir),
            default_room: Arc::from(default_room),
        }
    }
}

/// Build the router. `dist` is served as-is; everything else is API + SSE.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/api/health", get(health))
        .route("/api/state", get(state_handler))
        .route("/api/events", get(events_handler))
        .route("/api/replay", get(replay_handler))
        .route("/api/stream", get(stream_handler))
        .route("/api/command", post(command_handler))
        .route("/{*path}", get(static_handler))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state)
}

// ---------------------------------------------------------------- token gate

/// Query/cookie parameters holding the token.
fn presented_tokens(req: &Request) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            if key == "token" && !value.is_empty() {
                candidates.push(percent_decode(value));
                break;
            }
        }
    }
    candidates.extend(cookie_tokens(req.headers()));
    candidates
}

/// Every value presented for [`COOKIE_NAME`], in header order, across all
/// `Cookie` headers.
///
/// A browser sends one cookie *per matching `Path`* when duplicates exist, most
/// specific path first — a stale `camelup_token` pinned to `/camelup` therefore
/// arrives before the live `Path=/` one.
fn cookie_tokens(headers: &HeaderMap) -> Vec<String> {
    let mut values = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else { continue };
        for pair in raw.split(';') {
            let pair = pair.trim();
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            if name == COOKIE_NAME && !value.is_empty() {
                values.push(value.to_string());
            }
        }
    }
    values
}

/// The candidate that authenticates, if any.
///
/// Every candidate is compared, and `|=` (bitwise or, unlike `||`) does not
/// short-circuit: the scan does not stop at the first mismatching cookie, so a
/// stale `camelup_token` at a narrower path can never shadow a valid one. The
/// comparison itself is constant-time inside [`Token::matches`].
fn authorized_candidate<'a>(token: &Token, candidates: &'a [String]) -> Option<&'a String> {
    let mut accepted: Option<&String> = None;
    let mut any = false;
    for candidate in candidates {
        let hit = token.matches(candidate);
        if hit && accepted.is_none() {
            accepted = Some(candidate);
        }
        any |= hit;
    }
    if any {
        accepted
    } else {
        None
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(high * 16 + low);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Drop `token=` from a raw query string. Returns `None` when it was absent.
fn strip_token_param(query: &str) -> Option<String> {
    let mut found = false;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let (key, _) = pair.split_once('=').unwrap_or((pair, ""));
            if key == "token" {
                found = true;
                false
            } else {
                true
            }
        })
        .collect();
    if found {
        Some(kept.join("&"))
    } else {
        None
    }
}

fn unauthorized(path: &str) -> Response {
    if path.starts_with("/api/") {
        (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" }))).into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "unauthorized",
        )
            .into_response()
    }
}

/// Paths an earlier build could have pinned `camelup_token` to. A browser sends
/// a cookie for the most specific matching path first, so these have to be
/// expired on success or the stale value keeps shadowing the good one.
const SHADOWED_COOKIE_PATHS: [&str; 2] = ["/camelup", "/camelup/"];

/// The `Set-Cookie` values for a successful handshake: the live token at
/// `Path=/`, plus a `Max-Age=0` expiry for every path that can shadow it, so a
/// browser carrying the stale cookie is repaired by this very visit.
fn handshake_cookies(token: &str) -> Vec<String> {
    let mut cookies = vec![format!(
        "{COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Secure; Path=/; Max-Age={COOKIE_MAX_AGE}"
    )];
    for path in SHADOWED_COOKIE_PATHS {
        cookies.push(format!(
            "{COOKIE_NAME}=; HttpOnly; SameSite=Strict; Secure; Path={path}; Max-Age=0"
        ));
    }
    cookies
}

fn redirect_with_cookie(path: &str, rest_query: &str, token: &str) -> Response {
    // Relative Location: the app may be mounted under a path prefix (nginx
    // `location /camelup/`), so resolving against the request URL keeps the
    // prefix instead of sending the browser to the host root.
    let target = if path == "/" || path == "/index.html" {
        "./"
    } else {
        path
    };
    let location = if rest_query.is_empty() {
        target.to_string()
    } else {
        format!("{target}?{rest_query}")
    };

    let mut builder = Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::VARY, "Cookie");
    for cookie in handshake_cookies(token) {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            builder = builder.header(header::SET_COOKIE, value);
        }
    }
    builder
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Redact the token from anything that might reach a log line.
fn redact_uri(req: &Request) -> String {
    let path = req.uri().path();
    match req.uri().query() {
        None => path.to_string(),
        Some(query) => {
            let redacted = query
                .split('&')
                .map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    if key == "token" {
                        format!("{key}=***")
                    } else if value.is_empty() {
                        key.to_string()
                    } else {
                        format!("{key}={value}")
                    }
                })
                .collect::<Vec<_>>()
                .join("&");
            format!("{path}?{redacted}")
        }
    }
}

async fn auth(State(app): State<AppState>, req: Request, next: Next) -> Response {
    let candidates = presented_tokens(&req);
    let accepted = authorized_candidate(&app.token, &candidates);
    let authorized = accepted.is_some();

    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let logged = redact_uri(&req);

    let response = if !authorized {
        unauthorized(&path)
    } else if (path == "/" || path == "/index.html")
        && (method == Method::GET || method == Method::HEAD)
    {
        // `HEAD` takes the same branch on purpose: curl -I is how an operator
        // (or a monitor) checks the handshake, and it must see the cookies.
        match req.uri().query().and_then(strip_token_param) {
            Some(rest) => redirect_with_cookie(
                &path,
                &rest,
                accepted.map(String::as_str).unwrap_or_default(),
            ),
            None => next.run(req).await,
        }
    } else {
        next.run(req).await
    };

    tracing::info!(
        method = %method,
        uri = %logged,
        status = response.status().as_u16(),
        "request"
    );
    response
}

// ---------------------------------------------------------------------- API

#[derive(Debug, Deserialize)]
struct RoomQuery {
    room: Option<String>,
    since: Option<u64>,
}

fn room_of(query_room: Option<String>, app: &AppState) -> String {
    query_room.unwrap_or_else(|| app.default_room.to_string())
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn store_error(err: StoreError) -> Response {
    match err {
        StoreError::RoomNotFound(room) => json_error(StatusCode::NOT_FOUND, format!("unknown room: {room}")),
        StoreError::InvalidRoomName(room) => {
            json_error(StatusCode::BAD_REQUEST, format!("invalid room name: {room:?}"))
        }
        StoreError::BrokenChain { room, reason } => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("room {room} log is not a valid hash chain: {reason}"),
        ),
        StoreError::Io(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("event store: {err}")),
        StoreError::Json(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("event store: {err}")),
    }
}

async fn health() -> Response {
    Json(json!({ "ok": true })).into_response()
}

async fn state_handler(State(app): State<AppState>, Query(query): Query<RoomQuery>) -> Response {
    let room = room_of(query.room, &app);
    match app.store.snapshot(&room).await {
        Ok(snapshot) => Json(json!({
            "room": snapshot.room,
            "seq": snapshot.seq(),
            "state": snapshot.state,
        }))
        .into_response(),
        Err(err) => store_error(err),
    }
}

async fn events_handler(State(app): State<AppState>, Query(query): Query<RoomQuery>) -> Response {
    let room = room_of(query.room, &app);
    let since = query.since.unwrap_or(0);
    match app.store.snapshot(&room).await {
        Ok(snapshot) => events_response(&snapshot, since),
        Err(err) => store_error(err),
    }
}

fn events_response(snapshot: &Snapshot, since: u64) -> Response {
    let events: Vec<&StoredEvent> = snapshot
        .events
        .iter()
        .filter(|event| event.seq > since)
        .collect();
    Json(json!({
        "room": snapshot.room,
        "events": events,
        "state": snapshot.state,
    }))
    .into_response()
}

async fn replay_handler(State(app): State<AppState>, Query(query): Query<RoomQuery>) -> Response {
    let room = room_of(query.room, &app);
    match app.store.replay_from_disk(&room) {
        Ok(snapshot) => Json(json!({
            "seq": snapshot.seq(),
            "state": snapshot.state,
            "verified": true,
        }))
        .into_response(),
        Err(err) => store_error(err),
    }
}

async fn stream_handler(State(app): State<AppState>, Query(query): Query<RoomQuery>) -> Response {
    let room_name = room_of(query.room, &app);
    let since = query.since.unwrap_or(0);
    let room = match app.store.handle(&room_name) {
        Ok(room) => room,
        Err(err) => return store_error(err),
    };

    // Subscribe before snapshotting so nothing appended in between is lost;
    // overlap is filtered by seq in `sse::live`.
    let receiver = room.tx.subscribe();
    let (stored, hello_seq) = {
        let inner = room.inner.lock().await;
        if let Some(reason) = &inner.broken {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("room {room_name} log is not a valid hash chain: {reason}"),
            );
        }
        (
            inner
                .events
                .iter()
                .filter(|event| event.seq > since)
                .cloned()
                .collect::<Vec<_>>(),
            inner.last_seq(),
        )
    };

    crate::sse::room_stream(stored, hello_seq, receiver, since).into_response()
}

async fn command_handler(State(app): State<AppState>, body: Bytes) -> Response {
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, format!("malformed JSON: {err}")),
    };
    let Some(envelope) = value.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "body must be a JSON object");
    };

    let room_name = match envelope.get("room") {
        None | Some(Value::Null) => app.default_room.to_string(),
        Some(Value::String(room)) => room.clone(),
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "room must be a string"),
    };
    let player_id = match envelope.get("player_id") {
        Some(Value::String(id)) if !id.is_empty() => id.clone(),
        _ => return json_error(StatusCode::BAD_REQUEST, "player_id is required"),
    };
    let Some(command) = envelope.get("command").cloned() else {
        return json_error(StatusCode::BAD_REQUEST, "command is required");
    };

    let room = match app.store.command_handle(&room_name) {
        Ok(room) => room,
        Err(err) => return store_error(err),
    };

    // validate + append under the per-room lock: exactly one command wins a race.
    let mut inner = room.inner.lock().await;
    if let Some(reason) = &inner.broken {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("room {room_name} log is not a valid hash chain: {reason}"),
        );
    }

    let command = match fill_randomness(&inner.state, &player_id, command) {
        Ok(command) => command,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err),
    };

    let payloads = match camelup_core::validate_for(&inner.state, &player_id, &command) {
        Ok(payloads) => payloads,
        Err(err) => return json_error(StatusCode::CONFLICT, err.to_string()),
    };

    let appended = match inner.append(&player_id, payloads, now_ms()) {
        Ok(appended) => appended,
        Err(err) => {
            tracing::error!(room = %room_name, "append failed: {err}");
            return store_error(err);
        }
    };
    let state = inner.state.clone();
    drop(inner);

    room.broadcast(&appended);
    tracing::info!(room = %room_name, actor = %player_id, events = appended.len(), "command applied");

    Json(json!({ "events": appended, "state": state })).into_response()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_millis() as i64)
        .unwrap_or(0)
}

/// Fill in every random field **before** `validate` runs, per `docs/API.md`.
/// The client only ever sends `{"type":"start"}` / `{"type":"take_pyramid_ticket"}`.
fn fill_randomness(state: &GameState, player_id: &str, command: Value) -> Result<Command, String> {
    let Value::Object(mut object) = command else {
        return Err("command must be a JSON object".to_string());
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "command.type is required".to_string())?
        .to_string();

    let mut rng = rand::rng();
    match kind.as_str() {
        "start" => {
            let mut racing: BTreeMap<CamelColor, u8> = BTreeMap::new();
            for color in CamelColor::ALL {
                racing.insert(color, rng.random_range(1..=3u8));
            }
            let mut crazy: Vec<(CrazyColor, u8)> = Vec::with_capacity(2);
            for _ in 0..2 {
                let color = if rng.random_bool(0.5) {
                    CrazyColor::White
                } else {
                    CrazyColor::Black
                };
                crazy.push((color, rng.random_range(1..=3u8)));
            }
            insert(&mut object, "racing_dice", to_json(&racing)?)?;
            insert(&mut object, "crazy_dice", to_json(&crazy)?)?;
        }
        "take_pyramid_ticket" => {
            let (die, value) = match state.dice_in_pyramid.as_slice() {
                [] => {
                    // Nothing to draw: hand `validate` a legal-shaped placeholder
                    // so it can report the real phase error.
                    (Die::Racing { color: CamelColor::Blue }, 1u8)
                }
                dice => (
                    dice[rng.random_range(0..dice.len())],
                    rng.random_range(1..=3u8),
                ),
            };
            insert(&mut object, "die", to_json(&die)?)?;
            insert(&mut object, "value", json!(value))?;
        }
        "join" => {
            // The actor written to the log is the envelope's player_id; keep the
            // command's copy in lockstep with it.
            insert(&mut object, "player_id", json!(player_id))?;
        }
        _ => {}
    }

    serde_json::from_value(Value::Object(object)).map_err(|err| format!("invalid command: {err}"))
}

fn insert(object: &mut Map<String, Value>, key: &str, value: Value) -> Result<(), String> {
    object.insert(key.to_string(), value);
    Ok(())
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|err| format!("cannot encode command field: {err}"))
}

// -------------------------------------------------------------------- static

async fn index(State(app): State<AppState>) -> Response {
    serve_file(&app.dist_dir, "index.html").await
}

async fn static_handler(State(app): State<AppState>, UrlPath(path): UrlPath<String>) -> Response {
    let rel = if path.is_empty() {
        "index.html".to_string()
    } else {
        path
    };
    serve_file(&app.dist_dir, &rel).await
}

/// Reject anything that could escape `dist`.
fn safe_relative(rel: &str) -> Option<String> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.contains('\\') || rel.contains('\0') {
        return None;
    }
    if rel
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return None;
    }
    Some(rel.to_string())
}

fn content_type(rel: &str) -> &'static str {
    match rel.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `index.html` must never be cached; content-hashed assets (and the assets/
/// bundle) are safe to cache forever; everything else revalidates.
fn cache_control(rel: &str) -> &'static str {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if name == "index.html" {
        return "no-store";
    }
    if rel.starts_with("assets/") || is_hashed(name) {
        return "public, max-age=31536000, immutable";
    }
    "no-cache"
}

fn is_hashed(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let Some((_, suffix)) = stem.rsplit_once('-') else {
        return false;
    };
    suffix.len() >= 8 && suffix.chars().all(|c| c.is_ascii_hexdigit())
}

async fn serve_file(dist: &Path, rel: &str) -> Response {
    let Some(rel) = safe_relative(rel) else {
        return json_error(StatusCode::NOT_FOUND, "not found");
    };
    let Ok(dist_root) = tokio::fs::canonicalize(dist).await else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "static bundle not built (no dist directory)",
        );
    };
    let Ok(resolved) = tokio::fs::canonicalize(dist.join(&rel)).await else {
        return json_error(StatusCode::NOT_FOUND, "not found");
    };
    if !resolved.starts_with(&dist_root) {
        return json_error(StatusCode::NOT_FOUND, "not found");
    }
    match tokio::fs::metadata(&resolved).await {
        Ok(meta) if meta.is_file() => {}
        _ => return json_error(StatusCode::NOT_FOUND, "not found"),
    }
    let body = match tokio::fs::read(&resolved).await {
        Ok(body) => body,
        Err(err) => {
            tracing::error!(path = %resolved.display(), "read failed: {err}");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
        }
    };

    let length = body.len();
    let mut response = Response::new(Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&rel)));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control(&rel)));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_state() -> GameState {
        GameState::new("camelup")
    }

    #[test]
    fn start_rolls_are_filled_server_side() {
        let command = fill_randomness(&empty_state(), "p1", json!({ "type": "start" }))
            .expect("filled start");
        match command {
            Command::Start {
                racing_dice,
                crazy_dice,
            } => {
                assert_eq!(racing_dice.len(), CamelColor::ALL.len());
                for color in CamelColor::ALL {
                    let value = racing_dice[&color];
                    assert!((1..=3).contains(&value), "racing die out of range: {value}");
                }
                assert_eq!(crazy_dice.len(), 2);
                for (_, value) in &crazy_dice {
                    assert!((1..=3).contains(value), "grey die out of range: {value}");
                }
            }
            other => panic!("expected start, got {other:?}"),
        }
    }

    #[test]
    fn start_ignores_client_supplied_rolls() {
        let spoofed = json!({
            "type": "start",
            "racing_dice": { "blue": 3, "green": 3, "purple": 3, "red": 3, "yellow": 3 },
            "crazy_dice": [["black", 3], ["white", 3]]
        });
        // Never panics on the spoofed shape: the server overwrites both fields.
        let command = fill_randomness(&empty_state(), "p1", spoofed).expect("filled start");
        assert!(matches!(command, Command::Start { .. }));
    }

    #[test]
    fn pyramid_ticket_draws_from_the_pyramid() {
        let mut state = empty_state();
        state.dice_in_pyramid = vec![
            Die::Racing {
                color: CamelColor::Red,
            },
            Die::Grey {
                color: CrazyColor::Black,
            },
        ];
        for _ in 0..64 {
            match fill_randomness(&state, "p1", json!({ "type": "take_pyramid_ticket" })).expect("filled")
            {
                Command::TakePyramidTicket { die, value } => {
                    assert!(state.dice_in_pyramid.contains(&die), "drew {die:?} not in pyramid");
                    assert!((1..=3).contains(&value));
                }
                other => panic!("expected pyramid ticket, got {other:?}"),
            }
        }
    }

    #[test]
    fn pyramid_ticket_with_empty_pyramid_still_parses() {
        let command = fill_randomness(&empty_state(), "p1", json!({ "type": "take_pyramid_ticket" }))
            .expect("placeholder");
        assert!(matches!(command, Command::TakePyramidTicket { .. }));
    }

    #[test]
    fn join_player_id_is_taken_from_the_envelope() {
        let command = fill_randomness(&empty_state(), "p-envelope", json!({ "type": "join", "name": "Ada" }))
            .expect("filled join");
        match command {
            Command::Join { player_id, name } => {
                assert_eq!(player_id, "p-envelope");
                assert_eq!(name, "Ada");
            }
            other => panic!("expected join, got {other:?}"),
        }
    }

    #[test]
    fn missing_type_is_rejected() {
        assert!(fill_randomness(&empty_state(), "p1", json!({ "player_id": "p1" })).is_err());
        assert!(fill_randomness(&empty_state(), "p1", json!("nope")).is_err());
    }

    fn cookie_headers(raw: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in raw {
            headers.append(header::COOKIE, HeaderValue::from_str(value).expect("cookie header"));
        }
        headers
    }

    #[test]
    fn a_shadowing_stale_cookie_does_not_mask_the_live_one() {
        let token = Token::parse("live-token-0123456789abcdef").expect("token");
        // Most specific `Path` first, exactly as a browser orders the pair.
        let headers = cookie_headers(&[
            "camelup_token=stale-token-0123456789abcde; camelup_token=live-token-0123456789abcdef",
        ]);
        let candidates = cookie_tokens(&headers);
        assert_eq!(candidates.len(), 2, "both candidates must survive parsing");
        assert_eq!(
            authorized_candidate(&token, &candidates).map(String::as_str),
            Some("live-token-0123456789abcdef")
        );

        // Spread across two `Cookie` headers (HTTP/2 clients) alike.
        let headers = cookie_headers(&[
            "camelup_token=stale-token-0123456789abcde",
            "camelup_token=live-token-0123456789abcdef",
        ]);
        assert_eq!(
            authorized_candidate(&token, &cookie_tokens(&headers)).map(String::as_str),
            Some("live-token-0123456789abcdef")
        );

        // The live value in front keeps working, alone or alongside a stale one.
        let headers = cookie_headers(&[
            "camelup_token=live-token-0123456789abcdef; camelup_token=stale",
        ]);
        assert_eq!(
            authorized_candidate(&token, &cookie_tokens(&headers)).map(String::as_str),
            Some("live-token-0123456789abcdef")
        );
    }

    #[test]
    fn no_valid_candidate_returns_none() {
        let token = Token::parse("live-token-0123456789abcdef").expect("token");

        let headers = cookie_headers(&[
            "camelup_token=stale-token-0123456789abcde",
            "camelup_token=other-token-0123456789abcde",
        ]);
        assert_eq!(
            cookie_tokens(&headers),
            vec![
                "stale-token-0123456789abcde".to_string(),
                "other-token-0123456789abcde".to_string()
            ]
        );
        assert_eq!(authorized_candidate(&token, &cookie_tokens(&headers)), None);

        // No cookies at all.
        assert_eq!(authorized_candidate(&token, &[]), None);
        assert!(cookie_tokens(&HeaderMap::new()).is_empty());

        // Empty values are not candidates, and unrelated names are ignored.
        let headers = cookie_headers(&["camelup_token=; other=live-token-0123456789abcdef"]);
        assert!(cookie_tokens(&headers).is_empty());
        assert_eq!(authorized_candidate(&token, &cookie_tokens(&headers)), None);
    }

    #[test]
    fn token_param_is_stripped_only_when_present() {
        assert_eq!(strip_token_param("token=abc"), Some(String::new()));
        assert_eq!(
            strip_token_param("room=x&token=abc&since=3"),
            Some("room=x&since=3".to_string())
        );
        assert_eq!(strip_token_param("room=x"), None);
        assert_eq!(strip_token_param(""), None);
        assert_eq!(strip_token_param("notoken=1"), None);
    }

    #[test]
    fn static_paths_cannot_escape_dist() {
        assert_eq!(safe_relative("camelup.js"), Some("camelup.js".to_string()));
        assert_eq!(safe_relative("/camelup.js"), Some("camelup.js".to_string()));
        assert_eq!(safe_relative("assets/a.ttf"), Some("assets/a.ttf".to_string()));
        for bad in ["../Cargo.toml", "a/../../b", "/../etc/passwd", "a\\b", "", "/"] {
            assert_eq!(safe_relative(bad), None, "accepted {bad:?}");
        }
    }

    #[test]
    fn cache_headers_follow_the_contract() {
        assert_eq!(cache_control("index.html"), "no-store");
        assert_eq!(
            cache_control("camelup-9f3ab21c.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("camelup.js"), "no-cache");
        assert_eq!(cache_control("camelup_bg.wasm"), "no-cache");
        assert_eq!(
            cache_control("assets/DejaVuSans.ttf"),
            "public, max-age=31536000, immutable"
        );
    }

    #[test]
    fn mime_types_are_explicit() {
        assert_eq!(content_type("camelup_bg.wasm"), "application/wasm");
        assert_eq!(content_type("camelup.js"), "text/javascript; charset=utf-8");
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
    }
}
