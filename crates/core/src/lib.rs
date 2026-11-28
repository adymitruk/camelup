//! Camel Up (2nd edition) domain contract.
//!
//! Pure: no IO, no clock, no RNG. All randomness (dice) is carried inside the
//! [`EventPayload`] so that replaying the log always yields the same [`State`].
//!
//! Rules encoded here follow the official eggertspiele / Lookout Games
//! "Camel Up — Second Edition" rulebook (see `docs/RULES.md`).
//!
//! ## Invariants
//! * `spaces[0]` is unused; numbered spaces are `1..=16`.
//! * A space's `Vec<Camel>` is ordered **bottom → top** (last = top of stack).
//! * Camels above a moving camel travel with it; camels below stay put.
//! * A camel unit landing on an occupied space jumps **on top** of it, except
//!   when pushed backwards by a booing spectator tile, where it goes **under**.
//! * Ranking ignores crazy camels entirely. A racing camel higher in a stack is
//!   always ahead of the camels below it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TRACK_SPACES: u8 = 16;
pub const LEG_TICKET_VALUES: [u8; 4] = [5, 3, 2, 2]; // top → bottom of a tent stack
pub const PYRAMID_TICKETS: u8 = 5;
pub const LEG_DICE_REVEALED: usize = 5; // leg ends once 5 of the 6 dice are out
pub const STARTING_COINS: i64 = 3;
pub const FINISH_CARDS_PER_PLAYER: usize = 5;
/// Overall winner / loser payouts by order in which *correct* cards were placed.
pub const OVERALL_PAYOUTS: [i64; 5] = [8, 5, 3, 2, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CamelColor {
    Blue,
    Green,
    Purple,
    Red,
    Yellow,
}

impl CamelColor {
    pub const ALL: [CamelColor; 5] = [
        CamelColor::Blue,
        CamelColor::Green,
        CamelColor::Purple,
        CamelColor::Red,
        CamelColor::Yellow,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrazyColor {
    Black,
    White,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Camel {
    Racing { color: CamelColor },
    Crazy { color: CrazyColor },
}

impl Camel {
    pub fn racing(color: CamelColor) -> Self {
        Camel::Racing { color }
    }
    pub fn crazy(color: CrazyColor) -> Self {
        Camel::Crazy { color }
    }
    pub fn is_racing(&self) -> bool {
        matches!(self, Camel::Racing { .. })
    }
    pub fn racing_color(&self) -> Option<CamelColor> {
        match self {
            Camel::Racing { color } => Some(*color),
            Camel::Crazy { .. } => None,
        }
    }
}

/// One of the six dice. `Grey(color)` is a grey-die roll whose face showed a
/// black or white number (which selects the crazy camel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "die", rename_all = "snake_case")]
pub enum Die {
    Racing { color: CamelColor },
    Grey { color: CrazyColor },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealedDie {
    pub die: Die,
    pub value: u8, // 1..=3
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub coins: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Accepting joins, waiting for `Start`.
    Lobby,
    /// Leg in progress.
    Racing,
    /// A camel crossed the finish line, final scoring done.
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpectatorTile {
    pub owner: String,
    pub space: u8,
    /// true = booing side up (moves the unit 1 space backwards), false = cheering.
    pub boo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeldTicket {
    LegTicket { color: CamelColor, value: u8 },
    PyramidTicket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub player_id: String,
    pub ticket: HeldTicket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverallBet {
    pub player_id: String,
    pub color: CamelColor,
}

/// Per-leg scoring record (kept for the event log tail / UI history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegResult {
    pub leg: u32,
    /// Racing camel ranking best → worst for this leg.
    pub ranking: Vec<CamelColor>,
    pub deltas: BTreeMap<String, i64>,
}

/// Derived, deterministic game state. Everything here is a fold over events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub room: String,
    pub players: Vec<Player>,
    pub phase: Phase,
    /// 1-based leg counter.
    pub leg: u32,
    /// Index 0 unused; 1..=16 hold a bottom→top camel stack.
    pub spaces: Vec<Vec<Camel>>,
    /// Camel units that crossed the finish line going **counterclockwise**
    /// (crazy camels and any racing camels they dragged along). Ranking-wise
    /// these are the least advanced camels. Bottom→top order.
    pub behind_start: Vec<Camel>,
    /// Racing camels that crossed the finish line forward, in crossing order.
    pub finished: Vec<Camel>,
    /// Remaining leg betting ticket values per colour, last element = top.
    pub leg_tickets: BTreeMap<CamelColor, Vec<u8>>,
    pub pyramid_tickets_left: u8,
    /// Tickets taken during the current leg.
    pub held: Vec<Held>,
    /// Dice still inside the pyramid this leg.
    pub dice_in_pyramid: Vec<Die>,
    /// Dice revealed this leg (also mirrored onto the dice tents).
    pub revealed: Vec<RevealedDie>,
    pub spectators: Vec<SpectatorTile>,
    /// Face-down overall-winner bets, in placement order (first placed first).
    pub winner_bets: Vec<OverallBet>,
    /// Face-down overall-loser bets, in placement order (first placed first).
    pub loser_bets: Vec<OverallBet>,
    /// Finish cards still in each player's hand.
    pub hands: BTreeMap<String, Vec<CamelColor>>,
    pub current_player: usize,
    pub start_player: usize,
    pub leg_results: Vec<LegResult>,
    /// Final ranking best → worst once finished.
    pub final_ranking: Vec<CamelColor>,
    pub winner: Option<CamelColor>,
    pub loser: Option<CamelColor>,
    /// Monotonic position of the last applied event.
    pub seq: u64,
}

impl State {
    /// Empty state for a room. `room` is the room id (one event log per room).
    pub fn new(room: impl Into<String>) -> Self {
        State {
            room: room.into(),
            players: Vec::new(),
            phase: Phase::Lobby,
            leg: 0,
            spaces: vec![Vec::new(); (TRACK_SPACES as usize) + 1],
            behind_start: Vec::new(),
            finished: Vec::new(),
            leg_tickets: BTreeMap::new(),
            pyramid_tickets_left: 0,
            held: Vec::new(),
            dice_in_pyramid: Vec::new(),
            revealed: Vec::new(),
            spectators: Vec::new(),
            winner_bets: Vec::new(),
            loser_bets: Vec::new(),
            hands: BTreeMap::new(),
            current_player: 0,
            start_player: 0,
            leg_results: Vec::new(),
            final_ranking: Vec::new(),
            winner: None,
            loser: None,
            seq: 0,
        }
    }
}

/// Commands accepted from clients. Any command that needs randomness carries it
/// **server-filled** fields; the HTTP API accepts the same shape but the server
/// overwrites `die`/`value` (and setup rolls) with its own draw before validating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Add a player to the lobby. `player_id` is a client-chosen random id.
    Join { player_id: String, name: String },
    /// Start the race. Dice are rolled by the server and carried in the event.
    Start {
        /// Racing die results, one per colour (1..=3).
        racing_dice: BTreeMap<CamelColor, u8>,
        /// Grey die results: (colour shown, value).
        crazy_dice: Vec<(CrazyColor, u8)>,
    },
    /// Take the top leg betting ticket of a colour.
    TakeLegTicket { color: CamelColor },
    /// Place or move your spectator tile.
    PlaceSpectator { space: u8, boo: bool },
    /// Take a pyramid ticket and reveal a die (server-filled die + value).
    TakePyramidTicket { die: Die, value: u8 },
    /// Place one finish card on the overall winner/loser pile.
    BetOverall { kind: OverallKind, color: CamelColor },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverallKind {
    Winner,
    Loser,
}

/// The durable event payload. `seq`, `ts`, `actor` and the hash-chain fields are
/// added by the server's stored-event envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventPayload {
    RoomOpened {
        room: String,
    },
    PlayerJoined {
        player_id: String,
        name: String,
    },
    GameStarted {
        players: Vec<Player>,
        racing_dice: BTreeMap<CamelColor, u8>,
        crazy_dice: Vec<(CrazyColor, u8)>,
        first_player: usize,
    },
    LegTicketTaken {
        player_id: String,
        color: CamelColor,
        value: u8,
    },
    SpectatorPlaced {
        player_id: String,
        space: u8,
        boo: bool,
    },
    PyramidTicketTaken {
        player_id: String,
    },
    DieRevealed {
        die: Die,
        value: u8,
    },
    /// A camel unit moved. Recorded so the UI can animate without re-deriving,
    /// and so spectator triggers/payouts are explicit in the log.
    CamelMoved {
        camel: Camel,
        from: u8,
        to: u8,
        carried: Vec<Camel>,
        spectator_owner: Option<String>,
        spectator_boo: Option<bool>,
        /// Final resting space after any spectator push/pull.
        final_space: u8,
    },
    LegScored {
        leg: u32,
        ranking: Vec<CamelColor>,
        deltas: BTreeMap<String, i64>,
    },
    OverallBetPlaced {
        player_id: String,
        kind: OverallKind,
        color: CamelColor,
    },
    RaceFinished {
        winner: CamelColor,
        loser: CamelColor,
        ranking: Vec<CamelColor>,
    },
    FinalScored {
        deltas: BTreeMap<String, i64>,
    },
}

/// A domain event as folded by `apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: i64,
    pub actor: String,
    pub payload: EventPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("not implemented")]
    NotImplemented,
    #[error("unknown player: {0}")]
    UnknownPlayer(String),
    #[error("not your turn")]
    NotYourTurn,
    #[error("wrong phase: {0:?}")]
    WrongPhase(Phase),
    #[error("illegal move: {0}")]
    Illegal(String),
}

/// Validate a command against the state and return the events it produces.
/// Must not mutate `state`. Deterministic: identical (state, command) → identical events.
pub fn validate(state: &State, command: &Command) -> Result<Vec<EventPayload>, RuleError> {
    let _ = (state, command);
    Err(RuleError::NotImplemented)
}

/// Fold one event into the state. Must be total: never panics on a well-formed log.
pub fn apply(state: &mut State, event: &Event) {
    let _ = (state, event);
}

/// Replay a full log from an empty state.
pub fn replay(room: &str, events: &[Event]) -> State {
    let mut state = State::new(room);
    for event in events {
        apply(&mut state, event);
    }
    state
}
