//! End-to-end HTTP tests: drive the real router in process (no port binding).
//!
//! Covers the token matrix, the cookie/redirect handshake, static hosting,
//! the command → hash-chained-log → state path, restart replay, tamper
//! detection and the SSE handshake. `CAMELUP_DATA` is always a temp dir.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use camelup_server::app::{self, AppState};
use camelup_server::store::{verify_chain, Store, GENESIS_PREV_HASH};
use camelup_server::token::Token;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// The value the harness serves as its access token. 32 bytes, well over the
/// 16-byte minimum. Not a real credential.
const TOKEN: &str = "test-token-0123456789abcdef";
const WRONG_TOKEN: &str = "wrong-token-0123456789abcde";
/// A `camelup_token` left behind at a narrower path (`/camelup`, `/camelup/`)
/// by an earlier deploy. Browsers order it *before* the live `Path=/` cookie.
const STALE_TOKEN: &str = "stale-token-0123456789abcde";
const ROOM: &str = "camelup";

// ------------------------------------------------------------------ harness

/// A built app plus the temp dirs its store and bundle live in.
struct Harness {
    /// Owns the scratch tree; dropping it removes every artefact. Never read.
    _dir: tempfile::TempDir,
    data: PathBuf,
    dist: PathBuf,
    app: Router,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let dist = dir.path().join("dist");
        write_dist_fixture(&dist);
        let app = build_app(&data, &dist);
        Harness {
            _dir: dir,
            data,
            dist,
            app,
        }
    }

    /// A second router over the *same* data dir, as a process restart would do.
    fn restarted(&self) -> Router {
        build_app(&self.data, &self.dist)
    }

    fn room_log(&self) -> PathBuf {
        self.data.join("rooms").join(format!("{ROOM}.jsonl"))
    }
}

fn write_dist_fixture(dist: &Path) {
    std::fs::create_dir_all(dist.join("assets")).expect("dist dir");
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>camelup</title><script type=module src=./camelup.js></script>",
    )
    .expect("index.html");
    std::fs::write(dist.join("camelup.js"), "export default {};\n").expect("camelup.js");
    std::fs::write(dist.join("camelup_bg.wasm"), b"\0asm\x01\0\0\0").expect("wasm");
    std::fs::write(dist.join("camelup-9f3ab21c.js"), "export const v = 1;\n").expect("hashed js");
    std::fs::write(dist.join("assets/DejaVuSans.ttf"), b"font-bytes").expect("asset");
}

fn build_app(data: &Path, dist: &Path) -> Router {
    let store = Store::open(data, ROOM).expect("store opens");
    let token = Token::parse(TOKEN).expect("token");
    app::router(AppState::new(
        store,
        token,
        dist.to_path_buf(),
        ROOM,
    ))
}

// -------------------------------------------------------------- request I/O

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("body is not JSON ({err}): {:?}", self.text()))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    /// Every `Set-Cookie` header, in the order the server emitted them.
    fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect()
    }
}

/// One attribute of a `Set-Cookie` value (`Path`, `Max-Age`, the name itself…),
/// case-insensitively by attribute name.
fn cookie_attr(cookie: &str, name: &str) -> Option<String> {
    cookie.split(';').map(str::trim).find_map(|attr| {
        let (key, value) = attr.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
    })
}

/// The cookie for `path` whose `Max-Age` is `max_age`.
fn cookie_for_path<'a>(cookies: &'a [String], path: &str, max_age: &str) -> Option<&'a String> {
    cookies.iter().find(|cookie| {
        cookie_attr(cookie, "Path").as_deref() == Some(path)
            && cookie_attr(cookie, "Max-Age").as_deref() == Some(max_age)
    })
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router is infallible");
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes()
        .to_vec();
    Reply {
        status,
        headers,
        body,
    }
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("request")
}

fn get_with_cookie(uri: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("request")
}

/// One `Cookie` header per entry, as an HTTP/2 client may send them.
fn get_with_cookies(uri: &str, cookies: &[&str]) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    for cookie in cookies {
        builder = builder.header(header::COOKIE, *cookie);
    }
    builder.body(Body::empty()).expect("request")
}

fn post_json(uri: &str, value: &Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .expect("request")
}

fn post_raw(uri: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

/// `?token=`-authenticated envelope command.
async fn command(app: &Router, player_id: &str, command: Value) -> Reply {
    let body = json!({ "room": ROOM, "player_id": player_id, "command": command });
    send(app, post_json(&format!("/api/command?token={TOKEN}"), &body)).await
}

fn with_token(path: &str) -> String {
    let separator = if path.contains('?') { '&' } else { '?' };
    format!("{path}{separator}token={TOKEN}")
}

// ------------------------------------------------------------ token matrix
#[tokio::test]
async fn every_route_is_401_without_a_token() {
    let harness = Harness::new();
    let routes = [
        "/",
        "/index.html",
        "/camelup.js",
        "/camelup_bg.wasm",
        "/assets/DejaVuSans.ttf",
        "/api/state",
        "/api/events",
        "/api/stream",
        "/api/health",
        "/api/replay",
    ];
    for route in routes {
        let reply = send(&harness.app, get(route)).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "GET {route}");
        if route.starts_with("/api/") {
            assert_eq!(reply.json(), json!({ "error": "unauthorized" }), "GET {route}");
        } else {
            assert_eq!(reply.text(), "unauthorized", "GET {route}");
        }
        // Nothing from the game may leak in an unauthorized response.
        assert!(!reply.text().contains("players"), "GET {route} leaked state");

        let wrong = send(&harness.app, get(&format!("{route}?token={WRONG_TOKEN}"))).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "GET {route} wrong token");
    }

    // POST /api/command is behind the gate too, even with a valid-looking body.
    let body = json!({ "room": ROOM, "player_id": "p1", "command": { "type": "join", "name": "Ada" } });
    let no_token = send(&harness.app, post_json("/api/command", &body)).await;
    assert_eq!(no_token.status, StatusCode::UNAUTHORIZED);

    let wrong = send(
        &harness.app,
        post_json(&format!("/api/command?token={WRONG_TOKEN}"), &body),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);

    // The gate runs before any handler: nothing was written.
    assert!(!harness.room_log().exists(), "unauthorized command wrote a log");
}

#[tokio::test]
async fn index_with_query_token_sets_cookie_and_redirects() {
    let harness = Harness::new();
    let reply = send(&harness.app, get(&with_token("/"))).await;
    assert_eq!(reply.status, StatusCode::FOUND, "{:?}", reply.text());
    // Relative Location on purpose: it resolves against the request URL, so the
    // browser keeps any path prefix the app is mounted under (/camelup/).
    assert_eq!(reply.header(header::LOCATION), "./");

    let cookie = reply.header(header::SET_COOKIE).to_string();
    let cookie = cookie.to_ascii_lowercase();
    assert!(cookie.starts_with("camelup_token="), "cookie: {cookie}");
    assert!(cookie.contains("httponly"), "cookie: {cookie}");
    assert!(cookie.contains("samesite=strict"), "cookie: {cookie}");
    assert!(cookie.contains("secure"), "cookie: {cookie}");
    assert!(cookie.contains("path=/"), "cookie: {cookie}");
    assert!(cookie.contains("max-age=2592000"), "cookie: {cookie}");
    // The secret must not survive into the redirect target.
    assert!(!reply.header(header::LOCATION).contains("token="));

    // `/index.html` behaves the same and stays inside the mounted path.
    let reply = send(&harness.app, get(&with_token("/index.html"))).await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(reply.header(header::LOCATION), "./");

    // Other query parameters survive the redirect; the token does not.
    let reply = send(&harness.app, get(&format!("/?room={ROOM}&token={TOKEN}"))).await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(reply.header(header::LOCATION), format!("./?room={ROOM}"));
}

#[tokio::test]
async fn cookie_is_accepted_and_static_files_are_served() {
    let harness = Harness::new();
    let cookie = format!("camelup_token={TOKEN}");

    let index = send(&harness.app, get_with_cookie("/", &cookie)).await;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(index.header(header::CONTENT_TYPE), "text/html; charset=utf-8");
    assert_eq!(index.header(header::CACHE_CONTROL), "no-store");
    assert!(index.text().contains("camelup.js"));

    let js = send(&harness.app, get_with_cookie("/camelup.js", &cookie)).await;
    assert_eq!(js.status, StatusCode::OK);
    assert_eq!(js.header(header::CONTENT_TYPE), "text/javascript; charset=utf-8");

    let wasm = send(&harness.app, get_with_cookie("/camelup_bg.wasm", &cookie)).await;
    assert_eq!(wasm.status, StatusCode::OK);
    assert_eq!(wasm.header(header::CONTENT_TYPE), "application/wasm");

    let hashed = send(&harness.app, get_with_cookie("/camelup-9f3ab21c.js", &cookie)).await;
    assert_eq!(
        hashed.header(header::CACHE_CONTROL),
        "public, max-age=31536000, immutable"
    );

    let asset = send(&harness.app, get_with_cookie("/assets/DejaVuSans.ttf", &cookie)).await;
    assert_eq!(asset.status, StatusCode::OK);
    assert_eq!(
        asset.header(header::CACHE_CONTROL),
        "public, max-age=31536000, immutable"
    );

    let missing = send(&harness.app, get_with_cookie("/nope.js", &cookie)).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // A query token on a static file answers directly (no redirect for scripts).
    let direct = send(&harness.app, get(&with_token("/camelup.js"))).await;
    assert_eq!(direct.status, StatusCode::OK);
    assert_eq!(direct.header(header::SET_COOKIE), "");
}

/// Browsers send one `camelup_token` per matching `Path`, most specific first,
/// so a stale cookie left by an earlier build arrives *before* the live one and
/// must not decide the gate on its own.
#[tokio::test]
async fn a_stale_cookie_at_another_path_does_not_shadow_the_valid_token() {
    let harness = Harness::new();
    let stale = format!("camelup_token={STALE_TOKEN}");
    let live = format!("camelup_token={TOKEN}");

    // Exactly what a browser sends under /camelup when a stale `Path=/camelup`
    // cookie and the live `Path=/` cookie both exist: stale first.
    let combined = format!("{stale}; {live}");
    let reply = send(&harness.app, get_with_cookie("/api/state", &combined)).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "stale-first cookie pair was rejected: {}",
        reply.text()
    );
    assert_eq!(reply.json()["room"], ROOM);

    // Two `Cookie` headers (HTTP/2 clients) behave the same way.
    let reply = send(
        &harness.app,
        get_with_cookies("/api/state", &[stale.as_str(), live.as_str()]),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "two cookie headers: {}", reply.text());

    // The whole gate, not just the API: the app shell and its assets.
    let reply = send(&harness.app, get_with_cookie("/", &combined)).await;
    assert_eq!(reply.status, StatusCode::OK, "app shell: {}", reply.text());
    let reply = send(&harness.app, get_with_cookie("/camelup_bg.wasm", &combined)).await;
    assert_eq!(reply.status, StatusCode::OK, "wasm: {}", reply.text());

    // …and the valid cookie still works when it comes first, or alone.
    let reply = send(
        &harness.app,
        get_with_cookie("/api/state", &format!("{live}; {stale}")),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);

    // Fail closed: a header with no valid candidate stays 401.
    let reply = send(&harness.app, get_with_cookie("/api/state", &stale)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let body = format!("{stale}; camelup_token={WRONG_TOKEN}");
    let reply = send(&harness.app, get_with_cookie("/api/state", &body)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

/// The handshake repairs a browser that still holds a shadowing cookie: the
/// live cookie at `Path=/` plus a `Max-Age=0` expiry for every path that can
/// shadow it.
#[tokio::test]
async fn the_handshake_expires_shadowing_cookie_paths() {
    let harness = Harness::new();
    let reply = send(&harness.app, get(&with_token("/"))).await;
    assert_eq!(reply.status, StatusCode::FOUND);

    let cookies = reply.set_cookies();
    assert_eq!(
        cookies.len(),
        3,
        "expected the live cookie plus two expiries, got {cookies:#?}"
    );

    let live = cookie_for_path(&cookies, "/", "2592000").expect("live Path=/ cookie");
    assert_eq!(
        cookie_attr(live, "camelup_token").as_deref(),
        Some(TOKEN),
        "live cookie must carry the presented token: {live}"
    );
    for flag in ["HttpOnly", "SameSite=Strict", "Secure"] {
        assert!(live.contains(flag), "live cookie is missing {flag}: {live}");
    }

    for path in ["/camelup", "/camelup/"] {
        let expiry = cookie_for_path(&cookies, path, "0")
            .unwrap_or_else(|| panic!("no Max-Age=0 expiry for Path={path}: {cookies:#?}"));
        assert_eq!(
            cookie_attr(expiry, "camelup_token").as_deref(),
            Some(""),
            "expiry must clear the name: {expiry}"
        );
        assert!(expiry.contains("Secure"), "expiry is missing Secure: {expiry}");
    }

    // `/index.html` is the same handshake and must repair too.
    let reply = send(&harness.app, get(&with_token("/index.html"))).await;
    assert_eq!(reply.status, StatusCode::FOUND);
    let cookies = reply.set_cookies();
    for path in ["/", "/camelup", "/camelup/"] {
        assert!(
            cookie_for_path(&cookies, path, if path == "/" { "2592000" } else { "0" }).is_some(),
            "index.html handshake misses Path={path}: {cookies:#?}"
        );
    }

    // `curl -I` (HEAD) is the documented acceptance probe: it must see the same
    // cookies, otherwise the check reads 0 and looks like a failure.
    let head = Request::builder()
        .method("HEAD")
        .uri(with_token("/"))
        .body(Body::empty())
        .expect("request");
    let reply = send(&harness.app, head).await;
    assert_eq!(reply.status, StatusCode::FOUND, "HEAD handshake");
    assert_eq!(
        reply.set_cookies().len(),
        3,
        "HEAD handshake must carry the same cookies"
    );
}

#[tokio::test]
async fn api_answers_directly_with_a_query_token() {
    let harness = Harness::new();
    let health = send(&harness.app, get(&with_token("/api/health"))).await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.json(), json!({ "ok": true }));

    let state = send(&harness.app, get(&with_token("/api/state"))).await;
    assert_eq!(state.status, StatusCode::OK);
    let body = state.json();
    assert_eq!(body["room"], ROOM);
    assert_eq!(body["seq"], 0);
    assert_eq!(body["state"]["phase"], "lobby");
}

// ----------------------------------------------------------- command flow

#[tokio::test]
async fn command_flow_writes_a_valid_hash_chain() {
    let harness = Harness::new();

    let joined = command(
        &harness.app,
        "p1",
        json!({ "type": "join", "name": "Ada" }),
    )
    .await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.text());
    let body = joined.json();
    assert_eq!(body["events"].as_array().expect("events").len(), 1);
    assert_eq!(body["events"][0]["seq"], 1);
    assert_eq!(body["events"][0]["actor"], "p1");
    assert_eq!(body["events"][0]["prev_hash"], GENESIS_PREV_HASH);
    assert_eq!(body["state"]["players"][0]["name"], "Ada");

    // Second player, then the race starts with server-rolled dice.
    let joined = command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" })).await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.text());

    let started = command(&harness.app, "p1", json!({ "type": "start" })).await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.text());
    let body = started.json();
    let started_event = &body["events"][0]["event"];
    assert_eq!(started_event["type"], "game_started");
    let racing = started_event["racing_dice"].as_object().expect("racing dice");
    assert_eq!(racing.len(), 5);
    for (color, value) in racing {
        let value = value.as_u64().expect("die value");
        assert!((1..=3).contains(&value), "{color} rolled {value}");
    }
    let crazy = started_event["crazy_dice"].as_array().expect("crazy dice");
    assert_eq!(crazy.len(), 2);
    assert_eq!(body["state"]["phase"], "racing");
    assert_eq!(body["state"]["dice_in_pyramid"].as_array().unwrap().len(), 6);
    assert_eq!(body["state"]["current_player"], 0, "Ada opens the race");

    // Not your turn → 409, and the log does not grow.
    let seq_before_reject = body["state"]["seq"].as_u64().expect("seq");
    let not_your_turn = command(&harness.app, "p2", json!({ "type": "take_leg_ticket", "color": "blue" })).await;
    assert_eq!(not_your_turn.status, StatusCode::CONFLICT, "{}", not_your_turn.text());
    let after_reject = send(&harness.app, get(&with_token("/api/state"))).await.json();
    assert_eq!(after_reject["seq"].as_u64().expect("seq"), seq_before_reject);

    // A pyramid ticket is server-filled: the client only sends the type.
    let taken = command(&harness.app, "p1", json!({ "type": "take_pyramid_ticket" })).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.text());
    let body = taken.json();
    let events = body["events"].as_array().expect("events");
    assert_eq!(events[0]["event"]["type"], "pyramid_ticket_taken");
    assert_eq!(events[1]["event"]["type"], "die_revealed");
    let value = events[1]["event"]["value"].as_u64().expect("die value");
    assert!((1..=3).contains(&value), "revealed {value}");
    let die = &events[1]["event"]["die"];
    assert!(
        body["state"]["revealed"][0]["die"] == *die,
        "revealed die is not in the pyramid: {die}"
    );

    let seq_before = body["state"]["seq"].as_u64().expect("seq");

    // The log on disk is a valid chain, one event per line, fsynced append.
    let events = verify_chain(&harness.room_log(), ROOM).expect("valid chain");
    assert_eq!(events.len() as u64, seq_before);
    for window in events.windows(2) {
        assert_eq!(window[0].hash, window[1].prev_hash, "chain links");
    }
    assert!(
        events.iter().all(|event| event.hash.len() == 64),
        "hashes are 64 lowercase hex chars"
    );

    // `/api/events?since=` exposes the same chain to clients.
    let replay = send(&harness.app, get(&with_token("/api/events?since=2"))).await;
    assert_eq!(replay.status, StatusCode::OK);
    let body = replay.json();
    let seqs: Vec<u64> = body["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|event| event["seq"].as_u64().expect("seq"))
        .collect();
    assert_eq!(seqs.first().copied(), Some(3), "since=2 starts at 3");
    assert_eq!(seqs.last().copied(), Some(seq_before));

    // `/api/replay` re-folds from disk and agrees with the live state.
    let replayed = send(&harness.app, get(&with_token("/api/replay"))).await;
    assert_eq!(replayed.status, StatusCode::OK);
    let replayed = replayed.json();
    assert_eq!(replayed["verified"], true);
    let live = send(&harness.app, get(&with_token("/api/state"))).await.json();
    assert_eq!(replayed["state"], live["state"], "replay differs from live state");
    assert_eq!(replayed["seq"], seq_before);
}

#[tokio::test]
async fn malformed_and_illegal_commands_are_mapped() {
    let harness = Harness::new();

    let bad_json = send(
        &harness.app,
        post_raw(&format!("/api/command?token={TOKEN}"), "{not json"),
    )
    .await;
    assert_eq!(bad_json.status, StatusCode::BAD_REQUEST);
    assert!(bad_json.json()["error"].is_string());

    let not_object = send(
        &harness.app,
        post_raw(&format!("/api/command?token={TOKEN}"), "[1,2,3]"),
    )
    .await;
    assert_eq!(not_object.status, StatusCode::BAD_REQUEST);

    let no_player = send(
        &harness.app,
        post_json(
            &format!("/api/command?token={TOKEN}"),
            &json!({ "room": ROOM, "command": { "type": "join", "name": "Ada" } }),
        ),
    )
    .await;
    assert_eq!(no_player.status, StatusCode::BAD_REQUEST);

    // Unknown command type → 400 (it cannot be deserialised).
    let unknown = command(&harness.app, "p1", json!({ "type": "teleport" })).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);

    // Rule violation (no race in progress) → 409 with a message, no log written.
    let illegal = command(&harness.app, "p1", json!({ "type": "take_leg_ticket", "color": "blue" })).await;
    assert_eq!(illegal.status, StatusCode::CONFLICT);
    assert!(illegal.json()["error"].is_string());
    assert!(!harness.room_log().exists(), "rejected command wrote a log");

    // A non-default room without a log is a 404 for commands...
    let other_room = send(
        &harness.app,
        post_json(
            &format!("/api/command?token={TOKEN}"),
            &json!({ "room": "elsewhere", "player_id": "p1", "command": { "type": "join", "name": "Ada" } }),
        ),
    )
    .await;
    assert_eq!(other_room.status, StatusCode::NOT_FOUND);

    // ...but reads of an unknown room are empty, not an error.
    let unread = send(&harness.app, get(&with_token("/api/state?room=elsewhere"))).await;
    assert_eq!(unread.status, StatusCode::OK);
    assert_eq!(unread.json()["seq"], 0);

    // Path traversal in a room name is rejected outright.
    let traversal = send(&harness.app, get(&with_token("/api/state?room=../etc/passwd"))).await;
    assert_eq!(traversal.status, StatusCode::BAD_REQUEST);
}

// -------------------------------------------------------- restart & tamper

#[tokio::test]
async fn restart_replays_the_same_state_from_disk() {
    let harness = Harness::new();
    assert_eq!(
        command(&harness.app, "p1", json!({ "type": "join", "name": "Ada" }))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" }))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        command(&harness.app, "p1", json!({ "type": "start" }))
            .await
            .status,
        StatusCode::OK
    );
    let before = send(&harness.app, get(&with_token("/api/state"))).await.json();
    assert!(before["seq"].as_u64().expect("seq") >= 3);

    // Fresh process over the same data dir: the log is the only truth.
    let restarted = harness.restarted();
    let after = send(&restarted, get(&with_token("/api/state"))).await.json();
    assert_eq!(after, before, "restart lost state");

    // Event payloads survive the round trip byte for byte.
    let events_before = send(&harness.app, get(&with_token("/api/events"))).await.json();
    let events_after = send(&restarted, get(&with_token("/api/events"))).await.json();
    assert_eq!(events_before["events"], events_after["events"]);

    // And the restarted server keeps appending to the same chain.
    let next = command(&restarted, "p1", json!({ "type": "take_pyramid_ticket" })).await;
    assert_eq!(next.status, StatusCode::OK, "{}", next.text());
    let seq = next.json()["state"]["seq"].as_u64().expect("seq");
    assert!(seq > before["seq"].as_u64().expect("seq"), "seq keeps growing");
    verify_chain(&harness.room_log(), ROOM).expect("chain still valid after restart");
}

#[tokio::test]
async fn a_tampered_log_is_refused_not_guessed() {
    let harness = Harness::new();
    command(&harness.app, "p1", json!({ "type": "join", "name": "Ada" })).await;
    command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" })).await;
    let log = harness.room_log();
    let raw = std::fs::read_to_string(&log).expect("read log");
    assert!(raw.contains("Ada"));

    // Rewrite one payload in place: the stored hash no longer matches.
    std::fs::write(&log, raw.replacen("\"Ada\"", "\"Eve\"", 1)).expect("tamper");
    assert!(verify_chain(&log, ROOM).is_err(), "tamper must break the chain");

    let restarted = harness.restarted();
    let state = send(&restarted, get(&with_token("/api/state"))).await;
    assert_eq!(state.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", state.text());
    assert!(state.json()["error"].as_str().unwrap_or("").contains("hash chain"));

    let replay = send(&restarted, get(&with_token("/api/replay"))).await;
    assert_eq!(replay.status, StatusCode::INTERNAL_SERVER_ERROR);

    // Appends are refused too: a broken room is never extended.
    let refused = command(&restarted, "p3", json!({ "type": "join", "name": "Eve" })).await;
    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn deleting_a_line_breaks_the_chain_too() {
    let harness = Harness::new();
    command(&harness.app, "p1", json!({ "type": "join", "name": "Ada" })).await;
    command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" })).await;
    let log = harness.room_log();
    let raw = std::fs::read_to_string(&log).expect("read log");
    let mut lines: Vec<&str> = raw.lines().collect();
    lines.remove(0);
    std::fs::write(&log, format!("{}\n", lines.join("\n"))).expect("truncate");

    let restarted = harness.restarted();
    let state = send(&restarted, get(&with_token("/api/state"))).await;
    assert_eq!(state.status, StatusCode::INTERNAL_SERVER_ERROR);
}

// -------------------------------------------------------------------- SSE

/// Read the first SSE frames until `stop` is satisfied or the timeout fires.
async fn read_sse(app: &Router, uri: &str, stop: impl Fn(&str) -> bool) -> (StatusCode, HeaderMap, String) {
    let response = app.clone().oneshot(get(uri)).await.expect("sse request");
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = response.into_body();
    let mut collected = String::new();

    for _ in 0..16 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame()).await;
        let Ok(Some(Ok(frame))) = frame else { break };
        if let Ok(data) = frame.into_data() {
            collected.push_str(&String::from_utf8_lossy(&data));
            if stop(&collected) {
                break;
            }
        }
    }
    (status, headers, collected)
}

#[tokio::test]
async fn sse_hello_then_replay() {
    let harness = Harness::new();
    command(&harness.app, "p1", json!({ "type": "join", "name": "Ada" })).await;
    command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" })).await;

    let (status, headers, body) = read_sse(
        &harness.app,
        &with_token("/api/stream?since=1"),
        |text| text.contains("event: event"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .starts_with("text/event-stream"),
        "content-type: {:?}",
        headers.get(header::CONTENT_TYPE)
    );

    let hello = body.find("event: hello").expect("hello first");
    let first_event = body.find("event: event").expect("replay follows hello");
    assert!(hello < first_event, "hello must come first: {body}");
    // `since=1` replays event 2 (Bob), not event 1.
    let replayed = &body[first_event..];
    let data_line = replayed
        .lines()
        .find(|line| line.starts_with("data: "))
        .expect("data line");
    assert!(
        data_line.starts_with("data: {\"seq\":2,\"ts\":"),
        "replay from since=1: {data_line}"
    );
    assert!(data_line.contains("\"actor\":\"p2\""), "{data_line}");
    assert!(data_line.contains("\"prev_hash\":"), "{data_line}");
}

#[tokio::test]
async fn sse_live_events_follow_the_replay() {
    let harness = Harness::new();
    command(&harness.app, "p1", json!({ "type": "join", "name": "Ada" })).await;

    // Subscribe from the current tip, then append while the stream is open.
    let app = harness.app.clone();
    let uri = with_token("/api/stream?since=1");
    let response = app.clone().oneshot(get(&uri)).await.expect("sse request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();

    // Drain the hello frame.
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("hello frame arrives")
        .expect("body frame")
        .expect("some frame")
        .into_data()
        .expect("hello is data");
    assert!(String::from_utf8_lossy(&frame).contains("event: hello"));

    command(&harness.app, "p2", json!({ "type": "join", "name": "Bob" })).await;

    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("live frame arrives")
        .expect("body frame")
        .expect("some frame")
        .into_data()
        .expect("event is data");
    let text = String::from_utf8_lossy(&frame);
    assert!(text.contains("event: event"), "{text}");
    assert!(text.contains("\"seq\":2"), "{text}");
    assert!(text.contains("Bob"), "{text}");
}
