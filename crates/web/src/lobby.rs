//! Lobby UI: name field, "join table" and "start race".
//!
//! Why an HTML overlay instead of a GPUI widget: `gpui-pre 0.3.14` ships only
//! the platform plumbing for text input (`TextInputConfiguration`,
//! `TextInputStateChange`) — there is no `InputState`/`TextInput` element to
//! mount — and `crates/ui` belongs to a sibling card. The overlay lives in
//! `web/index.html` as `#lobby`, is styled over the canvas, and is read from
//! wasm here: the value of `#name` is sent with `Command::Join`, and
//! `#start` sends `Command::Start`. The wasm side is the only writer of
//! `display`, so the overlay can never shadow the board after the race starts.
//!
//! Everything here is best-effort DOM sugar: if the elements are missing (e.g.
//! a bare `debug.html`) the board's own GPUI buttons still work.

use std::rc::Rc;

use camelup_core::Phase;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Document, Event, HtmlElement, HtmlInputElement};

use crate::client::Client;

/// Wire the buttons once, then paint the current lobby state.
pub fn install(client: &Rc<Client>) {
    let Some(document) = document() else {
        return;
    };

    if let Some(input) = name_input(&document) {
        input.set_value(&client.name());
    }

    if let Some(button) = element(&document, "join") {
        let this = client.clone();
        let handler = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            this.join(submitted_name().or_else(|| Some(this.name())));
        });
        let _ = button.add_event_listener_with_callback("click", handler.as_ref().unchecked_ref());
        handler.forget();
    }

    if let Some(input) = name_input(&document) {
        let this = client.clone();
        let handler = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            let enter = event
                .dyn_ref::<web_sys::KeyboardEvent>()
                .map(|key| key.key() == "Enter")
                .unwrap_or(false);
            if enter && !this.is_joined(&this.snapshot()) {
                this.join(submitted_name().or_else(|| Some(this.name())));
            }
        });
        let _ = input.add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref());
        handler.forget();
    }

    if let Some(button) = element(&document, "start") {
        let this = client.clone();
        let handler = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            this.start_race();
        });
        let _ = button.add_event_listener_with_callback("click", handler.as_ref().unchecked_ref());
        handler.forget();
    }

    sync(client);
}

/// Repaint the overlay from the folded state: visible only in the lobby, the
/// join row only until we are seated, "start race" only once seated (enabled
/// from two players, which the rules require).
pub fn sync(client: &Client) {
    let Some(document) = document() else {
        return;
    };
    let Some(lobby) = element(&document, "lobby") else {
        return;
    };

    let state = client.snapshot();
    let joined = client.is_joined(&state);
    let open = state.phase == Phase::Lobby;
    show(&lobby, open);
    if !open {
        return;
    }

    if let Some(row) = element(&document, "join-row") {
        show(&row, !joined);
    }
    if let Some(start) = element(&document, "start") {
        show(&start, joined);
        let enough_players = state.players.len() >= 2;
        if enough_players {
            let _ = start.remove_attribute("disabled");
        } else {
            let _ = start.set_attribute("disabled", "");
        }
    }

    if let Some(roster) = element(&document, "roster") {
        let names: Vec<String> = state
            .players
            .iter()
            .map(|player| format!("{} · {} EP", player.name, player.coins))
            .collect();
        roster.set_inner_text(&if names.is_empty() {
            "no players yet".to_string()
        } else {
            names.join("  ·  ")
        });
    }

    if let Some(hint) = element(&document, "hint") {
        let text = if !joined {
            "pick a name, then join the table"
        } else if state.players.len() < 2 {
            "seated — waiting for at least one more player"
        } else {
            "ready — start the race when everyone is seated"
        };
        hint.set_inner_text(text);
    }

    if joined && client.snapshot().players.iter().any(|p| p.id == client.player_id()) {
        // Keep the join row hidden even if the state briefly lags behind the POST.
        if let Some(row) = element(&document, "join-row") {
            show(&row, false);
        }
        if let Some(start) = element(&document, "start") {
            show(&start, true);
        }
    }
}

/// Mirror the client status line into the overlay (the GPUI board shows it too).
pub fn set_status(message: &str) {
    let Some(document) = document() else {
        return;
    };
    if let Some(status) = element(&document, "status") {
        status.set_inner_text(message);
    }
}

fn submitted_name() -> Option<String> {
    let document = document()?;
    let input = name_input(&document)?;
    let value = input.value();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn document() -> Option<Document> {
    web_sys::window().and_then(|window| window.document())
}

fn element(document: &Document, id: &str) -> Option<HtmlElement> {
    document
        .get_element_by_id(id)
        .and_then(|element| element.dyn_into::<HtmlElement>().ok())
}

fn name_input(document: &Document) -> Option<HtmlInputElement> {
    document
        .get_element_by_id("name")
        .and_then(|element| element.dyn_into::<HtmlInputElement>().ok())
}

fn show(element: &HtmlElement, visible: bool) {
    let _ = element
        .style()
        .set_property("display", if visible { "flex" } else { "none" });
}
