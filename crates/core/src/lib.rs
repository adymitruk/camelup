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
//!
//! ## Off-board spaces
//! Movement is stored as a saturated `u8` position: `> TRACK_SPACES` means the
//! unit crossed the finish line going forward, `0` means it crossed the start
//! line going backwards. Both end the race immediately, so no further movement
//! ever happens and the saturated values are only carried by events.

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

impl CrazyColor {
    pub const ALL: [CrazyColor; 2] = [CrazyColor::Black, CrazyColor::White];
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
    /// Direction of travel: racing camels clockwise (+1 space), crazy camels
    /// counterclockwise (−1 space).
    pub fn direction(&self) -> i32 {
        if self.is_racing() {
            1
        } else {
            -1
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

impl Die {
    /// The grey die is a single physical die; its colour is only decided when
    /// it is rolled, so the copy stored in the pyramid uses this placeholder.
    pub fn grey(color: CrazyColor) -> Self {
        Die::Grey { color }
    }
}

/// Dice are compared by identity, and the grey die's colour is not part of its
/// identity (the colour is revealed by the roll, not printed on the die).
fn same_die(a: Die, b: Die) -> bool {
    match (a, b) {
        (Die::Racing { color: x }, Die::Racing { color: y }) => x == y,
        (Die::Grey { .. }, Die::Grey { .. }) => true,
        _ => false,
    }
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
    /// Racing camels that crossed the finish line forward, in ranking order
    /// (the camel on top of the crossing unit first).
    pub finished: Vec<Camel>,
    /// Crazy camels carried forward across the finish line. They are set aside
    /// (the rulebook removes them) and never ranked.
    #[serde(default)]
    pub out_of_race: Vec<Camel>,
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
            out_of_race: Vec::new(),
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

    pub fn player(&self, id: &str) -> Option<&Player> {
        self.players.iter().find(|p| p.id == id)
    }

    pub fn current(&self) -> Option<&Player> {
        self.players.get(self.current_player)
    }

    /// Bottom→top camels standing on `space` (empty for out-of-range spaces).
    pub fn camels_on(&self, space: u8) -> &[Camel] {
        if space == 0 || space > TRACK_SPACES {
            return &[];
        }
        self.spaces
            .get(space as usize)
            .map(|stack| stack.as_slice())
            .unwrap_or(&[])
    }

    pub fn spectator_at(&self, space: u8) -> Option<&SpectatorTile> {
        self.spectators.iter().find(|t| t.space == space)
    }

    pub fn spectator_of(&self, player_id: &str) -> Option<&SpectatorTile> {
        self.spectators.iter().find(|t| t.owner == player_id)
    }

    /// Remaining betting tickets of a colour, last element = next one taken.
    pub fn ticket_stack(&self, color: CamelColor) -> &[u8] {
        self.leg_tickets
            .get(&color)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn top_ticket(&self, color: CamelColor) -> Option<u8> {
        self.leg_tickets.get(&color).and_then(|v| v.last()).copied()
    }

    /// Racing camels, most advanced first. Crazy camels are ignored; camels
    /// higher in a stack are ahead of those below.
    pub fn ranking(&self) -> Vec<CamelColor> {
        compute_ranking(self)
    }

    /// Most advanced racing camel (overall winner).
    pub fn leading_camel(&self) -> Option<CamelColor> {
        compute_ranking(self).first().copied()
    }

    /// Least advanced racing camel (overall loser); the bottom of a stack ranks lower.
    pub fn trailing_camel(&self) -> Option<CamelColor> {
        compute_ranking(self).last().copied()
    }

    /// True once any camel unit has crossed a finish line in either direction.
    pub fn race_over(&self) -> bool {
        !self.finished.is_empty() || !self.behind_start.is_empty()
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
    ///
    /// One event per moving unit (the camel named in `camel` plus everything it
    /// carries). `to` is the space the unit landed on; `final_space` is where it
    /// came to rest after a spectator push/pull, and is what `apply` places it
    /// on. `> TRACK_SPACES` = crossed the finish line forward, `0` = crossed the
    /// start line backwards.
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

// ---------------------------------------------------------------------------
// Board helpers
// ---------------------------------------------------------------------------

const MAX_PLAYERS: usize = 8;
const MIN_PLAYERS: usize = 2;

/// Move a saturated position by `delta`, clamping at the start line (0) and
/// leaving forward overshoot intact (`> TRACK_SPACES` = crossed the finish).
fn advance(pos: u8, delta: i32) -> u8 {
    (pos as i32 + delta).clamp(0, u8::MAX as i32) as u8
}

fn crossed_finish(pos: u8) -> bool {
    pos > TRACK_SPACES
}

fn crossed_start(pos: u8) -> bool {
    pos == 0
}

/// Where a camel unit sits: (space, index into that bottom→top stack).
fn locate(state: &State, camel: Camel) -> Option<(u8, usize)> {
    for space in 1..=TRACK_SPACES {
        if let Some(idx) = state.spaces[space as usize].iter().position(|c| *c == camel) {
            return Some((space, idx));
        }
    }
    None
}

/// Push a unit onto the top of a space, preserving the unit's own order.
fn place_on_top(state: &mut State, space: u8, unit: &[Camel]) {
    state.spaces[space as usize].extend_from_slice(unit);
}

/// Place a unit underneath everything already on a space.
fn place_under(state: &mut State, space: u8, unit: &[Camel]) {
    let stack = &mut state.spaces[space as usize];
    for (i, camel) in unit.iter().enumerate() {
        stack.insert(i, *camel);
    }
}

fn go_to_finish(state: &mut State, unit: &[Camel]) {
    // `unit` is bottom→top; the camel on top is the most advanced, so the
    // ranking order of a unit that crosses together is top→bottom.
    for camel in unit.iter().rev() {
        if camel.is_racing() {
            state.finished.push(*camel);
        } else {
            state.out_of_race.push(*camel);
        }
    }
}

fn go_behind_start(state: &mut State, unit: &[Camel], underneath: bool) {
    if underneath {
        for (i, camel) in unit.iter().enumerate() {
            state.behind_start.insert(i, *camel);
        }
    } else {
        state.behind_start.extend_from_slice(unit);
    }
}

/// Racing camels from most to least advanced: finishers first (in crossing
/// order), then spaces 16→1 reading each stack top→bottom, then the units that
/// were dragged behind the start line (top of that stack first).
fn compute_ranking(state: &State) -> Vec<CamelColor> {
    let mut out = Vec::with_capacity(CamelColor::ALL.len());
    for camel in &state.finished {
        if let Some(color) = camel.racing_color() {
            out.push(color);
        }
    }
    for space in (1..=TRACK_SPACES).rev() {
        for camel in state.spaces[space as usize].iter().rev() {
            if let Some(color) = camel.racing_color() {
                out.push(color);
            }
        }
    }
    for camel in state.behind_start.iter().rev() {
        if let Some(color) = camel.racing_color() {
            out.push(color);
        }
    }
    // Defensive: never lose a colour that somehow sits nowhere in the state.
    for color in CamelColor::ALL {
        if !out.contains(&color) {
            out.push(color);
        }
    }
    out
}

fn full_ticket_stacks() -> BTreeMap<CamelColor, Vec<u8>> {
    // `LEG_TICKET_VALUES` is top→bottom; the vector stores bottom→top so that
    // `pop()`/`last()` yields the next ticket to take.
    CamelColor::ALL
        .iter()
        .map(|c| (*c, LEG_TICKET_VALUES.iter().rev().copied().collect()))
        .collect()
}

fn all_dice() -> Vec<Die> {
    let mut dice: Vec<Die> = CamelColor::ALL
        .iter()
        .map(|c| Die::Racing { color: *c })
        .collect();
    dice.push(Die::grey(CrazyColor::White));
    dice
}

/// Every player gets the five finish cards of one character: one card per
/// racing camel colour. Deterministic, no deck shuffling needed.
fn initial_hands(players: &[Player]) -> BTreeMap<String, Vec<CamelColor>> {
    let mut hands: BTreeMap<String, Vec<CamelColor>> = BTreeMap::new();
    for player in players.iter().take(MAX_PLAYERS) {
        hands.insert(player.id.clone(), CamelColor::ALL.to_vec());
    }
    hands
}

fn advance_turn(state: &mut State) {
    let n = state.players.len();
    if n > 0 {
        state.current_player = (state.current_player + 1) % n;
    }
}

fn add_coins(state: &mut State, player_id: &str, amount: i64) {
    if let Some(p) = state.players.iter_mut().find(|p| p.id == player_id) {
        p.coins += amount;
    }
}

/// Apply a raw delta map, clamping every player at 0 EP. Returns the deltas that
/// were actually applied (so `sum(deltas)` always equals the coin change).
fn settle(state: &mut State, raw: BTreeMap<String, i64>) -> BTreeMap<String, i64> {
    let mut effective = BTreeMap::new();
    for (player_id, delta) in raw {
        let applied = match state.players.iter_mut().find(|p| p.id == player_id) {
            Some(player) => {
                let before = player.coins;
                player.coins = (player.coins + delta).max(0);
                player.coins - before
            }
            None => 0,
        };
        effective.insert(player_id, applied);
    }
    effective
}

fn current_player_id(state: &State) -> Result<String, RuleError> {
    state
        .current()
        .map(|p| p.id.clone())
        .ok_or_else(|| RuleError::Illegal("no current player".into()))
}

fn require_phase(state: &State, phase: Phase) -> Result<(), RuleError> {
    if state.phase == phase {
        Ok(())
    } else {
        Err(RuleError::WrongPhase(state.phase))
    }
}

fn value_in_range(value: u8) -> bool {
    (1..=3).contains(&value)
}

// ---------------------------------------------------------------------------
// Movement
// ---------------------------------------------------------------------------

/// Pick the crazy camel a grey-die roll moves. Exceptions from the rulebook:
/// 1. if exactly one crazy camel carries racing camels, move that one;
/// 2. if one crazy camel sits directly on top of the other, move the top one.
fn crazy_carries_racing(state: &State, color: CrazyColor) -> bool {
    let crazy = Camel::crazy(color);
    for space in 1..=TRACK_SPACES {
        let stack = &state.spaces[space as usize];
        if let Some(idx) = stack.iter().position(|c| *c == crazy) {
            if stack[idx + 1..].iter().any(Camel::is_racing) {
                return true;
            }
        }
    }
    false
}

fn stacked_crazy_on_top(state: &State) -> Option<CrazyColor> {
    for space in 1..=TRACK_SPACES {
        let stack = &state.spaces[space as usize];
        for pair in stack.windows(2) {
            if let (Camel::Crazy { color: below }, Camel::Crazy { color: above }) = (pair[0], pair[1])
            {
                if below != above {
                    return Some(above);
                }
            }
        }
    }
    None
}

fn choose_crazy(state: &State, shown: CrazyColor) -> CrazyColor {
    let carriers: Vec<CrazyColor> = CrazyColor::ALL
        .iter()
        .copied()
        .filter(|c| crazy_carries_racing(state, *c))
        .collect();
    if carriers.len() == 1 {
        return carriers[0];
    }
    if let Some(top) = stacked_crazy_on_top(state) {
        return top;
    }
    shown
}

/// Resolve one revealed die: move the camel unit, trigger a spectator tile if it
/// ends its movement on one, and return the `CamelMoved` event(s).
///
/// Mutates `state` exactly as `apply` will fold the returned events, so
/// `validate` can keep simulating on a clone.
fn resolve_die(state: &mut State, die: Die, value: u8) -> Vec<EventPayload> {
    let camel = match die {
        Die::Racing { color } => Camel::racing(color),
        Die::Grey { color } => Camel::crazy(choose_crazy(state, color)),
    };
    let Some((from, idx)) = locate(state, camel) else {
        return Vec::new();
    };
    let unit: Vec<Camel> = state.spaces[from as usize][idx..].to_vec();
    let steps = i32::from(value.clamp(1, 3));
    let to = advance(from, camel.direction() * steps);

    let tile = state
        .spectator_at(to)
        .filter(|_| (1..=TRACK_SPACES).contains(&to))
        .cloned();

    // "Forward" is the unit's own direction of travel: racing camels move
    // towards the finish, crazy camels counterclockwise, so cheering always
    // pushes a unit one space further along its own path and booing one space
    // back along it.
    let (final_space, underneath) = match &tile {
        Some(tile) => {
            let push = if tile.boo {
                -camel.direction()
            } else {
                camel.direction()
            };
            (advance(to, push), tile.boo)
        }
        None => (to, false),
    };

    if let Some(tile) = &tile {
        add_coins(state, &tile.owner, 1);
    }

    state.spaces[from as usize].truncate(idx);

    if crossed_finish(final_space) {
        go_to_finish(state, &unit);
    } else if crossed_start(final_space) {
        go_behind_start(state, &unit, underneath);
    } else if underneath {
        place_under(state, final_space, &unit);
    } else {
        place_on_top(state, final_space, &unit);
    }

    vec![EventPayload::CamelMoved {
        camel,
        from,
        to,
        carried: unit[1..].to_vec(),
        spectator_owner: tile.as_ref().map(|t| t.owner.clone()),
        spectator_boo: tile.as_ref().map(|t| t.boo),
        final_space,
    }]
}

/// Fold a `CamelMoved` event into the board. The event is the truth: the unit is
/// placed on `final_space` (never re-derived by moving it to `to` first), so a
/// spectator push/pull is never applied twice.
fn fold_camel_moved(
    state: &mut State,
    camel: Camel,
    from: u8,
    carried: &[Camel],
    spectator_owner: Option<&str>,
    spectator_boo: Option<bool>,
    final_space: u8,
) {
    if let Some(owner) = spectator_owner {
        add_coins(state, owner, 1);
    }

    let mut unit: Vec<Camel> = Vec::new();
    if (1..=TRACK_SPACES).contains(&from) {
        let stack = &mut state.spaces[from as usize];
        if let Some(idx) = stack.iter().position(|c| *c == camel) {
            unit = stack.split_off(idx);
        }
    }
    if unit.is_empty() {
        // Nothing to move on the board (already resolved): keep the fold total.
        return;
    }
    for extra in carried {
        if !unit.contains(extra) {
            unit.push(*extra);
        }
    }

    let underneath = spectator_boo == Some(true)
        && !crossed_start(final_space)
        && !crossed_finish(final_space);

    if crossed_finish(final_space) {
        go_to_finish(state, &unit);
    } else if crossed_start(final_space) {
        go_behind_start(state, &unit, spectator_boo == Some(true));
    } else if underneath {
        place_under(state, final_space, &unit);
    } else {
        place_on_top(state, final_space, &unit);
    }
}

// ---------------------------------------------------------------------------
// Scoring
// ---------------------------------------------------------------------------

/// Score the current leg from `state.held`, apply it, record the [`LegResult`]
/// and return (ranking, effective deltas).
fn score_leg(state: &mut State) -> (Vec<CamelColor>, BTreeMap<String, i64>) {
    let ranking = compute_ranking(state);
    let leader = ranking.first().copied();
    let second = ranking.get(1).copied();

    let mut raw: BTreeMap<String, i64> = BTreeMap::new();
    for held in &state.held {
        let delta = match held.ticket {
            HeldTicket::LegTicket { color, value } => {
                if Some(color) == leader {
                    i64::from(value)
                } else if Some(color) == second {
                    1
                } else {
                    -1
                }
            }
            HeldTicket::PyramidTicket => 1,
        };
        *raw.entry(held.player_id.clone()).or_insert(0) += delta;
    }

    let deltas = settle(state, raw);
    let leg = state.leg;
    state.leg_results.push(LegResult {
        leg,
        ranking: ranking.clone(),
        deltas: deltas.clone(),
    });
    (ranking, deltas)
}

fn reset_leg(state: &mut State, next_leg: u32) {
    state.leg = next_leg;
    state.leg_tickets = full_ticket_stacks();
    state.pyramid_tickets_left = PYRAMID_TICKETS;
    state.held.clear();
    state.revealed.clear();
    state.spectators.clear();
    state.dice_in_pyramid = all_dice();
    // The starting-player marker passes to the player on the acting player's
    // left; that player opens the new leg. `current_player` was already
    // advanced past the actor before the die resolved, so it holds exactly that
    // player and must not be swapped back.
    state.start_player = state.current_player;
}

/// Resolve the two overall piles: correct cards pay 8/5/3/2/1 in placement
/// order, every incorrect card costs 1 EP.
fn settle_overall(state: &mut State, winner: CamelColor, loser: CamelColor) -> BTreeMap<String, i64> {
    let mut raw: BTreeMap<String, i64> = BTreeMap::new();
    for (bets, target) in [
        (&state.winner_bets, winner),
        (&state.loser_bets, loser),
    ] {
        let mut correct = 0usize;
        for bet in bets {
            let delta = if bet.color == target {
                let payout = OVERALL_PAYOUTS[correct.min(OVERALL_PAYOUTS.len() - 1)];
                correct += 1;
                payout
            } else {
                -1
            };
            *raw.entry(bet.player_id.clone()).or_insert(0) += delta;
        }
    }
    settle(state, raw)
}

// ---------------------------------------------------------------------------
// validate
// ---------------------------------------------------------------------------

/// Validate a command against the state and return the events it produces.
/// Must not mutate `state`. Deterministic: identical (state, command) → identical events.
pub fn validate(state: &State, command: &Command) -> Result<Vec<EventPayload>, RuleError> {
    match command {
        Command::Join { player_id, name } => {
            require_phase(state, Phase::Lobby)?;
            if player_id.trim().is_empty() {
                return Err(RuleError::Illegal("player id must not be empty".into()));
            }
            if state.player(player_id).is_some() {
                return Err(RuleError::Illegal(format!("{player_id} already joined")));
            }
            if state.players.len() >= MAX_PLAYERS {
                return Err(RuleError::Illegal(format!("room is full ({MAX_PLAYERS})")));
            }
            let _ = name;
            Ok(vec![EventPayload::PlayerJoined {
                player_id: player_id.clone(),
                name: name.clone(),
            }])
        }

        Command::Start {
            racing_dice,
            crazy_dice,
        } => {
            require_phase(state, Phase::Lobby)?;
            if state.players.len() < MIN_PLAYERS || state.players.len() > MAX_PLAYERS {
                return Err(RuleError::Illegal(format!(
                    "need {}–{} players, have {}",
                    MIN_PLAYERS,
                    MAX_PLAYERS,
                    state.players.len()
                )));
            }
            for color in CamelColor::ALL {
                match racing_dice.get(&color) {
                    Some(value) if value_in_range(*value) => {}
                    Some(_) => {
                        return Err(RuleError::Illegal(
                            "racing die values must be 1..=3".into(),
                        ))
                    }
                    None => {
                        return Err(RuleError::Illegal(format!(
                            "missing racing die for {color:?}"
                        )))
                    }
                }
            }
            if crazy_dice.len() != 2 {
                return Err(RuleError::Illegal("exactly two grey die rolls".into()));
            }
            for (_color, value) in crazy_dice {
                if !value_in_range(*value) {
                    return Err(RuleError::Illegal(
                        "grey die values must be 1..=3".into(),
                    ));
                }
            }
            let players: Vec<Player> = state
                .players
                .iter()
                .map(|p| Player {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    coins: STARTING_COINS,
                })
                .collect();
            Ok(vec![EventPayload::GameStarted {
                players,
                racing_dice: racing_dice.clone(),
                crazy_dice: crazy_dice.clone(),
                first_player: 0,
            }])
        }

        Command::TakeLegTicket { color } => {
            require_phase(state, Phase::Racing)?;
            let player_id = current_player_id(state)?;
            let value = state
                .top_ticket(*color)
                .ok_or_else(|| RuleError::Illegal(format!("no {color:?} ticket left")))?;
            Ok(vec![EventPayload::LegTicketTaken {
                player_id,
                color: *color,
                value,
            }])
        }

        Command::PlaceSpectator { space, boo } => {
            require_phase(state, Phase::Racing)?;
            let player_id = current_player_id(state)?;
            let _ = boo;
            if *space < 2 || *space > TRACK_SPACES {
                return Err(RuleError::Illegal(format!(
                    "spectator tile must go on spaces 2..={TRACK_SPACES}"
                )));
            }
            if !state.spaces[*space as usize].is_empty() {
                return Err(RuleError::Illegal("spectator tile needs an empty space".into()));
            }
            if let Some(tile) = state.spectator_at(*space) {
                // Placing on your own tile is a move in place (it is picked up
                // as part of the same action); another player's tile blocks.
                if tile.owner != player_id {
                    return Err(RuleError::Illegal(
                        "a spectator tile is already on that space".into(),
                    ));
                }
            }
            for neighbour in [space.saturating_sub(1), space.saturating_add(1)] {
                if neighbour == 0 || neighbour > TRACK_SPACES {
                    continue;
                }
                if let Some(tile) = state.spectator_at(neighbour) {
                    // Your own tile is picked up as part of the same action.
                    if tile.owner != player_id {
                        return Err(RuleError::Illegal(
                            "spectator tiles may not be adjacent".into(),
                        ));
                    }
                }
            }
            Ok(vec![EventPayload::SpectatorPlaced {
                player_id,
                space: *space,
                boo: *boo,
            }])
        }

        Command::TakePyramidTicket { die, value } => take_pyramid_ticket(state, *die, *value),

        Command::BetOverall { kind, color } => {
            require_phase(state, Phase::Racing)?;
            let player_id = current_player_id(state)?;
            let hand = state
                .hands
                .get(&player_id)
                .ok_or_else(|| RuleError::UnknownPlayer(player_id.clone()))?;
            if hand.is_empty() {
                return Err(RuleError::Illegal("no finish cards left".into()));
            }
            if !hand.contains(color) {
                return Err(RuleError::Illegal(format!(
                    "no {color:?} finish card in hand"
                )));
            }
            Ok(vec![EventPayload::OverallBetPlaced {
                player_id,
                kind: *kind,
                color: *color,
            }])
        }
    }
}

/// Validate on behalf of `actor`: rejects commands from anyone but the player
/// currently on turn (lobby actions excepted).
pub fn validate_for(
    state: &State,
    actor: &str,
    command: &Command,
) -> Result<Vec<EventPayload>, RuleError> {
    match command {
        Command::Join { .. } | Command::Start { .. } => {}
        _ => {
            if state.player(actor).is_none() {
                return Err(RuleError::UnknownPlayer(actor.to_string()));
            }
            let current = state
                .current()
                .ok_or_else(|| RuleError::Illegal("no current player".into()))?;
            if current.id != actor {
                return Err(RuleError::NotYourTurn);
            }
        }
    }
    validate(state, command)
}

fn take_pyramid_ticket(
    state: &State,
    die: Die,
    value: u8,
) -> Result<Vec<EventPayload>, RuleError> {
    require_phase(state, Phase::Racing)?;
    let player_id = current_player_id(state)?;
    if state.pyramid_tickets_left == 0 {
        return Err(RuleError::Illegal("no pyramid tickets left".into()));
    }
    if !value_in_range(value) {
        return Err(RuleError::Illegal("die values must be 1..=3".into()));
    }
    let idx = state
        .dice_in_pyramid
        .iter()
        .position(|d| same_die(*d, die))
        .ok_or_else(|| RuleError::Illegal("die is not in the pyramid".into()))?;

    // Simulate the whole action on a clone: validate never mutates its input.
    let mut sim = state.clone();
    sim.dice_in_pyramid.remove(idx);
    sim.pyramid_tickets_left -= 1;
    sim.held.push(Held {
        player_id: player_id.clone(),
        ticket: HeldTicket::PyramidTicket,
    });
    sim.revealed.push(RevealedDie { die, value });
    advance_turn(&mut sim);

    let mut events = vec![
        EventPayload::PyramidTicketTaken { player_id },
        EventPayload::DieRevealed { die, value },
    ];
    events.extend(resolve_die(&mut sim, die, value));

    let race_over = sim.race_over();
    let leg_over = sim.revealed.len() >= LEG_DICE_REVEALED;

    if leg_over || race_over {
        let (ranking, deltas) = score_leg(&mut sim);
        events.push(EventPayload::LegScored {
            leg: sim.leg,
            ranking,
            deltas,
        });
        if !race_over {
            let next_leg = sim.leg + 1;
            reset_leg(&mut sim, next_leg);
        }
    }

    if race_over {
        let ranking = sim.ranking();
        let winner = ranking[0];
        let loser = *ranking
            .last()
            .expect("ranking always lists five racing camels");
        events.push(EventPayload::RaceFinished {
            winner,
            loser,
            ranking,
        });
        let deltas = settle_overall(&mut sim, winner, loser);
        events.push(EventPayload::FinalScored { deltas });
    }

    Ok(events)
}

// ---------------------------------------------------------------------------
// apply
// ---------------------------------------------------------------------------

/// Fold one event into the state. Must be total: never panics on a well-formed log.
pub fn apply(state: &mut State, event: &Event) {
    state.seq = event.seq;
    match &event.payload {
        EventPayload::RoomOpened { room } => {
            state.room = room.clone();
        }

        EventPayload::PlayerJoined { player_id, name } => {
            if state.player(player_id).is_none() {
                state.players.push(Player {
                    id: player_id.clone(),
                    name: name.clone(),
                    coins: STARTING_COINS,
                });
            }
        }

        EventPayload::GameStarted {
            players,
            racing_dice,
            crazy_dice,
            first_player,
        } => {
            state.players = players.clone();
            state.phase = Phase::Racing;
            state.leg = 1;
            state.spaces = vec![Vec::new(); (TRACK_SPACES as usize) + 1];
            state.behind_start.clear();
            state.finished.clear();
            state.out_of_race.clear();
            state.leg_results.clear();
            state.final_ranking.clear();
            state.winner = None;
            state.loser = None;

            for color in CamelColor::ALL {
                if let Some(value) = racing_dice.get(&color) {
                    let space = u8::clamp(*value, 1, 3);
                    state.spaces[space as usize].push(Camel::racing(color));
                }
            }
            // The two grey rolls place the crazy camels in roll order at
            // 1→space 16, 2→space 15, 3→space 14. The colour shown picks the
            // camel; if both rolls show the same colour (three faces of each),
            // the second roll places the other camel.
            let mut placed: Vec<CrazyColor> = Vec::new();
            for (shown, value) in crazy_dice {
                let color = if placed.contains(shown) {
                    CrazyColor::ALL
                        .iter()
                        .copied()
                        .find(|c| !placed.contains(c))
                        .unwrap_or(*shown)
                } else {
                    *shown
                };
                placed.push(color);
                let space = 17 - i32::from(u8::clamp(*value, 1, 3));
                state.spaces[space as usize].push(Camel::crazy(color));
            }

            state.leg_tickets = full_ticket_stacks();
            state.pyramid_tickets_left = PYRAMID_TICKETS;
            state.held.clear();
            state.revealed.clear();
            state.spectators.clear();
            state.dice_in_pyramid = all_dice();
            state.hands = initial_hands(&state.players);
            state.winner_bets.clear();
            state.loser_bets.clear();

            let first = if state.players.is_empty() {
                0
            } else {
                (*first_player).min(state.players.len() - 1)
            };
            state.current_player = first;
            state.start_player = first;
        }

        EventPayload::LegTicketTaken {
            player_id,
            color,
            value,
        } => {
            if let Some(stack) = state.leg_tickets.get_mut(color) {
                if stack.last() == Some(value) {
                    stack.pop();
                } else if let Some(idx) = stack.iter().rposition(|v| v == value) {
                    stack.remove(idx);
                }
            }
            state.held.push(Held {
                player_id: player_id.clone(),
                ticket: HeldTicket::LegTicket {
                    color: *color,
                    value: *value,
                },
            });
            advance_turn(state);
        }

        EventPayload::SpectatorPlaced {
            player_id,
            space,
            boo,
        } => {
            state.spectators.retain(|tile| tile.owner != *player_id);
            state.spectators.push(SpectatorTile {
                owner: player_id.clone(),
                space: *space,
                boo: *boo,
            });
            advance_turn(state);
        }

        EventPayload::PyramidTicketTaken { player_id } => {
            state.pyramid_tickets_left = state.pyramid_tickets_left.saturating_sub(1);
            state.held.push(Held {
                player_id: player_id.clone(),
                ticket: HeldTicket::PyramidTicket,
            });
            advance_turn(state);
        }

        EventPayload::DieRevealed { die, value } => {
            if let Some(idx) = state
                .dice_in_pyramid
                .iter()
                .position(|d| same_die(*d, *die))
            {
                state.dice_in_pyramid.remove(idx);
            }
            state.revealed.push(RevealedDie {
                die: *die,
                value: *value,
            });
        }

        EventPayload::CamelMoved {
            camel,
            from,
            to,
            carried,
            spectator_owner,
            spectator_boo,
            final_space,
        } => {
            let _ = to; // animation-only; `final_space` is authoritative
            fold_camel_moved(
                state,
                *camel,
                *from,
                carried,
                spectator_owner.as_deref(),
                *spectator_boo,
                *final_space,
            );
        }

        EventPayload::LegScored {
            leg,
            ranking,
            deltas,
        } => {
            for (player_id, delta) in deltas {
                if let Some(player) = state.players.iter_mut().find(|p| p.id == *player_id) {
                    player.coins = (player.coins + delta).max(0);
                }
            }
            state.leg_results.push(LegResult {
                leg: *leg,
                ranking: ranking.clone(),
                deltas: deltas.clone(),
            });
            // The final leg's scoring round does not reset the table: the race
            // is already over and the board stays as it was at the photo finish.
            if !state.race_over() {
                reset_leg(state, leg.saturating_add(1));
            }
        }

        EventPayload::OverallBetPlaced {
            player_id,
            kind,
            color,
        } => {
            let bet = OverallBet {
                player_id: player_id.clone(),
                color: *color,
            };
            match kind {
                OverallKind::Winner => state.winner_bets.push(bet),
                OverallKind::Loser => state.loser_bets.push(bet),
            }
            if let Some(hand) = state.hands.get_mut(player_id) {
                if let Some(idx) = hand.iter().position(|c| c == color) {
                    hand.remove(idx);
                }
            }
            advance_turn(state);
        }

        EventPayload::RaceFinished {
            winner,
            loser,
            ranking,
        } => {
            state.phase = Phase::Finished;
            state.final_ranking = ranking.clone();
            state.winner = Some(*winner);
            state.loser = Some(*loser);
        }

        EventPayload::FinalScored { deltas } => {
            for (player_id, delta) in deltas {
                if let Some(player) = state.players.iter_mut().find(|p| p.id == *player_id) {
                    player.coins = (player.coins + delta).max(0);
                }
            }
        }
    }
}

/// Replay a full log from an empty state.
pub fn replay(room: &str, events: &[Event]) -> State {
    let mut state = State::new(room);
    for event in events {
        apply(&mut state, event);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_stacks_take_five_first() {
        let stacks = full_ticket_stacks();
        for color in CamelColor::ALL {
            let stack = &stacks[&color];
            assert_eq!(stack, &vec![2, 2, 3, 5]);
            assert_eq!(stack.last().copied(), Some(5));
        }
    }

    #[test]
    fn six_dice_and_seventeen_spaces() {
        assert_eq!(all_dice().len(), 6);
        assert_eq!(State::new("r").spaces.len(), (TRACK_SPACES as usize) + 1);
    }

    #[test]
    fn state_round_trips_through_json() {
        let state = State::new("camelup");
        let json = serde_json::to_string(&state).unwrap();
        let back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(state, back);
    }
}
