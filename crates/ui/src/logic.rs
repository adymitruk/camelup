//! Read-only helpers over `camelup_core::State`: which actions are legal and
//! why, human labels for commands/events, and a demo snapshot used by previews
//! and screenshots. Nothing here mutates state.

use std::collections::{BTreeMap, BTreeSet};

use camelup_core::{
    Camel, CamelColor, Command, CrazyColor, Die, OverallKind, Phase, Player, SpectatorTile, State,
    LEG_TICKET_VALUES, PYRAMID_TICKETS, TRACK_SPACES,
};

/// Everything a widget needs to know to enable or grey out one action.
#[derive(Clone, Debug)]
pub struct Gate {
    pub enabled: bool,
    pub reason: Option<String>,
}

impl Gate {
    pub fn open() -> Self {
        Gate {
            enabled: true,
            reason: None,
        }
    }
    pub fn shut(reason: impl Into<String>) -> Self {
        Gate {
            enabled: false,
            reason: Some(reason.into()),
        }
    }
    pub fn reason(&self) -> &str {
        self.reason.as_deref().unwrap_or("")
    }
}

/// Is it `player`'s turn to take a race action?
pub fn is_turn(state: &State, player: Option<&str>) -> bool {
    match (state.current(), player) {
        (Some(current), Some(player)) => current.id == player,
        _ => false,
    }
}

pub fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Lobby => "lobby",
        Phase::Racing => "racing",
        Phase::Finished => "race over",
    }
}

/// Leg ticket gate for one colour.
pub fn gate_take_ticket(state: &State, color: CamelColor, mine: bool) -> Gate {
    if state.phase != Phase::Racing {
        return Gate::shut("the leg is not racing");
    }
    if !mine {
        return Gate::shut("not your turn");
    }
    if state.top_ticket(color).is_none() {
        return Gate::shut(format!("no {} tickets left this leg", crate::camel_name(color).to_lowercase()));
    }
    Gate::open()
}

/// Spaces this player could legally drop (or move) their spectator tile onto.
pub fn legal_spectator_spaces(state: &State, player_id: Option<&str>) -> Vec<u8> {
    if state.phase != Phase::Racing {
        return Vec::new();
    }
    let Some(player_id) = player_id else {
        return Vec::new();
    };
    let mut blocked: BTreeSet<u8> = BTreeSet::new();
    for tile in &state.spectators {
        if tile.owner != player_id {
            blocked.insert(tile.space);
            blocked.insert(tile.space.saturating_sub(1));
            blocked.insert(tile.space.saturating_add(1));
        }
    }
    (2..=TRACK_SPACES)
        .filter(|space| state.camels_on(*space).is_empty() && !blocked.contains(space))
        .collect()
}

pub fn gate_spectator(state: &State, mine: bool) -> Gate {
    if state.phase != Phase::Racing {
        return Gate::shut("the leg is not racing");
    }
    if !mine {
        return Gate::shut("not your turn");
    }
    let me = state.current().map(|p| p.id.clone());
    if legal_spectator_spaces(state, me.as_deref()).is_empty() {
        return Gate::shut("no legal space left for a tile");
    }
    Gate::open()
}

pub fn gate_pyramid(state: &State, mine: bool) -> Gate {
    if state.phase != Phase::Racing {
        return Gate::shut("the leg is not racing");
    }
    if !mine {
        return Gate::shut("not your turn");
    }
    if state.pyramid_tickets_left == 0 {
        return Gate::shut("no pyramid tickets left this leg");
    }
    if state.dice_in_pyramid.is_empty() {
        return Gate::shut("the pyramid is empty");
    }
    Gate::open()
}

pub fn gate_bet(state: &State, mine: bool, color: CamelColor) -> Gate {
    if state.phase != Phase::Racing {
        return Gate::shut("the leg is not racing");
    }
    if !mine {
        return Gate::shut("not your turn");
    }
    let Some(current) = state.current() else {
        return Gate::shut("no current player");
    };
    let hand = state.hands.get(&current.id).cloned().unwrap_or_default();
    if hand.is_empty() {
        return Gate::shut("no finish cards left");
    }
    if !hand.contains(&color) {
        return Gate::shut(format!("no {} finish card in hand", crate::camel_name(color).to_lowercase()));
    }
    Gate::open()
}

/// Colours `player` can still bet with (finish cards in hand), sorted.
pub fn bettable_colors(state: &State, player: Option<&str>) -> Vec<CamelColor> {
    let Some(player) = player else {
        return Vec::new();
    };
    state
        .hands
        .get(player)
        .map(|hand| {
            let mut colors = hand.clone();
            colors.sort();
            colors.dedup();
            colors
        })
        .unwrap_or_default()
}

/// Leg tickets a player holds this leg, grouped by colour with their values.
pub fn held_tickets(state: &State, player_id: &str) -> (BTreeMap<CamelColor, Vec<u8>>, u8) {
    let mut by_color: BTreeMap<CamelColor, Vec<u8>> = BTreeMap::new();
    let mut pyramids = 0u8;
    for held in &state.held {
        if held.player_id != player_id {
            continue;
        }
        match held.ticket {
            camelup_core::HeldTicket::LegTicket { color, value } => {
                by_color.entry(color).or_default().push(value);
            }
            camelup_core::HeldTicket::PyramidTicket => pyramids += 1,
        }
    }
    (by_color, pyramids)
}

pub fn describe_die(die: Die) -> String {
    match die {
        Die::Racing { color } => format!("{} die", crate::camel_name(color)),
        Die::Grey { .. } => "grey die".to_string(),
    }
}

pub fn command_label(command: &Command) -> String {
    match command {
        Command::Join { name, .. } => format!("join as {name}"),
        Command::Start { .. } => "start the race".to_string(),
        Command::TakeLegTicket { color } => {
            format!("take a {} leg ticket", crate::camel_name(*color).to_lowercase())
        }
        Command::PlaceSpectator { space, boo } => format!(
            "place a {} tile on {space}",
            if *boo { "boo" } else { "cheer" }
        ),
        Command::TakePyramidTicket { .. } => "take a pyramid ticket and reveal".to_string(),
        Command::BetOverall { kind, color } => {
            let side = match kind {
                OverallKind::Winner => "overall winner",
                OverallKind::Loser => "overall loser",
            };
            format!(
                "bet {} for {}",
                crate::camel_name(*color).to_lowercase(),
                side
            )
        }
    }
}

/// `space` of a camel: 0 = behind the start line, `TRACK_SPACES + 1` = finished.
pub fn camel_space(state: &State, camel: Camel) -> i32 {
    if state.finished.contains(&camel) || state.out_of_race.contains(&camel) {
        return TRACK_SPACES as i32 + 1;
    }
    if state.behind_start.contains(&camel) {
        return 0;
    }
    state
        .spaces
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, stack)| stack.contains(&camel))
        .map(|(space, _)| space as i32)
        .unwrap_or(0)
}

fn camel_label(camel: Camel) -> String {
    match camel {
        Camel::Racing { color } => format!("{} camel", crate::camel_name(color).to_lowercase()),
        Camel::Crazy { color } => match color {
            CrazyColor::Black => "black crazy camel".to_string(),
            CrazyColor::White => "white crazy camel".to_string(),
        },
    }
}

/// Human-readable summary of what changed between two states. The board keeps a
/// rolling tail of these so the UI has an event log without a second feed.
pub fn describe_changes(old: &State, new: &State) -> Vec<String> {
    let mut lines = Vec::new();

    for player in &new.players {
        if old.player(&player.id).is_none() {
            lines.push(format!("{} joined the room", player.name));
        }
    }

    if old.phase != new.phase {
        match new.phase {
            Phase::Racing if new.leg <= 1 => lines.push("the race starts — leg 1".to_string()),
            Phase::Racing => lines.push(format!("leg {} begins", new.leg)),
            Phase::Finished => {
                let winner = new.winner.map(crate::camel_name).unwrap_or("—");
                let loser = new.loser.map(crate::camel_name).unwrap_or("—");
                lines.push(format!("race over — {winner} wins, {loser} loses"));
                lines.push("final scoring is in".to_string());
            }
            Phase::Lobby => {}
        }
    }

    if old.leg != new.leg {
        if let Some(result) = new.leg_results.last() {
            if result.leg + 1 == new.leg || result.leg == old.leg {
                let order: Vec<&str> = result
                    .ranking
                    .iter()
                    .map(|c| crate::camel_name(*c))
                    .collect();
                lines.push(format!("leg {} scored: {}", result.leg, order.join(" › ")));
            }
        }
    }

    // dice revealed
    for revealed in new.revealed.iter().skip(old.revealed.len()) {
        lines.push(format!(
            "{} rolled a {}",
            describe_die(revealed.die),
            revealed.value
        ));
    }

    // camels that moved
    let all = [
        Camel::racing(CamelColor::Blue),
        Camel::racing(CamelColor::Green),
        Camel::racing(CamelColor::Purple),
        Camel::racing(CamelColor::Red),
        Camel::racing(CamelColor::Yellow),
        Camel::crazy(CrazyColor::Black),
        Camel::crazy(CrazyColor::White),
    ];
    let mut moved = Vec::new();
    for camel in all {
        let from = camel_space(old, camel);
        let to = camel_space(new, camel);
        if from != to {
            moved.push(format!(
                "{} {} → {}",
                camel_label(camel),
                if from == 0 { "start".to_string() } else { from.to_string() },
                if to > TRACK_SPACES as i32 {
                    "finish".to_string()
                } else {
                    to.to_string()
                }
            ));
        }
    }
    if !moved.is_empty() {
        lines.push(moved.join(", "));
    }

    // spectator tiles
    for tile in &new.spectators {
        let before = old
            .spectators
            .iter()
            .find(|t| t.owner == tile.owner)
            .map(|t| (t.space, t.boo));
        if before != Some((tile.space, tile.boo)) {
            let name = new
                .player(&tile.owner)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| tile.owner.clone());
            lines.push(format!(
                "{name} put a {} tile on space {}",
                if tile.boo { "boo" } else { "cheer" },
                tile.space
            ));
        }
    }

    // coins
    for player in &new.players {
        if let Some(before) = old.player(&player.id) {
            let delta = player.coins - before.coins;
            if delta != 0 {
                lines.push(format!(
                    "{} {}{} EP",
                    player.name,
                    if delta > 0 { "+" } else { "−" },
                    delta.abs()
                ));
            }
        }
    }

    if new.winner_bets.len() > old.winner_bets.len() {
        if let Some(bet) = new.winner_bets.last() {
            lines.push(format!(
                "a finish card went on the {} winner pile",
                crate::camel_name(bet.color)
            ));
        }
    }
    if new.loser_bets.len() > old.loser_bets.len() {
        if let Some(bet) = new.loser_bets.last() {
            lines.push(format!(
                "a finish card went on the {} loser pile",
                crate::camel_name(bet.color)
            ));
        }
    }

    if old.pyramid_tickets_left != new.pyramid_tickets_left {
        lines.push(format!(
            "{} pyramid ticket{} left this leg",
            new.pyramid_tickets_left,
            if new.pyramid_tickets_left == 1 { "" } else { "s" }
        ));
    }

    if new.held.len() > old.held.len() {
        if let Some(held) = new.held.last() {
            if let camelup_core::HeldTicket::LegTicket { color, value } = held.ticket {
                let name = new
                    .player(&held.player_id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| held.player_id.clone());
                lines.push(format!(
                    "{name} took a {} ticket worth {value}",
                    crate::camel_name(color)
                ));
            }
        }
    }

    lines
}

/// Seed lines for a freshly mounted board.
pub fn seed_log(state: &State) -> Vec<String> {
    let mut lines = Vec::new();
    if state.players.is_empty() {
        lines.push("waiting for players to join".to_string());
        return lines;
    }
    lines.push(format!(
        "{} players in the room · {}",
        state.players.len(),
        phase_name(state.phase)
    ));
    if state.phase == Phase::Racing {
        lines.push(format!(
            "leg {} begins · {} dice in the pyramid",
            state.leg.max(1),
            state.dice_in_pyramid.len()
        ));
        if let Some(current) = state.current() {
            lines.push(format!("{} is to act", current.name));
        }
        if let Some(start) = state.players.get(state.start_player) {
            lines.push(format!("{} holds the starting-player marker", start.name));
        }
        for tile in &state.spectators {
            let owner = state
                .player(&tile.owner)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| tile.owner.clone());
            lines.push(format!(
                "{owner}'s {} tile sits on space {}",
                if tile.boo { "boo" } else { "cheer" },
                tile.space
            ));
        }
        lines.push(format!(
            "{} pyramid tickets left · {} finish cards bet overall",
            state.pyramid_tickets_left,
            state.winner_bets.len() + state.loser_bets.len()
        ));
    }
    let ranking: Vec<&str> = state
        .ranking()
        .iter()
        .map(|c| crate::camel_name(*c))
        .collect();
    lines.push(format!("camels: {}", ranking.join(" › ")));
    lines
}

// ---------------------------------------------------------------------------
// demo snapshot (previews / screenshots only — never used by the real client)
// ---------------------------------------------------------------------------

/// A mid-race snapshot that exercises every widget: a four-camel tower, two
/// crazy camels, spectator tiles on both sides, tickets held, dice revealed.
pub fn demo_state() -> State {
    let mut state = State::new("camelup");
    state.phase = Phase::Racing;
    state.leg = 2;
    state.players = vec![
        Player {
            id: "p-ada".into(),
            name: "Ada".into(),
            coins: 12,
        },
        Player {
            id: "p-ben".into(),
            name: "Ben".into(),
            coins: 8,
        },
        Player {
            id: "p-cleo".into(),
            name: "Cleo".into(),
            coins: 5,
        },
        Player {
            id: "p-dev".into(),
            name: "Dev".into(),
            coins: 3,
        },
    ];
    state.spaces = vec![Vec::new(); TRACK_SPACES as usize + 1];

    // a four-high tower on 9, the leader on 13, crazy camels drifting backwards
    state.spaces[9] = vec![
        Camel::racing(CamelColor::Yellow),
        Camel::racing(CamelColor::Blue),
        Camel::racing(CamelColor::Green),
        Camel::racing(CamelColor::Purple),
    ];
    state.spaces[13] = vec![Camel::racing(CamelColor::Red)];
    state.spaces[6] = vec![Camel::crazy(CrazyColor::Black)];
    state.spaces[11] = vec![Camel::crazy(CrazyColor::White)];

    state.leg_tickets = BTreeMap::new();
    for color in CamelColor::ALL {
        state.leg_tickets.insert(color, LEG_TICKET_VALUES.to_vec());
    }
    state.leg_tickets.insert(CamelColor::Blue, vec![5, 3]);
    state.leg_tickets.insert(CamelColor::Green, vec![5, 3, 2]);
    state.leg_tickets.insert(CamelColor::Red, vec![3, 2, 2]);
    state.pyramid_tickets_left = PYRAMID_TICKETS - 2;

    state.held = vec![
        camelup_core::Held {
            player_id: "p-ada".into(),
            ticket: camelup_core::HeldTicket::LegTicket {
                color: CamelColor::Blue,
                value: 5,
            },
        },
        camelup_core::Held {
            player_id: "p-ada".into(),
            ticket: camelup_core::HeldTicket::PyramidTicket,
        },
        camelup_core::Held {
            player_id: "p-ben".into(),
            ticket: camelup_core::HeldTicket::LegTicket {
                color: CamelColor::Green,
                value: 3,
            },
        },
        camelup_core::Held {
            player_id: "p-cleo".into(),
            ticket: camelup_core::HeldTicket::LegTicket {
                color: CamelColor::Red,
                value: 2,
            },
        },
        camelup_core::Held {
            player_id: "p-dev".into(),
            ticket: camelup_core::HeldTicket::LegTicket {
                color: CamelColor::Yellow,
                value: 2,
            },
        },
    ];

    state.dice_in_pyramid = vec![
        Die::Racing {
            color: CamelColor::Blue,
        },
        Die::Racing {
            color: CamelColor::Red,
        },
        Die::Grey {
            color: CrazyColor::Black,
        },
    ];
    state.revealed = vec![
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Green,
            },
            value: 2,
        },
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Purple,
            },
            value: 3,
        },
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Yellow,
            },
            value: 1,
        },
    ];

    state.spectators = vec![
        SpectatorTile {
            owner: "p-ben".into(),
            space: 7,
            boo: false,
        },
        SpectatorTile {
            owner: "p-cleo".into(),
            space: 12,
            boo: true,
        },
    ];

    state.winner_bets = vec![
        camelup_core::OverallBet {
            player_id: "p-ada".into(),
            color: CamelColor::Purple,
        },
        camelup_core::OverallBet {
            player_id: "p-dev".into(),
            color: CamelColor::Red,
        },
    ];
    state.loser_bets = vec![camelup_core::OverallBet {
        player_id: "p-ben".into(),
        color: CamelColor::Yellow,
    }];

    state.hands = BTreeMap::new();
    state.hands.insert(
        "p-ada".into(),
        vec![
            CamelColor::Blue,
            CamelColor::Green,
            CamelColor::Purple,
        ],
    );
    state.hands.insert(
        "p-ben".into(),
        vec![
            CamelColor::Green,
            CamelColor::Red,
            CamelColor::Yellow,
            CamelColor::Blue,
            CamelColor::Purple,
        ],
    );
    state.hands.insert(
        "p-cleo".into(),
        vec![CamelColor::Red, CamelColor::Yellow, CamelColor::Blue],
    );
    state.hands.insert(
        "p-dev".into(),
        vec![CamelColor::Purple, CamelColor::Green],
    );

    state.current_player = 2; // Cleo to act
    state.start_player = 1; // Ben holds the starting-player marker
    state.leg_results = vec![camelup_core::LegResult {
        leg: 1,
        ranking: vec![
            CamelColor::Red,
            CamelColor::Purple,
            CamelColor::Green,
            CamelColor::Blue,
            CamelColor::Yellow,
        ],
        deltas: BTreeMap::new(),
    }];
    state.seq = 42;
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use camelup_core::{CamelColor, Phase, State};

    #[test]
    fn demo_snapshot_is_consistent() {
        let state = demo_state();
        assert_eq!(state.phase, Phase::Racing);
        assert_eq!(state.players.len(), 4);
        assert_eq!(state.camels_on(9).len(), 4);
        assert_eq!(state.camels_on(13).len(), 1);
        // every racing camel appears exactly once
        let mut seen = 0;
        for space in 1..=TRACK_SPACES {
            for camel in state.camels_on(space) {
                if camel.is_racing() {
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 5);
        assert_eq!(state.ranking().len(), 5);
        assert_eq!(state.ranking()[0], CamelColor::Red);
    }

    #[test]
    fn spectator_spaces_skip_camels_and_neighbouring_tiles() {
        let state = demo_state();
        let legal = legal_spectator_spaces(&state, Some("p-cleo"));
        // 9 holds a stack, 7 holds Ben's tile (so 6 and 8 are blocked too),
        // 12 holds Cleo's own tile (her own tile does not block a move).
        assert!(!legal.contains(&9));
        assert!(!legal.contains(&7));
        assert!(!legal.contains(&6));
        assert!(!legal.contains(&8));
        assert!(!legal.contains(&1));
        assert!(legal.contains(&2));
        assert!(legal.contains(&12));
    }

    #[test]
    fn gates_explain_why_an_action_is_closed() {
        let mut state = demo_state();
        assert!(gate_pyramid(&state, true).enabled);
        assert!(!gate_take_ticket(&state, CamelColor::Blue, false).enabled);
        assert_eq!(
            gate_take_ticket(&state, CamelColor::Blue, false).reason(),
            "not your turn"
        );
        state.phase = Phase::Lobby;
        assert_eq!(gate_pyramid(&state, true).reason(), "the leg is not racing");
    }

    #[test]
    fn log_diff_reports_moves_coins_and_dice() {
        let before = demo_state();
        let mut after = before.clone();
        // Red moves 13 → 15, Ada earns 3 EP, one more die is revealed
        after.spaces[13].clear();
        after.spaces[15] = vec![camelup_core::Camel::racing(CamelColor::Red)];
        after.players[0].coins += 3;
        after.revealed.push(camelup_core::RevealedDie {
            die: camelup_core::Die::Racing {
                color: CamelColor::Blue,
            },
            value: 3,
        });
        after.seq = 43;

        let lines = describe_changes(&before, &after);
        let joined = lines.join("\n");
        assert!(joined.contains("red camel 13 → 15"), "{joined}");
        assert!(joined.contains("Ada +3 EP"), "{joined}");
        assert!(joined.contains("Blue die rolled a 3"), "{joined}");
    }

    #[test]
    fn seed_log_mentions_the_current_player() {
        let state = demo_state();
        let lines = seed_log(&state).join("\n");
        assert!(lines.contains("Cleo is to act"), "{lines}");
        assert!(lines.contains("Ben holds the starting-player marker"), "{lines}");
    }

    #[test]
    fn empty_room_is_safe_to_render() {
        let state = State::new("camelup");
        assert!(seed_log(&state).join("\n").contains("waiting for players"));
        assert!(legal_spectator_spaces(&state, None).is_empty());
        assert!(!gate_pyramid(&state, false).enabled);
        assert_eq!(camel_space(&state, camelup_core::Camel::racing(CamelColor::Blue)), 0);
    }
}
