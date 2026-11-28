//! Camel Up board drawn with GPUI.
//!
//! GPUI has no 3D scene graph, so every "3D" piece here is a hand-projected
//! polygon: a lighter top face, a mid-tone front face and a darker side face,
//! plus a cast shadow on the ground plane. That reads as volume without needing
//! textures, and keeps the wasm bundle small.
//!
//! Layout: header, a 16-space racetrack where each space stacks its camel unit
//! vertically (bottom→top from `State::spaces`), ticket tents, the dice pyramid,
//! player rail and the event-log tail. Under ~840 px the columns become rows.

use std::rc::Rc;

use camelup_core::{
    Camel, CamelColor, CrazyColor, Die, Phase, SpectatorTile, State,
};
use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, quad, rgb, rgba, size, BorderStyle, Bounds, Context, Corners, Edges,
    FontWeight, SharedString, Window,
};

pub const FONT_FAMILY: &str = "DejaVu Sans";

pub const SAND: u32 = 0xE7CFA4;
pub const SAND_MID: u32 = 0xD8B982;
pub const SAND_DARK: u32 = 0xB8965E;
pub const NIGHT: u32 = 0x14110E;
pub const WOOD: u32 = 0x3A2C1E;
pub const PANEL: u32 = 0x241C14;
pub const INK: u32 = 0x2A2118;
pub const CREAM: u32 = 0xF6EBD4;

pub type CommandSink = Rc<dyn Fn(camelup_core::Command)>;

pub fn camel_color(c: CamelColor) -> u32 {
    match c {
        CamelColor::Blue => 0x2F6FD0,
        CamelColor::Green => 0x2E9E5B,
        CamelColor::Purple => 0x8A4FBF,
        CamelColor::Red => 0xC63A3A,
        CamelColor::Yellow => 0xE0A81E,
    }
}

pub fn camel_name(c: CamelColor) -> &'static str {
    match c {
        CamelColor::Blue => "Blue",
        CamelColor::Green => "Green",
        CamelColor::Purple => "Purple",
        CamelColor::Red => "Red",
        CamelColor::Yellow => "Yellow",
    }
}

/// Scroll a colour toward white (`t > 0`) or black (`t < 0`).
fn shade(color: u32, t: f32) -> u32 {
    let r = ((color >> 16) & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = (color & 0xFF) as f32;
    let mix = |c: f32| -> u32 {
        let v = if t >= 0.0 { c + (255.0 - c) * t } else { c * (1.0 + t) };
        v.round().clamp(0.0, 255.0) as u32
    };
    (mix(r) << 16) | (mix(g) << 8) | mix(b)
}

pub struct Board {
    state: State,
    status: String,
    on_command: CommandSink,
    pub player_name: String,
    pub player_id: String,
}

impl Board {
    pub fn new(state: State) -> Self {
        Board::with_command_sink(state, Rc::new(|_| {}))
    }

    pub fn with_command_sink(state: State, on_command: CommandSink) -> Self {
        Board {
            state,
            status: "waiting for the event log…".to_string(),
            on_command,
            player_name: "Player".to_string(),
            player_id: String::new(),
        }
    }

    /// Replace the rendered state (already folded from the server events).
    pub fn apply_state(&mut self, state: State, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    pub fn set_player(&mut self, player_id: String, player_name: String, cx: &mut Context<Self>) {
        self.player_id = player_id;
        self.player_name = player_name;
        cx.notify();
    }

    fn emit(&self, command: camelup_core::Command) {
        (self.on_command)(command);
    }

    fn me(&self) -> Option<&camelup_core::Player> {
        self.state
            .players
            .iter()
            .find(|p| p.id == self.player_id)
    }

    fn my_turn(&self) -> bool {
        self.state
            .current()
            .map(|p| p.id == self.player_id)
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// drawing helpers
// ---------------------------------------------------------------------------

fn fill_quad(window: &mut Window, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
    let bounds = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    window.paint_quad(quad(
        bounds,
        Corners::all(px(r)),
        rgb(color),
        Edges::all(px(0.)),
        rgba(0x00000000),
        BorderStyle::Solid,
    ));
}

fn poly(window: &mut Window, points: &[(f32, f32)], color: u32) {
    if points.len() < 3 {
        return;
    }
    let mut builder = gpui::PathBuilder::fill();
    builder.move_to(point(px(points[0].0), px(points[0].1)));
    for (x, y) in &points[1..] {
        builder.line_to(point(px(*x), px(*y)));
    }
    builder.line_to(point(px(points[0].0), px(points[0].1)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(color));
    }
}

/// A camel drawn in local coordinates inside `x..x+w`, standing on `ground_y`.
/// `slot` is 0 for the bottom camel of a stack; each slot lifts the camel and
/// nudges it right, so five camels read as a tower seen slightly from the side.
fn draw_camel(window: &mut Window, x: f32, w: f32, ground_y: f32, slot: usize, color: u32) {
    let lift = slot as f32 * 0.0; // stacking is done by the caller's ground_y
    let base = ground_y - lift;
    let s = (w / 34.0).clamp(0.55, 1.25);
    let cx = x + w * 0.5 + slot as f32 * 1.5;
    let body_w = 26.0 * s;
    let body_h = 12.0 * s;
    let body_y = base - body_h - 4.0 * s;

    // ground shadow
    fill_quad(
        window,
        cx - body_w * 0.55,
        base - 1.5 * s,
        body_w * 1.1,
        3.0 * s,
        1.5 * s,
        0x00000022,
    );

    // legs (two visible pairs, darker)
    fill_quad(window, cx - body_w * 0.34, body_y + body_h - 1.0, 3.0 * s, 6.0 * s, 1.0 * s, shade(color, -0.45));
    fill_quad(window, cx + body_w * 0.18, body_y + body_h - 1.0, 3.0 * s, 6.0 * s, 1.0 * s, shade(color, -0.45));

    // body: front face then lit top face
    fill_quad(window, cx - body_w / 2.0, body_y, body_w, body_h, 4.0 * s, color);
    fill_quad(
        window,
        cx - body_w / 2.0 + 1.5 * s,
        body_y + 1.0 * s,
        body_w - 3.0 * s,
        body_h * 0.45,
        3.0 * s,
        shade(color, 0.28),
    );
    // belly shadow
    fill_quad(
        window,
        cx - body_w / 2.0 + 1.5 * s,
        body_y + body_h * 0.7,
        body_w - 3.0 * s,
        body_h * 0.28,
        2.0 * s,
        shade(color, -0.3),
    );

    // neck: a leaning polygon from the front of the body up to the head
    let neck_base_x = cx + body_w * 0.34;
    let neck_top_x = cx + body_w * 0.56;
    poly(
        window,
        &[
            (neck_base_x, body_y + body_h * 0.18),
            (neck_base_x + 5.0 * s, body_y + body_h * 0.1),
            (neck_top_x + 3.0 * s, body_y - 9.0 * s),
            (neck_top_x - 1.5 * s, body_y - 8.0 * s),
        ],
        shade(color, -0.12),
    );
    // head + muzzle
    fill_quad(window, neck_top_x - 1.0 * s, body_y - 12.5 * s, 8.0 * s, 5.0 * s, 2.0 * s, color);
    fill_quad(window, neck_top_x + 5.5 * s, body_y - 11.0 * s, 4.0 * s, 3.0 * s, 1.5 * s, shade(color, -0.2));
    // ear
    poly(
        window,
        &[
            (neck_top_x + 1.0 * s, body_y - 12.5 * s),
            (neck_top_x + 2.5 * s, body_y - 16.0 * s),
            (neck_top_x + 4.0 * s, body_y - 12.5 * s),
        ],
        shade(color, -0.25),
    );

    // humps: two lit domes
    fill_quad(window, cx - body_w * 0.30, body_y - 6.5 * s, 10.0 * s, 9.0 * s, 5.0 * s, shade(color, 0.05));
    fill_quad(window, cx + body_w * 0.04, body_y - 7.5 * s, 11.0 * s, 10.0 * s, 5.5 * s, shade(color, 0.12));
    fill_quad(window, cx - body_w * 0.28, body_y - 5.5 * s, 5.0 * s, 4.0 * s, 2.0 * s, shade(color, 0.35));
    fill_quad(window, cx + body_w * 0.07, body_y - 6.5 * s, 6.0 * s, 4.5 * s, 2.2 * s, shade(color, 0.4));

    // saddle blanket with a stripe
    fill_quad(window, cx - body_w * 0.12, body_y + 1.0 * s, body_w * 0.40, body_h * 0.55, 1.5 * s, 0x8E2F2F);
    fill_quad(window, cx - body_w * 0.10, body_y + 3.0 * s, body_w * 0.36, 1.6 * s, 0.8 * s, 0xE8C060);
}

/// One racetrack space: a 3D tile (lit top, front face, side face) with its
/// camel unit stacked above it.
fn track_space(state: &State, space: u8) -> impl IntoElement {
    let stack: Vec<(u32, bool)> = state.spaces[space as usize]
        .iter()
        .map(|camel| match camel {
            Camel::Racing { color } => (camel_color(*color), false),
            Camel::Crazy { color } => (
                match color {
                    CrazyColor::Black => 0x2B2B30,
                    CrazyColor::White => 0xE9E4DA,
                },
                true,
            ),
        })
        .collect();
    let tile = state
        .spectators
        .iter()
        .find(|t: &&SpectatorTile| t.space == space)
        .map(|t| t.boo);

    let height = 118.0;
    let width = 56.0;
    canvas(
        move |bounds, _window, _cx| bounds,
        move |bounds, _bounds, window, _cx| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = width;
            let h = height;
            let top = y + h - 16.0;

            // side face (the tile's depth) and top face
            fill_quad(window, x + 2.0, top + 3.0, w - 4.0, 13.0, 3.0, SAND_DARK);
            fill_quad(window, x + 2.0, top, w - 4.0, 13.0, 3.0, if space % 2 == 0 { SAND } else { SAND_MID });
            fill_quad(window, x + 3.0, top, w - 6.0, 5.0, 2.0, shade(if space % 2 == 0 { SAND } else { SAND_MID }, 0.25));

            // spectator tile marker
            if let Some(boo) = tile {
                let color = if boo { 0x8C3B3B } else { 0x2F7D46 };
                fill_quad(window, x + w * 0.5 - 6.0, top - 4.0, 12.0, 6.0, 2.0, color);
                let sign_y = top - 4.0;
                if boo {
                    fill_quad(window, x + w * 0.5 - 3.0, sign_y + 2.0, 6.0, 1.4, 0.7, 0xFFFFFFCC);
                } else {
                    fill_quad(window, x + w * 0.5 - 0.7, sign_y + 0.8, 1.4, 4.0, 0.7, 0xFFFFFFCC);
                    fill_quad(window, x + w * 0.5 - 3.0, sign_y + 2.3, 6.0, 1.4, 0.7, 0xFFFFFFCC);
                }
            }

            // camels, bottom of the stack first
            let slot_h = 22.0_f32.min((h - 26.0) / stack.len().max(1) as f32);
            for (index, (color, crazy)) in stack.iter().enumerate() {
                let ground = top - 1.0 - index as f32 * slot_h;
                let tone = if *crazy { *color } else { *color };
                draw_camel(window, x, w, ground, index, tone);
            }

            // space number plaque
            fill_quad(window, x + w * 0.5 - 8.0, top + 2.0, 16.0, 9.0, 2.0, 0x00000030);
        },
    )
    .w(px(width))
    .h(px(height))
}

fn tent_button(
    value: Option<u8>,
    color: CamelColor,
    enabled: bool,
    on_click: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
    cx: &mut Context<Board>,
) -> impl IntoElement {
    let base = camel_color(color);
    let roof = shade(base, -0.15);
    let label = value.map(|v| v.to_string()).unwrap_or_else(|| "—".to_string());
    let cell = canvas(
        move |bounds, _window, _cx| bounds,
        move |bounds, _bounds, window, _cx| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = 58.0;
            let h = 52.0;
            // shadow
            fill_quad(window, x + 4.0, y + h - 6.0, w - 8.0, 5.0, 2.5, 0x00000030);
            // pitched roof: two faces
            poly(
                window,
                &[
                    (x + w * 0.5, y + 4.0),
                    (x + 6.0, y + 24.0),
                    (x + w - 6.0, y + 24.0),
                ],
                roof,
            );
            poly(
                window,
                &[
                    (x + w * 0.5, y + 4.0),
                    (x + 6.0, y + 24.0),
                    (x + w * 0.5, y + 24.0),
                ],
                shade(base, 0.35),
            );
            // tent body
            fill_quad(window, x + 8.0, y + 24.0, w - 16.0, 20.0, 2.0, shade(base, -0.3));
            // ticket stack
            fill_quad(window, x + w * 0.5 - 11.0, y + 30.0, 22.0, 10.0, 2.0, CREAM);
            fill_quad(window, x + w * 0.5 - 9.0, y + 31.0, 18.0, 3.0, 1.0, 0xD9C7A6);
        },
    );

    div()
        .id(SharedString::from(format!("tent-{color:?}")))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.))
        .opacity(if enabled { 1.0 } else { 0.45 })
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(move |board, _event, window, cx| {
                    on_click(board, window, cx);
                }))
        })
        .child(cell.w(px(58.)).h(px(52.)))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(INK))
                .child(label),
        )
}

fn pyramid_canvas(dice_left: usize) -> impl IntoElement {
    canvas(
        move |bounds, _window, _cx| bounds,
        move |bounds, _bounds, window, _cx| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = 150.0;
            let h = 130.0;
            // glow under the pyramid
            fill_quad(window, x + 24.0, y + h - 14.0, w - 48.0, 10.0, 5.0, 0xE8C06033);
            // three faces: left (lit), right (dark), front (mid)
            poly(
                window,
                &[(x + w * 0.5, y + 10.0), (x + 18.0, y + h - 18.0), (x + w * 0.5, y + h - 26.0)],
                0xF2D48A,
            );
            poly(
                window,
                &[(x + w * 0.5, y + 10.0), (x + w * 0.5, y + h - 26.0), (x + w - 18.0, y + h - 18.0)],
                0x8E6B2E,
            );
            poly(
                window,
                &[
                    (x + 18.0, y + h - 18.0),
                    (x + w * 0.5, y + h - 26.0),
                    (x + w - 18.0, y + h - 18.0),
                    (x + w * 0.5, y + h - 2.0),
                ],
                0xC9A24B,
            );
            // gold band near the tip
            poly(
                window,
                &[(x + w * 0.5, y + 10.0), (x + w * 0.5 - 13.0, y + 34.0), (x + w * 0.5 + 13.0, y + 34.0)],
                0xE8C060,
            );
            // dice still inside, drawn as pips in the window
            let slots = dice_left.min(5);
            for index in 0..slots {
                let px_ = x + 40.0 + (index % 3) as f32 * 22.0;
                let py_ = y + 62.0 + (index / 3) as f32 * 20.0;
                fill_quad(window, px_, py_, 14.0, 14.0, 3.0, 0x1E1A16);
                fill_quad(window, px_ + 2.0, py_ + 2.0, 10.0, 10.0, 2.0, 0x3B342A);
                fill_quad(window, px_ + 6.0, py_ + 6.0, 2.0, 2.0, 1.0, 0xF2D48A);
            }
        },
    )
    .w(px(150.))
    .h(px(130.))
}

fn die_face(color: CamelColor, value: u8) -> impl IntoElement {
    let base = camel_color(color);
    div()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(rgb(shade(base, -0.35)))
        .border_2()
        .border_color(rgb(shade(base, 0.2)))
        .shadow(vec![gpui::BoxShadow::new(px(0.), px(3.), rgba(0x00000066).into()).blur_radius(px(4.))])
        .size(px(30.))
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(CREAM))
        .child(value.to_string())
}

// ---------------------------------------------------------------------------
// view
// ---------------------------------------------------------------------------

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let compact = f32::from(viewport.width) < 900.0;
        let state = self.state.clone();
        let my_turn = self.my_turn();
        let me = self.me();
        let phase = state.phase;

        // ---- header -------------------------------------------------------
        let turn_name = state
            .current()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "—".to_string());
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .px(px(16.))
            .py(px(10.))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgba(0xFFFFFF14))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xE8C060))
                            .child("CAMEL UP"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9C8A6E))
                            .child("second edition"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(CREAM))
                            .child(format!("leg {}", state.leg.max(1))),
                    )
                    .child(
                        div().text_xs().text_color(rgb(0x9C8A6E)).child(match phase {
                            Phase::Lobby => "lobby".to_string(),
                            Phase::Racing => format!("turn: {turn_name}"),
                            Phase::Finished => "race over".to_string(),
                        }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xE8C060))
                            .child(format!("{} EP", me.map(|p| p.coins).unwrap_or(0))),
                    ),
            );

        // ---- track --------------------------------------------------------
        let mut track = div().flex().flex_row().items_end().gap(px(2.)).px(px(10.)).py(px(6.));
        for space in 1..=16u8 {
            track = track.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(track_space(&state, space))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x6B5A45))
                            .child(space.to_string()),
                    ),
            );
        }
        let start_gate = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .h(px(118.))
            .w(px(10.))
            .bg(rgb(0x3A2C1E))
            .child(div().text_xs().text_color(rgb(CREAM)).child("▶"));
        let finish_gate = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .h(px(118.))
            .w(px(10.))
            .bg(rgb(0x7A1F1F))
            .child(div().text_xs().text_color(rgb(CREAM)).child("🏁"));
        let track = div()
            .flex()
            .flex_row()
            .items_end()
            .child(start_gate)
            .child(track)
            .child(finish_gate);

        // ---- ticket tents -------------------------------------------------
        let tents_enabled = phase == Phase::Racing && my_turn;
        let mut tents = div().flex().flex_row().flex_wrap().gap(px(8.));
        for color in CamelColor::ALL {
            let top = state.leg_tickets.get(&color).and_then(|s| s.last().copied());
            let sink = self.on_command.clone();
            tents = tents.child(tent_button(
                top,
                color,
                tents_enabled && top.is_some(),
                move |board, _window, _cx| {
                    let _ = &sink;
                    board.emit(camelup_core::Command::TakeLegTicket { color });
                },
                cx,
            ));
        }

        // ---- pyramid ------------------------------------------------------
        let reveal_enabled = phase == Phase::Racing && my_turn && !state.dice_in_pyramid.is_empty();
        let pyramid = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(pyramid_canvas(state.dice_in_pyramid.len()))
            .child(
                div()
                    .id("reveal")
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(if reveal_enabled { rgb(0xE8C060) } else { rgb(0x4A3D2C) })
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(INK))
                    .when(reveal_enabled, |this| {
                        this.cursor_pointer()
                            .hover(|style| style.opacity(0.85))
                            .on_click(cx.listener(|board, _event, _window, _cx| {
                                board.emit(camelup_core::Command::TakePyramidTicket {
                                    die: Die::Racing {
                                        color: CamelColor::Blue,
                                    },
                                    value: 1,
                                });
                            }))
                    })
                    .child(if reveal_enabled {
                        "reveal a die"
                    } else {
                        "pyramid"
                    }),
            );

        // ---- dice on the tents (already revealed this leg) ----------------
        let mut dice_row = div().flex().flex_row().flex_wrap().gap(px(4.));
        for revealed in &state.revealed {
            if let Die::Racing { color } = revealed.die {
                dice_row = dice_row.child(die_face(color, revealed.value));
            }
        }

        // ---- players ------------------------------------------------------
        let mut players = div().flex().flex_col().gap(px(6.));
        for (index, player) in state.players.iter().enumerate() {
            let active = index == state.current_player && phase == Phase::Racing;
            let tickets = state
                .held
                .iter()
                .filter(|held| held.player_id == player.id)
                .count();
            players = players.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(if active { rgba(0xE8C06033) } else { rgba(0xFFFFFF0D) })
                    .border_1()
                    .border_color(if active { rgba(0xE8C060AA) } else { rgba(0xFFFFFF14) })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(CREAM))
                                    .child(player.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x9C8A6E))
                                    .child(format!("{tickets} tickets")),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xE8C060))
                            .child(format!("{} EP", player.coins)),
                    ),
            );
        }

        // ---- bets / log ---------------------------------------------------
        let mut log_tail = div().flex().flex_col().gap(px(2.));
        let tail = state.leg_results.iter().rev().take(4);
        for result in tail {
            let map: Vec<String> = result
                .deltas
                .iter()
                .filter(|(_, d)| **d != 0)
                .map(|(id, d)| format!("{} {:+}", id, d))
                .collect();
            log_tail = log_tail.child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9C8A6E))
                    .child(format!("leg {} scored · {}", result.leg, map.join(" · "))),
            );
        }
        if state.leg_results.is_empty() {
            log_tail = log_tail.child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9C8A6E))
                    .child("no legs scored yet"),
            );
        }

        let bet_row = {
            let enabled = phase == Phase::Racing && my_turn;
            let hand: Vec<CamelColor> = me
                .and_then(|p| state.hands.get(&p.id).cloned())
                .unwrap_or_default();
            let mut row = div().flex().flex_row().flex_wrap().gap(px(4.));
            for color in CamelColor::ALL {
                let in_hand = hand.contains(&color);
                let sink = self.on_command.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("bet-{color:?}")))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .bg(rgb(if in_hand { shade(camel_color(color), -0.1) } else { 0x3A2C1E }))
                        .text_xs()
                        .text_color(rgb(CREAM))
                        .opacity(if in_hand && enabled { 1.0 } else { 0.4 })
                        .when(in_hand && enabled, |this| {
                            this.cursor_pointer().on_click(cx.listener(
                                move |board, _event, _window, _cx| {
                                    let _ = &sink;
                                    board.emit(camelup_core::Command::BetOverall {
                                        kind: camelup_core::OverallKind::Winner,
                                        color,
                                    });
                                },
                            ))
                        })
                        .child(camel_name(color)),
                );
            }
            row
        };

        let side = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(if compact { px(0.) } else { px(300.) })
            .when(compact, |this| this.w_full())
            .p(px(10.))
            .child(section("DICE PYRAMID", div().flex().flex_col().items_center().child(pyramid)))
            .child(section("REVEALED", dice_row))
            .child(section("PLAYERS", players))
            .child(section("OVERALL WINNER", bet_row))
            .child(section("LEG LOG", log_tail));

        let board_area = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8A7659))
                            .child(format!("space 1–16 · {} dice left in the pyramid", state.dice_in_pyramid.len())),
                    )
                    .child(track),
            )
            .child(section("BETTING TENTS", tents));

        let main = if compact {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .flex_1()
                .overflow_hidden()
                .child(board_area)
                .child(side)
        } else {
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .flex_1()
                .overflow_hidden()
                .child(board_area)
                .child(side)
        };

        // ---- lobby / status bar -------------------------------------------
        let lobby = if phase == Phase::Lobby {
            let joined = self.me().is_some();
            Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(10.))
                    .bg(rgb(PANEL))
                    .border_t_1()
                    .border_color(rgba(0xFFFFFF14))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(CREAM))
                                    .child(if joined {
                                        format!("{} joined", self.player_name)
                                    } else {
                                        "join the table".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x9C8A6E))
                                    .child(self.status.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id("join")
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(rgb(0xE8C060))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(INK))
                            .cursor_pointer()
                            .on_click(cx.listener(move |board, _event, _window, _cx| {
                                if board.player_id.is_empty() {
                                    board.player_id = "local".to_string();
                                }
                                board.emit(camelup_core::Command::Join {
                                    player_id: board.player_id.clone(),
                                    name: board.player_name.clone(),
                                });
                            }))
                            .child("join table"),
                    )
                    .child(
                        div()
                            .id("start")
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(if state.players.len() >= 2 { rgb(0x2E9E5B) } else { rgb(0x3A2C1E) })
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(CREAM))
                            .when(state.players.len() >= 2, |this| {
                                this.cursor_pointer().on_click(cx.listener(
                                    move |board, _event, _window, _cx| {
                                        board.emit(camelup_core::Command::Start {
                                            racing_dice: Default::default(),
                                            crazy_dice: Vec::new(),
                                        });
                                    },
                                ))
                            })
                            .child("start race"),
                    ),
            )
        } else {
            None
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_FAMILY)
            .bg(rgb(NIGHT))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_hidden()
                    .bg(rgb(SAND))
                    .child(main),
            )
            .children(lobby)
            .when(phase != Phase::Lobby, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px(px(14.))
                        .py(px(6.))
                        .bg(rgb(PANEL))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x9C8A6E))
                                .child(self.status.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if my_turn { rgb(0xE8C060) } else { rgb(0x9C8A6E) })
                                .child(if my_turn { "your turn" } else { "" }),
                        ),
                )
            })
    }
}

fn section(title: &'static str, body: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(rgba(0x00000022))
        .border_1()
        .border_color(rgba(0xFFFFFF10))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0x8A7659))
                .child(title),
        )
        .child(body)
}

pub fn describe_phase(phase: Phase) -> &'static str {
    match phase {
        Phase::Lobby => "lobby",
        Phase::Racing => "racing",
        Phase::Finished => "finished",
    }
}

