//! Camel Up board rendered with GPUI. This crate is platform-agnostic: the wasm
//! crate and (optionally) a native binary both mount [`Board`].
//!
//! The view never mutates game state optimistically. It renders the last state
//! folded from the server's event log; commands go over HTTP and the resulting
//! events come back through the event stream.

use camelup_core::{CamelColor, Die, Phase, State};
use gpui::{div, px, rgb, rgba, FontWeight, ParentElement, Render, Styled};

pub const FONT_FAMILY: &str = "DejaVu Sans";

pub const SAND: u32 = 0xE8CFA3;
pub const SAND_DARK: u32 = 0xC9A86E;
pub const NIGHT: u32 = 0x171512;
pub const INK: u32 = 0x2A2118;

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

pub struct Board {
    pub state: State,
    pub status: String,
}

impl Board {
    pub fn new(state: State) -> Self {
        Board {
            state,
            status: "waiting for the event log…".to_string(),
        }
    }
}

impl Render for Board {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let _ = cx;
        let state = &self.state;

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .px(px(20.))
            .py(px(12.))
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x2A2118))
                    .child("CAMEL UP"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x5A4A36))
                    .child(format!(
                        "leg {} · {:?} · {} players",
                        state.leg.max(1),
                        state.phase,
                        state.players.len()
                    )),
            );

        let mut track = div().flex().flex_row().items_end().gap_1().w_full();
        for space in 1..=16u8 {
            let stack = &state.spaces[space as usize];
            let mut cell = div()
                .flex()
                .flex_col_reverse()
                .items_center()
                .justify_end()
                .w(px(52.))
                .h(px(120.))
                .pb(px(4.))
                .rounded(px(6.))
                .bg(if space % 2 == 0 { rgb(SAND) } else { rgb(SAND_DARK) })
                .border_1()
                .border_color(rgba(0x00000022))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x6B5A45))
                        .child(format!("{space}")),
                );
            for camel in stack {
                if let Some(color) = camel.racing_color() {
                    cell = cell.child(
                        div()
                            .size(px(30.))
                            .rounded(px(8.))
                            .bg(rgb(camel_color(color)))
                            .border_1()
                            .border_color(rgba(0x00000055)),
                    );
                }
            }
            track = track.child(cell);
        }

        let dice: Vec<String> = state
            .dice_in_pyramid
            .iter()
            .map(|d| match d {
                Die::Racing { color } => camel_name(*color).to_string(),
                Die::Grey { .. } => "Grey".to_string(),
            })
            .collect();

        let side = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(240.))
            .p(px(12.))
            .rounded(px(10.))
            .bg(rgba(0xFFFFFF33))
            .child(div().text_sm().font_weight(FontWeight::BOLD).child("PYRAMID"))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x4A3D2C))
                    .child(format!("{} dice left: {}", dice.len(), dice.join(", "))),
            )
            .child(div().text_sm().font_weight(FontWeight::BOLD).child("STATUS"))
            .child(div().text_xs().child(self.status.clone()));

        div()
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_FAMILY)
            .bg(rgb(NIGHT))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .gap_3()
                    .bg(rgb(0xF2E4C6))
                    .child(header)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_4()
                            .px(px(20.))
                            .pb(px(20.))
                            .child(track)
                            .child(side),
                    ),
            )
    }
}

/// Placeholder for the HTTP/SSE client the web crate drives.
pub fn describe_phase(phase: Phase) -> &'static str {
    match phase {
        Phase::Lobby => "lobby",
        Phase::Racing => "racing",
        Phase::Finished => "finished",
    }
}

#[allow(dead_code)]
fn _assert_into_element<T: IntoElement>(_: T) {}
