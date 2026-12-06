//! HTTP router, presence tracker, lazy bots/turn clock, long polling, SSE, and static hosting.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::{Component, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, State as AxumState};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use camelup_core::{
    action_to_event, ai_action, current_player, leg_scoring, overall_scoring, random_action,
    roll_initial_placements, validate_action, Action, BotDifficulty, GameEvent, Phase, RngSource,
    SeatKind, State, StoredEvent, AI_NAMES, SEAT_COUNT_MAX, SEAT_COUNT_MIN,
};
use rand::Rng;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};

use crate::auth::{
    check_password, cookie_values_any, format_set_cookie, is_configured, new_share_token, now_ms,
    password_fingerprint, random_hex, set_password, sign_cookie, verify_cookie, AdminCookiePayload,
    LoginRateLimiter, PlayerCookiePayload, ADMIN_COOKIE, LEGACY_ADMIN_COOKIE, LEGACY_PLAYER_COOKIE,
    MIN_PASSWORD_LENGTH, PLAYER_COOKIE,
};
use crate::store::{LoadedTable, Store};

const POLL_HOLD_MS: u64 = 25_000;
const POLL_TICK_MS: u64 = 350;
const BOT_DELAY_MS: u64 = 1_150;
const CEREMONY_BOT_DELAY_MS: u64 = 4_500;
const AWAY_BOT_DELAY_MS: u64 = 1_400;
const PRESENCE_STALE_MS: u64 = 15_000;
const HOST_GRACE_MS: u64 = 25_000;
const PLAYER_COOKIE_MAX_AGE_MS: u64 = 60 * 24 * 3600 * 1000;
const PLAYER_COOKIE_MAX_AGE_SEC: u64 = 30 * 24 * 3600;
const ADMIN_COOKIE_MAX_AGE_MS: u64 = 12 * 3600 * 1000;
const ADMIN_COOKIE_MAX_AGE_SEC: u64 = 12 * 3600;

struct ThreadRngAdapter;

impl RngSource for ThreadRngAdapter {
    fn next_f64(&mut self) -> f64 {
        rand::rng().random::<f64>()
    }
}

pub struct AppState {
    pub store: Arc<Store>,
    pub dist_dir: PathBuf,
    pub password_file: PathBuf,
    pub secret: String,
    pub started_at: u64,
    pub presence: Mutex<HashMap<String, HashMap<String, u64>>>,
    pub table_notify: Mutex<HashMap<String, Arc<Notify>>>,
    pub table_tx: Mutex<HashMap<String, broadcast::Sender<StoredEvent>>>,
    pub table_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub login_limiter: LoginRateLimiter,
}

impl AppState {
    pub fn new(
        store: Arc<Store>,
        dist_dir: PathBuf,
        password_file: PathBuf,
        secret: String,
    ) -> Self {
        AppState {
            store,
            dist_dir,
            password_file,
            secret,
            started_at: now_ms(),
            presence: Mutex::new(HashMap::new()),
            table_notify: Mutex::new(HashMap::new()),
            table_tx: Mutex::new(HashMap::new()),
            table_locks: Mutex::new(HashMap::new()),
            login_limiter: LoginRateLimiter::default(),
        }
    }

    fn table_lock(&self, table_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.table_locks.lock().unwrap();
        map.entry(table_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn notifier(&self, table_id: &str) -> Arc<Notify> {
        let mut map = self.table_notify.lock().unwrap();
        map.entry(table_id.to_string())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    fn broadcaster(&self, table_id: &str) -> broadcast::Sender<StoredEvent> {
        let mut map = self.table_tx.lock().unwrap();
        map.entry(table_id.to_string())
            .or_insert_with(|| {
                let (tx, _) = broadcast::channel(512);
                tx
            })
            .clone()
    }

    fn notify_table(&self, table_id: &str, rec: Option<&StoredEvent>) {
        self.notifier(table_id).notify_waiters();
        if let Some(ev) = rec {
            let _ = self.broadcaster(table_id).send(ev.clone());
        }
    }

    /// Appends an event to disk + SSE stream without waking long-poll waiters yet.
    /// Callers using this inside an atomic multi-event batch must notify waiters once after
    /// releasing the per-table lock.
    fn append_quiet(&self, table_id: &str, event: GameEvent, actor: &str) -> anyhow::Result<StoredEvent> {
        let rec = self.store.append(table_id, event, actor)?;
        let _ = self.broadcaster(table_id).send(rec.clone());
        Ok(rec)
    }

    fn append(&self, table_id: &str, event: GameEvent, actor: &str) -> anyhow::Result<StoredEvent> {
        let rec = self.store.append(table_id, event, actor)?;
        self.notify_table(table_id, Some(&rec));
        Ok(rec)
    }

    // -----------------------------------------------------------------------
    // Presence helpers
    // -----------------------------------------------------------------------

    fn touch(&self, table_id: &str, sid: &str) {
        if table_id.is_empty() || sid.is_empty() {
            return;
        }
        let mut map = self.presence.lock().unwrap();
        map.entry(table_id.to_string())
            .or_default()
            .insert(sid.to_string(), now_ms());
    }

    fn last_seen(&self, table_id: &str, sid: &str) -> u64 {
        self.presence
            .lock()
            .unwrap()
            .get(table_id)
            .and_then(|t| t.get(sid))
            .copied()
            .unwrap_or(0)
    }

    fn is_connected(&self, table_id: &str, sid: &str) -> bool {
        !sid.is_empty() && now_ms().saturating_sub(self.last_seen(table_id, sid)) < PRESENCE_STALE_MS
    }

    fn host_missing(&self, table_id: &str, host_sid: &str) -> bool {
        if host_sid.is_empty() {
            return false;
        }
        let seen = self.last_seen(table_id, host_sid);
        if seen > 0 {
            return now_ms().saturating_sub(seen) > PRESENCE_STALE_MS;
        }
        now_ms().saturating_sub(self.started_at) > HOST_GRACE_MS
    }

    // -----------------------------------------------------------------------
    // Session & token helpers
    // -----------------------------------------------------------------------

    fn player_session(&self, headers: &HeaderMap) -> Option<PlayerCookiePayload> {
        let cookie_hdr = headers.get(COOKIE)?.to_str().ok()?;
        for raw in cookie_values_any(cookie_hdr, &[PLAYER_COOKIE, LEGACY_PLAYER_COOKIE]) {
            if let Some((payload, _)) = verify_cookie::<PlayerCookiePayload>(
                &self.secret,
                &raw,
                Some(PLAYER_COOKIE_MAX_AGE_MS),
            ) {
                return Some(payload);
            }
        }
        None
    }

    fn admin_session(&self, headers: &HeaderMap) -> Option<AdminCookiePayload> {
        let cookie_hdr = headers.get(COOKIE)?.to_str().ok()?;
        let expected_pwf = password_fingerprint(&self.password_file);
        for raw in cookie_values_any(cookie_hdr, &[ADMIN_COOKIE, LEGACY_ADMIN_COOKIE]) {
            if let Some((payload, _)) = verify_cookie::<AdminCookiePayload>(
                &self.secret,
                &raw,
                Some(ADMIN_COOKIE_MAX_AGE_MS),
            ) {
                if payload.admin && payload.pwf == expected_pwf {
                    return Some(payload);
                }
            }
        }
        None
    }

    fn is_revoked_session(&self, sess: &PlayerCookiePayload, table_id: Option<&str>) -> bool {
        let tid = table_id.unwrap_or(&sess.table_id);
        let Some(st) = self.store.state(tid) else {
            return false;
        };
        if st.token_revoked {
            return true;
        }
        st.revoked_sids.iter().any(|s| s == &sess.sid)
    }

    fn resolve_target_table(
        &self,
        headers: &HeaderMap,
        query: &HashMap<String, String>,
        body: Option<&Value>,
    ) -> (Option<String>, String) {
        let raw_tok = sanitize_token(
            body.and_then(|b| b.get("token").and_then(Value::as_str))
                .or_else(|| query.get("t").map(String::as_str))
                .unwrap_or(""),
        );
        if !raw_tok.is_empty() {
            if let Some((_, rec)) = self.store.resolve_token(&raw_tok) {
                return (Some(rec.table_id), raw_tok);
            }
            return (None, raw_tok);
        }
        if let Some(tid) = body
            .and_then(|b| b.get("tableId").and_then(Value::as_str))
            .or_else(|| query.get("table").map(String::as_str))
            .filter(|s| !s.is_empty())
        {
            return (Some(tid.to_string()), String::new());
        }
        if let Some(sess) = self.player_session(headers) {
            if !sess.table_id.is_empty() {
                return (Some(sess.table_id), String::new());
            }
        }
        (None, String::new())
    }

    // -----------------------------------------------------------------------
    // Game flow, presence transfer, turn clock & bots
    // -----------------------------------------------------------------------

    fn start_round(&self, table_id: &str) -> Result<(), String> {
        let lock = self.table_lock(table_id);
        let res = {
            let _guard = lock.lock().unwrap();
            let Some(d) = self.store.load(table_id) else {
                return Err("Table not found.".to_string());
            };
            if d.state.phase != Phase::Lobby {
                return Err("The race is already running.".to_string());
            }
            let mut roster = d.state.seats.clone();
            roster.sort_by_key(|s| s.seat);
            if roster.len() < SEAT_COUNT_MIN {
                return Err(format!(
                    "Add at least {SEAT_COUNT_MIN} seats (players and robots)."
                ));
            }

            let mut used_names: HashSet<String> = roster
                .iter()
                .filter(|r| r.kind == SeatKind::Ai && !r.name.is_empty())
                .map(|r| r.name.clone())
                .collect();

            let mut players = Vec::with_capacity(roster.len());
            for row in &roster {
                if row.kind == SeatKind::Human {
                    if let Some(sid) = &row.sid {
                        players.push(json!({
                            "pid": row.pid.clone().unwrap_or_else(|| format!("p-{}", row.seat)),
                            "sid": sid,
                            "name": row.name,
                            "seat": row.seat,
                            "isAI": false
                        }));
                        continue;
                    }
                }
                let name = if row.kind == SeatKind::Ai && !row.name.is_empty() {
                    row.name.clone()
                } else {
                    let fresh = AI_NAMES
                        .iter()
                        .find(|&&n| !used_names.contains(n))
                        .map(|&n| n.to_string())
                        .unwrap_or_else(|| format!("Bot {}", row.seat + 1));
                    used_names.insert(fresh.clone());
                    fresh
                };
                let bot_diff = row.bot_difficulty.unwrap_or(d.state.bot_difficulty);
                players.push(json!({
                    "pid": format!("ai-{table_id}-{}", row.seat),
                    "sid": format!("bot-{table_id}-{}", row.seat),
                    "name": name,
                    "seat": row.seat,
                    "isAI": true,
                    "botDifficulty": bot_diff
                }));
            }

            let empty_stacks: Vec<Vec<String>> = vec![Vec::new(); 16];
            self.append_quiet(
                table_id,
                GameEvent::new(
                    "GAME_STARTED",
                    json!({
                        "players": players,
                        "initialStacks": empty_stacks,
                        "firstPlayerIdx": 0
                    }),
                ),
                "system",
            )
            .map_err(|e| e.to_string())?;

            let mut rng = ThreadRngAdapter;
            for placement in roll_initial_placements(&mut rng) {
                self.append_quiet(
                    table_id,
                    GameEvent::new(
                        "CAMEL_PLACED",
                        serde_json::to_value(placement).unwrap_or_default(),
                    ),
                    "system",
                )
                .map_err(|e| e.to_string())?;
            }
            self.post_process_locked(table_id);
            Ok(())
        };
        if res.is_ok() {
            self.notifier(table_id).notify_waiters();
        }
        res
    }

    fn post_process_locked(&self, table_id: &str) -> bool {
        let Some(st) = self.store.state(table_id) else {
            return false;
        };
        if st.phase != Phase::Playing {
            return false;
        }

        if st.race_finished {
            let leg_part = leg_scoring(&st, st.leg, "finish");
            let _ = self.append_quiet(
                table_id,
                GameEvent::new(
                    "LEG_SCORED",
                    json!({
                        "legNumber": st.leg,
                        "endedBy": "finish",
                        "order": leg_part.order,
                        "payouts": leg_part.payouts,
                        "breakdown": leg_part.breakdown,
                        "lines": leg_part.lines,
                    }),
                ),
                "system",
            );

            let Some(st2) = self.store.state(table_id) else {
                return true;
            };
            let standings = st2.standings();
            let winner = st2
                .winner_camel_id
                .or_else(|| standings.first().map(|s| s.id))
                .unwrap_or(camelup_core::CamelColor::Blue);
            let loser = standings
                .last()
                .map(|s| s.id)
                .unwrap_or(camelup_core::CamelColor::Red);
            let overall = overall_scoring(&st2, winner, loser);
            let mut combined_lines = leg_part.lines;
            combined_lines.extend(overall.lines);
            let _ = self.append_quiet(
                table_id,
                GameEvent::new(
                    "RACE_SCORED",
                    json!({
                        "winner": winner,
                        "loser": loser,
                        "order": standings.iter().map(|s| s.id).collect::<Vec<_>>(),
                        "payouts": overall.payouts,
                        "breakdown": overall.breakdown,
                        "lines": combined_lines,
                        "finalStandings": overall.final_standings,
                    }),
                ),
                "system",
            );
            return true;
        }

        if st.pyramid_tickets_left == 0 && !st.race_finished {
            let leg_part = leg_scoring(&st, st.leg, "tickets");
            let _ = self.append_quiet(
                table_id,
                GameEvent::new(
                    "LEG_SCORED",
                    json!({
                        "legNumber": st.leg,
                        "endedBy": "tickets",
                        "order": leg_part.order,
                        "payouts": leg_part.payouts,
                        "breakdown": leg_part.breakdown,
                        "lines": leg_part.lines,
                    }),
                ),
                "system",
            );
            let next_leg = st.leg + 1;
            let first_idx = if st.players.is_empty() {
                0
            } else {
                (st.leg as usize) % st.players.len()
            };
            let _ = self.append_quiet(
                table_id,
                GameEvent::new(
                    "LEG_STARTED",
                    json!({
                        "legNumber": next_leg,
                        "firstPlayerIdx": first_idx,
                    }),
                ),
                "system",
            );
            return true;
        }
        false
    }

    fn advance_presence_locked(&self, table_id: &str) -> bool {
        let Some(d) = self.store.load(table_id) else {
            return false;
        };
        let Some(host_sid) = d.state.host_sid.as_deref() else {
            return false;
        };
        if !self.host_missing(table_id, host_sid) {
            return false;
        }
        let next = d.state.seats.iter().find(|row| {
            row.kind == SeatKind::Human
                && row
                    .sid
                    .as_deref()
                    .map(|s| s != host_sid && self.is_connected(table_id, s))
                    .unwrap_or(false)
        });
        let Some(next) = next else {
            return false;
        };
        let _ = self.append_quiet(
            table_id,
            GameEvent::new(
                "HOST_TRANSFERRED",
                json!({
                    "fromSid": host_sid,
                    "toSid": next.sid,
                    "seat": next.seat,
                }),
            ),
            "system",
        );
        true
    }

    fn advance_clock_locked(&self, table_id: &str) -> bool {
        let Some(d) = self.store.load(table_id) else {
            return false;
        };
        if d.state.phase != Phase::Playing || d.state.game_over || d.state.paused {
            return false;
        }
        let Some(cur) = current_player(&d.state).cloned() else {
            return false;
        };
        if cur.is_ai {
            return false;
        }

        let elapsed = now_ms().saturating_sub(d.last_ts);
        let away = !cur.sid.is_empty() && !self.is_connected(table_id, &cur.sid);
        let mut rng = ThreadRngAdapter;

        if away {
            if elapsed < AWAY_BOT_DELAY_MS {
                return false;
            }
            let _ = self.append_quiet(
                table_id,
                GameEvent::new("AUTO_MOVED", json!({ "playerId": cur.id })),
                "clock",
            );
            let Some(fresh) = self.store.load(table_id) else {
                return true;
            };
            let mut act = ai_action(&fresh.state, &mut rng);
            if validate_action(&fresh.state, &act, &cur.id).is_err() {
                act = random_action(&fresh.state, &mut rng).unwrap_or(Action::Shake);
            }
            if let Some(ev) = action_to_event(&fresh.state, &act, &cur.id, &mut rng) {
                let _ = self.append_quiet(table_id, ev, "clock");
                self.post_process_locked(table_id);
                return true;
            }
            return true;
        }

        let timeout = d.state.turn_timeout_sec as u64;
        if timeout == 0 || elapsed < timeout * 1000 {
            return false;
        }
        let _ = self.append_quiet(
            table_id,
            GameEvent::new("TURN_TIMED_OUT", json!({ "playerId": cur.id })),
            "clock",
        );
        let Some(fresh) = self.store.load(table_id) else {
            return true;
        };
        let act = random_action(&fresh.state, &mut rng).unwrap_or(Action::Shake);
        if let Some(ev) = action_to_event(&fresh.state, &act, &cur.id, &mut rng) {
            let _ = self.append_quiet(table_id, ev, "clock");
            self.post_process_locked(table_id);
            return true;
        }
        true
    }

    fn advance_bots_locked(&self, table_id: &str) -> bool {
        let Some(d) = self.store.load(table_id) else {
            return false;
        };
        if d.state.phase != Phase::Playing || d.state.game_over || d.state.paused {
            return false;
        }
        let Some(cur) = current_player(&d.state).cloned() else {
            return false;
        };
        if !cur.is_ai {
            return false;
        }
        let last_type = d
            .recent_events
            .last()
            .map(|e| e.event.event_type.as_str())
            .unwrap_or("");
        let min_delay = if last_type == "CAMEL_PLACED" || last_type == "LEG_STARTED" {
            CEREMONY_BOT_DELAY_MS
        } else {
            BOT_DELAY_MS
        };
        if now_ms().saturating_sub(d.last_ts) < min_delay {
            return false;
        }
        let mut rng = ThreadRngAdapter;
        let mut act = ai_action(&d.state, &mut rng);
        if validate_action(&d.state, &act, &cur.id).is_err() {
            act = Action::Shake;
        }
        if let Some(ev) = action_to_event(&d.state, &act, &cur.id, &mut rng) {
            let _ = self.append_quiet(table_id, ev, &cur.id);
            self.post_process_locked(table_id);
            return true;
        }
        false
    }

    fn advance_all_locked(&self, table_id: &str) -> bool {
        let mut changed = false;
        if self.advance_presence_locked(table_id) {
            changed = true;
        }
        if self.advance_clock_locked(table_id) {
            changed = true;
        }
        if self.advance_bots_locked(table_id) {
            changed = true;
        }
        changed
    }

    fn do_player_action_atomic(
        &self,
        table_id: &str,
        sid: &str,
        admin: bool,
        expected_seq: Option<u64>,
        action: &Action,
    ) -> Result<Value, (StatusCode, Value)> {
        let lock = self.table_lock(table_id);
        let result = {
            let _guard = lock.lock().unwrap();
            let Some(d) = self.store.load(table_id) else {
                return Err((StatusCode::NOT_FOUND, json!({ "error": "Table not found." })));
            };
            if let Some(exp) = expected_seq {
                if exp != d.seq {
                    return Err((
                        StatusCode::CONFLICT,
                        json!({ "error": "The table moved on — refreshing.", "seq": d.seq }),
                    ));
                }
            }
            let Some(cur) = current_player(&d.state) else {
                return Err((
                    StatusCode::CONFLICT,
                    json!({ "error": "There is no turn to take.", "seq": d.seq }),
                ));
            };
            if cur.is_ai {
                return Err((
                    StatusCode::CONFLICT,
                    json!({ "error": "The computer is playing. Wait for your seat.", "seq": d.seq }),
                ));
            }
            if cur.sid != sid {
                return Err((
                    StatusCode::CONFLICT,
                    json!({ "error": "It is not your turn.", "seq": d.seq }),
                ));
            }
            if let Err(err) = validate_action(&d.state, action, &cur.id) {
                return Err((
                    StatusCode::CONFLICT,
                    json!({ "error": err, "seq": d.seq }),
                ));
            }
            let mut rng = ThreadRngAdapter;
            let Some(ev) = action_to_event(&d.state, action, &cur.id, &mut rng) else {
                return Err((
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "Unsupported action.", "seq": d.seq }),
                ));
            };
            self.append_quiet(table_id, ev, &cur.id).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": e.to_string() }),
                )
            })?;
            self.post_process_locked(table_id);
            Ok(self
                .view_for_since(table_id, Some(sid), admin, expected_seq)
                .unwrap_or(json!({})))
        };
        if result.is_ok() {
            self.notifier(table_id).notify_waiters();
        }
        result
    }

    fn view_for(&self, table_id: &str, sid: Option<&str>, is_admin: bool) -> Option<Value> {
        self.view_for_since(table_id, sid, is_admin, None)
    }

    fn view_for_since(
        &self,
        table_id: &str,
        sid: Option<&str>,
        is_admin: bool,
        since: Option<u64>,
    ) -> Option<Value> {
        let d = self.store.load(table_id)?;
        Some(self.view_for_loaded(table_id, &d, sid, is_admin, since))
    }

    fn view_for_loaded(
        &self,
        table_id: &str,
        d: &LoadedTable,
        sid: Option<&str>,
        is_admin: bool,
        since: Option<u64>,
    ) -> Value {
        let st = &d.state;
        let my_seats: Vec<_> = sid
            .map(|s| {
                st.seats
                    .iter()
                    .filter(|row| row.sid.as_deref() == Some(s))
                    .collect()
            })
            .unwrap_or_default();
        let my_players: Vec<_> = sid
            .map(|s| st.players.iter().filter(|p| p.sid == s).collect())
            .unwrap_or_default();
        let cur = current_player(st);
        let token_active = is_token_active(st).is_ok();
        let turn_deadline = if st.phase == Phase::Playing && !st.paused && st.turn_timeout_sec > 0 {
            let base = if d.last_ts > 0 { d.last_ts } else { now_ms() };
            Some(base + (st.turn_timeout_sec as u64) * 1000)
        } else {
            None
        };
        let human_sids: HashSet<&str> = st
            .players
            .iter()
            .filter(|p| !p.is_ai && !p.sid.is_empty())
            .map(|p| p.sid.as_str())
            .collect();
        let solo_sid = if human_sids.len() == 1 {
            human_sids.iter().next().copied()
        } else {
            None
        };
        let can_pause = st.phase == Phase::Playing
            && !st.game_over
            && !st.race_finished
            && solo_sid.is_some()
            && (is_admin || is_host(st, sid) || sid == solo_sid);

        let min_seq = since.unwrap_or(0);
        let recent_events: Vec<Value> = d
            .recent_events
            .iter()
            .filter(|rec| rec.seq > min_seq)
            .map(|rec| {
                json!({
                    "seq": rec.seq,
                    "ts": rec.ts,
                    "type": rec.event.event_type,
                    "payload": rec.event.payload,
                })
            })
            .collect();

        let seats_json: Vec<Value> = st
            .seats
            .iter()
            .map(|row| {
                let connected = row
                    .sid
                    .as_deref()
                    .map(|s| self.is_connected(table_id, s))
                    .unwrap_or(false);
                json!({
                    "seat": row.seat,
                    "kind": row.kind,
                    "sid": row.sid,
                    "pid": row.pid,
                    "name": row.name,
                    "botDifficulty": if row.kind == SeatKind::Ai { Some(row.bot_difficulty.unwrap_or(st.bot_difficulty)) } else { None },
                    "connected": connected,
                })
            })
            .collect();

        let players_json: Vec<Value> = st
            .players
            .iter()
            .map(|pl| {
                let connected = if pl.is_ai {
                    true
                } else {
                    self.is_connected(table_id, &pl.sid)
                };
                let mut val = serde_json::to_value(pl).unwrap_or(json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("connected".to_string(), Value::Bool(connected));
                }
                val
            })
            .collect();

        let first_seat = my_seats
            .first()
            .map(|s| s.seat)
            .or_else(|| my_players.first().map(|p| p.seat));
        let first_name = my_seats
            .first()
            .map(|s| s.name.as_str())
            .or_else(|| my_players.first().map(|p| p.name.as_str()));

        json!({
            "tableId": table_id,
            "label": st.label,
            "seq": d.seq,
            "phase": st.phase,
            "shareToken": st.share_token,
            "tokenExpiresAt": st.token_expires_at,
            "tokenRevoked": st.token_revoked,
            "tokenActive": token_active,
            "paused": st.paused,
            "canPause": can_pause,
            "turnDeadline": turn_deadline,
            "state": st,
            "recentEvents": recent_events,
            "seats": seats_json,
            "players": players_json,
            "you": {
                "sid": sid,
                "isAdmin": is_admin,
                "spectating": my_seats.is_empty() && my_players.is_empty(),
                "seats": my_seats.iter().map(|s| json!({ "seat": s.seat, "name": s.name, "pid": s.pid })).collect::<Vec<_>>(),
                "seat": first_seat,
                "name": first_name,
                "isHost": is_host(st, sid) || is_admin,
                "isPlayer": !my_players.is_empty(),
                "isCurrent": cur.map(|c| sid == Some(c.sid.as_str())).unwrap_or(false),
            }
        })
    }

    fn public_table_info(
        &self,
        table_id: &str,
        d: &LoadedTable,
        sess: Option<&PlayerCookiePayload>,
    ) -> Value {
        let st = &d.state;
        let my_seats: Vec<usize> = sess
            .map(|s| {
                st.seats
                    .iter()
                    .filter(|r| r.sid.as_deref() == Some(s.sid.as_str()))
                    .map(|r| r.seat)
                    .collect()
            })
            .unwrap_or_default();
        let seats: Vec<Value> = st
            .seats
            .iter()
            .map(|row| {
                let connected = row
                    .sid
                    .as_deref()
                    .map(|s| self.is_connected(table_id, s))
                    .unwrap_or(false);
                json!({
                    "seat": row.seat,
                    "kind": row.kind,
                    "name": if row.kind == SeatKind::Human && row.sid.is_none() { "" } else { row.name.as_str() },
                    "botDifficulty": if row.kind == SeatKind::Ai { Some(row.bot_difficulty.unwrap_or(st.bot_difficulty)) } else { None },
                    "mine": sess.map(|s| row.sid.as_deref() == Some(s.sid.as_str())).unwrap_or(false),
                    "isHost": row.kind == SeatKind::Human && row.sid.is_some() && row.sid == st.host_sid,
                    "connected": connected,
                })
            })
            .collect();
        json!({
            "exists": true,
            "valid": true,
            "tableId": table_id,
            "seq": d.seq,
            "label": st.label,
            "shareToken": st.share_token,
            "phase": st.phase,
            "round": st.round,
            "seatCount": st.seat_count,
            "aiCount": st.ai_count,
            "turnTimeoutSec": st.turn_timeout_sec,
            "botDifficulty": st.bot_difficulty,
            "tokenExpiresAt": st.token_expires_at,
            "hostSid": st.host_sid,
            "mySeats": my_seats,
            "seats": seats,
        })
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/table", get(get_table))
        .route("/api/house", get(get_table))
        .route("/api/table/poll", get(poll_table))
        .route("/api/join", post(join_table))
        .route("/api/lobby/seat", post(lobby_add_seat))
        .route("/api/lobby/remove", post(lobby_remove_seat))
        .route("/api/lobby/token/rotate", post(lobby_rotate_token))
        .route("/api/lobby/token/revoke", post(lobby_revoke_token))
        .route("/api/lobby/timer", post(lobby_set_timer))
        .route("/api/lobby/bot-difficulty", post(lobby_set_bot_difficulty))
        .route("/api/lobby/rename", post(lobby_rename))
        .route("/api/lobby/unseat", post(lobby_unseat_player))
        .route("/api/lobby/revoke", post(lobby_revoke_player))
        .route("/api/heartbeat", post(heartbeat))
        .route("/api/state", get(get_state))
        .route("/api/poll", get(poll_state))
        .route("/api/stream", get(stream_events))
        .route("/api/start", post(start_game))
        .route("/api/action", post(submit_action))
        .route("/api/pause", post(toggle_pause))
        .route("/api/reset", post(reset_round))
        .route("/api/game/events", get(get_game_events))
        .route("/api/admin/status", get(admin_status))
        .route("/api/admin/setup", post(admin_setup))
        .route("/api/admin/login", post(admin_login))
        .route("/api/admin/change-password", post(admin_change_password))
        .route("/api/admin/logout", post(admin_logout))
        .route(
            "/api/admin/games",
            get(admin_list_games)
                .post(admin_create_game)
                .delete(admin_delete_game),
        )
        .route(
            "/api/admin/game",
            post(admin_create_game).delete(admin_delete_game),
        )
        .route("/api/admin/replay", get(admin_replay))
        .route("/api/admin/important-events", get(admin_important_events))
        .route("/api/admin/events", get(admin_events))
        .route("/favicon.ico", get(serve_favicon))
        .route("/", get(serve_index))
        .route("/{*path}", get(serve_static))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Utility helpers
// ---------------------------------------------------------------------------

fn json_resp(status: StatusCode, body: Value) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Body::from(bytes))
        .unwrap()
}

fn json_with_cookies(status: StatusCode, body: Value, cookies: &[String]) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff");
    for c in cookies {
        if let Ok(hv) = HeaderValue::from_str(c) {
            builder = builder.header(SET_COOKIE, hv);
        }
    }
    builder.body(Body::from(bytes)).unwrap()
}

fn is_secure(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim() == "https")
        .unwrap_or(false)
}

fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

fn sanitize_token(raw: &str) -> String {
    raw.trim()
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(16)
        .collect()
}

fn sanitize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(16)
        .collect()
}

fn sanitize_label(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(32)
        .collect()
}

fn is_host(state: &State, sid: Option<&str>) -> bool {
    match (sid, state.host_sid.as_deref()) {
        (Some(s), Some(h)) => !s.is_empty() && s == h,
        _ => false,
    }
}

fn is_token_active(st: &State) -> Result<(), &'static str> {
    if st.token_revoked {
        return Err("This invitation link has been revoked by the admin.");
    }
    if st.token_expires_at > 0 && now_ms() > st.token_expires_at {
        return Err("This invitation link has expired.");
    }
    Ok(())
}

fn open_seats(st: &State) -> Vec<usize> {
    let mut out: Vec<usize> = st
        .seats
        .iter()
        .filter(|r| r.kind == SeatKind::Human && r.sid.is_none())
        .map(|r| r.seat)
        .collect();
    out.sort();
    out
}

fn next_free_seat(st: &State) -> usize {
    let taken: HashSet<usize> = st.seats.iter().map(|r| r.seat).collect();
    (0..).find(|i| !taken.contains(i)).unwrap_or(0)
}

fn parse_body(body: axum::body::Bytes) -> Result<Value, Response> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&body)
        .map_err(|_| json_resp(StatusCode::BAD_REQUEST, json!({ "error": "invalid JSON" })))
}

fn make_player_cookies(secret: &str, sid: &str, table_id: &str, secure: bool) -> Vec<String> {
    let signed = sign_cookie(
        secret,
        &PlayerCookiePayload {
            sid: sid.to_string(),
            table_id: table_id.to_string(),
            iat: now_ms(),
        },
    );
    vec![format_set_cookie(
        PLAYER_COOKIE,
        &signed,
        PLAYER_COOKIE_MAX_AGE_SEC,
        secure,
    )]
}

fn make_admin_cookies(secret: &str, pwf: String, secure: bool) -> Vec<String> {
    let signed = sign_cookie(
        secret,
        &AdminCookiePayload {
            admin: true,
            pwf,
            iat: now_ms(),
        },
    );
    vec![format_set_cookie(
        ADMIN_COOKIE,
        &signed,
        ADMIN_COOKIE_MAX_AGE_SEC,
        secure,
    )]
}

// ---------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------

async fn health(AxumState(app): AxumState<Arc<AppState>>) -> Response {
    json_resp(
        StatusCode::OK,
        json!({
            "ok": true,
            "tables": app.store.tables().len(),
            "seq": Value::Null,
        }),
    )
}

async fn get_table(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    handle_table_query(app, headers, query, false).await
}

async fn poll_table(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    handle_table_query(app, headers, query, true).await
}

async fn handle_table_query(
    app: Arc<AppState>,
    headers: HeaderMap,
    query: HashMap<String, String>,
    is_poll: bool,
) -> Response {
    let raw_tok = sanitize_token(query.get("t").map(String::as_str).unwrap_or(""));
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers);

    let table_id = if !raw_tok.is_empty() {
        let Some((_, rec)) = app.store.resolve_token(&raw_tok) else {
            return json_resp(
                StatusCode::NOT_FOUND,
                json!({ "exists": false, "valid": false, "error": "Invalid invitation link." }),
            );
        };
        rec.table_id
    } else if let Some(tid) = query.get("table").filter(|s| !s.is_empty() && admin.is_some()) {
        tid.clone()
    } else if let Some(ref s) = sess {
        if !s.table_id.is_empty() {
            s.table_id.clone()
        } else {
            let count = app.store.tables().len();
            return if count == 0 {
                json_resp(StatusCode::OK, json!({ "exists": false, "valid": false }))
            } else {
                json_resp(
                    StatusCode::OK,
                    json!({ "exists": true, "requiresToken": true, "gameCount": count }),
                )
            };
        }
    } else {
        let count = app.store.tables().len();
        return if count == 0 {
            json_resp(StatusCode::OK, json!({ "exists": false, "valid": false }))
        } else {
            json_resp(
                StatusCode::OK,
                json!({ "exists": true, "requiresToken": true, "gameCount": count }),
            )
        };
    };

    let validate_loaded = || -> Result<LoadedTable, Response> {
        let Some(d) = app.store.load(&table_id) else {
            return Err(json_resp(
                StatusCode::NOT_FOUND,
                json!({ "exists": false, "valid": false, "error": "Table no longer exists." }),
            ));
        };
        if let Err(reason) = is_token_active(&d.state) {
            return Err(json_resp(
                StatusCode::FORBIDDEN,
                json!({
                    "exists": true,
                    "valid": false,
                    "error": reason,
                    "revoked": d.state.token_revoked,
                    "expired": !d.state.token_revoked,
                }),
            ));
        }
        if !raw_tok.is_empty() {
            if let Some(ref cur_tok) = d.state.share_token {
                if cur_tok != &raw_tok {
                    return Err(json_resp(
                        StatusCode::FORBIDDEN,
                        json!({
                            "exists": true,
                            "valid": false,
                            "error": "This invitation link has been rotated. Ask the host for the new link."
                        }),
                    ));
                }
            }
        }
        Ok(d)
    };

    if is_poll {
        let since: u64 = query
            .get("since")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let deadline = now_ms() + POLL_HOLD_MS;
        let notify = app.notifier(&table_id);
        loop {
            let notified = notify.notified();
            let d = match validate_loaded() {
                Ok(d) => d,
                Err(resp) => return resp,
            };
            if d.seq != since || now_ms() >= deadline {
                let mut info = app.public_table_info(&table_id, &d, sess.as_ref());
                if let Some(obj) = info.as_object_mut() {
                    obj.insert("polled".to_string(), Value::Bool(true));
                }
                return json_resp(StatusCode::OK, info);
            }
            let rem = deadline.saturating_sub(now_ms()).max(50);
            let _ = tokio::time::timeout(Duration::from_millis(rem), notified).await;
        }
    }

    match validate_loaded() {
        Ok(d) => json_resp(
            StatusCode::OK,
            app.public_table_info(&table_id, &d, sess.as_ref()),
        ),
        Err(resp) => resp,
    }
}

async fn join_table(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut name = sanitize_name(body.get("name").and_then(Value::as_str).unwrap_or(""));
    if name.is_empty() {
        name = "Explorer".to_string();
    }
    let existing = app.player_session(&headers);
    let sid = existing
        .as_ref()
        .map(|s| s.sid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| random_hex(9));
    let admin = app.admin_session(&headers).is_some();
    let secure = is_secure(&headers);

    let (target_tid, provided_tok) = app.resolve_target_table(&headers, &query, Some(&body));
    let Some(table_id) = target_tid else {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Valid invitation link required (?t=CML-XXXX-XXXX)." }),
        );
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let st = &d.state;

    if let Err(reason) = is_token_active(st) {
        if !admin {
            return json_resp(StatusCode::FORBIDDEN, json!({ "error": reason }));
        }
    }
    if st.revoked_sids.iter().any(|s| s == &sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Your access to this table was revoked." }),
        );
    }

    let mine_count = st
        .seats
        .iter()
        .filter(|r| r.sid.as_deref() == Some(sid.as_str()))
        .count();
    let invited = st.share_token.is_none()
        || st.share_token.as_deref() == Some(provided_tok.as_str())
        || admin;
    if mine_count == 0 && !invited {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "This invitation link is not valid or has been rotated." }),
        );
    }

    let cookies = make_player_cookies(&app.secret, &sid, &table_id, secure);

    // Mid-race or finished: resume if seated, else spectate
    if st.phase != Phase::Lobby {
        app.touch(&table_id, &sid);
        let mut view = app.view_for(&table_id, Some(&sid), admin).unwrap_or(json!({}));
        if let Some(obj) = view.as_object_mut() {
            if mine_count > 0 {
                obj.insert("resumed".to_string(), Value::Bool(true));
            } else {
                obj.insert("spectating".to_string(), Value::Bool(true));
            }
        }
        return json_with_cookies(StatusCode::OK, view, &cookies);
    }

    if body.get("spectate").and_then(Value::as_bool).unwrap_or(false) {
        app.touch(&table_id, &sid);
        let mut view = app.view_for(&table_id, Some(&sid), admin).unwrap_or(json!({}));
        if let Some(obj) = view.as_object_mut() {
            obj.insert("spectating".to_string(), Value::Bool(true));
        }
        return json_with_cookies(StatusCode::OK, view, &cookies);
    }

    let wanted = body.get("seat").and_then(|v| {
        if v.is_null() || v.as_str() == Some("") {
            None
        } else {
            v.as_u64()
                .map(|n| n as usize)
                .or_else(|| v.as_str().and_then(|s| s.parse::<usize>().ok()))
        }
    });
    let add_local = body.get("addLocal").and_then(Value::as_bool).unwrap_or(false);

    if wanted.is_none() && mine_count > 0 && !add_local {
        app.touch(&table_id, &sid);
        let mut view = app.view_for(&table_id, Some(&sid), admin).unwrap_or(json!({}));
        if let Some(obj) = view.as_object_mut() {
            obj.insert("resumed".to_string(), Value::Bool(true));
        }
        return json_with_cookies(StatusCode::OK, view, &cookies);
    }

    let open = open_seats(st);
    if open.is_empty() {
        app.touch(&table_id, &sid);
        let mut view = app.view_for(&table_id, Some(&sid), admin).unwrap_or(json!({}));
        if let Some(obj) = view.as_object_mut() {
            obj.insert("spectating".to_string(), Value::Bool(true));
        }
        return json_with_cookies(StatusCode::OK, view, &cookies);
    }

    let chosen_seat = match wanted {
        Some(w) => {
            if !open.contains(&w) {
                return json_resp(
                    StatusCode::CONFLICT,
                    json!({ "error": "That character is already taken — pick another." }),
                );
            }
            w
        }
        None => open[0],
    };

    let pid = format!("p-{chosen_seat}-{}", random_hex(3));
    if let Err(e) = app.append(
        &table_id,
        GameEvent::new(
            "PLAYER_JOINED",
            json!({ "seat": chosen_seat, "sid": sid, "pid": pid, "name": name }),
        ),
        &sid,
    ) {
        return json_resp(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e.to_string() }));
    }
    app.touch(&table_id, &sid);
    let mut view = app.view_for(&table_id, Some(&sid), admin).unwrap_or(json!({}));
    if let Some(obj) = view.as_object_mut() {
        obj.insert("joined".to_string(), Value::Bool(true));
    }
    json_with_cookies(StatusCode::OK, view, &cookies)
}

async fn lobby_add_seat(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can change the table." }),
        );
    }
    if d.state.phase != Phase::Lobby {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "The race is already running." }),
        );
    }
    if d.state.seats.len() >= SEAT_COUNT_MAX {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": format!("Maximum {SEAT_COUNT_MAX} seats.") }),
        );
    }
    let kind = if body.get("kind").and_then(Value::as_str) == Some("ai") {
        "ai"
    } else {
        "human"
    };
    let seat = next_free_seat(&d.state);
    let name = if kind == "ai" {
        let used: HashSet<&str> = d
            .state
            .seats
            .iter()
            .filter(|r| r.kind == SeatKind::Ai)
            .map(|r| r.name.as_str())
            .collect();
        AI_NAMES
            .iter()
            .find(|&&n| !used.contains(n))
            .map(|&n| n.to_string())
            .unwrap_or_else(|| format!("Computer {}", seat + 1))
    } else {
        String::new()
    };
    let payload = if kind == "ai" {
        let level = body
            .get("botDifficulty")
            .and_then(Value::as_str)
            .and_then(BotDifficulty::from_str_lossy)
            .unwrap_or(d.state.bot_difficulty);
        json!({ "seat": seat, "kind": kind, "name": name, "botDifficulty": level })
    } else {
        json!({ "seat": seat, "kind": kind, "name": name })
    };
    let _ = app.append(
        &table_id,
        GameEvent::new("SEAT_ADDED", payload),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_remove_seat(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can change the table." }),
        );
    }
    if d.state.phase != Phase::Lobby {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "The race is already running." }),
        );
    }
    let seat = body.get("seat").and_then(Value::as_u64).unwrap_or(usize::MAX as u64) as usize;
    let Some(row) = d.state.seats.iter().find(|s| s.seat == seat) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "No such seat." }));
    };
    if row.sid.is_some() {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "That seat has a player in it — revoke instead." }),
        );
    }
    let _ = app.append(
        &table_id,
        GameEvent::new("SEAT_REMOVED", json!({ "seat": seat })),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_rotate_token(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can issue a new link." }),
        );
    }
    let share_token = new_share_token();
    let token_expires_at = match body.get("ttlHours").and_then(Value::as_f64) {
        None => d.state.token_expires_at,
        Some(h) if h > 0.0 => now_ms() + (h * 3600.0 * 1000.0) as u64,
        Some(_) => 0,
    };
    app.store.mark_table_tokens_revoked(&table_id, Some(&share_token));
    let _ = app.append(
        &table_id,
        GameEvent::new(
            "TOKEN_ROTATED",
            json!({ "shareToken": share_token, "tokenExpiresAt": token_expires_at }),
        ),
        sid.unwrap_or("admin"),
    );
    let _ = app.store.audit(
        "TOKEN_ROTATED",
        json!({ "tableId": table_id, "label": d.state.label, "expiresAt": token_expires_at }),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_revoke_token(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host or admin can revoke the link." }),
        );
    }
    app.store.mark_table_tokens_revoked(&table_id, None);
    let _ = app.append(
        &table_id,
        GameEvent::new("TOKEN_REVOKED", json!({})),
        sid.unwrap_or("admin"),
    );
    let _ = app
        .store
        .audit("TOKEN_REVOKED", json!({ "tableId": table_id, "label": d.state.label }));
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_set_timer(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can change the timer." }),
        );
    }
    if d.state.phase != Phase::Lobby {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Set the timer before the race starts." }),
        );
    }
    let seconds = body
        .get("seconds")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(600);
    let _ = app.append(
        &table_id,
        GameEvent::new("TURN_TIMER_SET", json!({ "seconds": seconds })),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_set_bot_difficulty(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can change the bot level." }),
        );
    }
    if d.state.phase == Phase::Playing {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Set the bot level before the race starts." }),
        );
    }
    let Some(level) = body
        .get("botDifficulty")
        .and_then(Value::as_str)
        .and_then(BotDifficulty::from_str_lossy)
    else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid bot level (expected easy, medium, or hard)." }),
        );
    };
    let event_payload = if let Some(seat) = body.get("seat").and_then(Value::as_u64).map(|v| v as usize) {
        let is_ai_seat = d
            .state
            .seats
            .iter()
            .any(|s| s.seat == seat && s.kind == SeatKind::Ai);
        if !is_ai_seat {
            return json_resp(
                StatusCode::BAD_REQUEST,
                json!({ "error": "That seat is not a robot." }),
            );
        }
        json!({ "seat": seat, "botDifficulty": level })
    } else {
        json!({ "botDifficulty": level })
    };
    let _ = app.append(
        &table_id,
        GameEvent::new("BOT_DIFFICULTY_SET", event_payload),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_rename(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if sess.is_none() && !admin {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    }
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let seat = body.get("seat").and_then(Value::as_u64).unwrap_or(usize::MAX as u64) as usize;
    let name = sanitize_name(body.get("name").and_then(Value::as_str).unwrap_or(""));
    if name.is_empty() {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": "Enter a name." }));
    }
    let Some(row) = d
        .state
        .seats
        .iter()
        .find(|s| s.seat == seat && s.kind == SeatKind::Human)
    else {
        return json_resp(
            StatusCode::NOT_FOUND,
            json!({ "error": "Human seat not found." }),
        );
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    let owns = sid.is_some() && row.sid.as_deref() == sid;
    if !owns && !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "You can only rename your own character." }),
        );
    }
    let _ = app.append(
        &table_id,
        GameEvent::new("PLAYER_RENAMED", json!({ "seat": seat, "name": name })),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_unseat_player(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    if d.state.phase != Phase::Lobby {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Cannot vacate a seat once the race has started." }),
        );
    }
    let seat = body
        .get("seat")
        .and_then(Value::as_u64)
        .unwrap_or(usize::MAX as u64) as usize;
    let Some(row) = d
        .state
        .seats
        .iter()
        .find(|s| s.seat == seat && s.kind == SeatKind::Human && s.sid.is_some())
    else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Seated player not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    let owns = sid.is_some() && row.sid.as_deref() == sid;
    if !owns && !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "You can only vacate your own seat." }),
        );
    }
    let _ = app.append(
        &table_id,
        GameEvent::new("SEAT_VACATED", json!({ "seat": seat })),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn lobby_revoke_player(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can revoke access." }),
        );
    }
    let seat = body.get("seat").and_then(Value::as_u64).unwrap_or(usize::MAX as u64) as usize;
    let Some(row) = d
        .state
        .seats
        .iter()
        .find(|s| s.seat == seat && s.sid.is_some())
    else {
        return json_resp(
            StatusCode::NOT_FOUND,
            json!({ "error": "No player in that seat." }),
        );
    };
    if !admin && row.sid.as_deref() == sid {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "You cannot revoke your own seat." }),
        );
    }
    let target_sid = row.sid.clone().unwrap_or_default();
    let _ = app.append(
        &table_id,
        GameEvent::new("PLAYER_REVOKED", json!({ "sid": target_sid, "seat": seat })),
        sid.unwrap_or("admin"),
    );
    let _ = app.store.audit(
        "PLAYER_REVOKED",
        json!({ "tableId": table_id, "seat": seat, "name": if row.name.is_empty() { Value::Null } else { Value::String(row.name.clone()) } }),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn heartbeat(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = serde_json::from_slice::<Value>(&raw_body).unwrap_or(json!({}));
    if let Some(sess) = app.player_session(&headers) {
        let tid = body
            .get("tableId")
            .and_then(Value::as_str)
            .unwrap_or(&sess.table_id);
        if !tid.is_empty() {
            app.touch(tid, &sess.sid);
        }
    }
    json_resp(StatusCode::OK, json!({ "ok": true, "now": now_ms() }))
}

async fn get_state(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let (target_tid, _) = app.resolve_target_table(&headers, &query, None);
    let Some(table_id) = target_tid else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
        app.touch(&table_id, &s.sid);
    }
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && sid.is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Not seated at this table." }),
        );
    }
    let lock = app.table_lock(&table_id);
    let (changed, view_opt) = {
        let _guard = lock.lock().unwrap();
        let changed = app.advance_all_locked(&table_id);
        let v = app.view_for(&table_id, sid, admin);
        (changed, v)
    };
    if changed {
        app.notifier(&table_id).notify_waiters();
    }
    match view_opt {
        Some(v) => json_resp(StatusCode::OK, v),
        None => json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." })),
    }
}

async fn poll_state(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let (target_tid, _) = app.resolve_target_table(&headers, &query, None);
    let Some(table_id) = target_tid else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if sess.is_none() && !admin {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    }
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
    }
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    let since: u64 = query
        .get("since")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let deadline = now_ms() + POLL_HOLD_MS;
    let notify = app.notifier(&table_id);
    let lock = app.table_lock(&table_id);

    loop {
        let notified = notify.notified();
        if let Some(s) = sid {
            app.touch(&table_id, s);
        }
        enum PollStep {
            NotFound,
            Ready(Value),
            Wait,
        }
        let (changed, step) = {
            let _guard = lock.lock().unwrap();
            let changed = app.advance_all_locked(&table_id);
            let step = match app.store.load(&table_id) {
                None => PollStep::NotFound,
                Some(d) if d.seq != since || now_ms() >= deadline => {
                    let mut view = app.view_for_loaded(&table_id, &d, sid, admin, Some(since));
                    if let Some(obj) = view.as_object_mut() {
                        obj.insert("polled".to_string(), Value::Bool(true));
                    }
                    PollStep::Ready(view)
                }
                Some(_) => PollStep::Wait,
            };
            (changed, step)
        };
        if changed {
            notify.notify_waiters();
        }
        match step {
            PollStep::NotFound => {
                return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
            }
            PollStep::Ready(view) => return json_resp(StatusCode::OK, view),
            PollStep::Wait => {}
        }
        let _ = tokio::time::timeout(Duration::from_millis(POLL_TICK_MS), notified).await;
    }
}

async fn stream_events(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let (target_tid, _) = app.resolve_target_table(&headers, &query, None);
    let Some(table_id) = target_tid else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if sess.is_none() && !admin {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    }
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
    }
    let since: u64 = query
        .get("since")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let rx = app.broadcaster(&table_id).subscribe();
    let initial = app.store.read_events(&table_id, since, None);
    let head_seq = app.store.load(&table_id).map(|t| t.seq).unwrap_or(0);

    let stream = futures::stream::unfold(
        (Some(head_seq), initial.into_iter(), since, rx),
        |(mut hello, mut backlog, mut last_seq, mut rx)| async move {
            if let Some(seq) = hello.take() {
                let ev = SseEvent::default()
                    .event("hello")
                    .data(json!({ "seq": seq }).to_string());
                return Some((Ok::<SseEvent, Infallible>(ev), (None, backlog, last_seq, rx)));
            }
            if let Some(rec) = backlog.next() {
                last_seq = last_seq.max(rec.seq);
                let data = serde_json::to_string(&rec).unwrap_or_default();
                let ev = SseEvent::default()
                    .event("event")
                    .id(rec.seq.to_string())
                    .data(data);
                return Some((Ok::<SseEvent, Infallible>(ev), (None, backlog, last_seq, rx)));
            }
            loop {
                match rx.recv().await {
                    Ok(rec) => {
                        if rec.seq <= last_seq {
                            continue;
                        }
                        last_seq = rec.seq;
                        let data = serde_json::to_string(&rec).unwrap_or_default();
                        let ev = SseEvent::default()
                            .event("event")
                            .id(rec.seq.to_string())
                            .data(data);
                        return Some((Ok::<SseEvent, Infallible>(ev), (None, backlog, last_seq, rx)));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );

    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
        .into_response()
}

async fn start_game(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
    }
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can start the race." }),
        );
    }
    if let Err(reason) = is_token_active(&d.state) {
        if !admin {
            return json_resp(StatusCode::FORBIDDEN, json!({ "error": reason }));
        }
    }
    if d.state.phase != Phase::Lobby {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "The race is already running." }),
        );
    }
    if let Err(err) = app.start_round(&table_id) {
        return json_resp(StatusCode::CONFLICT, json!({ "error": err }));
    }
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn submit_action(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(sess) = app.player_session(&headers) else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let admin = app.admin_session(&headers).is_some();
    let table_id = body
        .get("tableId")
        .and_then(Value::as_str)
        .unwrap_or(&sess.table_id)
        .to_string();
    if table_id.is_empty() {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    }
    app.touch(&table_id, &sess.sid);
    if !admin && app.is_revoked_session(&sess, Some(&table_id)) {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Your access to this table was revoked." }),
        );
    }
    let expected_seq = body.get("expectedSeq").and_then(Value::as_u64);
    let action_val = body.get("action").unwrap_or(&body);
    let Ok(action) = serde_json::from_value::<Action>(action_val.clone()) else {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": "Malformed action." }));
    };
    match app.do_player_action_atomic(&table_id, &sess.sid, admin, expected_seq, &action) {
        Ok(view) => json_resp(StatusCode::OK, view),
        Err((status, err_body)) => json_resp(status, err_body),
    }
}

async fn toggle_pause(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Not seated at a table." }),
        );
    };
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
        app.touch(&table_id, &s.sid);
    }
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    if d.state.phase != Phase::Playing || d.state.game_over || d.state.race_finished {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Pause is only available while a race is in progress." }),
        );
    }
    let human_sids: HashSet<&str> = d
        .state
        .players
        .iter()
        .filter(|p| !p.is_ai && !p.sid.is_empty())
        .map(|p| p.sid.as_str())
        .collect();
    if human_sids.len() != 1 {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Pause is only available when all human players are on one screen." }),
        );
    }
    let solo_sid = human_sids.iter().next().copied();
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    let is_solo_human = sid.is_some() && sid == solo_sid;
    if !admin && !is_host(&d.state, sid) && !is_solo_human {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the player or host can pause this table." }),
        );
    }

    let desired = body
        .get("paused")
        .and_then(Value::as_bool)
        .unwrap_or(!d.state.paused);
    if desired != d.state.paused {
        let actor_name = d
            .state
            .players
            .iter()
            .find(|p| !p.is_ai && Some(p.sid.as_str()) == solo_sid)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Host".to_string());
        let ev_type = if desired { "GAME_PAUSED" } else { "GAME_RESUMED" };
        let _ = app.append(
            &table_id,
            GameEvent::new(ev_type, json!({ "name": actor_name })),
            sid.unwrap_or("admin"),
        );
    }
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn reset_round(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let sess = app.player_session(&headers);
    let admin = app.admin_session(&headers).is_some();
    let Some(table_id) = body
        .get("tableId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| sess.as_ref().map(|s| s.table_id.clone()))
    else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    if let Some(ref s) = sess {
        if !admin && app.is_revoked_session(s, Some(&table_id)) {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "Your access to this table was revoked." }),
            );
        }
    }
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." }));
    };
    let sid = sess.as_ref().map(|s| s.sid.as_str());
    if !admin && !is_host(&d.state, sid) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Only the host can reopen the table." }),
        );
    }
    if let Err(reason) = is_token_active(&d.state) {
        if !admin {
            return json_resp(StatusCode::FORBIDDEN, json!({ "error": reason }));
        }
    }
    if d.state.phase != Phase::Finished {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "The race is still running." }),
        );
    }
    let _ = app.append(
        &table_id,
        GameEvent::new("ROUND_RESET", json!({})),
        sid.unwrap_or("admin"),
    );
    json_resp(
        StatusCode::OK,
        app.view_for(&table_id, sid, admin).unwrap_or(json!({})),
    )
}

async fn get_game_events(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(sess) = app.player_session(&headers) else {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Not seated at a table." }));
    };
    let since: u64 = query
        .get("since")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let events = app.store.read_events(&sess.table_id, since, None);
    json_resp(
        StatusCode::OK,
        json!({ "tableId": sess.table_id, "events": events }),
    )
}

// ---------------------------------------------------------------------------
// Admin routes
// ---------------------------------------------------------------------------

async fn admin_status(AxumState(app): AxumState<Arc<AppState>>, headers: HeaderMap) -> Response {
    json_resp(
        StatusCode::OK,
        json!({
            "configured": is_configured(&app.password_file),
            "loggedIn": app.admin_session(&headers).is_some(),
            "minLength": MIN_PASSWORD_LENGTH,
        }),
    )
}

async fn admin_setup(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    if is_configured(&app.password_file) {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "An admin password is already set." }),
        );
    }
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    if let Err(err) = set_password(&app.password_file, password) {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": err.to_string() }));
    }
    let pwf = password_fingerprint(&app.password_file);
    let _ = app
        .store
        .audit("ADMIN_PASSWORD_SET", json!({ "fingerprint": pwf }));
    let cookies = make_admin_cookies(&app.secret, pwf, is_secure(&headers));
    json_with_cookies(StatusCode::OK, json!({ "ok": true, "created": true }), &cookies)
}

async fn admin_login(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    let ip = client_ip(&headers);
    if app.login_limiter.is_limited(&ip) {
        return json_resp(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": "Too many attempts. Try again in a few minutes." }),
        );
    }
    if !is_configured(&app.password_file) {
        return json_resp(
            StatusCode::CONFLICT,
            json!({ "error": "Set the admin password first." }),
        );
    }
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    if !check_password(&app.password_file, password) {
        app.login_limiter.record_failure(&ip);
        return json_resp(StatusCode::FORBIDDEN, json!({ "error": "Wrong password." }));
    }
    app.login_limiter.clear(&ip);
    let pwf = password_fingerprint(&app.password_file);
    let cookies = make_admin_cookies(&app.secret, pwf, is_secure(&headers));
    json_with_cookies(StatusCode::OK, json!({ "ok": true }), &cookies)
}

async fn admin_change_password(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Admin login required." }),
        );
    }
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let current = body.get("current").and_then(Value::as_str).unwrap_or("");
    if !check_password(&app.password_file, current) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Current password is wrong." }),
        );
    }
    let next_pw = body.get("password").and_then(Value::as_str).unwrap_or("");
    if let Err(err) = set_password(&app.password_file, next_pw) {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": err.to_string() }));
    }
    let pwf = password_fingerprint(&app.password_file);
    let _ = app
        .store
        .audit("ADMIN_PASSWORD_CHANGED", json!({ "fingerprint": pwf }));
    app.store.prune_redundant_important();
    let cookies = make_admin_cookies(&app.secret, pwf, is_secure(&headers));
    json_with_cookies(StatusCode::OK, json!({ "ok": true }), &cookies)
}

async fn admin_logout(headers: HeaderMap) -> Response {
    let secure = is_secure(&headers);
    let cookies = vec![
        format_set_cookie(ADMIN_COOKIE, "", 0, secure),
        format_set_cookie(LEGACY_ADMIN_COOKIE, "", 0, secure),
    ];
    json_with_cookies(StatusCode::OK, json!({ "ok": true }), &cookies)
}

async fn admin_list_games(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Admin login required." }),
        );
    }
    let mut rows: Vec<(u64, Value)> = app
        .store
        .tables()
        .into_values()
        .map(|row| {
            let d = app.store.load(&row.table_id);
            let st = d.as_ref().map(|t| &t.state);
            let idx = app.store.read_index(&row.table_id);
            let obj = json!({
                "tableId": row.table_id,
                "label": st.map(|s| s.label.as_str()).filter(|s| !s.is_empty()).unwrap_or(&row.label),
                "shareToken": st.and_then(|s| s.share_token.as_ref()).or(row.share_token.as_ref()),
                "tokenExpiresAt": st.map(|s| s.token_expires_at).unwrap_or(row.token_expires_at),
                "tokenRevoked": st.map(|s| s.token_revoked).unwrap_or(row.token_revoked),
                "tokenActive": st.map(|s| is_token_active(s).is_ok()).unwrap_or(false),
                "phase": st.map(|s| s.phase).unwrap_or(row.phase),
                "round": st.map(|s| s.round).unwrap_or(row.round),
                "seq": d.as_ref().map(|t| t.seq).unwrap_or(row.seq),
                "seatCount": st.map(|s| s.seat_count).unwrap_or(row.seat_count),
                "aiCount": st.map(|s| s.ai_count).unwrap_or(row.ai_count),
                "turnTimeoutSec": st.map(|s| s.turn_timeout_sec).unwrap_or(row.turn_timeout_sec),
                "botDifficulty": st.map(|s| s.bot_difficulty).unwrap_or(row.bot_difficulty),
                "checkpoints": idx.map(|i| i.checkpoints.len()).unwrap_or(0),
                "seats": st.map(|s| s.seats.iter().map(|r| json!({
                    "seat": r.seat,
                    "kind": r.kind,
                    "name": r.name,
                    "botDifficulty": if r.kind == SeatKind::Ai { Some(r.bot_difficulty.unwrap_or(s.bot_difficulty)) } else { None },
                })).collect::<Vec<_>>()).unwrap_or_default(),
                "updatedAt": row.updated_at,
            });
            (row.updated_at, obj)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let games: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    json_resp(StatusCode::OK, json!({ "games": games }))
}

async fn admin_create_game(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Admin login required." }),
        );
    }
    let body = match parse_body(raw_body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut label = sanitize_label(body.get("label").and_then(Value::as_str).unwrap_or(""));
    if label.is_empty() {
        label = format!("Table {}", (now_ms() / 1000) % 10000);
    }
    let host_name = sanitize_name(body.get("name").and_then(Value::as_str).unwrap_or(""));
    let seat_count = (body.get("seats").and_then(Value::as_u64).unwrap_or(4) as usize)
        .clamp(SEAT_COUNT_MIN, SEAT_COUNT_MAX);
    let robot_count = (body.get("robots").and_then(Value::as_u64).unwrap_or(0) as usize)
        .min(seat_count - 1);
    let turn_timeout_sec = body
        .get("turnTimeoutSec")
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .min(600) as u32;
    let bot_difficulty = body
        .get("botDifficulty")
        .and_then(Value::as_str)
        .and_then(BotDifficulty::from_str_lossy)
        .unwrap_or(BotDifficulty::Hard);
    let bot_difficulties: Vec<BotDifficulty> = body
        .get("botDifficulties")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| {
                    v.as_str()
                        .and_then(BotDifficulty::from_str_lossy)
                        .unwrap_or(bot_difficulty)
                })
                .collect()
        })
        .unwrap_or_default();
    let ttl_hours = body.get("ttlHours").and_then(Value::as_f64).unwrap_or(24.0);
    let token_expires_at = if ttl_hours > 0.0 {
        now_ms() + (ttl_hours * 3600.0 * 1000.0) as u64
    } else {
        0
    };

    let share_token = new_share_token();
    let table_id = match app.store.create_table(
        None,
        label.clone(),
        Some(share_token.clone()),
        token_expires_at,
        turn_timeout_sec,
        bot_difficulty,
    ) {
        Ok(id) => id,
        Err(e) => {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": e.to_string() }),
            )
        }
    };
    let _ = app.store.audit(
        "GAME_CREATED",
        json!({
            "tableId": table_id,
            "label": label,
            "seats": seat_count,
            "robots": robot_count,
            "botDifficulty": bot_difficulty,
            "expiresAt": token_expires_at,
        }),
    );

    let existing = app.player_session(&headers);
    let sid = existing
        .as_ref()
        .map(|s| s.sid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| random_hex(9));
    let want_join = body
        .get("joinAsHost")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let human_target = seat_count - robot_count;
    let mut local_map: HashMap<usize, String> = HashMap::new();
    if want_join {
        if let Some(arr) = body.get("localPlayers").and_then(Value::as_array) {
            for (idx, item) in arr.iter().enumerate() {
                let (seat_idx, raw_name) = if let Some(s) = item.as_str() {
                    (idx, s)
                } else if let Some(obj) = item.as_object() {
                    let s_idx = obj
                        .get("seat")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize)
                        .unwrap_or(idx);
                    let nm = obj.get("name").and_then(Value::as_str).unwrap_or("");
                    (s_idx, nm)
                } else {
                    continue;
                };
                let cleaned = sanitize_name(raw_name);
                if seat_idx < human_target && !cleaned.is_empty() {
                    local_map.insert(seat_idx, cleaned);
                }
            }
        }
        if local_map.is_empty() && !host_name.is_empty() && human_target > 0 {
            local_map.insert(0, host_name.clone());
        }
    }
    let join_as_host = !local_map.is_empty();

    for seat in 0..seat_count {
        let is_bot = seat >= human_target;
        if !is_bot {
            if let Some(local_name) = local_map.get(&seat) {
                let _ = app.append(
                    &table_id,
                    GameEvent::new(
                        "PLAYER_JOINED",
                        json!({
                            "seat": seat,
                            "sid": sid,
                            "pid": format!("p-{seat}-{}", random_hex(3)),
                            "name": local_name,
                        }),
                    ),
                    &sid,
                );
                continue;
            }
            let _ = app.append(
                &table_id,
                GameEvent::new(
                    "SEAT_ADDED",
                    json!({
                        "seat": seat,
                        "kind": "human",
                        "name": "",
                    }),
                ),
                "admin",
            );
        } else {
            let bot_idx = seat.saturating_sub(human_target);
            let ai_name = AI_NAMES[bot_idx % AI_NAMES.len()];
            let lvl = bot_difficulties
                .get(bot_idx)
                .copied()
                .unwrap_or(bot_difficulty);
            let _ = app.append(
                &table_id,
                GameEvent::new(
                    "SEAT_ADDED",
                    json!({
                        "seat": seat,
                        "kind": "ai",
                        "name": ai_name,
                        "botDifficulty": lvl,
                    }),
                ),
                "admin",
            );
        }
    }

    let cookies = if join_as_host {
        app.touch(&table_id, &sid);
        make_player_cookies(&app.secret, &sid, &table_id, is_secure(&headers))
    } else {
        Vec::new()
    };

    let view = app.view_for(&table_id, if join_as_host { Some(&sid) } else { None }, true);
    json_with_cookies(
        StatusCode::OK,
        json!({
            "created": true,
            "tableId": table_id,
            "shareToken": share_token,
            "tokenExpiresAt": token_expires_at,
            "view": view,
        }),
        &cookies,
    )
}

async fn admin_delete_game(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw_body: axum::body::Bytes,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Admin login required." }),
        );
    }
    let body = serde_json::from_slice::<Value>(&raw_body).unwrap_or(json!({}));
    let table_id = query
        .get("table")
        .cloned()
        .or_else(|| body.get("tableId").and_then(Value::as_str).map(ToOwned::to_owned))
        .or_else(|| app.store.tables().keys().next().cloned());
    let Some(table_id) = table_id else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "No game found." }));
    };
    let Some(d) = app.store.load(&table_id) else {
        return json_resp(StatusCode::NOT_FOUND, json!({ "error": "Game not found." }));
    };
    app.store.remove_table(&table_id);
    let _ = app
        .store
        .audit("GAME_DELETED", json!({ "tableId": table_id, "label": d.state.label }));
    json_resp(StatusCode::OK, json!({ "ok": true, "tableId": table_id }))
}

async fn admin_replay(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Admin only." }));
    }
    let table_id = query
        .get("table")
        .cloned()
        .or_else(|| app.player_session(&headers).map(|s| s.table_id))
        .or_else(|| app.store.tables().keys().next().cloned());
    let Some(table_id) = table_id else {
        return json_resp(
            StatusCode::NOT_FOUND,
            json!({ "error": "No game to replay." }),
        );
    };
    let upto = query
        .get("seq")
        .filter(|s| !s.is_empty() && s.as_str() != "last")
        .and_then(|s| s.parse::<u64>().ok());
    match app.store.replay_to(&table_id, upto) {
        Some(res) => json_resp(StatusCode::OK, serde_json::to_value(res).unwrap_or(json!({}))),
        None => json_resp(StatusCode::NOT_FOUND, json!({ "error": "Table not found." })),
    }
}

async fn admin_important_events(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(StatusCode::UNAUTHORIZED, json!({ "error": "Admin only." }));
    }
    json_resp(
        StatusCode::OK,
        json!({ "events": app.store.read_important_events() }),
    )
}

async fn admin_events(
    AxumState(app): AxumState<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if app.admin_session(&headers).is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Admin login required." }),
        );
    }
    let Some(table_id) = query.get("table").filter(|s| !s.is_empty()) else {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": "table required" }));
    };
    let since: u64 = query
        .get("since")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let events = app.store.read_events(table_id, since, None);
    json_resp(StatusCode::OK, json!({ "tableId": table_id, "events": events }))
}

// ---------------------------------------------------------------------------
// Static file serving + favicon
// ---------------------------------------------------------------------------

async fn serve_favicon() -> Response {
    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#1b140d"/><path d="M12 46 L32 14 L52 46 Z" fill="#d99b38"/><path d="M32 14 L52 46 L32 46 Z" fill="#a86e1e"/><circle cx="32" cy="14" r="3" fill="#fde68a"/></svg>"##;
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "image/svg+xml")
        .header(CACHE_CONTROL, "public, max-age=86400")
        .body(Body::from(SVG))
        .unwrap()
}

async fn serve_index(AxumState(app): AxumState<Arc<AppState>>) -> Response {
    serve_dist_file(&app.dist_dir, "index.html").await
}

async fn serve_static(
    AxumState(app): AxumState<Arc<AppState>>,
    Path(rel): Path<String>,
) -> Response {
    let trimmed = rel.trim_start_matches('/');
    if trimmed.is_empty() {
        return serve_dist_file(&app.dist_dir, "index.html").await;
    }
    serve_dist_file(&app.dist_dir, trimmed).await
}

async fn serve_dist_file(dist_dir: &std::path::Path, rel: &str) -> Response {
    let rel_path = std::path::Path::new(rel);
    for c in rel_path.components() {
        if !matches!(c, Component::Normal(_)) {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from("bad path"))
                .unwrap();
        }
    }
    let full = dist_dir.join(rel_path);
    let Ok(bytes) = tokio::fs::read(&full).await else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Body::from("not found"))
            .unwrap();
    };
    let ext = full
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "json" => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    };
    let cache = if ext == "html" {
        "no-store"
    } else {
        "public, max-age=60"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, mime)
        .header(CACHE_CONTROL, cache)
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "strict-origin-when-cross-origin")
        .header("x-frame-options", "SAMEORIGIN")
        .body(Body::from(bytes))
        .unwrap()
}
