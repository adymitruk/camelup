//! Browser networking for the Camel Up client.
//!
//! The server is authoritative: `GET /api/state` seeds the board, `POST
//! /api/command` sends intents, `GET /api/stream` (SSE) pushes committed events.
//! Events are folded locally with `camelup_core::apply`, so the UI never mutates
//! state optimistically.

use std::cell::RefCell;
use std::rc::Rc;

use camelup_core::{apply, Command, Event, EventPayload, State};
use gpui::{AppContext as _, AsyncApp, Entity, WeakEntity};
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use web_sys::{EventSource, MessageEvent, Request, RequestInit, Response};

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
        })
    }

    fn update_board(&self, f: impl FnOnce(&mut camelup_ui::Board, &mut gpui::Context<camelup_ui::Board>)) {
        if let Some(board) = self.board.upgrade() {
            let mut cx = self.cx.clone();
            cx.update_entity(&board, f);
        }
    }

    fn push_state(&self, state: State) {
        *self.state.borrow_mut() = state.clone();
        self.update_board(move |board, cx| board.apply_state(state, cx));
    }

    fn set_status(&self, message: impl Into<String>) {
        let message = message.into();
        self.update_board(move |board, cx| board.set_status(message, cx));
    }

    pub fn start(self: &Rc<Self>) {
        // Must not touch the board synchronously: `install` is called from the
        // GPUI launch closure, which already holds the App borrow. Schedule the
        // first update on the executor instead.
        let this = self.clone();
        self.cx.clone().spawn(async move |cx| {
            this.set_status("connecting…");
            match get_text(cx, "/api/state").await {
                Ok(text) => match serde_json::from_str::<StateReply>(&text) {
                    Ok(reply) => {
                        this.push_state(reply.state);
                        this.set_status(format!("connected · {} events", reply.seq));
                        this.open_stream(reply.seq);
                    }
                    Err(error) => this.set_status(format!("bad state payload: {error}")),
                },
                Err(error) => this.set_status(format!("cannot reach the server: {error}")),
            }
        })
        .detach();
    }

    /// Send a command as this player.
    pub fn send(self: &Rc<Self>, command: Command) {
        let command = match command {
            Command::Join { .. } => {
                let chosen = prompt_name(&self.name.borrow());
                if chosen != *self.name.borrow() {
                    remember_name(&chosen);
                    *self.name.borrow_mut() = chosen.clone();
                }
                Command::Join {
                    player_id: self.player_id.clone(),
                    name: chosen,
                }
            }
            other => other,
        };

        let body = serde_json::json!({
            "room": ROOM,
            "player_id": self.player_id,
            "command": command,
        })
        .to_string();

        let this = self.clone();
        self.cx.clone().spawn(async move |cx| match post_json(cx, "/api/command", &body).await {
            Ok(text) => match serde_json::from_str::<CommandReply>(&text) {
                Ok(reply) => {
                    this.push_state(reply.state);
                    this.set_status(format!("{} event(s) accepted", reply.events.len()));
                }
                Err(error) => this.set_status(format!("bad command reply: {error}")),
            },
            Err(error) => this.set_status(format!("command failed: {error}")),
        })
        .detach();
    }

    fn fold(&self, frame: StreamFrame) {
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

    fn open_stream(self: &Rc<Self>, since: u64) {
        // `?no_sse=1` is a screenshot/debug aid: it keeps the page load finite
        // for headless capture, the board still renders the fetched state.
        if let Some(window) = web_sys::window()
            && window.location().search().unwrap_or_default().contains("no_sse")
        {
            self.set_status("static snapshot (SSE disabled)");
            return;
        }
        let url = format!("/api/stream?room={ROOM}&since={since}");
        let Ok(source) = EventSource::new(&url) else {
            self.set_status("SSE unsupported in this browser");
            return;
        };

        let this = self.clone();
        let listener = Closure::<dyn FnMut(MessageEvent)>::new(move |message: MessageEvent| {
            let Some(text) = message.data().as_string() else {
                return;
            };
            if let Ok(frame) = serde_json::from_str::<StreamFrame>(&text) {
                this.fold(frame);
            }
        });
        let _ = source.add_event_listener_with_callback("event", listener.as_ref().unchecked_ref());
        listener.forget();

        let this = self.clone();
        let error_listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            this.set_status("event stream reconnecting…");
        });
        source.set_onerror(Some(error_listener.as_ref().unchecked_ref()));
        error_listener.forget();

        // Keep the EventSource alive for the page lifetime.
        std::mem::forget(source);
    }
}

pub fn install(client: Rc<Client>) {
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
        .and_then(|s| s.get_item(PLAYER_KEY).ok().flatten())
        .unwrap_or_default();
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        id = random_hex();
        if let Some(storage) = &storage {
            let _ = storage.set_item(PLAYER_KEY, &id);
        }
    }
    let name = storage
        .as_ref()
        .and_then(|s| s.get_item(NAME_KEY).ok().flatten())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("Player {}", &id[..4].to_uppercase()));
    (id, name)
}

pub fn remember_name(name: &str) {
    if let Some(window) = web_sys::window()
        && let Ok(Some(storage)) = window.local_storage()
    {
        let _ = storage.set_item(NAME_KEY, name);
    }
}

fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    if let Some(window) = web_sys::window()
        && let Ok(crypto) = window.crypto()
    {
        let _ = crypto.get_random_values_with_u8_array(&mut bytes);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn prompt_name(current: &str) -> String {
    let Some(window) = web_sys::window() else {
        return current.to_string();
    };
    match window.prompt_with_message_and_default("Your name at the table", current) {
        Ok(Some(name)) if !name.trim().is_empty() => name.trim().to_string(),
        _ => current.to_string(),
    }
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
struct StreamFrame {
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
    if !response.ok() {
        return Err(format!("HTTP {}", response.status()));
    }
    let text = wasm_bindgen_futures::JsFuture::from(response.text().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let _ = cx;
    Ok(text.as_string().unwrap_or_default())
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
    let text = text.as_string().unwrap_or_default();
    let _ = cx;
    if !response.ok() {
        return Err(format!("HTTP {} {}", response.status(), text));
    }
    Ok(text)
}

fn js_err(value: JsValue) -> String {
    value
        .as_string()
        .or_else(|| js_sys::JSON::stringify(&value).ok().and_then(|s| s.as_string()))
        .unwrap_or_else(|| "javascript error".to_string())
}

pub fn command_sink() -> camelup_ui::CommandSink {
    Rc::new(|command: Command| send(command))
}

#[allow(dead_code)]
fn _types(_: &Entity<camelup_ui::Board>) {}
