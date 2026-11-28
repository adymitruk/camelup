//! Browser networking for the Camel Up client.
//!
//! The server is authoritative: `GET /api/state` seeds the board, `POST
//! /api/command` sends intents, `GET /api/events` backfills gaps and
//! `GET /api/stream` (SSE) pushes committed events. Events are folded locally
//! with `camelup_core::apply`, so the UI never mutates state optimistically and
//! a dropped connection can always be repaired from `last_seq`.
//!
//! Every request is same-origin with `credentials: "same-origin"`, so the
//! HttpOnly token cookie set by the `?token=` handshake travels with it.

use std::cell::RefCell;
use std::rc::Rc;

use camelup_core::{apply, Command, Event, EventPayload, State};
use gpui::{AppContext as _, AsyncApp, Entity, WeakEntity};
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{EventSource, MessageEvent, Request, RequestInit, Response};

use crate::lobby;

pub const ROOM: &str = "camelup";
const PLAYER_KEY: &str = "camelup.player_id";
const NAME_KEY: &str = "camelup.player_name";

thread_local! {
    static CLIENT: RefCell<Option<Rc<Client>>> = const { RefCell::new(None) };
}

pub struct Client {
    cx: AsyncApp,
    board: WeakEntity<camelup_ui::Board>,
    player_id: String,
    name: RefCell<String>,
    state: RefCell<State>,
    status: RefCell<String>,
    /// Live `EventSource`; replaced (closed + reopened at `last_seq`) whenever
    /// the stream drops, so a reconnect never replays from `since=0`.
    stream: RefCell<Option<EventSource>>,
}

impl Client {
    pub fn new(
        cx: AsyncApp,
        board: WeakEntity<camelup_ui::Board>,
        player_id: String,
        name: String,
    ) -> Rc<Self> {
        Rc::new(Client {
            cx,
            board,
            player_id,
            name: RefCell::new(name),
            state: RefCell::new(State::new(ROOM)),
            status: RefCell::new("waiting for the event log…".to_string()),
            stream: RefCell::new(None),
        })
    }

    pub fn player_id(&self) -> &str {
        &self.player_id
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn snapshot(&self) -> State {
        self.state.borrow().clone()
    }

    pub fn is_joined(&self, state: &State) -> bool {
        state
            .players
            .iter()
            .any(|player| player.id == self.player_id)
    }

    fn update_board(
        &self,
        f: impl FnOnce(&mut camelup_ui::Board, &mut gpui::Context<camelup_ui::Board>),
    ) {
        if let Some(board) = self.board.upgrade() {
            let mut cx = self.cx.clone();
            cx.update_entity(&board, f);
        }
    }

    fn push_state(&self, state: State) {
        *self.state.borrow_mut() = state;
        let snapshot = self.state.borrow().clone();
        self.update_board(move |board, cx| board.apply_state(snapshot, cx));
        lobby::sync(self);
    }

    pub fn set_status(&self, message: impl Into<String>) {
        let message = message.into();
        *self.status.borrow_mut() = message.clone();
        lobby::set_status(&message);
        self.update_board(move |board, cx| board.set_status(message, cx));
    }

    pub fn start(self: &Rc<Self>) {
        // Must not touch the board synchronously: `install` is called from the
        // GPUI launch closure, which already holds the App borrow. Schedule the
        // first update on the executor instead.
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |cx| {
                this.set_status("connecting…");
                match get_text(cx, &format!("api/state?room={ROOM}")).await {
                    Ok(text) => match serde_json::from_str::<StateReply>(&text) {
                        Ok(reply) => {
                            let since = reply.seq;
                            this.push_state(reply.state);
                            this.set_status(format!("connected · {since} event(s) on record"));
                            this.open_stream(since);
                        }
                        Err(error) => this.set_status(format!("bad state payload: {error}")),
                    },
                    Err(error) => this.set_status(format!("cannot reach the server: {error}")),
                }
            })
            .detach();
    }

    /// Store a display name: `localStorage` plus the board identity.
    pub fn set_name(self: &Rc<Self>, raw: &str) {
        let name = sanitize_name(raw, &self.player_id);
        remember_name(&name);
        *self.name.borrow_mut() = name.clone();
        let player_id = self.player_id.clone();
        self.update_board(move |board, cx| board.set_local_player(Some(player_id), cx));
    }

    /// Join the table with a name from the lobby overlay (or the stored one).
    pub fn join(self: &Rc<Self>, name: Option<String>) {
        if let Some(name) = name {
            self.set_name(&name);
        }
        if self.is_joined(&self.state.borrow()) {
            return;
        }
        let name = self.name();
        self.send(Command::Join {
            player_id: self.player_id.clone(),
            name,
        });
    }

    /// Start the race. Dice are server-rolled; the client sends empty dice.
    pub fn start_race(self: &Rc<Self>) {
        self.send(Command::Start {
            racing_dice: Default::default(),
            crazy_dice: Vec::new(),
        });
    }

    /// Send a command as this player.
    pub fn send(self: &Rc<Self>, command: Command) {
        let command = match command {
            // The board's own join button carries no name; fill in ours.
            Command::Join { .. } => Command::Join {
                player_id: self.player_id.clone(),
                name: self.name(),
            },
            other => other,
        };

        let body = serde_json::json!({
            "room": ROOM,
            "player_id": self.player_id,
            "command": command,
        })
        .to_string();

        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |cx| match post_json(cx, "api/command", &body).await {
                Ok(text) => match serde_json::from_str::<CommandReply>(&text) {
                    Ok(reply) => {
                        let accepted = reply.events.len();
                        this.push_state(reply.state);
                        this.set_status(format!("{accepted} event(s) accepted"));
                    }
                    Err(error) => this.set_status(format!("bad command reply: {error}")),
                },
                Err(error) => this.set_status(format!("command rejected: {error}")),
            })
            .detach();
    }

    /// Fold one stored event into the local state, ignoring duplicates.
    fn fold(&self, frame: StoredFrame) {
        let event = Event {
            seq: frame.seq,
            ts: frame.ts,
            actor: frame.actor,
            payload: frame.event,
        };
        let mut state = self.state.borrow_mut();
        if event.seq <= state.seq {
            return;
        }
        apply(&mut state, &event);
        let snapshot = state.clone();
        drop(state);
        self.push_state(snapshot);
        self.set_status(format!("event {} received", frame.seq));
    }

    fn close_stream(&self) {
        if let Some(source) = self.stream.borrow_mut().take() {
            source.close();
        }
    }

    /// Open `/api/stream` from `since`. Called on boot and after every drop.
    fn open_stream(self: &Rc<Self>, since: u64) {
        // `?no_sse=1` is a screenshot/debug aid: it keeps the page load finite
        // for headless capture, the board still renders the fetched state.
        if let Some(window) = web_sys::window()
            && window
                .location()
                .search()
                .unwrap_or_default()
                .contains("no_sse")
        {
            self.set_status("static snapshot (SSE disabled)");
            return;
        }
        self.close_stream();
        let url = format!("api/stream?room={ROOM}&since={since}");
        let Ok(source) = EventSource::new(&url) else {
            self.set_status("SSE unsupported in this browser");
            return;
        };

        let this = self.clone();
        let on_event = Closure::<dyn FnMut(MessageEvent)>::new(move |message: MessageEvent| {
            let Some(text) = message.data().as_string() else {
                return;
            };
            if let Ok(frame) = serde_json::from_str::<StoredFrame>(&text) {
                this.fold(frame);
            }
        });
        let _ = source.add_event_listener_with_callback("event", on_event.as_ref().unchecked_ref());
        on_event.forget();

        let this = self.clone();
        let on_hello = Closure::<dyn FnMut(MessageEvent)>::new(move |message: MessageEvent| {
            if let Some(text) = message.data().as_string()
                && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
                && let Some(seq) = value.get("seq").and_then(|seq| seq.as_u64())
            {
                this.set_status(format!("stream live · at event {seq}"));
            }
        });
        let _ = source.add_event_listener_with_callback("hello", on_hello.as_ref().unchecked_ref());
        on_hello.forget();

        let this = self.clone();
        let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            this.on_stream_error();
        });
        source.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        on_error.forget();

        *self.stream.borrow_mut() = Some(source);
    }

    /// The stream dropped: close it and reconnect from `last_seq` (EventSource
    /// would otherwise re-open the original URL and rely on seq de-duplication).
    fn on_stream_error(self: &Rc<Self>) {
        self.close_stream();
        self.set_status("event stream dropped · reconnecting…");
        // Small delay so a refused stream does not hot-loop.
        let this = self.clone();
        let callback = Closure::once_into_js(move || this.resync_and_reopen());
        let Ok(callback) = callback.dyn_into::<js_sys::Function>() else {
            self.resync_and_reopen();
            return;
        };
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&callback, 1_000);
        } else {
            self.resync_and_reopen();
        }
    }

    /// `GET /api/events?since=last_seq` to repair anything missed while offline,
    /// then reopen the stream at the new head.
    fn resync_and_reopen(self: &Rc<Self>) {
        let this = self.clone();
        self.cx
            .clone()
            .spawn(async move |cx| {
                let since = this.state.borrow().seq;
                match get_text(cx, &format!("api/events?room={ROOM}&since={since}")).await {
                    Ok(text) => match serde_json::from_str::<EventsReply>(&text) {
                        Ok(reply) => {
                            let missed = reply.events.len();
                            for frame in reply.events {
                                this.fold(frame);
                            }
                            if missed > 0 {
                                this.set_status(format!("caught up · {missed} missed event(s)"));
                            }
                        }
                        Err(error) => this.set_status(format!("bad events payload: {error}")),
                    },
                    Err(error) => this.set_status(format!("cannot resync: {error}")),
                }
                this.open_stream(this.state.borrow().seq);
            })
            .detach();
    }
}

pub fn install(client: Rc<Client>) {
    lobby::install(&client);
    client.start();
    CLIENT.with(|slot| *slot.borrow_mut() = Some(client));
}

pub fn send(command: Command) {
    let client = CLIENT.with(|slot| slot.borrow().clone());
    if let Some(client) = client {
        client.send(command);
    }
}

/// Load (or create) a stable player id and display name.
pub fn identity() -> (String, String) {
    let window = web_sys::window().expect("browser window");
    let storage = window.local_storage().ok().flatten();
    let mut id = storage
        .as_ref()
        .and_then(|storage| storage.get_item(PLAYER_KEY).ok().flatten())
        .unwrap_or_default();
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        id = random_hex();
        if let Some(storage) = &storage {
            let _ = storage.set_item(PLAYER_KEY, &id);
        }
    }
    let name = storage
        .as_ref()
        .and_then(|storage| storage.get_item(NAME_KEY).ok().flatten())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| default_name(&id));
    (id, name)
}

pub fn remember_name(name: &str) {
    if let Some(window) = web_sys::window()
        && let Ok(Some(storage)) = window.local_storage()
    {
        let _ = storage.set_item(NAME_KEY, name);
    }
}

fn default_name(player_id: &str) -> String {
    let tag: String = player_id.chars().take(4).collect();
    format!("Player {}", tag.to_uppercase())
}

fn sanitize_name(raw: &str, player_id: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        default_name(player_id)
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    if let Some(window) = web_sys::window()
        && let Ok(crypto) = window.crypto()
    {
        let _ = crypto.get_random_values_with_u8_array(&mut bytes);
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Deserialize)]
struct CommandReply {
    state: State,
    #[serde(default)]
    events: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct StateReply {
    state: State,
    seq: u64,
}

#[derive(Deserialize)]
struct EventsReply {
    #[serde(default)]
    events: Vec<StoredFrame>,
}

/// One hash-chained log line as served by `/api/events` and `/api/stream`.
#[derive(Deserialize)]
struct StoredFrame {
    seq: u64,
    #[serde(default)]
    ts: i64,
    #[serde(default)]
    actor: String,
    event: EventPayload,
}

async fn get_text(cx: &mut AsyncApp, path: &str) -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let init = RequestInit::new();
    init.set_method("GET");
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    let request = Request::new_with_str_and_init(path, &init).map_err(js_err)?;
    let response = wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(js_err)?;
    let response: Response = response.dyn_into().map_err(js_err)?;
    let text = wasm_bindgen_futures::JsFuture::from(response.text().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let _ = cx;
    let text = text.as_string().unwrap_or_default();
    if !response.ok() {
        return Err(format!("HTTP {} {text}", response.status()));
    }
    Ok(text)
}

async fn post_json(cx: &mut AsyncApp, path: &str, body: &str) -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    init.set_body(&JsValue::from_str(body));
    let request = Request::new_with_str_and_init(path, &init).map_err(js_err)?;
    request
        .headers()
        .set("content-type", "application/json")
        .map_err(js_err)?;
    let response = wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(js_err)?;
    let response: Response = response.dyn_into().map_err(js_err)?;
    let text = wasm_bindgen_futures::JsFuture::from(response.text().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let _ = cx;
    let text = text.as_string().unwrap_or_default();
    if !response.ok() {
        return Err(format!("HTTP {} {text}", response.status()));
    }
    Ok(text)
}

fn js_err(value: JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            js_sys::JSON::stringify(&value)
                .ok()
                .and_then(|text| text.as_string())
        })
        .unwrap_or_else(|| "javascript error".to_string())
}

pub fn command_sink() -> camelup_ui::CommandSink {
    Rc::new(|command: Command| send(command))
}

#[allow(dead_code)]
fn _types(_: &Entity<camelup_ui::Board>) {}
