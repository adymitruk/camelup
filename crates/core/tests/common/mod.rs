//! Shared helpers for the core integration tests: a tiny command harness that
//! validates a command, wraps the resulting payloads into events and folds them
//! with `apply`, exactly like the server does.
#![allow(dead_code)]

use camelup_core::{
    apply, validate, CamelColor, Command, CrazyColor, Die, Event, EventPayload, Phase, Player,
    RuleError, State, FINISH_CARDS_PER_PLAYER, LEG_TICKET_VALUES, PYRAMID_TICKETS, STARTING_COINS,
    TRACK_SPACES,
};

pub struct Game {
    pub state: State,
    pub log: Vec<Event>,
    seq: u64,
}

impl Game {
    pub fn new(room: &str) -> Self {
        Game {
            state: State::new(room),
            log: Vec::new(),
            seq: 0,
        }
    }

    /// Lobby helper: join `n` players called `p0..pn`.
    pub fn with_players(room: &str, n: usize) -> Self {
        let mut game = Game::new(room);
        for i in 0..n {
            game.send(Command::Join {
                player_id: format!("p{i}"),
                name: format!("Player {i}"),
            })
            .expect("join accepted");
        }
        game
    }

    pub fn send(&mut self, cmd: Command) -> Result<Vec<EventPayload>, RuleError> {
        let payloads = validate(&self.state, &cmd)?;
        for payload in &payloads {
            self.seq += 1;
            let event = Event {
                seq: self.seq,
                ts: self.seq as i64,
                actor: "driver".to_string(),
                payload: payload.clone(),
            };
            apply(&mut self.state, &event);
            self.log.push(event);
        }
        Ok(payloads)
    }

    /// Try a command, ignoring rule violations (used by the race driver).
    pub fn try_send(&mut self, cmd: Command) -> bool {
        self.send(cmd).is_ok()
    }

    pub fn coins(&self, id: &str) -> i64 {
        self.state.player(id).map(|p| p.coins).unwrap_or(-999)
    }
}

pub fn racing_dice(
    blue: u8,
    green: u8,
    purple: u8,
    red: u8,
    yellow: u8,
) -> std::collections::BTreeMap<CamelColor, u8> {
    let mut map = std::collections::BTreeMap::new();
    map.insert(CamelColor::Blue, blue);
    map.insert(CamelColor::Green, green);
    map.insert(CamelColor::Purple, purple);
    map.insert(CamelColor::Red, red);
    map.insert(CamelColor::Yellow, yellow);
    map
}

pub fn full_ticket_stacks() -> std::collections::BTreeMap<CamelColor, Vec<u8>> {
    CamelColor::ALL
        .iter()
        .map(|c| (*c, LEG_TICKET_VALUES.iter().rev().copied().collect()))
        .collect()
}

pub fn all_dice() -> Vec<Die> {
    let mut dice: Vec<Die> = CamelColor::ALL
        .iter()
        .map(|c| Die::Racing { color: *c })
        .collect();
    dice.push(Die::grey(CrazyColor::White));
    dice
}

/// A deterministic mid-game state: `players` players, nothing on the board.
pub fn racing_state(players: usize) -> State {
    let mut state = State::new("test");
    for i in 0..players {
        state.players.push(Player {
            id: format!("p{i}"),
            name: format!("Player {i}"),
            coins: STARTING_COINS,
        });
    }
    state.phase = Phase::Racing;
    state.leg = 1;
    state.leg_tickets = full_ticket_stacks();
    state.pyramid_tickets_left = PYRAMID_TICKETS;
    state.dice_in_pyramid = all_dice();
    state.hands = state
        .players
        .iter()
        .map(|p| (p.id.clone(), CamelColor::ALL.to_vec()))
        .collect();
    state
        .hands
        .values()
        .for_each(|h| assert_eq!(h.len(), FINISH_CARDS_PER_PLAYER));
    state
}

/// Deterministic full race: fixed setup rolls, then a scripted rotation of legal
/// actions. No RNG anywhere, so the produced log is a stable golden fixture.
pub fn play_full_race(room: &str) -> Game {
    let mut game = Game::with_players(room, 3);
    game.send(Command::Start {
        racing_dice: racing_dice(2, 2, 1, 3, 3),
        crazy_dice: vec![(CrazyColor::Black, 1), (CrazyColor::White, 1)],
    })
    .expect("start accepted");

    let mut turn: u32 = 0;
    while game.state.phase == Phase::Racing && turn < 4000 {
        let action = turn % 6;
        let mut progressed = false;

        if action == 2 || action == 5 {
            // Reveal a die, cycling the pip count 1,2,3.
            if let Some(die) = game.state.dice_in_pyramid.first().copied() {
                let value = ((turn % 3) + 1) as u8;
                progressed = game.try_send(Command::TakePyramidTicket { die, value });
            }
        }

        if !progressed && matches!(action, 0 | 1 | 3) {
            let color = CamelColor::ALL[((turn / 6) as usize) % CamelColor::ALL.len()];
            progressed = game.try_send(Command::TakeLegTicket { color });
        }

        if !progressed && action == 3 {
            // Place a spectator tile on an empty, non-adjacent space.
            let mut placed = false;
            for space in (2..=TRACK_SPACES).step_by(2) {
                let cmd = Command::PlaceSpectator {
                    space,
                    boo: turn % 2 == 0,
                };
                if game.try_send(cmd) {
                    placed = true;
                    break;
                }
            }
            progressed |= placed;
        }

        if !progressed {
            // Overall winner / loser bet with the first card still in hand.
            let hand = game
                .state
                .hands
                .get(&game.state.players[game.state.current_player].id)
                .cloned()
                .unwrap_or_default();
            if let Some(color) = hand.first().copied() {
                let kind = if turn % 2 == 0 {
                    camelup_core::OverallKind::Winner
                } else {
                    camelup_core::OverallKind::Loser
                };
                progressed = game.try_send(Command::BetOverall { kind, color });
            }
        }

        if !progressed {
            // Last resort: take any ticket (always legal while Racing).
            for color in CamelColor::ALL {
                if game.try_send(Command::TakeLegTicket { color }) {
                    progressed = true;
                    break;
                }
            }
        }

        if !progressed {
            break;
        }
        turn += 1;
    }

    game
}
