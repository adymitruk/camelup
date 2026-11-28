//! Camel Up board rendered with GPUI. This crate is platform-agnostic: the wasm
//! crate and (optionally) a native binary both mount [`Board`].
//!
//! The view never mutates game state optimistically. It renders the last state
//! folded from the server's event log; commands go over HTTP and the resulting
//! events come back through the event stream. Widgets only emit commands through
//! the [`CommandSink`] passed to [`Board::new`].

pub mod art;
pub mod logic;

use std::rc::Rc;

use camelup_core::{
    Camel, CamelColor, Command, CrazyColor, Die, OverallKind, Phase, State, TRACK_SPACES,
};
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, rgb, AnyElement, Bounds, ClickEvent,
    Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window,
};

pub use art::{camel_color, camel_name, crazy_color, crazy_name};
pub use logic::demo_state;

pub const FONT_FAMILY: &str = "DejaVu Sans";

/// Tiny fluent conditional helper (gpui's own `FluentBuilder` lives behind a
/// prelude path this crate does not import).
trait When: Sized {
    fn when(self, condition: bool, then: impl FnOnce(Self) -> Self) -> Self {
        if condition {
            then(self)
        } else {
            self
        }
    }

    fn when_some<T>(self, option: Option<T>, then: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => then(self, value),
            None => self,
        }
    }
}

impl<T> When for T {}

/// Commands leave the board through this sink; the wasm client wires it to its
/// HTTP `POST /api/command` call.
pub type CommandSink = Rc<dyn Fn(Command)>;

pub fn describe_phase(phase: Phase) -> &'static str {
    logic::phase_name(phase)
}

// ---------------------------------------------------------------------------
// sizes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Sizes {
    compact: bool,
    space_w: f32,
    space_h: f32,
    gate_w: f32,
    rail_w: f32,
    side_w: f32,
    pad: f32,
}

impl Sizes {
    fn for_viewport(compact: bool) -> Self {
        if compact {
            Sizes {
                compact,
                space_w: 42.0,
                space_h: 100.0,
                gate_w: 36.0,
                rail_w: 0.0,
                side_w: 0.0,
                pad: 10.0,
            }
        } else {
            Sizes {
                compact,
                space_w: 45.0,
                space_h: 122.0,
                gate_w: 44.0,
                rail_w: 214.0,
                side_w: 306.0,
                pad: 14.0,
            }
        }
    }

    fn label_h(&self) -> f32 {
        if self.compact {
            20.0
        } else {
            22.0
        }
    }

    fn radius(&self) -> f32 {
        12.0
    }
}

// ---------------------------------------------------------------------------
// board
// ---------------------------------------------------------------------------

pub struct Board {
    pub state: State,
    pub status: String,
    on_command: CommandSink,
    /// Rolling tail of human-readable happenings, derived by diffing states.
    log: Vec<String>,
    /// The player this screen belongs to. `None` follows the current player,
    /// which keeps the board usable as a hot-seat table.
    local_player: Option<String>,
    /// `Some(boo)` while the spectator tile is armed and waiting for a space.
    spectator_armed: Option<bool>,
}

impl Board {
    /// Primary constructor: render `state` and send every action to `on_command`.
    pub fn new(state: State, on_command: CommandSink) -> Self {
        let log = logic::seed_log(&state);
        Board {
            state,
            status: "waiting for the event log…".to_string(),
            on_command,
            log,
            local_player: None,
            spectator_armed: None,
        }
    }

    /// Convenience constructor for previews and native harnesses: renders the
    /// state but swallows commands.
    pub fn standalone(state: State) -> Self {
        Board::new(state, Rc::new(|_| {}))
    }

    /// Replace the rendered state (comes from the event stream / REST snapshot).
    pub fn apply_state(&mut self, state: State, cx: &mut Context<Self>) {
        let mut fresh = logic::describe_changes(&self.state, &state);
        if fresh.is_empty() && self.log.is_empty() {
            fresh = logic::seed_log(&state);
        }
        self.log.append(&mut fresh);
        let excess = self.log.len().saturating_sub(40);
        if excess > 0 {
            self.log.drain(..excess);
        }
        self.spectator_armed = None;
        self.state = state;
        cx.notify();
    }

    /// Free-text status line (connection state, errors from the server, …).
    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    /// Pin the board to a particular player (their hand, their turn highlight).
    /// Passing `None` follows whoever is on turn.
    pub fn set_local_player(&mut self, player_id: Option<String>, cx: &mut Context<Self>) {
        self.local_player = player_id;
        cx.notify();
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    fn me(&self) -> Option<&camelup_core::Player> {
        match self.local_player.as_deref() {
            Some(id) => self.state.player(id).or_else(|| self.state.current()),
            None => self.state.current(),
        }
    }

    fn me_id(&self) -> Option<String> {
        self.me().map(|p| p.id.clone())
    }

    fn is_my_turn(&self) -> bool {
        logic::is_turn(&self.state, self.me_id().as_deref())
    }

    fn fire(&mut self, command: Command, cx: &mut Context<Self>) {
        let label = logic::command_label(&command);
        (self.on_command)(command);
        self.status = format!("sent: {label}");
        self.log.push(format!("→ {label}"));
        let excess = self.log.len().saturating_sub(40);
        if excess > 0 {
            self.log.drain(..excess);
        }
        self.spectator_armed = None;
        cx.notify();
    }

    fn arm_spectator(&mut self, boo: bool, cx: &mut Context<Self>) {
        if self.spectator_armed == Some(boo) {
            self.spectator_armed = None;
        } else {
            self.spectator_armed = Some(boo);
        }
        cx.notify();
    }
}

// ---------------------------------------------------------------------------
// small building blocks
// ---------------------------------------------------------------------------

fn player_accent(index: usize) -> u32 {
    const PALETTE: [u32; 8] = [
        0xCF6A3E, 0x3E8F7C, 0x8C6BB1, 0xD1A03C, 0x4E7BC7, 0xB45A7A, 0x6D8B3B, 0x8A6A4F,
    ];
    PALETTE[index % PALETTE.len()]
}

fn panel(radius: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.))
        .flex_shrink_0()
        .rounded(px(radius))
        .bg(hsla_of(art::TABLE_WARM, 0.92))
        .border_1()
        .border_color(hsla_of(0xFFFFFF, 0.07))
}

fn panel_title(text: &str) -> Div {
    div()
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(hsla_of(art::CREAM, 0.55))
        .child(text.to_uppercase())
}

fn pill(text: impl Into<String>, accent: u32, filled: bool) -> Div {
    let text = text.into();
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(if filled {
            hsla_of(accent, 0.9)
        } else {
            hsla_of(accent, 0.16)
        })
        .border_1()
        .border_color(hsla_of(accent, 0.55))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(if filled {
            tone(art::INK)
        } else {
            hsla_of(accent_light(accent), 0.95)
        })
        .child(text)
}

fn accent_light(hex: u32) -> u32 {
    let hsl: Hsla = rgb(hex).into();
    let mut out = hsl;
    out.l = (out.l + 0.22).min(0.92);
    out.s = (out.s - 0.1).max(0.0);
    let rgba: gpui::Rgba = out.into();
    rgba_to_hex(rgba)
}

fn rgba_to_hex(rgba: gpui::Rgba) -> u32 {
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}

fn tone(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn hsla_of(hex: u32, alpha: f32) -> Hsla {
    let mut color = tone(hex);
    color.a = alpha;
    color
}

/// Canvas wrapper: `data` is produced in prepaint and handed to `paint`.
fn art<T: 'static>(
    w: f32,
    h: f32,
    data: T,
    paint: impl FnOnce(Bounds<gpui::Pixels>, &T, &mut Window) + 'static,
) -> AnyElement {
    canvas(
        move |_bounds, _window, _cx| data,
        move |bounds, data, window, _cx| paint(bounds, &data, window),
    )
    .w(px(w))
    .h(px(h))
    .flex_none()
    .into_any_element()
}

/// Labels worn by chips: dark text on light pieces, cream on dark ones.
fn ink_on(hex: u32) -> Hsla {
    let hsl: Hsla = rgb(hex).into();
    if hsl.l > 0.55 {
        hsla_of(art::INK, 0.92)
    } else {
        hsla_of(art::CREAM, 0.96)
    }
}

fn color_chip(color: CamelColor, value: Option<u8>, size: f32) -> AnyElement {
    let hex = camel_color(color);
    let mut chip = div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size))
        .rounded(px(4.))
        .bg(tone(hex))
        .border_1()
        .border_color(hsla_of(0x000000, 0.35))
        .text_size(px(size * 0.56))
        .font_weight(FontWeight::BOLD)
        .text_color(ink_on(hex));
    if let Some(value) = value {
        chip = chip.child(format!("{value}"));
    }
    chip.into_any_element()
}

fn crazy_chip(color: CrazyColor, size: f32) -> AnyElement {
    let hex = crazy_color(color);
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size))
        .rounded(px(4.))
        .bg(tone(hex))
        .border_1()
        .border_color(hsla_of(0x000000, 0.45))
        .text_size(px(size * 0.5))
        .font_weight(FontWeight::BOLD)
        .text_color(ink_on(hex))
        .child("✱")
        .into_any_element()
}

fn coin_badge(total: i64, size: f32) -> AnyElement {
    let ones = total.rem_euclid(5);
    let fives = total.div_euclid(5);
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .child(art(size * 1.55, size * 0.8, (ones, fives), |bounds, data, window| {
            art::paint_coins(art::Pen::fit(bounds), window, data.0, data.1);
        }))
        .child(
            div()
                .text_size(px(size * 0.52))
                .font_weight(FontWeight::BOLD)
                .text_color(hsla_of(art::BRASS, 1.0))
                .child(format!("{total}")),
        )
        .into_any_element()
}

fn ticket_label(value: u8, size: f32) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size * 0.72))
        .rounded(px(3.))
        .bg(hsla_of(art::CREAM, 0.92))
        .border_1()
        .border_color(hsla_of(art::SAND_EDGE, 0.55))
        .text_size(px(size * 0.46))
        .font_weight(FontWeight::BOLD)
        .text_color(hsla_of(art::INK, 0.9))
        .child(format!("{value}"))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// render
// ---------------------------------------------------------------------------

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let compact = width < 840.0;
        let s = Sizes::for_viewport(compact);

        let body = if compact {
            self.body_compact(&s, cx)
        } else {
            self.body_wide(&s, cx)
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_FAMILY)
            .bg(tone(art::TABLE))
            .text_color(hsla_of(art::CREAM, 0.92))
            .child(self.top_bar(&s, cx))
            .child(body)
    }
}

impl Board {
    // -- chrome -------------------------------------------------------------

    fn top_bar(&mut self, s: &Sizes, _cx: &mut Context<Self>) -> AnyElement {
        let leg = self.state.leg.max(1);
        let phase = logic::phase_name(self.state.phase);
        let phase_accent = match self.state.phase {
            Phase::Lobby => art::WATER,
            Phase::Racing => art::BRASS,
            Phase::Finished => 0xC63A3A,
        };
        let turn_name = self
            .state
            .current()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "—".to_string());
        let turn_index = self.state.current_player;
        let mine = self.is_my_turn();
        let me_name = self
            .me()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "spectator".to_string());

        let logo = div()
            .flex()
            .flex_col()
            .gap(px(0.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(if s.compact { 18. } else { 23. }))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::CREAM, 0.98))
                            .child("CAMEL UP"),
                    )
                    .child(
                        div()
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::BRASS, 0.95))
                            .child("SECOND EDITION"),
                    ),
            )
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(hsla_of(art::CREAM, 0.45))
                    .child(format!(
                        "room {} · {} players · you are {}",
                        self.state.room,
                        self.state.players.len(),
                        me_name
                    )),
            );

        let status_pills = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(pill(format!("LEG {leg}"), art::BRASS, true))
            .child(pill(phase.to_uppercase(), phase_accent, false))
            .when(!s.compact, |el| {
                el.child(pill(
                    format!("{} / {}", self.state.seq, self.log.len()),
                    art::CREAM,
                    false,
                ))
            });

        let turn = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(10.))
            .bg(hsla_of(if mine { 0x2E6B72 } else { art::TABLE_WARM }, 0.9))
            .border_1()
            .border_color(hsla_of(if mine { 0x6FC2B4 } else { art::CREAM }, 0.25))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded_full()
                    .bg(tone(player_accent(turn_index)))
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hsla_of(art::INK, 0.9))
                    .child(
                        turn_name
                            .chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_default(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::CREAM, 0.5))
                            .child(if mine { "YOUR TURN" } else { "TO ACT" }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::CREAM, 0.95))
                            .child(turn_name),
                    ),
            );

        let inner = if s.compact {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .w_full()
                        .child(logo)
                        .child(turn),
                )
                .child(status_pills)
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .w_full()
                .child(logo)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(14.))
                        .child(status_pills)
                        .child(turn),
                )
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .when(!s.compact, |el| el.h(px(62.)))
            .when(s.compact, |el| el.py(px(6.)))
            .px(px(s.pad + 4.))
            .flex_shrink_0()
            .bg(linear_gradient(
                180.,
                linear_color_stop(tone(0x241B14), 0.0),
                linear_color_stop(tone(art::TABLE), 1.0),
            ))
            .border_b_1()
            .border_color(hsla_of(art::BRASS, 0.25))
            .child(inner)
            .into_any_element()
    }

    fn body_wide(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.))
            .gap(px(s.pad))
            .px(px(s.pad))
            .py(px(s.pad))
            .child(self.rail(s, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(s.pad))
                    .child(self.track_card(s, cx))
                    .child(self.action_bar(s, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_h(px(0.))
                            .gap(px(s.pad))
                            .child(self.standings_panel(s, cx))
                            .child(self.log_panel(s)),
                    ),
            )
            .child(self.side_column(s, cx))
            .into_any_element()
    }

    fn body_compact(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("camelup-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .gap(px(10.))
            .px(px(10.))
            .py(px(10.))
            .overflow_y_scroll()
            .child(self.track_card(s, cx))
            .child(self.action_bar(s, cx))
            .child(self.standings_panel(s, cx))
            .child(self.players_strip(s, cx))
            .child(self.betting_panel(s, cx))
            .child(self.pyramid_panel(s, cx))
            .child(self.piles_panel(s, cx))
            .child(self.bank_panel(s))
            .child(self.log_panel(s))
            .into_any_element()
    }

    // -- left rail ----------------------------------------------------------

    fn rail(&mut self, s: &Sizes, _cx: &mut Context<Self>) -> AnyElement {
        let me = self.me_id();
        let current = self.state.current().map(|p| p.id.clone());
        let start_player = self.state.players.get(self.state.start_player).map(|p| p.id.clone());
        let rows: Vec<AnyElement> = self
            .state
            .players
            .iter()
            .enumerate()
            .map(|(index, player)| {
                let is_current = current.as_deref() == Some(player.id.as_str());
                let is_me = me.as_deref() == Some(player.id.as_str());
                let is_start = start_player.as_deref() == Some(player.id.as_str());
                let (tickets, pyramids) = logic::held_tickets(&self.state, &player.id);

                let mut chips = div().flex().flex_row().items_center().gap(px(3.));
                for (color, values) in &tickets {
                    for value in values {
                        chips = chips.child(color_chip(*color, Some(*value), 18.0));
                    }
                }
                for _ in 0..pyramids {
                    chips = chips.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(px(3.))
                            .bg(hsla_of(art::BRASS, 0.85))
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::INK, 0.9))
                            .child("★"),
                    );
                }

                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(6.))
                    .rounded(px(8.))
                    .bg(if is_current {
                        hsla_of(player_accent(index), 0.22)
                    } else {
                        hsla_of(0xFFFFFF, 0.03)
                    })
                    .border_1()
                    .border_color(if is_current {
                        hsla_of(player_accent(index), 0.75)
                    } else {
                        hsla_of(0xFFFFFF, 0.06)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(16.))
                                    .rounded_full()
                                    .bg(tone(player_accent(index)))
                                    .text_size(px(8.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(art::INK, 0.9))
                                    .child(if is_current { "▶" } else { "•" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(12.))
                                    .font_weight(if is_current {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(hsla_of(art::CREAM, 0.95))
                                    .overflow_hidden()
                                    .child(player.name.clone()),
                            )
                            .when(is_start, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(14.))
                                        .rounded_full()
                                        .bg(hsla_of(art::BRASS, 0.9))
                                        .text_size(px(8.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(hsla_of(art::INK, 0.95))
                                        .child("S"),
                                )
                            })
                            .when(is_me, |el| {
                                el.child(pill("YOU", 0x2E6B72, false))
                            })
                            .child(coin_badge(player.coins, 15.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(8.5))
                                    .text_color(hsla_of(art::CREAM, 0.4))
                                    .child("TICKETS"),
                            )
                            .child(chips),
                    )
                    .into_any_element()
            })
            .collect();

        let hand = self
            .me_id()
            .and_then(|id| self.state.hands.get(&id).cloned())
            .unwrap_or_default();
        let mut hand_chips = div().flex().flex_row().items_center().gap(px(3.));
        for color in &hand {
            hand_chips = hand_chips.child(color_chip(*color, None, 18.0));
        }

        let last_leg = self.state.leg_results.last().map(|result| {
            let order: Vec<&str> = result
                .ranking
                .iter()
                .map(|c| camel_name(*c))
                .collect();
            format!("leg {} · {}", result.leg, order.join(" › "))
        });

        panel(s.radius())
            .id("rail-scroll")
            .w(px(s.rail_w))
            .flex_none()
            .overflow_y_scroll()
            .child(panel_title("players"))
            .children(rows)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(hsla_of(0xFFFFFF, 0.07))
                    .child(panel_title("your hand"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla_of(art::CREAM, 0.8))
                                    .child(format!("{} finish cards", hand.len())),
                            )
                            .child(hand_chips),
                    )
                    .when_some(last_leg, |el, line| {
                        el.child(
                            div()
                                .text_size(px(9.))
                                .text_color(hsla_of(art::CREAM, 0.45))
                                .child(line),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(hsla_of(0xFFFFFF, 0.07))
                    .child(panel_title("this turn"))
                    .child(
                        div()
                            .text_size(px(9.))
                            .text_color(hsla_of(art::CREAM, 0.5))
                            .child(
                                "one action: take a tent ticket · place or move your \
                                 spectator tile · take a pyramid ticket and reveal a die · \
                                 bet a finish card overall",
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .pt(px(2.))
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .text_color(hsla_of(art::CREAM, 0.45))
                                    .child(format!(
                                        "{} pyramid tickets · {} dice in the pyramid",
                                        self.state.pyramid_tickets_left,
                                        self.state.dice_in_pyramid.len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(9.))
                            .text_color(hsla_of(art::CREAM, 0.35))
                            .child(format!(
                                "leg {} · room {} · seq {}",
                                self.state.leg.max(1),
                                self.state.room,
                                self.state.seq
                            )),
                    ),
            )
            .into_any_element()
    }

    fn players_strip(&mut self, _s: &Sizes, _cx: &mut Context<Self>) -> AnyElement {
        // horizontal version of the rail for phones
        let me = self.me_id();
        let current = self.state.current().map(|p| p.id.clone());
        let rows: Vec<AnyElement> = self
            .state
            .players
            .iter()
            .enumerate()
            .map(|(index, player)| {
                let is_current = current.as_deref() == Some(player.id.as_str());
                let is_me = me.as_deref() == Some(player.id.as_str());
                let (tickets, pyramids) = logic::held_tickets(&self.state, &player.id);
                let mut chips = div().flex().flex_row().items_center().gap(px(2.));
                for (color, values) in &tickets {
                    for value in values {
                        chips = chips.child(color_chip(*color, Some(*value), 15.0));
                    }
                }
                for _ in 0..pyramids {
                    chips = chips.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(15.))
                            .rounded(px(3.))
                            .bg(hsla_of(art::BRASS, 0.85))
                            .text_size(px(8.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::INK, 0.9))
                            .child("★"),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .p(px(7.))
                    .w(px(138.))
                    .flex_none()
                    .rounded(px(8.))
                    .bg(if is_current {
                        hsla_of(player_accent(index), 0.22)
                    } else {
                        hsla_of(0xFFFFFF, 0.04)
                    })
                    .border_1()
                    .border_color(if is_current {
                        hsla_of(player_accent(index), 0.7)
                    } else {
                        hsla_of(0xFFFFFF, 0.07)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(player_accent(index), 1.0))
                                    .child(player.name.clone()),
                            )
                            .when(is_me, |el| el.child(pill("YOU", 0x2E6B72, false)))
                            .child(div().flex_1())
                            .child(coin_badge(player.coins, 13.0)),
                    )
                    .child(div().flex().flex_row().gap(px(2.)).child(chips))
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(panel_title("players"))
            .child(
                div()
                    .id("players-strip")
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .overflow_x_scroll()
                    .children(rows),
            )
            .into_any_element()
    }

    // -- track --------------------------------------------------------------

    fn track_card(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        let legal = if self.spectator_armed.is_some() {
            logic::legal_spectator_spaces(&self.state, self.me_id().as_deref())
        } else {
            Vec::new()
        };

        let mut row = div()
            .id("track-scroll")
            .flex()
            .flex_row()
            .items_end()
            .gap(px(2.))
            .px(px(2.))
            .pb(px(4.))
            .overflow_x_scroll();
        row = row.child(self.gate_cell(s, true, cx));
        for space in 1..=TRACK_SPACES {
            row = row.child(self.space_cell(space, s, legal.contains(&space), cx));
        }
        row = row.child(self.gate_cell(s, false, cx));

        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .rounded(px(s.radius()))
            .bg(linear_gradient(
                115.,
                linear_color_stop(tone(art::SAND_LIGHT), 0.0),
                linear_color_stop(tone(art::SAND_DARK), 1.0),
            ))
            .border_1()
            .border_color(hsla_of(art::SAND_EDGE, 0.85))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(art::INK, 0.9))
                                    .child("THE TRACK"),
                            )
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .text_color(hsla_of(art::INK, 0.6))
                                    .child(if s.compact {
                                        "16 spaces · swipe → for 8–16"
                                    } else {
                                        "16 spaces · racing camels go clockwise"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.))
                                    .child(art(20., 18., Camel::racing(CamelColor::Blue), |bounds, camel, window| {
                                        art::paint_camel(art::Pen::grounded(bounds), window, art::CamelLook::of(*camel), 0);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(8.5))
                                            .text_color(hsla_of(art::INK, 0.7))
                                            .child("racing"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.))
                                    .child(art(20., 18., Camel::crazy(CrazyColor::Black), |bounds, camel, window| {
                                        art::paint_camel(art::Pen::grounded(bounds), window, art::CamelLook::of(*camel), 0);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(8.5))
                                            .text_color(hsla_of(art::INK, 0.7))
                                            .child("crazy · anti-clockwise"),
                                    ),
                            ),
                    ),
            )
            .child(row);

        let behind = self.state.behind_start.clone();
        let finished = self.state.finished.clone();
        if !behind.is_empty() || !finished.is_empty() {
            let mut strip = div().flex().flex_row().items_center().gap(px(8.)).px(px(6.));
            if !behind.is_empty() {
                strip = strip
                    .child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::INK, 0.75))
                            .child("BEHIND THE LINE"),
                    )
                    .children(behind.iter().map(|camel| match camel {
                        Camel::Racing { color } => color_chip(*color, None, 16.0),
                        Camel::Crazy { color } => crazy_chip(*color, 16.0),
                    }));
            }
            if !finished.is_empty() {
                strip = strip
                    .child(
                        div()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::INK, 0.75))
                            .child("FINISHED"),
                    )
                    .children(finished.iter().map(|camel| match camel {
                        Camel::Racing { color } => color_chip(*color, None, 16.0),
                        Camel::Crazy { color } => crazy_chip(*color, 16.0),
                    }));
            }
            card = card.child(strip);
        }

        card.into_any_element()
    }

    fn gate_cell(&mut self, s: &Sizes, start: bool, _cx: &mut Context<Self>) -> AnyElement {
        let h = s.space_h;
        let art_h = h - s.label_h();
        let label = if start { "START" } else { "FINISH" };
        let accent = if start { art::WATER } else { 0xC63A3A };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(s.gate_w))
            .h(px(h))
            .child(art(s.gate_w, art_h, start, |bounds, start, window| {
                art::paint_gate(art::Pen::stretched(bounds), window, !*start);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(s.label_h()))
                    .w_full()
                    .child(
                        div()
                            .px(px(4.))
                            .rounded(px(4.))
                            .bg(hsla_of(accent, 0.9))
                            .text_size(px(8.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::CREAM, 0.95))
                            .child(label),
                    ),
            )
            .into_any_element()
    }

    fn space_cell(
        &mut self,
        space: u8,
        s: &Sizes,
        armed_target: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stack = self.state.camels_on(space).to_vec();
        let tile = self.state.spectator_at(space).cloned();
        let w = s.space_w;
        let h = s.space_h;
        let art_h = h - s.label_h();

        let canvas_el = art(w, art_h, (space, stack, tile), |bounds, data, window| {
            let plate = art::Pen::stretched(bounds);
            art::paint_space(plate, window, data.0);
            if let Some(tile) = &data.2 {
                let sub = Bounds {
                    origin: gpui::point(
                        bounds.origin.x + px(1.0),
                        bounds.origin.y + px(art_h_of(&bounds) * 0.52),
                    ),
                    size: gpui::size(px(f32::from(bounds.size.width) * 0.62), px(f32::from(bounds.size.height) * 0.46)),
                };
                art::paint_spectator(
                    art::Pen::fit(sub),
                    window,
                    tile.boo,
                    art::camel_color(CamelColor::Yellow),
                );
            }
            let stack_bounds = Bounds {
                origin: gpui::point(bounds.origin.x - px(3.0), bounds.origin.y),
                size: gpui::size(
                    px(f32::from(bounds.size.width) + 6.0),
                    bounds.size.height,
                ),
            };
            let pen = art::Pen::stacked(stack_bounds, data.1.len().max(1));
            art::paint_stack(pen, window, &data.1);
        });

        let cell = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded(px(8.))
            .when(armed_target, |el| {
                el.bg(hsla_of(0x6FC2B4, 0.28))
                    .border_2()
                    .border_color(hsla_of(0x2E6B72, 0.9))
                    .border_dashed()
            })
            .child(canvas_el)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(s.label_h()))
                    .w_full()
                    .child(
                        div()
                            .px(px(7.))
                            .rounded(px(4.))
                            .bg(tone(art::BRASS))
                            .border_1()
                            .border_color(hsla_of(art::BRASS_DARK, 0.9))
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(art::INK, 0.92))
                            .child(format!("{space}")),
                    ),
            );

        if armed_target {
            let boo = self.spectator_armed.unwrap_or(false);
            return cell
                .id(("space", space as usize))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.fire(Command::PlaceSpectator { space, boo }, cx);
                }))
                .into_any_element();
        }

        cell.into_any_element()
    }

    // -- action bar ---------------------------------------------------------

    fn action_tile(&self, title: &str, sub: Option<String>, accent: u32, enabled: bool) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(9.))
            .bg(if enabled {
                hsla_of(accent, 0.92)
            } else {
                hsla_of(0xFFFFFF, 0.05)
            })
            .border_1()
            .border_color(if enabled {
                hsla_of(accent_light(accent), 0.8)
            } else {
                hsla_of(0xFFFFFF, 0.08)
            })
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if enabled {
                        hsla_of(art::INK, 0.95)
                    } else {
                        hsla_of(art::CREAM, 0.35)
                    })
                    .child(title.to_uppercase()),
            )
            .when_some(sub, |el, sub| {
                el.child(
                    div()
                        .text_size(px(8.5))
                        .text_color(if enabled {
                            hsla_of(art::INK, 0.65)
                        } else {
                            hsla_of(art::CREAM, 0.28)
                        })
                        .child(sub),
                )
            })
    }

    fn action_bar(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        let mine = self.is_my_turn();
        let me = self.me_id();
        let pyramid = logic::gate_pyramid(&self.state, mine);
        let spectator = logic::gate_spectator(&self.state, mine);
        let legal_spaces = logic::legal_spectator_spaces(&self.state, me.as_deref());
        let armed = self.spectator_armed;

        let reveal = self
            .action_tile(
                "Reveal a die",
                Some(match pyramid.reason() {
                    "" => format!("{} dice · {} tickets left", self.state.dice_in_pyramid.len(), self.state.pyramid_tickets_left),
                    reason => reason.to_string(),
                }),
                art::TERRACOTTA,
                pyramid.enabled,
            )
            .id("act-reveal")
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                if logic::gate_pyramid(&this.state, this.is_my_turn()).enabled {
                    this.fire(
                        Command::TakePyramidTicket {
                            // server fills die + value; the echo comes back on the stream
                            die: Die::Racing {
                                color: CamelColor::Blue,
                            },
                            value: 1,
                        },
                        cx,
                    );
                }
            }))
            .flex_1()
            .min_w(px(0.));

        let cheer_enabled = spectator.enabled;
        let cheer = self
            .action_tile(
                "Cheer tile +1",
                Some(if armed == Some(false) {
                    "tap a highlighted space".to_string()
                } else if cheer_enabled {
                    format!("{} legal spaces", legal_spaces.len())
                } else {
                    spectator.reason().to_string()
                }),
                0x2E6B72,
                cheer_enabled,
            )
            .id("act-cheer")
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                if logic::gate_spectator(&this.state, this.is_my_turn()).enabled {
                    this.arm_spectator(false, cx);
                }
            }))
            .flex_1()
            .min_w(px(0.));

        let boo_enabled = spectator.enabled;
        let boo = self
            .action_tile(
                "Boo tile −1",
                Some(if armed == Some(true) {
                    "tap a highlighted space".to_string()
                } else if boo_enabled {
                    "push the stack back".to_string()
                } else {
                    spectator.reason().to_string()
                }),
                0xB4453A,
                boo_enabled,
            )
            .id("act-boo")
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                if logic::gate_spectator(&this.state, this.is_my_turn()).enabled {
                    this.arm_spectator(true, cx);
                }
            }))
            .flex_1()
            .min_w(px(0.));

        let hint = if let Some(boo) = armed {
            format!(
                "placing a {} tile — tap one of the {} highlighted spaces",
                if boo { "boo" } else { "cheer" },
                legal_spaces.len()
            )
        } else if mine {
            "take a ticket, place a tile, reveal a die or bet overall — one action".to_string()
        } else {
            let who = self
                .state
                .current()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "nobody".to_string());
            format!("waiting for {who}")
        };

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(s.radius()))
            .bg(hsla_of(art::TABLE_WARM, 0.95))
            .border_1()
            .border_color(hsla_of(0xFFFFFF, 0.07))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .gap(px(6.))
                    .w_full()
                    .child(reveal)
                    .child(cheer)
                    .child(boo),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .min_w(px(0.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(art::BRASS, 0.9))
                                    .child(if armed.is_some() { "PLACING TILE" } else { "YOUR MOVE" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(10.))
                                    .text_color(hsla_of(art::CREAM, 0.75))
                                    .child(hint),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(9.))
                            .text_color(hsla_of(art::CREAM, 0.4))
                            .child(self.status.clone()),
                    ),
            )
            .into_any_element()
    }

    // -- standings ----------------------------------------------------------

    fn camel_tile(&self, camel: Camel, position: Option<usize>, s: &Sizes) -> AnyElement {
        let (label, accent) = match camel {
            Camel::Racing { color } => (camel_name(color).to_string(), camel_color(color)),
            Camel::Crazy { color } => (
                format!("{} crazy", crazy_name(color)),
                crazy_color(color),
            ),
        };
        let space = logic::camel_space(&self.state, camel);
        let stack = if space > 0 && space <= TRACK_SPACES as i32 {
            self.state.camels_on(space as u8).len()
        } else {
            0
        };
        let where_text = if space == 0 {
            "behind the line".to_string()
        } else if space > TRACK_SPACES as i32 {
            "finished".to_string()
        } else {
            format!("space {space}")
        };
        let leader = position == Some(0);
        let art_size = if s.compact { 34.0 } else { 40.0 };

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(1.))
            .when(s.compact, |el| el.w(px(74.)).flex_none())
            .when(!s.compact, |el| el.flex_1())
            .p(px(4.))
            .rounded(px(8.))
            .bg(if leader {
                hsla_of(art::BRASS, 0.22)
            } else {
                hsla_of(0xFFFFFF, 0.035)
            })
            .border_1()
            .border_color(if leader {
                hsla_of(art::BRASS, 0.75)
            } else {
                hsla_of(0xFFFFFF, 0.06)
            })
            .child(art(art_size, art_size * 0.86, camel, |bounds, camel, window| {
                art::paint_camel(
                    art::Pen::stacked(bounds, 1),
                    window,
                    art::CamelLook::of(*camel),
                    0,
                );
            }))
            .child(
                div()
                    .text_size(px(9.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hsla_of(accent, 1.0))
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.55))
                    .child(where_text),
            )
            .child(
                div()
                    .text_size(px(7.5))
                    .text_color(hsla_of(art::CREAM, 0.35))
                    .child(if stack > 1 {
                        format!("stack of {stack}")
                    } else if camel.is_racing() {
                        "on its own".to_string()
                    } else {
                        "anti-clockwise".to_string()
                    }),
            )
            .into_any_element()
    }

    fn standings_panel(&mut self, s: &Sizes, _cx: &mut Context<Self>) -> AnyElement {
        let ranking = self.state.ranking();
        let mut tiles = div()
            .id("standings")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .w_full()
            .when(s.compact, |el| el.overflow_x_scroll())
            .when(!s.compact, |el| el.flex_1().min_h(px(0.)));
        for (position, color) in ranking.iter().copied().enumerate() {
            tiles = tiles.child(self.camel_tile(Camel::racing(color), Some(position), s));
        }
        tiles = tiles.child(
            div()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .px(px(2.))
                .when(s.compact, |el| el.w(px(46.)).flex_none())
                .child(
                    div()
                        .text_size(px(8.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hsla_of(art::CREAM, 0.3))
                        .child("CRAZY"),
                ),
        );
        for color in CrazyColor::ALL {
            tiles = tiles.child(self.camel_tile(Camel::crazy(color), None, s));
        }

        panel(s.radius())
            .when(!s.compact, |el| el.flex_grow(2.).min_h(px(0.)).justify_center())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(panel_title("race standings · rankings ignore crazy camels"))
                    .when(!s.compact, |el| {
                        el.child(
                            div()
                                .text_size(px(8.5))
                                .text_color(hsla_of(art::CREAM, 0.4))
                                .child("higher in a stack is further ahead"),
                        )
                    }),
            )
            .child(tiles)
            .into_any_element()
    }

    fn bank_panel(&mut self, s: &Sizes) -> AnyElement {
        let coin_item = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(1.))
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(0.))
                    .child(art(40., 40., 1_u8, |bounds, value, window| {
                        art::paint_ep_coin(art::Pen::fit(bounds), window, *value);
                    }))
                    .child(art(48., 48., 5_u8, |bounds, value, window| {
                        art::paint_ep_coin(art::Pen::fit(bounds), window, *value);
                    })),
            )
            .child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.45))
                    .child("EP coins · 1 and 5"),
            );

        let ticket_item = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(1.))
            .flex_1()
            .child(art(42., 54., art::BRASS, |bounds, accent, window| {
                art::paint_ticket(art::Pen::stretched(bounds), window, *accent);
            }))
            .child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.45))
                    .child("pyramid ticket · 1 EP"),
            );

        let card_item = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(1.))
            .flex_1()
            .child(art(40., 50., 0x7B4CAE_u32, |bounds, accent, window| {
                art::paint_finish_card(art::Pen::stretched(bounds), window, *accent);
            }))
            .child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.45))
                    .child("finish card · face down"),
            );

        panel(s.radius())
            .child(panel_title("bank & accessories"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(6.))
                    .child(coin_item)
                    .child(ticket_item)
                    .child(card_item),
            )
            .into_any_element()
    }

    // -- side column --------------------------------------------------------

    fn side_column(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("side-scroll")
            .flex()
            .flex_col()
            .gap(px(s.pad))
            .w(px(s.side_w))
            .flex_none()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(self.betting_panel(s, cx))
            .child(self.pyramid_panel(s, cx))
            .child(self.piles_panel(s, cx))
            .child(self.bank_panel(s))
            .into_any_element()
    }

    fn betting_panel(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        let mine = self.is_my_turn();
        let mut rows = div().flex().flex_col().gap(px(6.));
        for (color_index, color) in CamelColor::ALL.iter().copied().enumerate() {
            let stack = self.state.ticket_stack(color).to_vec();
            let top = stack.last().copied();
            let gate = logic::gate_take_ticket(&self.state, color, mine);
            let enabled = gate.enabled;
            let remaining = stack.len();
            let hex = camel_color(color);

            let mut values = div().flex().flex_row().items_center().gap(px(3.));
            for value in stack.iter().rev().skip(1) {
                values = values.child(ticket_label(*value, 16.0));
            }
            if stack.len() <= 1 {
                values = values.child(
                    div()
                        .text_size(px(8.5))
                        .text_color(hsla_of(art::CREAM, 0.35))
                        .child("last one"),
                );
            }

            let take = div()
                .px(px(9.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(if enabled {
                    hsla_of(hex, 0.95)
                } else {
                    hsla_of(0xFFFFFF, 0.06)
                })
                .border_1()
                .border_color(hsla_of(hex, if enabled { 0.9 } else { 0.2 }))
                .text_size(px(9.5))
                .font_weight(FontWeight::BOLD)
                .text_color(if enabled {
                    ink_on(hex)
                } else {
                    hsla_of(art::CREAM, 0.3)
                })
                .child("TAKE")
                .id(("take", color_index))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    if logic::gate_take_ticket(&this.state, color, this.is_my_turn()).enabled {
                        this.fire(Command::TakeLegTicket { color }, cx);
                    }
                }));

            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(hsla_of(0xFFFFFF, 0.03))
                    .child(art(50., 42., (hex, remaining), |bounds, data, window| {
                        art::paint_tent(
                            art::Pen::stretched(bounds),
                            window,
                            data.0,
                            data.1,
                        );
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(hex, 1.0))
                                    .child(camel_name(color)),
                            )
                            .child(
                                div()
                                    .text_size(px(8.5))
                                    .text_color(hsla_of(art::CREAM, 0.45))
                                    .child(format!(
                                        "{} value · {} left",
                                        top.map(|v| v.to_string()).unwrap_or_else(|| "–".into()),
                                        remaining
                                    )),
                            )
                            .child(values),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .child(take)
                            .when(!enabled, |el| {
                                el.child(
                                    div()
                                        .text_size(px(8.))
                                        .text_color(hsla_of(art::CREAM, 0.4))
                                        .child(gate.reason().to_string()),
                                )
                            }),
                    ),
            );
        }

        panel(s.radius())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(panel_title("leg tickets · 5 tents"))
                    .child(pill(format!("{} left", self.state.held.len()), art::BRASS, false)),
            )
            .child(rows)
            .into_any_element()
    }

    fn pyramid_panel(&mut self, s: &Sizes, _cx: &mut Context<Self>) -> AnyElement {
        let dice = self.state.dice_in_pyramid.clone();
        let revealed = self.state.revealed.clone();
        let last = revealed.last().cloned();
        let glow = if self.state.pyramid_tickets_left > 0 { 1.0 } else { 0.55 };

        let mut dice_row = div().flex().flex_row().items_center().gap(px(3.)).flex_wrap();
        for die in &dice {
            let (hex, value) = match die {
                Die::Racing { color } => (camel_color(*color), 2u8),
                Die::Grey { .. } => (0x8D8A84, 5u8),
            };
            dice_row = dice_row.child(art(22., 22., (hex, value), |bounds, data, window| {
                art::paint_die(art::Pen::fit(bounds), window, data.0, data.1, data.0 == 0x8D8A84);
            }));
        }
        if dice.is_empty() {
            dice_row = dice_row.child(
                div()
                    .text_size(px(9.))
                    .text_color(hsla_of(art::CREAM, 0.4))
                    .child("empty"),
            );
        }

        let mut revealed_row = div().flex().flex_row().items_center().gap(px(4.)).flex_wrap();
        for revealed_die in &revealed {
            let (label, hex) = match revealed_die.die {
                Die::Racing { color } => (format!("{}{}", camel_name(color), revealed_die.value), camel_color(color)),
                Die::Grey { .. } => (format!("grey {}", revealed_die.value), 0x8D8A84),
            };
            revealed_row = revealed_row.child(
                div()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla_of(hex, 0.85))
                    .text_size(px(8.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(ink_on(hex))
                    .child(label),
            );
        }

        panel(s.radius())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(panel_title("dice pyramid"))
                    .child(pill(
                        format!("{} tickets", self.state.pyramid_tickets_left),
                        art::TERRACOTTA,
                        false,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(art(104., 96., glow, |bounds, glow, window| {
                        art::paint_pyramid(art::Pen::fit(bounds), window, *glow);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(art::CREAM, 0.5))
                                    .child(format!("INSIDE · {}", dice.len())),
                            )
                            .child(dice_row)
                            .child(
                                div()
                                    .text_size(px(9.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla_of(art::CREAM, 0.5))
                                    .child("ROLLED THIS LEG"),
                            )
                            .child(revealed_row),
                    ),
            )
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(hsla_of(art::CREAM, 0.6))
                    .child(match last {
                        Some(die) => format!(
                            "last roll: {} → {}",
                            logic::describe_die(die.die),
                            die.value
                        ),
                        None => "no dice revealed yet this leg".to_string(),
                    }),
            )
            .into_any_element()
    }

    fn piles_panel(&mut self, s: &Sizes, cx: &mut Context<Self>) -> AnyElement {
        let winner = self.pile_card(OverallKind::Winner, s, cx);
        let loser = self.pile_card(OverallKind::Loser, s, cx);
        panel(s.radius())
            .child(panel_title("overall race bets"))
            .child(div().flex().flex_row().gap(px(6.)).child(winner).child(loser))
            .into_any_element()
    }

    fn pile_card(
        &mut self,
        kind: OverallKind,
        _s: &Sizes,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, accent, bets, marker) = match kind {
            OverallKind::Winner => (
                "WINNER PILE",
                0x3E8F62,
                self.state.winner_bets.clone(),
                "▲",
            ),
            OverallKind::Loser => ("LOSER PILE", 0xB4453A, self.state.loser_bets.clone(), "▼"),
        };
        let hand = logic::bettable_colors(&self.state, self.me_id().as_deref());

        let cards: Vec<AnyElement> = bets
            .iter()
            .map(|bet| {
                let hex = camel_color(bet.color);
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(20.))
                    .h(px(26.))
                    .rounded(px(4.))
                    .bg(hsla_of(art::CREAM, 0.9))
                    .border_1()
                    .border_color(hsla_of(hex, 0.8))
                    .text_size(px(8.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hsla_of(hex, 0.95))
                    .child("?")
                    .into_any_element()
            })
            .collect();

        let mut hand_row = div().flex().flex_row().items_center().gap(px(3.)).flex_wrap();
        for (slot, color) in hand.iter().copied().enumerate() {
            let chip_id = match kind {
                OverallKind::Winner => ("bet-win", slot),
                OverallKind::Loser => ("bet-lose", slot),
            };
            hand_row = hand_row.child(
                div()
                    .id(chip_id)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        if logic::gate_bet(&this.state, this.is_my_turn(), color).enabled {
                            this.fire(Command::BetOverall { kind, color }, cx);
                        }
                    }))
                    .child(color_chip(color, None, 16.0)),
            );
        }
        if hand.is_empty() {
            hand_row = hand_row.child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.35))
                    .child("no cards"),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .flex_1()
            .min_w(px(0.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(hsla_of(accent, 0.14))
            .border_1()
            .border_color(hsla_of(accent, 0.5))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla_of(accent_light(accent), 1.0))
                            .child(format!("{marker} {title}")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(8.5))
                            .text_color(hsla_of(art::CREAM, 0.55))
                            .child(format!("{}", bets.len())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .h(px(28.))
                    .children(cards),
            )
            .child(
                div()
                    .text_size(px(8.))
                    .text_color(hsla_of(art::CREAM, 0.4))
                    .child("bet a finish card"),
            )
            .child(hand_row)
            .into_any_element()
    }

    fn log_panel(&mut self, s: &Sizes) -> AnyElement {
        let lines: Vec<String> = self.log.iter().rev().take(10).cloned().collect();
        let mut list = div().flex().flex_col().gap(px(2.));
        for (index, line) in lines.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(8.))
                            .text_color(hsla_of(art::CREAM, 0.25))
                            .child(format!("{:02}", lines.len() - index)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(9.))
                            .text_color(hsla_of(art::CREAM, if index == 0 { 0.85 } else { 0.5 }))
                            .child(line.clone()),
                    ),
            );
        }
        if lines.is_empty() {
            list = list.child(
                div()
                    .text_size(px(9.))
                    .text_color(hsla_of(art::CREAM, 0.35))
                    .child("nothing yet"),
            );
        }

        panel(s.radius())
            .when(!s.compact, |el| el.flex_1().min_h(px(0.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(panel_title("event log"))
                    .child(
                        div()
                            .text_size(px(8.5))
                            .text_color(hsla_of(art::CREAM, 0.35))
                            .child(format!("seq {}", self.state.seq)),
                    ),
            )
            .child(list)
            .into_any_element()
    }
}

fn art_h_of(bounds: &Bounds<gpui::Pixels>) -> f32 {
    f32::from(bounds.size.height)
}
