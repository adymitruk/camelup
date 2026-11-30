//! Pure-Rust WASM controller: networking, long-polling, heartbeat, sound FX
//! triggers, offline Solo mode, Admin Console API, and History Replay playback.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use camelup_core::{Action, DesertTileType, FinalBetBreakdown, Phase, State};
use camelup_ui::{Board, BoardMeta, ReplayHudState, UiIntent, UiSink, YouMeta};
use gpui::{AppContext as _, AsyncApp, WeakEntity};
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Request, RequestCredentials, RequestInit, Response, UrlSearchParams};

use crate::audio;
use crate::overlays;
use crate::solo::SoloEngine;

const NAME_KEY: &str = "camelup.player_name";

thread_local! {
    static CLIENT: RefCell<Option<Rc<Client>>> = const { RefCell::new(None) };
}

pub fn now_ms() -> f64 {
    js_sys::Date::now()
}

pub struct Client {
    cx: AsyncApp,
    board: WeakEntity<Board>,
    pub view: RefCell<Option<Value>>,
    pub table_info: RefCell<Option<Value>>,
    pub invite_token: RefCell<String>,
    pub active_table_id: RefCell<Option<String>>,
    pub admin_status: RefCell<Value>,
    pub admin_games: RefCell<Vec<Value>>,
    pub important_events: RefCell<Vec<Value>>,
    pub solo: RefCell<Option<SoloEngine>>,
    pub replay: RefCell<Option<ReplayHudState>>,
    pub peeking: Cell<bool>,
    pub adding_local: Cell<bool>,
    pub selected_seat: RefCell<Option<usize>>,
    pub rename_seat: RefCell<Option<usize>>,
    last_seq_seen: Cell<u64>,
    was_my_turn: Cell<bool>,
    poll_gen: Cell<u64>,
    table_poll_gen: Cell<u64>,
    no_poll: Cell<bool>,
    last_bot_step_ms: Cell<f64>,
    last_replay_step_ms: Cell<f64>,
}

impl Client {
    pub fn new(cx: AsyncApp, board: WeakEntity<Board>) -> Rc<Self> {
        Rc::new(Client {
            cx,
            board,
            view: RefCell::new(None),
            table_info: RefCell::new(None),
            invite_token: RefCell::new(String::new()),
            active_table_id: RefCell::new(None),
            admin_status: RefCell::new(json!({ "configured": true, "loggedIn": false, "minLength": 8 })),
            admin_games: RefCell::new(Vec::new()),
            important_events: RefCell::new(Vec::new()),
            solo: RefCell::new(None),
            replay: RefCell::new(None),
            peeking: Cell::new(false),
            adding_local: Cell::new(false),
            selected_seat: RefCell::new(None),
            rename_seat: RefCell::new(None),
            last_seq_seen: Cell::new(0),
            was_my_turn: Cell::new(false),
            poll_gen: Cell::new(0),
            table_poll_gen: Cell::new(0),
            no_poll: Cell::new(false),
            last_bot_step_ms: Cell::new(0.0),
            last_replay_step_ms: Cell::new(0.0),
        })
    }

    fn update_board(&self, f: impl FnOnce(&mut Board, &mut gpui::Context<Board>) + 'static) {
        if let Some(board) = self.board.upgrade() {
            let cx = self.cx.clone();
            cx.spawn(async move |cx| {
                cx.update_entity(&board, f);
            })
            .detach();
        }
    }

    #[allow(dead_code)]
    pub fn set_status(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.update_board(move |b, cx| b.set_status(msg, cx));
    }

    pub fn saved_name(&self) -> String {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .and_then(|s| s.get_item(NAME_KEY).ok().flatten())
            .unwrap_or_default()
    }

    pub fn save_name(&self, name: &str) {
        if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
            let _ = storage.set_item(NAME_KEY, name.trim());
        }
    }

    pub fn invite_url(&self, token: &str) -> String {
        let Some(win) = web_sys::window() else {
            return format!("?t={token}");
        };
        let loc = win.location();
        let origin = loc.origin().unwrap_or_default();
        let pathname = loc.pathname().unwrap_or_else(|_| "/".to_string());
        format!("{origin}{pathname}?t={token}")
    }

    pub fn start(self: &Rc<Self>) {
        let search = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .unwrap_or_default();
        let params = UrlSearchParams::new_with_str(&search).ok();
        let tok = params
            .as_ref()
            .and_then(|p| p.get("t"))
            .unwrap_or_default()
            .trim()
            .to_uppercase();
        let table_param = params
            .as_ref()
            .and_then(|p| p.get("table"))
            .unwrap_or_default();
        let solo_param = params.as_ref().and_then(|p| p.get("solo")).is_some();
        let no_poll = params
            .as_ref()
            .and_then(|p| p.get("no_poll").or_else(|| p.get("no_sse")))
            .is_some();
        self.no_poll.set(no_poll);
        *self.invite_token.borrow_mut() = tok.clone();

        // Install periodic animation/countdown/solo/replay tick (120ms) + 5s heartbeat
        self.start_timers();

        if solo_param {
            self.start_solo(1, 3);
            return;
        }

        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_cx| {
                this.refresh_admin_status().await;

                if !tok.is_empty() {
                    // Opening an invite link: check if already seated in this table, else show Character Picker
                    if let Ok(info) = api_get(&format!("api/table?t={tok}")).await {
                        *this.table_info.borrow_mut() = Some(info.clone());
                        let tid = info["tableId"].as_str().map(ToOwned::to_owned);
                        *this.active_table_id.borrow_mut() = tid.clone();
                        let my_seats = info["mySeats"].as_array().map(|a| a.len()).unwrap_or(0);
                        if my_seats > 0 {
                            if let Some(tid) = tid {
                                if this.load_state(&tid).await {
                                    overlays::sync_all(&this);
                                    this.start_state_poll();
                                    return;
                                }
                            }
                        }
                        overlays::sync_all(&this);
                        this.start_table_poll();
                        return;
                    } else {
                        overlays::toast("Invitation link is invalid, expired, or revoked.", "error");
                    }
                }

                if !table_param.is_empty() {
                    if this.load_state(&table_param).await {
                        overlays::sync_all(&this);
                        this.start_state_poll();
                        return;
                    }
                }

                // Check public table / session status first (avoids 401 noise on fresh visits)
                if let Ok(info) = api_get("api/table").await {
                    let valid = info["valid"].as_bool().unwrap_or(false);
                    let tid = info["tableId"].as_str().map(ToOwned::to_owned);
                    *this.table_info.borrow_mut() = Some(info);
                    if valid {
                        if let Some(tid) = tid {
                            if this.load_state(&tid).await {
                                overlays::sync_all(&this);
                                this.start_state_poll();
                                return;
                            }
                        }
                    }
                }
                overlays::sync_all(&this);
            })
            .detach();
    }

    fn start_timers(self: &Rc<Self>) {
        let Some(window) = web_sys::window() else {
            return;
        };

        // 120ms tick for animations, countdowns, solo bots, and replay playback
        let this = self.clone();
        let tick_cb = Closure::<dyn FnMut()>::new(move || {
            let now = now_ms();
            this.update_board(move |b, cx| b.tick(now, cx));

            // Solo bot stepping
            let need_bot = this
                .solo
                .borrow()
                .as_ref()
                .map(|s| s.is_bot_turn())
                .unwrap_or(false);
            if need_bot && now - this.last_bot_step_ms.get() >= 950.0 {
                this.last_bot_step_ms.set(now);
                this.step_solo_bot();
            }

            // Replay auto-play stepping
            let replay_step = {
                let rep = this.replay.borrow();
                rep.as_ref()
                    .filter(|r| r.playing && now - this.last_replay_step_ms.get() >= 900.0)
                    .map(|r| (r.table_id.clone(), r.seq, r.last_seq))
            };
            if let Some((tid, seq, last_seq)) = replay_step {
                this.last_replay_step_ms.set(now);
                if seq >= last_seq {
                    if let Some(ref mut r) = *this.replay.borrow_mut() {
                        r.playing = false;
                    }
                    let rep_clone = this.replay.borrow().clone();
                    this.update_board(move |b, cx| b.set_replay(rep_clone, None, cx));
                } else {
                    this.replay_seek(&tid, seq + 1);
                }
            }
        });
        let _ = window
            .set_interval_with_callback_and_timeout_and_arguments_0(tick_cb.as_ref().unchecked_ref(), 120);
        tick_cb.forget();

        // 5s presence heartbeat
        let this = self.clone();
        let hb_cb = Closure::<dyn FnMut()>::new(move || {
            if this.solo.borrow().is_some() || this.replay.borrow().is_some() || this.no_poll.get() {
                return;
            }
            let tid = this.active_table_id.borrow().clone();
            if let Some(tid) = tid {
                let body = json!({ "tableId": tid });
                this.cx
                    .clone()
                    .spawn(async move |_| {
                        let _ = api_post("api/heartbeat", &body).await;
                    })
                    .detach();
            }
        });
        let _ = window
            .set_interval_with_callback_and_timeout_and_arguments_0(hb_cb.as_ref().unchecked_ref(), 5000);
        hb_cb.forget();
    }

    pub fn handle_intent(self: &Rc<Self>, intent: UiIntent) {
        audio::unlock();
        match intent {
            UiIntent::GameAction(action) => {
                if self.solo.borrow().is_some() {
                    self.solo_action(action);
                } else {
                    self.send_action(action);
                }
            }
            UiIntent::ResetRound => {
                let solo_dims = self.solo.borrow().as_ref().map(|s| (s.humans, s.bots));
                if let Some((h, b)) = solo_dims {
                    self.start_solo(h, b);
                } else {
                    self.reset_round();
                }
            }
            UiIntent::OpenAdmin => {
                let this = self.clone();
                self.cx
                    .clone()
                    .spawn(async move |_| {
                        this.refresh_admin_status().await;
                        if this.admin_status.borrow()["loggedIn"].as_bool().unwrap_or(false) {
                            this.refresh_admin_dashboard().await;
                        }
                        overlays::show_admin_modal(&this, true);
                    })
                    .detach();
            }
            UiIntent::OpenQr => {
                if let Some(tok) = self.current_share_token() {
                    let label = self.current_table_label();
                    overlays::show_qr_modal(&self.invite_url(&tok), &tok, &label);
                }
            }
            UiIntent::OpenLobby => {
                self.peeking.set(false);
                self.push_current_meta();
                overlays::sync_all(self);
            }
            UiIntent::RequestRename { seat, current_name } => {
                *self.rename_seat.borrow_mut() = Some(seat);
                overlays::show_rename_modal(seat, &current_name);
            }
            UiIntent::ToggleSound => {
                let on = audio::toggle();
                self.update_board(move |b, cx| b.set_sound(on, cx));
            }
            UiIntent::EnterSolo => {
                overlays::show_solo_modal(true);
            }
            UiIntent::ExitSolo => {
                *self.solo.borrow_mut() = None;
                overlays::sync_all(self);
                if let Some(tid) = self.active_table_id.borrow().clone() {
                    let this = self.clone();
                    self.cx
                        .clone()
                        .spawn(async move |_| {
                            let _ = this.load_state(&tid).await;
                            overlays::sync_all(&this);
                        })
                        .detach();
                } else {
                    let st = camelup_ui::demo_state();
                    let meta = BoardMeta {
                        sound_enabled: audio::is_enabled(),
                        ..Default::default()
                    };
                    self.update_board(move |b, cx| b.apply_update(st, meta, cx));
                }
            }
            UiIntent::ReplaySeek(seq) => {
                let tid = self.replay.borrow().as_ref().map(|r| r.table_id.clone());
                if let Some(tid) = tid {
                    self.replay_seek(&tid, seq);
                }
            }
            UiIntent::ReplayStep(delta) => {
                let info = self.replay.borrow().as_ref().map(|r| {
                    let first = r.pruned_before.max(r.first_seq).max(1);
                    let target = if delta < 0 {
                        r.seq.saturating_sub((-delta) as u64).max(first)
                    } else {
                        (r.seq + delta as u64).min(r.last_seq)
                    };
                    (r.table_id.clone(), target)
                });
                if let Some((tid, target)) = info {
                    self.replay_seek(&tid, target);
                }
            }
            UiIntent::ReplayPlayToggle => {
                let rewind_tid = {
                    let mut guard = self.replay.borrow_mut();
                    if let Some(ref mut r) = *guard {
                        r.playing = !r.playing;
                        if r.playing && r.seq >= r.last_seq {
                            let first = r.pruned_before.max(r.first_seq).max(1);
                            Some((r.table_id.clone(), first))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                self.last_replay_step_ms.set(now_ms());
                let rep_clone = self.replay.borrow().clone();
                self.update_board(move |b, cx| b.set_replay(rep_clone, None, cx));
                if let Some((tid, first)) = rewind_tid {
                    self.replay_seek(&tid, first);
                }
            }
            UiIntent::ReplayExit => {
                *self.replay.borrow_mut() = None;
                self.update_board(|b, cx| b.set_replay(None, None, cx));
                if let Some(v) = self.view.borrow().clone() {
                    self.apply_server_view(v);
                }
                overlays::sync_all(self);
                overlays::show_admin_modal(self, true);
            }
        }
    }

    pub fn current_share_token(&self) -> Option<String> {
        self.view
            .borrow()
            .as_ref()
            .and_then(|v| v["shareToken"].as_str().map(ToOwned::to_owned))
            .or_else(|| {
                self.table_info
                    .borrow()
                    .as_ref()
                    .and_then(|v| v["shareToken"].as_str().map(ToOwned::to_owned))
            })
            .or_else(|| {
                let t = self.invite_token.borrow().clone();
                if t.is_empty() { None } else { Some(t) }
            })
    }

    pub fn current_table_label(&self) -> String {
        self.view
            .borrow()
            .as_ref()
            .and_then(|v| v["label"].as_str().map(ToOwned::to_owned))
            .or_else(|| {
                self.table_info
                    .borrow()
                    .as_ref()
                    .and_then(|v| v["label"].as_str().map(ToOwned::to_owned))
            })
            .unwrap_or_else(|| "Camel Up Table".to_string())
    }

    // -----------------------------------------------------------------------
    // Multiplayer State & Long Polling
    // -----------------------------------------------------------------------

    pub async fn load_state(self: &Rc<Self>, table_id: &str) -> bool {
        match api_get(&format!("api/state?table={table_id}")).await {
            Ok(view) => {
                self.apply_server_view(view);
                true
            }
            Err(_) => false,
        }
    }

    pub fn apply_server_view(&self, view: Value) {
        if let Some(tid) = view["tableId"].as_str() {
            *self.active_table_id.borrow_mut() = Some(tid.to_string());
        }
        let seq = view["seq"].as_u64().unwrap_or(0);
        let prev_seq = self.last_seq_seen.get();

        // Trigger procedural audio & final ceremony on newly arrived events
        if prev_seq > 0 && seq > prev_seq {
            if let Some(events) = view["recentEvents"].as_array() {
                for ev in events {
                    let ev_seq = ev["seq"].as_u64().unwrap_or(0);
                    if ev_seq <= prev_seq {
                        continue;
                    }
                    self.play_event_audio(
                        ev["type"].as_str().unwrap_or(""),
                        &ev["payload"],
                    );
                }
            }
        }
        self.last_seq_seen.set(seq);

        let is_current = view["you"]["isCurrent"].as_bool().unwrap_or(false);
        if is_current && !self.was_my_turn.get() && view["phase"].as_str() == Some("playing") {
            audio::play_your_turn();
        }
        self.was_my_turn.set(is_current);

        *self.view.borrow_mut() = Some(view.clone());
        if self.solo.borrow().is_some() || self.replay.borrow().is_some() {
            return;
        }
        if let Ok(state) = serde_json::from_value::<State>(view["state"].clone()) {
            let meta = self.extract_meta(&view);
            self.update_board(move |b, cx| b.apply_update(state, meta, cx));
        }
    }

    fn play_event_audio(&self, ty: &str, payload: &Value) {
        match ty {
            "PYRAMID_SHAKEN" => {
                audio::play_dice();
                audio::play_hop();
            }
            "CAMEL_PLACED" => audio::play_hop(),
            "LEG_BET_TAKEN" | "RACE_BET_PLACED" => audio::play_card(),
            "DESERT_TILE_PLACED" => {
                let is_oasis = payload["tileType"].as_str() != Some("mirage");
                audio::play_tile(is_oasis, false);
            }
            "LEG_SCORED" => {
                let any_neg = payload["payouts"]
                    .as_array()
                    .map(|a| a.iter().any(|r| r["amount"].as_i64().unwrap_or(0) < 0))
                    .unwrap_or(false);
                if any_neg {
                    audio::play_crumble();
                } else {
                    audio::play_confetti();
                }
            }
            "RACE_SCORED" => {
                audio::play_fanfare();
                if let Ok(bd) = serde_json::from_value::<Vec<FinalBetBreakdown>>(
                    payload["breakdown"].clone(),
                ) {
                    self.update_board(move |b, cx| b.trigger_final_ceremony(&bd, cx));
                }
            }
            _ => {}
        }
    }

    fn extract_meta(&self, view: &Value) -> BoardMeta {
        let mut connected_sids = HashSet::new();
        if let Some(arr) = view["players"].as_array() {
            for p in arr {
                if p["connected"].as_bool().unwrap_or(false) {
                    if let Some(sid) = p["sid"].as_str() {
                        connected_sids.insert(sid.to_string());
                    }
                }
            }
        }
        if let Some(arr) = view["seats"].as_array() {
            for s in arr {
                if s["connected"].as_bool().unwrap_or(false) {
                    if let Some(sid) = s["sid"].as_str() {
                        connected_sids.insert(sid.to_string());
                    }
                }
            }
        }
        let you_val = &view["you"];
        let my_seats: Vec<usize> = you_val["seats"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["seat"].as_u64().map(|n| n as usize))
                    .collect()
            })
            .unwrap_or_default();

        BoardMeta {
            table_id: view["tableId"].as_str().map(ToOwned::to_owned),
            label: view["label"].as_str().unwrap_or("Camel Up Table").to_string(),
            seq: view["seq"].as_u64().unwrap_or(0),
            share_token: view["shareToken"].as_str().map(ToOwned::to_owned),
            turn_deadline_ms: view["turnDeadline"].as_u64(),
            you: YouMeta {
                sid: you_val["sid"].as_str().map(ToOwned::to_owned),
                is_admin: you_val["isAdmin"].as_bool().unwrap_or(false),
                spectating: you_val["spectating"].as_bool().unwrap_or(false),
                is_host: you_val["isHost"].as_bool().unwrap_or(false),
                is_player: you_val["isPlayer"].as_bool().unwrap_or(false),
                is_current: you_val["isCurrent"].as_bool().unwrap_or(false),
                seat: you_val["seat"].as_u64().map(|n| n as usize),
                my_seats,
            },
            connected_sids,
            sound_enabled: audio::is_enabled(),
            solo_mode: false,
            peeking: self.peeking.get(),
        }
    }

    pub fn push_current_meta(&self) {
        if let Some(v) = self.view.borrow().clone() {
            if let Ok(state) = serde_json::from_value::<State>(v["state"].clone()) {
                let meta = self.extract_meta(&v);
                self.update_board(move |b, cx| b.apply_update(state, meta, cx));
            }
        }
    }

    pub fn start_state_poll(self: &Rc<Self>) {
        if self.no_poll.get() {
            return;
        }
        let generation = self.poll_gen.get() + 1;
        self.poll_gen.set(generation);
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                loop {
                    if this.poll_gen.get() != generation {
                        break;
                    }
                    if this.solo.borrow().is_some() || this.replay.borrow().is_some() {
                        sleep_ms(600).await;
                        continue;
                    }
                    let Some(tid) = this.active_table_id.borrow().clone() else {
                        break;
                    };
                    let since = this.last_seq_seen.get();
                    match api_get(&format!("api/poll?table={tid}&since={since}")).await {
                        Ok(view) => {
                            if this.poll_gen.get() != generation {
                                break;
                            }
                            this.apply_server_view(view);
                            overlays::sync_all(&this);
                        }
                        Err((401, msg)) | Err((403, msg)) => {
                            overlays::toast(&msg, "error");
                            *this.view.borrow_mut() = None;
                            overlays::sync_all(&this);
                            break;
                        }
                        Err(_) => {
                            sleep_ms(1200).await;
                        }
                    }
                }
            })
            .detach();
    }

    pub fn start_table_poll(self: &Rc<Self>) {
        if self.no_poll.get() {
            return;
        }
        let generation = self.table_poll_gen.get() + 1;
        self.table_poll_gen.set(generation);
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                loop {
                    if this.table_poll_gen.get() != generation {
                        break;
                    }
                    if this.view.borrow().is_some() && !this.adding_local.get() {
                        break;
                    }
                    let tok = this.invite_token.borrow().clone();
                    if tok.is_empty() {
                        break;
                    }
                    let since = this
                        .table_info
                        .borrow()
                        .as_ref()
                        .and_then(|v| v["seq"].as_u64())
                        .unwrap_or(0);
                    match api_get(&format!("api/table/poll?t={tok}&since={since}")).await {
                        Ok(info) => {
                            if this.table_poll_gen.get() != generation {
                                break;
                            }
                            // Check if our highlighted seat got sniped
                            if let Some(sel) = *this.selected_seat.borrow() {
                                if let Some(seats) = info["seats"].as_array() {
                                    if let Some(row) = seats
                                        .iter()
                                        .find(|r| r["seat"].as_u64() == Some(sel as u64))
                                    {
                                        let taken = !row["name"].as_str().unwrap_or("").is_empty()
                                            && !row["mine"].as_bool().unwrap_or(false);
                                        if taken {
                                            *this.selected_seat.borrow_mut() = None;
                                            overlays::toast(
                                                "Someone just claimed that character — pick another!",
                                                "info",
                                            );
                                        }
                                    }
                                }
                            }
                            *this.table_info.borrow_mut() = Some(info);
                            overlays::sync_all(&this);
                        }
                        Err((403, msg)) | Err((404, msg)) => {
                            overlays::toast(&msg, "error");
                            break;
                        }
                        Err(_) => {
                            sleep_ms(1200).await;
                        }
                    }
                }
            })
            .detach();
    }

    // -----------------------------------------------------------------------
    // Actions, Lobby & Admin API calls
    // -----------------------------------------------------------------------

    pub fn join_seat(self: &Rc<Self>, name: String, seat: Option<usize>, spectate: bool) {
        self.save_name(&name);
        let tok = self.invite_token.borrow().clone();
        let tid = self.active_table_id.borrow().clone();
        let add_local = self.adding_local.get();
        let body = json!({
            "name": name,
            "seat": seat,
            "token": if tok.is_empty() { Value::Null } else { Value::String(tok) },
            "tableId": tid,
            "spectate": spectate,
            "addLocal": add_local,
        });
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post("api/join", &body).await {
                Ok(view) => {
                    this.adding_local.set(false);
                    *this.selected_seat.borrow_mut() = None;
                    this.apply_server_view(view);
                    overlays::sync_all(&this);
                    this.start_state_poll();
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    pub fn send_action(self: &Rc<Self>, action: Action) {
        let tid = self.active_table_id.borrow().clone();
        let seq = self.last_seq_seen.get();
        let body = json!({
            "tableId": tid,
            "expectedSeq": seq,
            "action": action,
        });
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post("api/action", &body).await {
                Ok(view) => {
                    this.apply_server_view(view);
                    overlays::sync_all(&this);
                }
                Err((_, msg)) => {
                    overlays::toast(&msg, "error");
                    if let Some(tid) = this.active_table_id.borrow().clone() {
                        let _ = this.load_state(&tid).await;
                    }
                }
            })
            .detach();
    }

    pub fn start_race(self: &Rc<Self>) {
        let tid = self.active_table_id.borrow().clone();
        let body = json!({ "tableId": tid });
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post("api/start", &body).await {
                Ok(view) => {
                    this.peeking.set(false);
                    this.apply_server_view(view);
                    overlays::sync_all(&this);
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    pub fn reset_round(self: &Rc<Self>) {
        let tid = self.active_table_id.borrow().clone();
        let body = json!({ "tableId": tid });
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post("api/reset", &body).await {
                Ok(view) => {
                    this.apply_server_view(view);
                    overlays::sync_all(&this);
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    pub fn lobby_post(self: &Rc<Self>, endpoint: &'static str, mut body: Value, toast_ok: Option<&'static str>) {
        if let Some(tid) = self.active_table_id.borrow().clone() {
            if let Some(obj) = body.as_object_mut() {
                obj.entry("tableId").or_insert(Value::String(tid));
            }
        }
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post(endpoint, &body).await {
                Ok(view) => {
                    this.apply_server_view(view);
                    overlays::sync_all(&this);
                    if let Some(msg) = toast_ok {
                        overlays::toast(msg, "success");
                    }
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    pub fn submit_rename(self: &Rc<Self>, seat: usize, name: String) {
        self.lobby_post(
            "api/lobby/rename",
            json!({ "seat": seat, "name": name }),
            Some("Name updated!"),
        );
    }

    // -----------------------------------------------------------------------
    // Admin Console API
    // -----------------------------------------------------------------------

    pub async fn refresh_admin_status(&self) {
        if let Ok(st) = api_get("api/admin/status").await {
            *self.admin_status.borrow_mut() = st;
        }
    }

    pub async fn refresh_admin_dashboard(&self) {
        if let Ok(v) = api_get("api/admin/games").await {
            *self.admin_games.borrow_mut() = v["games"].as_array().cloned().unwrap_or_default();
        }
        if let Ok(v) = api_get("api/admin/important-events").await {
            *self.important_events.borrow_mut() = v["events"].as_array().cloned().unwrap_or_default();
        }
    }

    pub fn admin_setup(self: &Rc<Self>, password: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_post("api/admin/setup", &json!({ "password": password })).await {
                    Ok(_) => {
                        overlays::toast("Admin password set!", "success");
                        this.refresh_admin_status().await;
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    pub fn admin_login(self: &Rc<Self>, password: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_post("api/admin/login", &json!({ "password": password })).await {
                    Ok(_) => {
                        overlays::toast("Logged in as admin.", "success");
                        this.refresh_admin_status().await;
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    pub fn admin_change_password(self: &Rc<Self>, current: String, password: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_post(
                    "api/admin/change-password",
                    &json!({ "current": current, "password": password }),
                )
                .await
                {
                    Ok(_) => {
                        overlays::toast("Admin password updated!", "success");
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    pub fn admin_logout(self: &Rc<Self>) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                let _ = api_post("api/admin/logout", &json!({})).await;
                this.refresh_admin_status().await;
                overlays::render_admin_modal(&this);
                overlays::toast("Admin signed out.", "info");
            })
            .detach();
    }

    pub fn admin_create_game(
        self: &Rc<Self>,
        label: String,
        host_name: String,
        seats: usize,
        robots: usize,
        ttl_hours: f64,
        turn_timeout_sec: u32,
        join_as_host: bool,
    ) {
        if join_as_host && !host_name.is_empty() {
            self.save_name(&host_name);
        }
        let body = json!({
            "label": label,
            "name": host_name,
            "seats": seats,
            "robots": robots,
            "ttlHours": ttl_hours,
            "turnTimeoutSec": turn_timeout_sec,
            "joinAsHost": join_as_host,
        });
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_post("api/admin/games", &body).await {
                Ok(res) => {
                    let tok = res["shareToken"].as_str().unwrap_or("").to_string();
                    this.refresh_admin_dashboard().await;
                    if join_as_host {
                        *this.invite_token.borrow_mut() = tok;
                        *this.solo.borrow_mut() = None;
                        *this.replay.borrow_mut() = None;
                        if !res["view"].is_null() {
                            this.apply_server_view(res["view"].clone());
                        }
                        overlays::show_admin_modal(&this, false);
                        overlays::sync_all(&this);
                        this.start_state_poll();
                        overlays::toast("Table created!", "success");
                    } else {
                        overlays::render_admin_modal(&this);
                        overlays::toast(&format!("Created link: {tok}"), "success");
                    }
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    pub fn admin_open_table(self: &Rc<Self>, table_id: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                *this.solo.borrow_mut() = None;
                *this.replay.borrow_mut() = None;
                if this.load_state(&table_id).await {
                    overlays::show_admin_modal(&this, false);
                    overlays::sync_all(&this);
                    this.start_state_poll();
                } else {
                    overlays::toast("Could not open table.", "error");
                }
            })
            .detach();
    }

    pub fn admin_delete_table(self: &Rc<Self>, table_id: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_delete(&format!("api/admin/games?table={table_id}")).await {
                    Ok(_) => {
                        if this.active_table_id.borrow().as_deref() == Some(table_id.as_str()) {
                            *this.active_table_id.borrow_mut() = None;
                            *this.view.borrow_mut() = None;
                        }
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                        overlays::sync_all(&this);
                        overlays::toast("Table deleted.", "info");
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    pub fn admin_rotate_token(self: &Rc<Self>, table_id: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_post("api/lobby/token/rotate", &json!({ "tableId": table_id })).await {
                    Ok(_) => {
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                        overlays::toast("Issued new invite token!", "success");
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    pub fn admin_revoke_token(self: &Rc<Self>, table_id: String) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| {
                match api_post("api/lobby/token/revoke", &json!({ "tableId": table_id })).await {
                    Ok(_) => {
                        this.refresh_admin_dashboard().await;
                        overlays::render_admin_modal(&this);
                        overlays::toast("Invite token revoked.", "info");
                    }
                    Err((_, msg)) => overlays::toast(&msg, "error"),
                }
            })
            .detach();
    }

    // -----------------------------------------------------------------------
    // Admin History Replay Scrubber
    // -----------------------------------------------------------------------

    pub fn enter_replay(self: &Rc<Self>, table_id: String, label: String) {
        *self.solo.borrow_mut() = None;
        overlays::show_admin_modal(self, false);
        overlays::hide_gate();
        *self.replay.borrow_mut() = Some(ReplayHudState {
            table_id: table_id.clone(),
            label,
            ..Default::default()
        });
        self.replay_seek(&table_id, u64::MAX);
    }

    pub fn replay_seek(self: &Rc<Self>, table_id: &str, seq: u64) {
        let url = if seq == u64::MAX {
            format!("api/admin/replay?table={table_id}&seq=last")
        } else {
            format!("api/admin/replay?table={table_id}&seq={seq}")
        };
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |_| match api_get(&url).await {
                Ok(res) => {
                    let Ok(st) = serde_json::from_value::<State>(res["state"].clone()) else {
                        return;
                    };
                    let (playing, show_insp, label) = {
                        let guard = this.replay.borrow();
                        guard
                            .as_ref()
                            .map(|r| (r.playing, r.show_inspector, r.label.clone()))
                            .unwrap_or((false, false, st.label.clone()))
                    };
                    let ev = &res["event"];
                    let ev_type = ev["type"].as_str().unwrap_or("").to_string();
                    let ev_actor = ev["actor"].as_str().unwrap_or("system").to_string();
                    let ev_pretty = serde_json::to_string_pretty(&ev["payload"])
                        .unwrap_or_else(|_| "{}".to_string());
                    if playing {
                        this.play_event_audio(&ev_type, &ev["payload"]);
                    }
                    let hud = ReplayHudState {
                        table_id: res["tableId"].as_str().unwrap_or("").to_string(),
                        label: if label.is_empty() { st.label.clone() } else { label },
                        seq: res["seq"].as_u64().unwrap_or(0),
                        first_seq: res["firstSeq"].as_u64().unwrap_or(1),
                        last_seq: res["lastSeq"].as_u64().unwrap_or(1),
                        pruned_before: res["prunedBefore"].as_u64().unwrap_or(0),
                        checkpoints: res["checkpoints"]
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_u64).collect())
                            .unwrap_or_default(),
                        playing,
                        event_type: ev_type,
                        event_actor: ev_actor,
                        event_payload_pretty: ev_pretty,
                        show_inspector: show_insp,
                    };
                    *this.replay.borrow_mut() = Some(hud.clone());
                    this.update_board(move |b, cx| b.set_replay(Some(hud), Some(st), cx));
                }
                Err((_, msg)) => overlays::toast(&msg, "error"),
            })
            .detach();
    }

    // -----------------------------------------------------------------------
    // Offline Solo / Pass-and-Play Mode (100% pure Rust in WASM)
    // -----------------------------------------------------------------------

    pub fn start_solo(self: &Rc<Self>, humans: usize, bots: usize) {
        let seed = (now_ms() as u64).wrapping_mul(0x9E37_79B9) ^ 0xCAFE_BABE;
        let engine = SoloEngine::start(humans, bots, seed);
        *self.replay.borrow_mut() = None;
        *self.solo.borrow_mut() = Some(engine);
        self.last_bot_step_ms.set(now_ms());
        overlays::show_solo_modal(false);
        overlays::hide_gate();
        self.push_solo_state();
        audio::play_dice();
    }

    fn solo_action(&self, action: Action) {
        let emitted = {
            let mut guard = self.solo.borrow_mut();
            let Some(ref mut engine) = *guard else {
                return;
            };
            match engine.human_action(action) {
                Ok(evs) => evs,
                Err(err) => {
                    overlays::toast(&err, "error");
                    return;
                }
            }
        };
        for ev in &emitted {
            self.play_event_audio(&ev.event_type, &ev.payload);
        }
        self.last_bot_step_ms.set(now_ms());
        self.push_solo_state();
    }

    fn step_solo_bot(&self) {
        let emitted = {
            let mut guard = self.solo.borrow_mut();
            let Some(ref mut engine) = *guard else {
                return;
            };
            engine.step_bot()
        };
        for ev in &emitted {
            self.play_event_audio(&ev.event_type, &ev.payload);
        }
        self.push_solo_state();
    }

    fn push_solo_state(&self) {
        let (st, final_bd) = {
            let guard = self.solo.borrow();
            let Some(ref engine) = *guard else {
                return;
            };
            (
                engine.state.clone(),
                if engine.state.phase == Phase::Finished {
                    engine.last_final_breakdown.clone()
                } else {
                    Vec::new()
                },
            )
        };
        let is_human_turn = st
            .current_player()
            .map(|p| !p.is_ai)
            .unwrap_or(false);
        let meta = BoardMeta {
            table_id: Some("SOLO".to_string()),
            label: st.label.clone(),
            seq: st.move_counter,
            share_token: None,
            turn_deadline_ms: None,
            you: YouMeta {
                sid: Some("solo-local".to_string()),
                is_admin: false,
                spectating: false,
                is_host: true,
                is_player: true,
                is_current: is_human_turn,
                seat: Some(0),
                my_seats: vec![0],
            },
            connected_sids: HashSet::from(["solo-local".to_string()]),
            sound_enabled: audio::is_enabled(),
            solo_mode: true,
            peeking: false,
        };
        self.update_board(move |b, cx| {
            b.apply_update(st, meta, cx);
            if !final_bd.is_empty() {
                b.trigger_final_ceremony(&final_bd, cx);
            }
        });
    }
}

pub fn install(client: Rc<Client>) {
    overlays::install(&client);
    client.start();
    CLIENT.with(|slot| *slot.borrow_mut() = Some(client));
}

pub fn intent_sink() -> UiSink {
    Rc::new(|intent: UiIntent| {
        let client = CLIENT.with(|slot| slot.borrow().clone());
        if let Some(c) = client {
            c.handle_intent(intent);
        }
    })
}

#[allow(dead_code)]
pub fn current_client() -> Option<Rc<Client>> {
    CLIENT.with(|slot| slot.borrow().clone())
}

// ---------------------------------------------------------------------------
// Fetch & Sleep helpers
// ---------------------------------------------------------------------------

async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(win) = web_sys::window() {
            let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

async fn api_request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, (u16, String)> {
    let window = web_sys::window().ok_or((0, "no window".to_string()))?;
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::SameOrigin);
    if let Some(b) = body {
        let s = serde_json::to_string(b).unwrap_or_else(|_| "{}".to_string());
        init.set_body(&JsValue::from_str(&s));
    }
    let req = Request::new_with_str_and_init(path, &init).map_err(|_| (0, "request error".to_string()))?;
    if body.is_some() {
        let _ = req.headers().set("content-type", "application/json");
    }
    let resp_val = wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&req))
        .await
        .map_err(|_| (0, "network error".to_string()))?;
    let resp: Response = resp_val.dyn_into().map_err(|_| (0, "bad response".to_string()))?;
    let status = resp.status();
    let text_val = wasm_bindgen_futures::JsFuture::from(
        resp.text().map_err(|_| (status, "read error".to_string()))?,
    )
    .await
    .map_err(|_| (status, "text error".to_string()))?;
    let text = text_val.as_string().unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": text }));
    if !resp.ok() {
        let msg = parsed["error"]
            .as_str()
            .unwrap_or("Request failed.")
            .to_string();
        return Err((status, msg));
    }
    Ok(parsed)
}

pub async fn api_get(path: &str) -> Result<Value, (u16, String)> {
    api_request("GET", path, None).await
}

pub async fn api_post(path: &str, body: &Value) -> Result<Value, (u16, String)> {
    api_request("POST", path, Some(body)).await
}

pub async fn api_delete(path: &str) -> Result<Value, (u16, String)> {
    api_request("DELETE", path, None).await
}

#[allow(dead_code)]
fn _keep_tile(_: DesertTileType) {}
