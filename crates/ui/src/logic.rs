//! Pure UI helper logic: formatting, demo state, standings helpers, and countdowns.

use camelup_core::{
    apply, character_of, roll_initial_placements, CamelColor, CamelId, GameEvent, Phase,
    SeededRng, State,
};
use serde_json::json;

pub fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Lobby => "Lobby",
        Phase::Playing => "Racing",
        Phase::Finished => "Finished",
    }
}

pub fn format_countdown(remaining_ms: u64) -> String {
    let secs = (remaining_ms + 999) / 1000;
    let m = secs / 60;
    let s = secs % 60;
    format!("{m}:{s:02}")
}

pub fn camel_css_hex(color: CamelColor) -> u32 {
    match color {
        CamelColor::Blue => 0x3B82F6,
        CamelColor::Green => 0x22C55E,
        CamelColor::Yellow => 0xEAB308,
        CamelColor::Purple => 0xA855F7,
        CamelColor::Red => 0xEF4444,
    }
}

pub fn camel_id_hex(id: CamelId) -> u32 {
    match id {
        CamelId::Blue => 0x3B82F6,
        CamelId::Green => 0x22C55E,
        CamelId::Yellow => 0xEAB308,
        CamelId::Purple => 0xA855F7,
        CamelId::Red => 0xEF4444,
        CamelId::Black => 0x374151,
        CamelId::White => 0xE5E7EB,
    }
}

pub fn seat_color_hex(seat: usize) -> u32 {
    character_of(seat).hex
}

/// Deterministic sample mid-game state for previews / standalone / initial background.
pub fn demo_state() -> State {
    let mut rng = SeededRng::new(2026);
    let mut state = State::new();
    state = apply(
        &state,
        &GameEvent::new(
            "TABLE_OPENED",
            json!({
                "tableId": "DEMO",
                "label": "Sahara Preview",
                "turnTimeoutSec": 60
            }),
        ),
    );
    state = apply(
        &state,
        &GameEvent::new(
            "GAME_STARTED",
            json!({
                "players": [
                    { "pid": "d1", "sid": "s1", "name": "Explorer", "seat": 0, "isAI": false },
                    { "pid": "d2", "sid": "s2", "name": "Cleopatra AI", "seat": 1, "isAI": true },
                    { "pid": "d3", "sid": "s3", "name": "Ramses AI", "seat": 2, "isAI": true }
                ],
                "initialStacks": vec![Vec::<CamelId>::new(); 16],
                "firstPlayerIdx": 0
            }),
        ),
    );
    for pl in roll_initial_placements(&mut rng) {
        state = apply(
            &state,
            &GameEvent::new("CAMEL_PLACED", serde_json::to_value(pl).unwrap()),
        );
    }
    state
}
