use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use camelup_server::app::{router, AppState};
use camelup_server::store::Store;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct TestHarness {
    app: axum::Router,
    store: Arc<Store>,
    _dir: tempfile::TempDir,
}

impl TestHarness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let dist = dir.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<html>ok</html>").unwrap();
        let pw_file = dir.path().join("admin-password");
        let store = Arc::new(Store::open(&data).unwrap());
        let state = Arc::new(AppState::new(
            store.clone(),
            dist,
            pw_file,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        ));
        let app = router(state);
        TestHarness {
            app,
            store,
            _dir: dir,
        }
    }

    async fn req(
        &self,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Vec<String>, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(c) = cookie {
            builder = builder.header(header::COOKIE, c);
        }
        let req_body = if let Some(v) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        } else {
            Body::empty()
        };
        let resp = self
            .app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let cookies: Vec<String> = resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or("").to_string())
            .collect();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(json!({ "raw": String::from_utf8_lossy(&bytes) }));
        (status, cookies, json)
    }
}

#[tokio::test]
async fn full_admin_lobby_play_replay_lifecycle() {
    let h = TestHarness::new();

    // 1. Health & admin status
    let (st, _, v) = h.req(Method::GET, "/api/health", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ok"], true);

    let (st, _, v) = h.req(Method::GET, "/api/admin/status", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["configured"], false);
    assert_eq!(v["loggedIn"], false);

    // 2. Admin setup (rejects short password)
    let (st, _, _) = h
        .req(Method::POST, "/api/admin/setup", None, Some(json!({ "password": "short" })))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, admin_cookies, v) = h
        .req(
            Method::POST,
            "/api/admin/setup",
            None,
            Some(json!({ "password": "super-secret-password" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["created"], true);
    let admin_cookie = admin_cookies.join("; ");

    // 3. Create game table (3 seats: Host Adam + 1 open human + 1 AI bot)
    let (st, host_cookies, created) = h
        .req(
            Method::POST,
            "/api/admin/games",
            Some(&admin_cookie),
            Some(json!({
                "label": "Friday Night",
                "name": "Adam",
                "seats": 3,
                "robots": 1,
                "ttlHours": 24,
                "turnTimeoutSec": 45,
                "botDifficulty": "easy"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(created["view"]["state"]["botDifficulty"], "easy");
    let table_id = created["tableId"].as_str().unwrap().to_string();
    let share_token = created["shareToken"].as_str().unwrap().to_string();
    let host_cookie = format!("{}; {}", admin_cookie, host_cookies.join("; "));

    // 4. Guest looks up table via invite token & joins open seat 1
    let (st, _, info) = h
        .req(Method::GET, &format!("/api/table?t={share_token}"), None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["tableId"], table_id);
    assert_eq!(info["botDifficulty"], "easy");
    assert_eq!(info["seats"].as_array().unwrap().len(), 3);

    let (st, guest_cookies, joined) = h
        .req(
            Method::POST,
            "/api/join",
            None,
            Some(json!({ "token": share_token, "name": "Alexandra", "seat": 1 })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(joined["joined"], true);
    let guest_cookie = guest_cookies.join("; ");

    // 5. Guest renames own character
    let (st, _, renamed) = h
        .req(
            Method::POST,
            "/api/lobby/rename",
            Some(&guest_cookie),
            Some(json!({ "seat": 1, "name": "Alex" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(renamed["seats"][1]["name"], "Alex");

    // 5b. Per-bot difficulty: guest rejected, invalid rejected, non-AI seat rejected,
    //     and updating one bot seat does not change another bot seat!
    let (st, _, added_bot) = h
        .req(
            Method::POST,
            "/api/lobby/seat",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id, "kind": "ai", "botDifficulty": "hard" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(added_bot["seats"][2]["botDifficulty"], "easy");
    assert_eq!(added_bot["seats"][3]["botDifficulty"], "hard");

    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/lobby/bot-difficulty",
            Some(&guest_cookie),
            Some(json!({ "tableId": table_id, "seat": 2, "botDifficulty": "medium" })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/lobby/bot-difficulty",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id, "seat": 2, "botDifficulty": "impossible" })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/lobby/bot-difficulty",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id, "seat": 0, "botDifficulty": "medium" })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, updated_bot) = h
        .req(
            Method::POST,
            "/api/lobby/bot-difficulty",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id, "seat": 2, "botDifficulty": "medium" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated_bot["seats"][2]["botDifficulty"], "medium");
    assert_eq!(updated_bot["seats"][3]["botDifficulty"], "hard");

    // Clean up extra seat 3 so remaining lifecycle assertions match 3 seats
    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/lobby/remove",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id, "seat": 3 })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 6. Rotate token invalidates old token
    let (st, _, rotated) = h
        .req(
            Method::POST,
            "/api/lobby/token/rotate",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let new_token = rotated["shareToken"].as_str().unwrap().to_string();
    assert_ne!(new_token, share_token);

    let (st, _, _) = h
        .req(Method::GET, &format!("/api/table?t={share_token}"), None, None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 7. Start game -> emits GAME_STARTED + 7 CAMEL_PLACED
    let (st, _, started) = h
        .req(
            Method::POST,
            "/api/start",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(started["phase"], "playing");
    let seq_after_start = started["seq"].as_u64().unwrap();

    // 8. Optimistic concurrency check on expectedSeq
    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&host_cookie),
            Some(json!({
                "tableId": table_id,
                "expectedSeq": seq_after_start - 1,
                "action": { "type": "SHAKE" }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 9. Host takes valid action (SHAKE), then Guest takes LEG_BET
    let (st, _, after_shake) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&host_cookie),
            Some(json!({
                "tableId": table_id,
                "expectedSeq": seq_after_start,
                "action": { "type": "SHAKE" }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_shake["state"]["pyramidTicketsLeft"], 4);

    let (st, _, after_bet) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&guest_cookie),
            Some(json!({
                "action": { "type": "LEG_BET", "camelId": "blue" }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_bet["state"]["legTiles"]["blue"].as_array().unwrap().len(), 3);

    // 10. Admin replay scrubber & hash chain integrity
    let (st, _, replay_mid) = h
        .req(
            Method::GET,
            &format!("/api/admin/replay?table={table_id}&seq={seq_after_start}"),
            Some(&admin_cookie),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(replay_mid["seq"], seq_after_start);
    assert_eq!(replay_mid["state"]["pyramidTicketsLeft"], 5);

    let verified_count = h.store.verify_chain(&table_id).unwrap();
    assert_eq!(verified_count, after_bet["seq"].as_u64().unwrap());

    // 11. Multi-human game (Adam + Alex + 1 AI) MUST reject pause (canPause = false, 409)
    assert_eq!(after_bet["canPause"], false);
    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/pause",
            Some(&host_cookie),
            Some(json!({ "tableId": table_id })),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 12. Single-human game (1 human + 2 AI) CAN pause & resume
    let (st, solo_cookies, solo_created) = h
        .req(
            Method::POST,
            "/api/admin/games",
            Some(&admin_cookie),
            Some(json!({
                "label": "Solo Pause Test",
                "name": "Adam",
                "seats": 3,
                "robots": 2,
                "ttlHours": 24,
                "turnTimeoutSec": 45
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let solo_tid = solo_created["tableId"].as_str().unwrap().to_string();
    let solo_cookie = solo_cookies.join("; ");

    let (st, _, solo_started) = h
        .req(
            Method::POST,
            "/api/start",
            Some(&solo_cookie),
            Some(json!({ "tableId": solo_tid })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(solo_started["canPause"], true);
    assert_eq!(solo_started["paused"], false);
    assert!(solo_started["turnDeadline"].is_u64());

    // Pause -> paused=true, turnDeadline=null, actions rejected!
    let (st, _, paused_view) = h
        .req(
            Method::POST,
            "/api/pause",
            Some(&solo_cookie),
            Some(json!({ "tableId": solo_tid })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paused_view["paused"], true);
    assert_eq!(paused_view["state"]["paused"], true);
    assert!(paused_view["turnDeadline"].is_null());

    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&solo_cookie),
            Some(json!({ "tableId": solo_tid, "action": { "type": "SHAKE" } })),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Resume -> paused=false, turnDeadline restored, actions succeed!
    let (st, _, resumed_view) = h
        .req(
            Method::POST,
            "/api/pause",
            Some(&solo_cookie),
            Some(json!({ "tableId": solo_tid })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(resumed_view["paused"], false);
    assert!(resumed_view["turnDeadline"].is_u64());

    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&solo_cookie),
            Some(json!({ "tableId": solo_tid, "action": { "type": "SHAKE" } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 13. Admin password change invalidates old admin cookie & prunes redundant audit record
    let (st, new_admin_cookies, _) = h
        .req(
            Method::POST,
            "/api/admin/change-password",
            Some(&admin_cookie),
            Some(json!({
                "current": "super-secret-password",
                "password": "brand-new-password-99"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let new_admin_cookie = new_admin_cookies.join("; ");

    // Old admin cookie rejected now!
    let (st, _, _) = h
        .req(Method::GET, "/api/admin/games", Some(&admin_cookie), None)
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // New admin cookie works!
    let (st, _, games) = h
        .req(Method::GET, "/api/admin/games", Some(&new_admin_cookie), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(games["games"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn multi_human_same_screen_lifecycle() {
    let h = TestHarness::new();

    let (st, admin_cookies, _) = h
        .req(
            Method::POST,
            "/api/admin/setup",
            None,
            Some(json!({ "password": "super-secret-password" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let admin_cookie = admin_cookies.join("; ");

    // Create a 3-seat human table with 2 seats claimed on THIS screen (Adam + Ben) and seat 2 open
    let (st, host_cookies, created) = h
        .req(
            Method::POST,
            "/api/admin/games",
            Some(&admin_cookie),
            Some(json!({
                "label": "Pass and Play",
                "name": "Adam",
                "localPlayers": [
                    { "seat": 0, "name": "Adam" },
                    { "seat": 1, "name": "Ben" }
                ],
                "seats": 3,
                "robots": 0,
                "ttlHours": 24,
                "turnTimeoutSec": 0
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let tid = created["tableId"].as_str().unwrap().to_string();
    let tok = created["shareToken"].as_str().unwrap().to_string();
    let cookie = format!("{}; {}", admin_cookie, host_cookies.join("; "));
    assert_eq!(created["view"]["you"]["seats"].as_array().unwrap().len(), 2);
    assert_eq!(created["view"]["seats"][0]["name"], "Adam");
    assert_eq!(created["view"]["seats"][1]["name"], "Ben");
    assert_eq!(created["view"]["seats"][2]["name"], "");

    // Claim seat 2 on the same screen via POST /api/join (addLocal: true)
    let (st, _, joined3) = h
        .req(
            Method::POST,
            "/api/join",
            Some(&cookie),
            Some(json!({ "tableId": tid, "token": tok, "seat": 2, "name": "Cara", "addLocal": true })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(joined3["you"]["seats"].as_array().unwrap().len(), 3);
    assert_eq!(joined3["seats"][2]["name"], "Cara");

    // Step out of seat 2 via POST /api/lobby/unseat (SEAT_VACATED) -> seats 0 & 1 stay intact!
    let (st, _, unseated) = h
        .req(
            Method::POST,
            "/api/lobby/unseat",
            Some(&cookie),
            Some(json!({ "tableId": tid, "seat": 2 })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unseated["you"]["seats"].as_array().unwrap().len(), 2);
    assert_eq!(unseated["seats"][2]["name"], "");

    // Remove empty seat 2 so it's a pure 2-human same-screen game
    let (st, _, _) = h
        .req(
            Method::POST,
            "/api/lobby/remove",
            Some(&cookie),
            Some(json!({ "tableId": tid, "seat": 2 })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Start the race -> both Adam and Ben are human players under the same screen session
    let (st, _, started) = h
        .req(
            Method::POST,
            "/api/start",
            Some(&cookie),
            Some(json!({ "tableId": tid })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(started["state"]["players"][0]["name"], "Adam");
    assert_eq!(started["state"]["players"][0]["isAI"], false);
    assert_eq!(started["state"]["players"][1]["name"], "Ben");
    assert_eq!(started["state"]["players"][1]["isAI"], false);
    assert_eq!(started["canPause"], true);

    // Take turn 1 for Adam (seat 0), then turn 2 for Ben (seat 1) using the SAME screen cookie!
    assert_eq!(started["state"]["currentPlayerIdx"], 0);
    let (st, _, after_p1) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&cookie),
            Some(json!({ "tableId": tid, "action": { "type": "SHAKE" } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_p1["state"]["currentPlayerIdx"], 1);
    assert_eq!(after_p1["you"]["isCurrent"], true);

    let (st, _, after_p2) = h
        .req(
            Method::POST,
            "/api/action",
            Some(&cookie),
            Some(json!({ "tableId": tid, "action": { "type": "LEG_BET", "camelId": "blue" } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_p2["state"]["currentPlayerIdx"], 0);
}
