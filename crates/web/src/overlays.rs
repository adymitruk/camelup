//! Pure-Rust DOM overlay controller (`web-sys`) for text-input modals,
//! Character Picker, Lobby, Admin Console, QR Code Pop-up, Inline Rename,
//! Solo Mode selector, and Toast notifications.

use std::rc::Rc;

use camelup_core::character_of;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Document, Event, HtmlElement, HtmlInputElement, HtmlSelectElement, KeyboardEvent};

use crate::audio;
use crate::client::{self, Client};
use crate::qr;

fn doc() -> Option<Document> {
    web_sys::window().and_then(|w| w.document())
}

fn el(id: &str) -> Option<HtmlElement> {
    doc()?
        .get_element_by_id(id)
        .and_then(|e| e.dyn_into::<HtmlElement>().ok())
}

fn input_val(id: &str) -> String {
    doc()
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .map(|i| i.value())
        .unwrap_or_default()
}

fn set_input_val(id: &str, val: &str) {
    if let Some(inp) = doc()
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
    {
        inp.set_value(val);
    }
}

fn select_val(id: &str) -> String {
    doc()
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<HtmlSelectElement>().ok())
        .map(|s| s.value())
        .unwrap_or_default()
}

fn set_select_val(id: &str, val: &str) {
    if let Some(sel) = doc()
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<HtmlSelectElement>().ok())
    {
        sel.set_value(val);
    }
}

fn set_visible(id: &str, visible: bool, display: &str) {
    if let Some(e) = el(id) {
        let _ = e
            .style()
            .set_property("display", if visible { display } else { "none" });
    }
}

fn set_text(id: &str, text: &str) {
    if let Some(e) = el(id) {
        e.set_inner_text(text);
    }
}

fn on_click(id: &str, f: impl FnMut(Event) + 'static) {
    if let Some(e) = el(id) {
        let cb = Closure::<dyn FnMut(Event)>::new(f);
        let _ = e.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

fn on_change(id: &str, f: impl FnMut(Event) + 'static) {
    if let Some(e) = el(id) {
        let cb = Closure::<dyn FnMut(Event)>::new(f);
        let _ = e.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

pub fn copy_to_clipboard(text: &str) {
    if let Some(win) = web_sys::window() {
        let clip = win.navigator().clipboard();
        let _ = clip.write_text(text);
        toast("Copied link to clipboard!", "success");
    }
}

pub fn toast(msg: &str, kind: &str) {
    let Some(container) = el("toasts") else {
        return;
    };
    let Some(d) = doc() else {
        return;
    };
    let Ok(node) = d.create_element("div") else {
        return;
    };
    node.set_class_name(&format!("toast toast-{kind}"));
    node.set_text_content(Some(msg));
    let _ = container.append_child(&node);

    let node_clone = node.clone();
    let cb = Closure::once_into_js(move || {
        node_clone.remove();
    });
    if let Some(win) = web_sys::window() {
        let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
            cb.unchecked_ref(),
            3200,
        );
    }
}

pub fn hide_gate() {
    set_visible("gate-overlay", false, "flex");
}

pub fn install(client: &Rc<Client>) {
    // Unlock WebAudio on first pointer gesture
    if let Some(d) = doc() {
        let cb = Closure::<dyn FnMut(Event)>::new(|_| audio::unlock());
        let _ = d.add_event_listener_with_callback("pointerdown", cb.as_ref().unchecked_ref());
        cb.forget();

        // Escape key closes QR / Rename / Solo / Admin modals
        let esc = Closure::<dyn FnMut(Event)>::new(|ev: Event| {
            if let Some(ke) = ev.dyn_ref::<KeyboardEvent>() {
                if ke.key() == "Escape" {
                    set_visible("qr-modal", false, "flex");
                    set_visible("rename-modal", false, "flex");
                    set_visible("solo-modal", false, "flex");
                    set_visible("admin-modal", false, "flex");
                }
            }
        });
        let _ = d.add_event_listener_with_callback("keydown", esc.as_ref().unchecked_ref());
        esc.forget();
    }

    // Pre-fill saved name
    let saved = client.saved_name();
    if !saved.is_empty() {
        set_input_val("join-name", &saved);
        set_input_val("admin-host-name", &saved);
    }

    // Base Gate buttons
    {
        let c = client.clone();
        on_click("gate-open-admin", move |_| {
            c.handle_intent(camelup_ui::UiIntent::OpenAdmin);
        });
    }
    {
        on_click("gate-open-solo", |_| {
            show_solo_modal(true);
        });
    }
    {
        let c = client.clone();
        on_click("gate-code-go", move |_| {
            let tok = input_val("gate-code-input").trim().to_uppercase();
            if tok.is_empty() {
                toast("Enter an invitation code (CML-XXXX-XXXX).", "error");
                return;
            }
            *c.invite_token.borrow_mut() = tok.clone();
            let this = c.clone();
            wasm_bindgen_futures::spawn_local(async move {
                match client::api_get(&format!("api/table?t={tok}")).await {
                    Ok(info) => {
                        let tid = info["tableId"].as_str().map(ToOwned::to_owned);
                        *this.active_table_id.borrow_mut() = tid;
                        *this.table_info.borrow_mut() = Some(info);
                        sync_all(&this);
                        this.start_table_poll();
                    }
                    Err((_, msg)) => toast(&msg, "error"),
                }
            });
        });
    }

    // Character Picker buttons
    {
        let c = client.clone();
        on_click("join-submit", move |_| {
            let name = input_val("join-name").trim().to_string();
            let name = if name.is_empty() { "Explorer".to_string() } else { name };
            let seat = *c.selected_seat.borrow();
            c.join_seat(name, seat, false);
        });
    }
    {
        let c = client.clone();
        on_click("join-spectate", move |_| {
            let name = input_val("join-name").trim().to_string();
            c.join_seat(if name.is_empty() { "Spectator".to_string() } else { name }, None, true);
        });
    }
    {
        let c = client.clone();
        on_click("join-back-lobby", move |_| {
            c.adding_local.set(false);
            sync_all(&c);
        });
    }

    // Lobby controls
    {
        let c = client.clone();
        on_click("lobby-peek", move |_| {
            c.peeking.set(true);
            c.push_current_meta();
            sync_all(&c);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-open-admin", move |_| {
            c.handle_intent(camelup_ui::UiIntent::OpenAdmin);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-add-human", move |_| {
            c.lobby_post("api/lobby/seat", json!({ "kind": "human" }), None);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-add-bot", move |_| {
            c.lobby_post("api/lobby/seat", json!({ "kind": "ai" }), None);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-add-local", move |_| {
            c.adding_local.set(true);
            if let Some(tok) = c.current_share_token() {
                *c.invite_token.borrow_mut() = tok.clone();
                let this = c.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    if let Ok(info) = client::api_get(&format!("api/table?t={tok}")).await {
                        *this.table_info.borrow_mut() = Some(info);
                    }
                    sync_all(&this);
                    this.start_table_poll();
                });
            } else {
                sync_all(&c);
            }
        });
    }
    {
        let c = client.clone();
        on_change("lobby-timer-select", move |_| {
            let secs: u64 = select_val("lobby-timer-select").parse().unwrap_or(60);
            c.lobby_post("api/lobby/timer", json!({ "seconds": secs }), None);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-start-race", move |_| {
            c.start_race();
        });
    }
    {
        let c = client.clone();
        on_click("lobby-copy-link", move |_| {
            if let Some(tok) = c.current_share_token() {
                copy_to_clipboard(&c.invite_url(&tok));
            }
        });
    }
    {
        let c = client.clone();
        on_click("lobby-show-qr", move |_| {
            c.handle_intent(camelup_ui::UiIntent::OpenQr);
        });
    }
    {
        let c = client.clone();
        on_click("lobby-rotate-link", move |_| {
            c.lobby_post("api/lobby/token/rotate", json!({}), Some("New invite link issued!"));
        });
    }
    {
        let c = client.clone();
        on_click("lobby-revoke-link", move |_| {
            c.lobby_post("api/lobby/token/revoke", json!({}), Some("Invite link revoked."));
        });
    }

    // QR modal buttons
    on_click("qr-close", |_| set_visible("qr-modal", false, "flex"));
    on_click("qr-copy", |_| {
        let url = input_val("qr-url-input");
        if !url.is_empty() {
            copy_to_clipboard(&url);
        }
    });

    // Rename modal buttons
    on_click("rename-cancel", |_| set_visible("rename-modal", false, "flex"));
    {
        let c = client.clone();
        on_click("rename-save", move |_| {
            let name = input_val("rename-input").trim().to_string();
            if name.is_empty() {
                toast("Enter a name.", "error");
                return;
            }
            if let Some(seat) = *c.rename_seat.borrow() {
                c.submit_rename(seat, name);
                set_visible("rename-modal", false, "flex");
            }
        });
    }

    // Solo modal buttons
    on_click("solo-cancel", |_| show_solo_modal(false));
    for &(btn_id, humans, bots) in &[
        ("solo-1v3", 1usize, 3usize),
        ("solo-1v2", 1, 2),
        ("solo-1v1", 1, 1),
        ("solo-2p", 2, 0),
        ("solo-4p", 4, 0),
        ("solo-5p", 5, 0),
    ] {
        let c = client.clone();
        on_click(btn_id, move |_| c.start_solo(humans, bots));
    }

    // Admin modal buttons
    on_click("admin-close", |_| set_visible("admin-modal", false, "flex"));
    {
        let c = client.clone();
        on_click("admin-setup-btn", move |_| {
            let p1 = input_val("admin-setup-pw");
            let p2 = input_val("admin-setup-pw2");
            if p1 != p2 {
                toast("Passwords do not match.", "error");
                return;
            }
            c.admin_setup(p1);
        });
    }
    {
        let c = client.clone();
        on_click("admin-login-btn", move |_| {
            let pw = input_val("admin-login-pw");
            set_input_val("admin-login-pw", "");
            c.admin_login(pw);
        });
    }
    {
        let c = client.clone();
        on_click("admin-create-enter", move |_| {
            submit_admin_create(&c, true);
        });
    }
    {
        let c = client.clone();
        on_click("admin-create-link", move |_| {
            submit_admin_create(&c, false);
        });
    }
    {
        let c = client.clone();
        on_click("admin-chpw-btn", move |_| {
            let cur = input_val("admin-chpw-cur");
            let next = input_val("admin-chpw-new");
            set_input_val("admin-chpw-cur", "");
            set_input_val("admin-chpw-new", "");
            c.admin_change_password(cur, next);
        });
    }
    {
        let c = client.clone();
        on_click("admin-logout-btn", move |_| {
            c.admin_logout();
        });
    }
}

fn submit_admin_create(c: &Rc<Client>, join_as_host: bool) {
    let label = input_val("admin-label");
    let host_name = input_val("admin-host-name");
    let seats: usize = select_val("admin-seats").parse().unwrap_or(4);
    let robots: usize = select_val("admin-robots").parse().unwrap_or(1);
    let ttl_hours: f64 = select_val("admin-ttl").parse().unwrap_or(24.0);
    let timeout: u32 = select_val("admin-timer").parse().unwrap_or(60);
    let host_name = if join_as_host && host_name.trim().is_empty() {
        "Host".to_string()
    } else {
        host_name
    };
    c.admin_create_game(label, host_name, seats, robots, ttl_hours, timeout, join_as_host);
}

pub fn show_qr_modal(url: &str, token: &str, label: &str) {
    set_text("qr-title", &format!("📱 {label}"));
    set_text("qr-token", token);
    set_input_val("qr-url-input", url);
    if let Some(box_el) = el("qr-svg-box") {
        box_el.set_inner_html(&qr::render_svg(url));
    }
    set_visible("qr-modal", true, "flex");
}

pub fn show_rename_modal(seat: usize, current: &str) {
    let ch = character_of(seat);
    set_text("rename-title", &format!("✏️ Rename {} {}", ch.icon, ch.name));
    set_input_val("rename-input", current);
    set_visible("rename-modal", true, "flex");
}

pub fn show_solo_modal(open: bool) {
    set_visible("solo-modal", open, "flex");
}

pub fn show_admin_modal(client: &Rc<Client>, open: bool) {
    if open {
        render_admin_modal(client);
    }
    set_visible("admin-modal", open, "flex");
}

pub fn sync_all(client: &Rc<Client>) {
    if client.solo.borrow().is_some() || client.replay.borrow().is_some() {
        set_visible("gate-overlay", false, "flex");
        return;
    }

    let view = client.view.borrow().clone();
    let table_info = client.table_info.borrow().clone();
    let adding_local = client.adding_local.get();

    // If seated in an active or finished race (and not adding local seat), hide gate!
    if let Some(ref v) = view {
        let phase = v["phase"].as_str().unwrap_or("lobby");
        if !adding_local && (phase != "lobby" || client.peeking.get()) {
            set_visible("gate-overlay", false, "flex");
            return;
        }
        if !adding_local && phase == "lobby" {
            set_visible("gate-overlay", true, "flex");
            set_visible("gate-base", false, "block");
            set_visible("gate-join", false, "block");
            set_visible("gate-lobby", true, "block");
            render_lobby(client, v);
            return;
        }
    }

    // Character Picker (either via ?t= invite or adding local character)
    if let Some(ref info) = table_info {
        if info["valid"].as_bool().unwrap_or(false) {
            set_visible("gate-overlay", true, "flex");
            set_visible("gate-base", false, "block");
            set_visible("gate-lobby", false, "block");
            set_visible("gate-join", true, "block");
            render_character_picker(client, info, adding_local);
            return;
        }
    }

    // Bare entry gate
    set_visible("gate-overlay", true, "flex");
    set_visible("gate-base", true, "block");
    set_visible("gate-join", false, "block");
    set_visible("gate-lobby", false, "block");
}

fn render_character_picker(client: &Rc<Client>, info: &Value, adding_local: bool) {
    let label = info["label"].as_str().unwrap_or("Camel Up Table");
    let seat_count = info["seatCount"].as_u64().unwrap_or(0);
    let ai_count = info["aiCount"].as_u64().unwrap_or(0);
    let phase = info["phase"].as_str().unwrap_or("lobby");
    set_text("join-table-title", &format!("🐪 {label}"));
    set_text(
        "join-table-meta",
        &format!("{seat_count} seats · {ai_count} robots · {}", phase.to_uppercase()),
    );
    set_visible("join-back-lobby", adding_local, "inline-flex");

    let Some(grid) = el("join-seats-grid") else {
        return;
    };
    grid.set_inner_html("");
    let Some(d) = doc() else {
        return;
    };
    let selected = *client.selected_seat.borrow();
    let mut open_count = 0usize;

    if let Some(seats) = info["seats"].as_array() {
        for row in seats {
            let seat = row["seat"].as_u64().unwrap_or(0) as usize;
            let kind = row["kind"].as_str().unwrap_or("human");
            let name = row["name"].as_str().unwrap_or("");
            let mine = row["mine"].as_bool().unwrap_or(false);
            let is_host = row["isHost"].as_bool().unwrap_or(false);
            let is_open = kind == "human" && name.is_empty() && phase == "lobby";
            if is_open {
                open_count += 1;
            }
            let ch = character_of(seat);

            let Ok(btn) = d.create_element("button") else {
                continue;
            };
            let mut cls = "seat-card".to_string();
            if is_open {
                cls.push_str(" seat-open");
            } else {
                cls.push_str(" seat-taken");
            }
            if selected == Some(seat) && is_open {
                cls.push_str(" seat-selected");
            }
            btn.set_class_name(&cls);

            let status_txt = if kind == "ai" {
                format!("🤖 {name}")
            } else if is_open {
                "OPEN — click to claim".to_string()
            } else if mine {
                format!("✓ {name} (yours)")
            } else if is_host {
                format!("👑 {name} (host)")
            } else {
                format!("{name} (taken)")
            };
            btn.set_inner_html(&format!(
                "<div class='seat-head'><span>{} {}</span></div><div class='seat-sub'>{}</div>",
                ch.icon,
                ch.name,
                escape_html(&status_txt)
            ));

            if is_open {
                let c = client.clone();
                let cb = Closure::<dyn FnMut(Event)>::new(move |_| {
                    *c.selected_seat.borrow_mut() = Some(seat);
                    sync_all(&c);
                });
                let _ = btn.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
                cb.forget();
            } else {
                let _ = btn.set_attribute("disabled", "true");
            }
            let _ = grid.append_child(&btn);
        }
    }

    set_visible("join-submit", open_count > 0 && phase == "lobby", "inline-flex");
    set_visible("join-spectate", true, "inline-flex");
}

fn render_lobby(client: &Rc<Client>, view: &Value) {
    let label = view["label"].as_str().unwrap_or("Camel Up Table");
    let is_host = view["you"]["isHost"].as_bool().unwrap_or(false);
    let my_sid = view["you"]["sid"].as_str().unwrap_or("");
    let host_sid = view["state"]["hostSid"].as_str().unwrap_or("");
    let timeout = view["state"]["turnTimeoutSec"].as_u64().unwrap_or(60);

    set_text("lobby-title", &format!("🐪 {label} — Lobby"));
    set_select_val("lobby-timer-select", &timeout.to_string());
    set_visible("lobby-host-bar", is_host, "flex");

    // Invite link
    if let Some(tok) = view["shareToken"].as_str() {
        set_input_val("lobby-invite-url", &client.invite_url(tok));
        let revoked = view["tokenRevoked"].as_bool().unwrap_or(false);
        set_text(
            "lobby-token-badge",
            if revoked { "REVOKED" } else { tok },
        );
    }

    let Some(list) = el("lobby-roster") else {
        return;
    };
    list.set_inner_html("");
    let Some(d) = doc() else {
        return;
    };

    let mut open_humans = 0usize;
    let seats = view["seats"].as_array().cloned().unwrap_or_default();
    for row in &seats {
        let seat = row["seat"].as_u64().unwrap_or(0) as usize;
        let kind = row["kind"].as_str().unwrap_or("human");
        let sid = row["sid"].as_str().unwrap_or("");
        let name = row["name"].as_str().unwrap_or("");
        let connected = row["connected"].as_bool().unwrap_or(false);
        let ch = character_of(seat);
        let is_seat_host = kind == "human" && !sid.is_empty() && sid == host_sid;
        if kind == "human" && sid.is_empty() {
            open_humans += 1;
        }

        let Ok(item) = d.create_element("div") else {
            continue;
        };
        item.set_class_name("roster-row");

        let dot_cls = if kind == "ai" {
            "dot dot-ai"
        } else if !sid.is_empty() && connected {
            "dot dot-on"
        } else if !sid.is_empty() {
            "dot dot-off"
        } else {
            "dot dot-open"
        };
        let disp = if kind == "ai" {
            format!("🤖 {name}")
        } else if sid.is_empty() {
            format!("Open human seat ({})", ch.name)
        } else {
            format!("{}{name}", if is_seat_host { "👑 " } else { "" })
        };

        let left = d.create_element("div").unwrap();
        left.set_class_name("roster-left");
        left.set_inner_html(&format!(
            "<span class='{dot_cls}'></span><span>{} {}</span>",
            ch.icon,
            escape_html(&disp)
        ));
        let _ = item.append_child(&left);

        let actions = d.create_element("div").unwrap();
        actions.set_class_name("roster-actions");

        // Rename button for own seat or host
        if kind == "human" && !sid.is_empty() && (is_host || sid == my_sid) {
            let b = d.create_element("button").unwrap();
            b.set_class_name("mini-btn");
            b.set_text_content(Some("✏️"));
            let c = client.clone();
            let cur_name = name.to_string();
            let cb = Closure::<dyn FnMut(Event)>::new(move |_| {
                *c.rename_seat.borrow_mut() = Some(seat);
                show_rename_modal(seat, &cur_name);
            });
            let _ = b.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
            cb.forget();
            let _ = actions.append_child(&b);
        }

        // Host revoke / remove buttons
        if is_host {
            if kind == "human" && !sid.is_empty() && sid != my_sid {
                let b = d.create_element("button").unwrap();
                b.set_class_name("mini-btn danger");
                b.set_text_content(Some("Revoke"));
                let c = client.clone();
                let cb = Closure::<dyn FnMut(Event)>::new(move |_| {
                    c.lobby_post("api/lobby/revoke", json!({ "seat": seat }), Some("Player revoked."));
                });
                let _ = b.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
                cb.forget();
                let _ = actions.append_child(&b);
            } else if sid.is_empty() {
                let b = d.create_element("button").unwrap();
                b.set_class_name("mini-btn danger");
                b.set_text_content(Some("×"));
                let c = client.clone();
                let cb = Closure::<dyn FnMut(Event)>::new(move |_| {
                    c.lobby_post("api/lobby/remove", json!({ "seat": seat }), None);
                });
                let _ = b.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
                cb.forget();
                let _ = actions.append_child(&b);
            }
        }
        let _ = item.append_child(&actions);
        let _ = list.append_child(&item);
    }

    set_visible("lobby-add-local", open_humans > 0, "inline-flex");
    if let Some(start_btn) = el("lobby-start-race") {
        if seats.len() >= 2 {
            let _ = start_btn.remove_attribute("disabled");
        } else {
            let _ = start_btn.set_attribute("disabled", "true");
        }
    }
}

pub fn render_admin_modal(client: &Rc<Client>) {
    let st = client.admin_status.borrow().clone();
    let configured = st["configured"].as_bool().unwrap_or(false);
    let logged_in = st["loggedIn"].as_bool().unwrap_or(false);

    set_visible("admin-setup-view", !configured, "block");
    set_visible("admin-login-view", configured && !logged_in, "block");
    set_visible("admin-dash-view", configured && logged_in, "block");

    if !(configured && logged_in) {
        return;
    }

    // Render multi-game registry
    if let (Some(list), Some(d)) = (el("admin-games-list"), doc()) {
        list.set_inner_html("");
        let games = client.admin_games.borrow().clone();
        if games.is_empty() {
            list.set_inner_html("<p class='muted'>No tables yet — create one above!</p>");
        }
        for g in games {
            let tid = g["tableId"].as_str().unwrap_or("").to_string();
            let label = g["label"].as_str().unwrap_or(&tid).to_string();
            let tok = g["shareToken"].as_str().unwrap_or("").to_string();
            let phase = g["phase"].as_str().unwrap_or("lobby");
            let seq = g["seq"].as_u64().unwrap_or(0);
            let cks = g["checkpoints"].as_u64().unwrap_or(0);
            let active = g["tokenActive"].as_bool().unwrap_or(false);
            let revoked = g["tokenRevoked"].as_bool().unwrap_or(false);

            let card = d.create_element("div").unwrap();
            card.set_class_name("game-row");

            let badge = if revoked {
                "REVOKED"
            } else if !active {
                "EXPIRED"
            } else {
                phase
            };

            let info = d.create_element("div").unwrap();
            info.set_class_name("game-info");
            info.set_inner_html(&format!(
                "<strong>{}</strong> <span class='badge'>{}</span><div class='muted'>{} · {} events · {} checkpoints</div>",
                escape_html(&label),
                escape_html(&badge.to_uppercase()),
                escape_html(&tok),
                seq,
                cks
            ));
            let _ = card.append_child(&info);

            let btns = d.create_element("div").unwrap();
            btns.set_class_name("game-actions");

            let add_btn = |text: &str, extra_cls: &str, f: Box<dyn FnMut(Event)>| {
                let b = d.create_element("button").unwrap();
                b.set_class_name(&format!("mini-btn {extra_cls}"));
                b.set_text_content(Some(text));
                let cb = Closure::<dyn FnMut(Event)>::wrap(f);
                let _ = b.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
                cb.forget();
                let _ = btns.append_child(&b);
            };

            if !tok.is_empty() {
                let url = client.invite_url(&tok);
                let url_c = url.clone();
                add_btn("📋 Copy", "", Box::new(move |_| copy_to_clipboard(&url_c)));
                let tok_c = tok.clone();
                let lbl_c = label.clone();
                add_btn("📱 QR", "", Box::new(move |_| show_qr_modal(&url, &tok_c, &lbl_c)));
            }
            {
                let c = client.clone();
                let t = tid.clone();
                add_btn("🐪 Open", "primary", Box::new(move |_| c.admin_open_table(t.clone())));
            }
            {
                let c = client.clone();
                let t = tid.clone();
                let l = label.clone();
                add_btn("🎞️ History", "", Box::new(move |_| c.enter_replay(t.clone(), l.clone())));
            }
            {
                let c = client.clone();
                let t = tid.clone();
                add_btn("↻ Token", "", Box::new(move |_| c.admin_rotate_token(t.clone())));
            }
            {
                let c = client.clone();
                let t = tid.clone();
                add_btn("🚫 Revoke", "", Box::new(move |_| c.admin_revoke_token(t.clone())));
            }
            {
                let c = client.clone();
                let t = tid.clone();
                add_btn("🗑 Delete", "danger", Box::new(move |_| c.admin_delete_table(t.clone())));
            }

            let _ = card.append_child(&btns);
            let _ = list.append_child(&card);
        }
    }

    // Render protected important-events feed
    if let Some(feed) = el("admin-audit-list") {
        let evs = client.important_events.borrow();
        let mut html = String::new();
        for ev in evs.iter().rev().take(15) {
            let seq = ev["seq"].as_u64().unwrap_or(0);
            let ty = ev["type"].as_str().unwrap_or("EVENT");
            let data = serde_json::to_string(&ev["data"]).unwrap_or_default();
            html.push_str(&format!(
                "<div class='audit-row'>#{} <strong>{}</strong> <span class='muted'>{}</span></div>",
                seq,
                escape_html(ty),
                escape_html(&data)
            ));
        }
        if html.is_empty() {
            html = "<div class='muted'>No audit records yet.</div>".to_string();
        }
        feed.set_inner_html(&html);
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
