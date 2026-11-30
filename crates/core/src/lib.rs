//! Camel Up (2nd edition) pure deterministic rules engine, event projection,
//! strategic EV-driven Bot AI, and SHA-256 hash chain helpers.
//!
//! Zero IO, zero wall clock, zero global RNG: all randomness is supplied via
//! [`RngSource`] at command time and stored inside [`GameEvent`] payloads so
//! replaying any event sequence reproduces [`State`] identically.

pub mod ai;
pub mod rules;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use ai::{ai_action, ai_ev_action, estimate_leg_distribution, estimate_race_distribution};
pub use rules::{
    action_to_event, apply, carries_racing, current_player, find_camel, get_standings,
    grey_die_target, leading_racing_camel, leg_payout, leg_scoring, overall_scoring, project,
    race_scoring, random_action, roll_initial_placements, valid_desert_spaces, validate_action,
};

pub const TRACK_SPACES: usize = 16;
pub const LEG_TICKET_VALUES: [i64; 4] = [5, 3, 2, 2];
pub const PYRAMID_TICKETS: u32 = 5;
pub const STARTING_COINS: i64 = 3;
pub const FINISH_CARDS_PER_PLAYER: u32 = 5;
pub const OVERALL_PAYOUTS: [i64; 5] = [8, 5, 3, 2, 1];
pub const SEAT_COUNT_MIN: usize = 2;
pub const SEAT_COUNT_MAX: usize = 5;

pub const AI_NAMES: [&str; 5] = [
    "Cleopatra AI",
    "Ramses AI",
    "Anubis AI",
    "Nefertiti AI",
    "Tut AI",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharacterDef {
    pub id: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub hex: u32,
}

pub const CHARACTERS: [CharacterDef; 5] = [
    CharacterDef {
        id: "explorer",
        name: "Explorer",
        icon: "🧭",
        color: "#f59e0b",
        hex: 0xf59e0b,
    },
    CharacterDef {
        id: "falcon",
        name: "Falcon",
        icon: "🦅",
        color: "#38bdf8",
        hex: 0x38bdf8,
    },
    CharacterDef {
        id: "cobra",
        name: "Cobra",
        icon: "🐍",
        color: "#a78bfa",
        hex: 0xa78bfa,
    },
    CharacterDef {
        id: "scribe",
        name: "Scribe",
        icon: "⚱️",
        color: "#34d399",
        hex: 0x34d399,
    },
    CharacterDef {
        id: "pharaoh",
        name: "Pharaoh",
        icon: "🔱",
        color: "#f472b6",
        hex: 0xf472b6,
    },
];

pub fn character_of(seat: usize) -> CharacterDef {
    CHARACTERS[seat % CHARACTERS.len()]
}

// ---------------------------------------------------------------------------
// Camels & dice
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CamelColor {
    Blue,
    Green,
    Yellow,
    Purple,
    Red,
}

impl CamelColor {
    pub const ALL: [CamelColor; 5] = [
        CamelColor::Blue,
        CamelColor::Green,
        CamelColor::Yellow,
        CamelColor::Purple,
        CamelColor::Red,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CamelColor::Blue => "Blue",
            CamelColor::Green => "Green",
            CamelColor::Yellow => "Yellow",
            CamelColor::Purple => "Purple",
            CamelColor::Red => "Red",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            CamelColor::Blue => "blue",
            CamelColor::Green => "green",
            CamelColor::Yellow => "yellow",
            CamelColor::Purple => "purple",
            CamelColor::Red => "red",
        }
    }

    pub fn hex(self) -> u32 {
        match self {
            CamelColor::Blue => 0x2563eb,
            CamelColor::Green => 0x16a34a,
            CamelColor::Yellow => 0xeab308,
            CamelColor::Purple => 0x9333ea,
            CamelColor::Red => 0xdc2626,
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            CamelColor::Blue => "#3b82f6",
            CamelColor::Green => "#22c55e",
            CamelColor::Yellow => "#facc15",
            CamelColor::Purple => "#a855f7",
            CamelColor::Red => "#ef4444",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrazyColor {
    Black,
    White,
}

impl CrazyColor {
    pub const ALL: [CrazyColor; 2] = [CrazyColor::Black, CrazyColor::White];

    pub fn name(self) -> &'static str {
        match self {
            CrazyColor::Black => "Black",
            CrazyColor::White => "White",
        }
    }

    pub fn hex(self) -> u32 {
        match self {
            CrazyColor::Black => 0x1f2937,
            CrazyColor::White => 0xf3f4f6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CamelId {
    Blue,
    Green,
    Yellow,
    Purple,
    Red,
    Black,
    White,
}

impl CamelId {
    pub const RACING: [CamelId; 5] = [
        CamelId::Blue,
        CamelId::Green,
        CamelId::Yellow,
        CamelId::Purple,
        CamelId::Red,
    ];

    pub const CRAZY: [CamelId; 2] = [CamelId::Black, CamelId::White];

    pub fn from_racing(color: CamelColor) -> Self {
        match color {
            CamelColor::Blue => CamelId::Blue,
            CamelColor::Green => CamelId::Green,
            CamelColor::Yellow => CamelId::Yellow,
            CamelColor::Purple => CamelId::Purple,
            CamelColor::Red => CamelId::Red,
        }
    }

    pub fn from_crazy(color: CrazyColor) -> Self {
        match color {
            CrazyColor::Black => CamelId::Black,
            CrazyColor::White => CamelId::White,
        }
    }

    pub fn is_crazy(self) -> bool {
        matches!(self, CamelId::Black | CamelId::White)
    }

    pub fn is_racing(self) -> bool {
        !self.is_crazy()
    }

    pub fn racing_color(self) -> Option<CamelColor> {
        match self {
            CamelId::Blue => Some(CamelColor::Blue),
            CamelId::Green => Some(CamelColor::Green),
            CamelId::Yellow => Some(CamelColor::Yellow),
            CamelId::Purple => Some(CamelColor::Purple),
            CamelId::Red => Some(CamelColor::Red),
            CamelId::Black | CamelId::White => None,
        }
    }

    pub fn crazy_color(self) -> Option<CrazyColor> {
        match self {
            CamelId::Black => Some(CrazyColor::Black),
            CamelId::White => Some(CrazyColor::White),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            CamelId::Blue => "Blue",
            CamelId::Green => "Green",
            CamelId::Yellow => "Yellow",
            CamelId::Purple => "Purple",
            CamelId::Red => "Red",
            CamelId::Black => "Black",
            CamelId::White => "White",
        }
    }

    pub fn hex(self) -> u32 {
        match self {
            CamelId::Blue => 0x2563eb,
            CamelId::Green => 0x16a34a,
            CamelId::Yellow => 0xeab308,
            CamelId::Purple => 0x9333ea,
            CamelId::Red => 0xdc2626,
            CamelId::Black => 0x1f2937,
            CamelId::White => 0xf3f4f6,
        }
    }

    pub fn direction(self) -> i32 {
        if self.is_crazy() { -1 } else { 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DieType {
    Blue,
    Green,
    Yellow,
    Purple,
    Red,
    Crazy,
}

impl DieType {
    pub const ALL: [DieType; 6] = [
        DieType::Blue,
        DieType::Green,
        DieType::Yellow,
        DieType::Purple,
        DieType::Red,
        DieType::Crazy,
    ];

    pub fn is_crazy(self) -> bool {
        matches!(self, DieType::Crazy)
    }

    pub fn racing_camel(self) -> Option<CamelId> {
        match self {
            DieType::Blue => Some(CamelId::Blue),
            DieType::Green => Some(CamelId::Green),
            DieType::Yellow => Some(CamelId::Yellow),
            DieType::Purple => Some(CamelId::Purple),
            DieType::Red => Some(CamelId::Red),
            DieType::Crazy => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Core domain structs (100% JSON compatible with camelup-v2 event logs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Lobby,
    Playing,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SeatKind {
    #[default]
    Human,
    Ai,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesertTileType {
    Oasis,
    Mirage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BetType {
    Winner,
    Loser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seat {
    pub seat: usize,
    #[serde(default)]
    pub kind: SeatKind,
    #[serde(default)]
    pub sid: Option<String>,
    #[serde(default)]
    pub pid: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_difficulty: Option<BotDifficulty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegBet {
    pub camel_id: CamelColor,
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Player {
    pub id: String,
    #[serde(default)]
    pub sid: String,
    pub name: String,
    #[serde(rename = "isAI", default)]
    pub is_ai: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_difficulty: Option<BotDifficulty>,
    #[serde(default)]
    pub seat: usize,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub coins: i64,
    #[serde(default)]
    pub leg_bets: Vec<LegBet>,
    #[serde(default)]
    pub pyramid_tickets: u32,
    #[serde(default)]
    pub race_cards_left: u32,
    #[serde(default)]
    pub available_race_cards: Vec<CamelColor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesertTile {
    pub player_id: String,
    #[serde(rename = "type")]
    pub tile_type: DesertTileType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverallBet {
    pub player_id: String,
    pub camel_id: CamelColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RolledDie {
    pub color_hex: u32,
    pub value: u8,
    pub camel_id: CamelId,
    #[serde(default)]
    pub crazy: bool,
    #[serde(default)]
    pub rolled_crazy: Option<CamelId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileHit {
    pub space: usize,
    #[serde(rename = "type")]
    pub tile_type: DesertTileType,
    pub owner_id: String,
    pub owner_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastMove {
    pub id: u64,
    pub player_id: String,
    pub camel_id: CamelId,
    pub moving_group: Vec<CamelId>,
    pub crazy: bool,
    pub steps: u8,
    pub die_color_hex: u32,
    pub slot_idx: usize,
    pub path: Vec<i32>,
    pub final_space: i32,
    pub land_under: bool,
    pub tile_hit: Option<TileHit>,
    pub ended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoutRow {
    pub player_id: String,
    pub amount: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LegBreakdownItem {
    Ticket {
        count: u32,
        delta: i64,
        label: String,
    },
    #[serde(rename = "legBet")]
    LegBet {
        #[serde(rename = "camelId")]
        camel_id: CamelColor,
        value: i64,
        delta: i64,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReturnedDesertTile {
    pub space_idx: usize,
    #[serde(rename = "type")]
    pub tile_type: DesertTileType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegPlayerBreakdown {
    pub player_id: String,
    pub seat: usize,
    pub name: String,
    #[serde(default)]
    pub items: Vec<LegBreakdownItem>,
    #[serde(default)]
    pub desert_tile: Option<ReturnedDesertTile>,
    pub net: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegResult {
    pub leg: u32,
    pub ended_by: String,
    pub order: Vec<CamelColor>,
    pub payouts: Vec<PayoutRow>,
    #[serde(default)]
    pub breakdown: Vec<LegPlayerBreakdown>,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalBetBreakdown {
    pub bet_type: BetType,
    pub target_camel_id: CamelColor,
    pub player_id: String,
    pub seat: usize,
    pub name: String,
    pub camel_id: CamelColor,
    pub correct: bool,
    pub delta: i64,
    pub order_idx: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalStanding {
    pub player_id: String,
    pub name: String,
    pub seat: usize,
    #[serde(rename = "isAI", default)]
    pub is_ai: bool,
    pub coins: i64,
    #[serde(default)]
    pub rank: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CamelStanding {
    pub id: CamelColor,
    pub space: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotDifficulty {
    Easy,
    Medium,
    #[default]
    Hard,
}

impl BotDifficulty {
    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "easy" => Some(BotDifficulty::Easy),
            "medium" => Some(BotDifficulty::Medium),
            "hard" => Some(BotDifficulty::Hard),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BotDifficulty::Easy => "Easy",
            BotDifficulty::Medium => "Medium",
            BotDifficulty::Hard => "Hard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub phase: Phase,
    #[serde(default)]
    pub table_id: Option<String>,
    #[serde(default = "default_label")]
    pub label: String,
    #[serde(default)]
    pub round: u32,
    #[serde(default)]
    pub host_sid: Option<String>,
    #[serde(default)]
    pub seat_count: usize,
    #[serde(default)]
    pub ai_count: usize,
    #[serde(default)]
    pub seats: Vec<Seat>,
    #[serde(default)]
    pub players: Vec<Player>,
    #[serde(default = "default_leg")]
    pub leg: u32,
    #[serde(default)]
    pub current_player_idx: usize,
    #[serde(default = "default_stacks")]
    pub stacks: Vec<Vec<CamelId>>,
    #[serde(default = "default_runoff")]
    pub finish_runoff: Vec<Vec<CamelId>>,
    #[serde(default = "default_runoff")]
    pub crazy_runoff: Vec<Vec<CamelId>>,
    #[serde(default = "default_pyramid_dice")]
    pub pyramid_dice: Vec<DieType>,
    #[serde(default = "default_pyramid_tickets")]
    pub pyramid_tickets_left: u32,
    #[serde(default)]
    pub rolled_count: u32,
    #[serde(default)]
    pub rolled_dice_history: Vec<RolledDie>,
    #[serde(default)]
    pub leg_tiles: BTreeMap<CamelColor, Vec<i64>>,
    #[serde(default)]
    pub desert_tiles: BTreeMap<usize, DesertTile>,
    #[serde(default)]
    pub overall_winner_bets: Vec<OverallBet>,
    #[serde(default)]
    pub overall_loser_bets: Vec<OverallBet>,
    #[serde(default)]
    pub race_finished: bool,
    #[serde(default)]
    pub winner_camel_id: Option<CamelColor>,
    #[serde(default)]
    pub game_over: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub final_standings: Option<Vec<FinalStanding>>,
    #[serde(default)]
    pub leg_results: Vec<LegResult>,
    #[serde(default)]
    pub last_outcome_lines: Vec<String>,
    #[serde(default)]
    pub last_move: Option<LastMove>,
    #[serde(default)]
    pub move_counter: u64,
    #[serde(default)]
    pub revoked_sids: Vec<String>,
    #[serde(default)]
    pub share_token: Option<String>,
    #[serde(default)]
    pub token_expires_at: u64,
    #[serde(default)]
    pub token_revoked: bool,
    #[serde(default = "default_turn_timeout")]
    pub turn_timeout_sec: u32,
    #[serde(default)]
    pub bot_difficulty: BotDifficulty,
    #[serde(default)]
    pub logs: Vec<String>,
}

fn default_label() -> String {
    "Camel Up Table".to_string()
}
fn default_leg() -> u32 {
    1
}
fn default_stacks() -> Vec<Vec<CamelId>> {
    vec![Vec::new(); TRACK_SPACES]
}
fn default_runoff() -> Vec<Vec<CamelId>> {
    vec![Vec::new(); 3]
}
fn default_pyramid_dice() -> Vec<DieType> {
    DieType::ALL.to_vec()
}
fn default_pyramid_tickets() -> u32 {
    PYRAMID_TICKETS
}
fn default_turn_timeout() -> u32 {
    60
}

pub fn initial_leg_tiles() -> BTreeMap<CamelColor, Vec<i64>> {
    let mut map = BTreeMap::new();
    for c in CamelColor::ALL {
        map.insert(c, LEG_TICKET_VALUES.to_vec());
    }
    map
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub fn new() -> Self {
        State {
            phase: Phase::Lobby,
            table_id: None,
            label: default_label(),
            round: 0,
            host_sid: None,
            seat_count: 0,
            ai_count: 0,
            seats: Vec::new(),
            players: Vec::new(),
            leg: 1,
            current_player_idx: 0,
            stacks: default_stacks(),
            finish_runoff: default_runoff(),
            crazy_runoff: default_runoff(),
            pyramid_dice: default_pyramid_dice(),
            pyramid_tickets_left: PYRAMID_TICKETS,
            rolled_count: 0,
            rolled_dice_history: Vec::new(),
            leg_tiles: BTreeMap::new(),
            desert_tiles: BTreeMap::new(),
            overall_winner_bets: Vec::new(),
            overall_loser_bets: Vec::new(),
            race_finished: false,
            winner_camel_id: None,
            game_over: false,
            paused: false,
            final_standings: None,
            leg_results: Vec::new(),
            last_outcome_lines: Vec::new(),
            last_move: None,
            move_counter: 0,
            revoked_sids: Vec::new(),
            share_token: None,
            token_expires_at: 0,
            token_revoked: false,
            turn_timeout_sec: 60,
            bot_difficulty: BotDifficulty::Hard,
            logs: Vec::new(),
        }
    }

    pub fn current_player(&self) -> Option<&Player> {
        self.players.get(self.current_player_idx)
    }

    pub fn standings(&self) -> Vec<CamelStanding> {
        rules::get_standings(&self.stacks, &self.finish_runoff, &self.crazy_runoff)
    }
}

// ---------------------------------------------------------------------------
// Actions & Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Action {
    #[serde(rename = "SHAKE")]
    Shake,
    #[serde(rename = "LEG_BET")]
    LegBet {
        #[serde(rename = "camelId")]
        camel_id: CamelColor,
    },
    #[serde(rename = "DESERT_TILE")]
    DesertTile {
        #[serde(rename = "spaceIdx")]
        space_idx: usize,
        #[serde(rename = "tileType")]
        tile_type: DesertTileType,
    },
    #[serde(rename = "RACE_BET")]
    RaceBet {
        #[serde(rename = "camelId")]
        camel_id: CamelColor,
        #[serde(rename = "betType")]
        bet_type: BetType,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStartPlayer {
    #[serde(default)]
    pub pid: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub sid: Option<String>,
    pub name: String,
    #[serde(default)]
    pub seat: Option<usize>,
    #[serde(rename = "isAI", default)]
    pub is_ai: bool,
    #[serde(default)]
    pub bot_difficulty: Option<BotDifficulty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CamelPlacement {
    pub camel_id: CamelId,
    pub is_crazy: bool,
    pub steps: u8,
    pub space_idx: usize,
    pub die_color_hex: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl GameEvent {
    pub fn new(event_type: impl Into<String>, payload: serde_json::Value) -> Self {
        GameEvent {
            event_type: event_type.into(),
            payload,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEvent {
    pub seq: u64,
    pub ts: u64,
    pub actor: String,
    pub event: GameEvent,
    pub prev_hash: String,
    pub hash: String,
}

// ---------------------------------------------------------------------------
// Injectable RNG trait (works natively with rand and in WASM / unit tests)
// ---------------------------------------------------------------------------

pub trait RngSource {
    /// Returns a uniform f64 in `[0.0, 1.0)`.
    fn next_f64(&mut self) -> f64;

    /// Returns a uniform usize in `0..bound`.
    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let v = (self.next_f64() * bound as f64).floor() as usize;
        v.min(bound - 1)
    }
}

/// Deterministic XorShift64* PRNG for tests, AI rollouts, and WASM solo mode.
#[derive(Debug, Clone)]
pub struct SeededRng(u64);

impl SeededRng {
    pub fn new(seed: u64) -> Self {
        SeededRng(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

impl RngSource for SeededRng {
    fn next_f64(&mut self) -> f64 {
        let bits = self.next_u64() >> 11;
        (bits as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

// ---------------------------------------------------------------------------
// Canonical JSON + SHA-256 hash chain (byte-identical to camelup-v2 store.js)
// ---------------------------------------------------------------------------

pub const GENESIS_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        serde_json::Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let ks = serde_json::to_string(k).unwrap_or_default();
                    let vs = canonical_json(&map[k]);
                    format!("{ks}:{vs}")
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

pub fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn compute_event_hash(
    prev_hash: &str,
    seq: u64,
    ts: u64,
    actor: &str,
    event: &GameEvent,
) -> String {
    let body = serde_json::json!({
        "seq": seq,
        "ts": ts,
        "actor": actor,
        "event": event,
    });
    let mut preimage = String::with_capacity(prev_hash.len() + 256);
    preimage.push_str(prev_hash);
    preimage.push_str(&canonical_json(&body));
    sha256_hex(preimage.as_bytes())
}

pub fn verify_stored_event(prev_hash: &str, rec: &StoredEvent) -> bool {
    if rec.prev_hash != prev_hash {
        return false;
    }
    let expected = compute_event_hash(prev_hash, rec.seq, rec.ts, &rec.actor, &rec.event);
    rec.hash == expected
}
