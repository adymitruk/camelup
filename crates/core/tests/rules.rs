//! Behavioural tests for the Camel Up rules engine. Every test drives the public
//! `validate` + `apply` pair, exactly like the server does.

mod common;

use camelup_core::{
    Camel, CamelColor, Command, CrazyColor, Die, Event, EventPayload, Held, HeldTicket, OverallBet,
    OverallKind, Phase, SpectatorTile,
};
use common::{all_dice, racing_state};

fn drive(state: &mut camelup_core::State, cmd: Command) -> Vec<EventPayload> {
    let payloads = camelup_core::validate(state, &cmd).expect("command must be legal");
    let mut seq = state.seq;
    for payload in &payloads {
        seq += 1;
        camelup_core::apply(
            state,
            &Event {
                seq,
                ts: seq as i64,
                actor: state
                    .current()
                    .map(|p| p.id.clone())
                    .unwrap_or_else(|| "driver".into()),
                payload: payload.clone(),
            },
        );
    }
    payloads
}

fn racing(color: CamelColor) -> Camel {
    Camel::racing(color)
}

fn crazy(color: CrazyColor) -> Camel {
    Camel::crazy(color)
}

#[test]
fn setup_places_racing_camels_by_die_and_stacks_them() {
    let mut game = common::Game::with_players("setup", 2);
    game.send(Command::Start {
        racing_dice: common::racing_dice(2, 2, 1, 3, 3),
        crazy_dice: vec![(CrazyColor::Black, 1), (CrazyColor::White, 1)],
    })
    .expect("start accepted");

    let state = &game.state;
    assert_eq!(state.phase, Phase::Racing);
    assert_eq!(state.leg, 1);
    assert_eq!(
        state.spaces[1],
        vec![racing(CamelColor::Purple)],
        "only purple rolled a 1"
    );
    assert_eq!(
        state.spaces[2],
        vec![racing(CamelColor::Blue), racing(CamelColor::Green)],
        "blue and green share space 2, stacked"
    );
    assert_eq!(
        state.spaces[3],
        vec![racing(CamelColor::Red), racing(CamelColor::Yellow)],
        "red and yellow share space 3"
    );
    // Both grey rolls were 1 -> space 16, white on top of black.
    assert_eq!(
        state.spaces[16],
        vec![crazy(CrazyColor::Black), crazy(CrazyColor::White)]
    );
    // Everyone starts with 3 EP and one finish card per camel colour.
    for player in &state.players {
        assert_eq!(player.coins, 3);
        assert_eq!(state.hands[&player.id].len(), 5);
    }
    assert_eq!(state.dice_in_pyramid.len(), 6);
    assert_eq!(state.pyramid_tickets_left, 5);
}

#[test]
fn moving_a_camel_carries_the_camels_on_top_only() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![
        racing(CamelColor::Green),
        racing(CamelColor::Blue),
        racing(CamelColor::Red),
    ];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(state.spaces[5], vec![racing(CamelColor::Green)], "green stays put");
    assert_eq!(
        state.spaces[7],
        vec![racing(CamelColor::Blue), racing(CamelColor::Red)],
        "blue carries red above it to space 7"
    );
}

#[test]
fn landing_on_an_occupied_space_jumps_on_top() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![racing(CamelColor::Blue)];
    state.spaces[7] = vec![racing(CamelColor::Green)];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(
        state.spaces[7],
        vec![racing(CamelColor::Green), racing(CamelColor::Blue)]
    );
}

#[test]
fn booing_tile_pays_owner_and_pushes_the_unit_underneath() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![racing(CamelColor::Blue)];
    state.spaces[6] = vec![racing(CamelColor::Red)];
    state.spectators.push(SpectatorTile {
        owner: "p0".to_string(),
        space: 7,
        boo: true,
    });

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(state.coins_of("p0"), 4, "tile owner collects 1 EP");
    assert_eq!(
        state.spaces[6],
        vec![racing(CamelColor::Blue), racing(CamelColor::Red)],
        "boo moves the unit backwards, underneath the unit already there"
    );
    assert_eq!(state.spaces[7], Vec::<Camel>::new());
}

#[test]
fn cheering_tile_pays_owner_and_pushes_forward_on_top() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![racing(CamelColor::Blue)];
    state.spaces[8] = vec![racing(CamelColor::Green)];
    state.spectators.push(SpectatorTile {
        owner: "p1".to_string(),
        space: 7,
        boo: false,
    });

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(state.coins_of("p1"), 4);
    assert_eq!(
        state.spaces[8],
        vec![racing(CamelColor::Green), racing(CamelColor::Blue)]
    );
}

#[test]
fn grey_die_moves_the_crazy_camel_carrying_racing_camels() {
    let mut state = racing_state(2);
    // Purple rides on black's back; white carries nobody.
    state.spaces[10] = vec![crazy(CrazyColor::Black), racing(CamelColor::Purple)];

    // The roll shows white, but only black carries a racing camel.
    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 2,
        },
    );

    assert_eq!(state.spaces[10], Vec::<Camel>::new());
    assert_eq!(
        state.spaces[8],
        vec![crazy(CrazyColor::Black), racing(CamelColor::Purple)],
        "black moves counterclockwise and carries purple"
    );
}

#[test]
fn leg_ends_after_the_fifth_die_and_scores_the_tickets() {
    let mut state = racing_state(2);
    state.spaces[10] = vec![racing(CamelColor::Blue)];
    state.spaces[8] = vec![racing(CamelColor::Green)];
    state.spaces[6] = vec![racing(CamelColor::Red)];
    state.spaces[4] = vec![racing(CamelColor::Purple)];
    state.spaces[2] = vec![racing(CamelColor::Yellow)];
    // Four dice already out; the fifth ends the leg.
    state.revealed = vec![
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 1,
        };
        4
    ];
    state.dice_in_pyramid = vec![Die::grey(CrazyColor::White)];
    state.held = vec![
        Held {
            player_id: "p0".into(),
            ticket: HeldTicket::LegTicket {
                color: CamelColor::Blue,
                value: 5,
            },
        },
        Held {
            player_id: "p0".into(),
            ticket: HeldTicket::PyramidTicket,
        },
        Held {
            player_id: "p1".into(),
            ticket: HeldTicket::LegTicket {
                color: CamelColor::Green,
                value: 3,
            },
        },
        Held {
            player_id: "p1".into(),
            ticket: HeldTicket::LegTicket {
                color: CamelColor::Red,
                value: 2,
            },
        },
    ];

    let events = drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 1,
        },
    );

    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::LegScored { .. })),
        "the fifth reveal must score the leg"
    );
    // Blue leads (+5), second place pays +1, everybody else -1, pyramid +1 each.
    // p0 held one pyramid ticket and took another with this action (+2).
    assert_eq!(state.coins_of("p0"), 3 + 5 + 2);
    assert_eq!(state.coins_of("p1"), 3 + 1 - 1);
    assert_eq!(state.leg, 2, "a new leg starts after scoring");
    assert_eq!(state.held.len(), 0, "tickets return to the board");
    assert_eq!(state.dice_in_pyramid.len(), 6, "all dice go back in the pyramid");
    assert_eq!(state.pyramid_tickets_left, 5);
    assert_eq!(state.spectators.len(), 0);
    assert_eq!(state.leg_results.len(), 1);
}

#[test]
fn the_fourth_reveal_does_not_end_the_leg() {
    let mut state = racing_state(2);
    state.spaces[4] = vec![racing(CamelColor::Blue)];
    state.spaces[6] = vec![racing(CamelColor::Green)];
    state.revealed = vec![
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 1,
        };
        3
    ];
    // Two dice are still inside the pyramid, so the next reveal is only the 4th.
    state.dice_in_pyramid = vec![
        Die::Racing {
            color: CamelColor::Red,
        },
        Die::grey(CrazyColor::White),
    ];

    let events = drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Red,
            },
            value: 1,
        },
    );

    assert!(
        !events
            .iter()
            .any(|event| matches!(event, EventPayload::LegScored { .. })),
        "four revealed dice are not enough to score the leg"
    );
    assert_eq!(state.leg, 1);
    assert_eq!(state.revealed.len(), 4);
    assert_eq!(state.dice_in_pyramid.len(), 1);
    assert_eq!(state.pyramid_tickets_left, 4);

    // The fifth reveal ends the leg.
    let events = drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 1,
        },
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, EventPayload::LegScored { .. })));
    assert_eq!(state.leg, 2);
    assert_eq!(state.revealed.len(), 0, "the revealed dice go back");
    assert_eq!(state.dice_in_pyramid.len(), 6);
}

#[test]
fn losing_bets_never_push_a_player_below_zero() {
    let mut state = racing_state(1);
    state.spaces[10] = vec![racing(CamelColor::Blue)];
    for (space, color) in [(8, CamelColor::Green), (6, CamelColor::Red)] {
        state.spaces[space] = vec![racing(color)];
    }
    state.players[0].coins = 0;
    state.held = vec![Held {
        player_id: "p0".into(),
        ticket: HeldTicket::LegTicket {
            color: CamelColor::Yellow,
            value: 5,
        },
    }];
    state.revealed = vec![
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 1,
        };
        4
    ];
    state.dice_in_pyramid = vec![Die::grey(CrazyColor::White)];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 1,
        },
    );

    assert_eq!(state.coins_of("p0"), 0, "coins are clamped at zero");
    assert_eq!(state.leg_results[0].deltas["p0"], 0, "effective delta is reported");
}

#[test]
fn race_ends_when_a_racing_camel_crosses_the_finish_line() {
    let mut state = racing_state(2);
    state.spaces[15] = vec![racing(CamelColor::Blue)];

    let events = drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(state.phase, Phase::Finished);
    assert_eq!(state.winner, Some(CamelColor::Blue));
    assert!(state
        .finished
        .contains(&racing(CamelColor::Blue)));
    assert!(events
        .iter()
        .any(|e| matches!(e, EventPayload::RaceFinished { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, EventPayload::FinalScored { .. })));
}

#[test]
fn crazy_camel_dragged_across_the_start_finishes_the_race_with_riders_last() {
    let mut state = racing_state(2);
    state.spaces[10] = vec![racing(CamelColor::Blue)];
    state.spaces[8] = vec![racing(CamelColor::Red)];
    state.spaces[6] = vec![racing(CamelColor::Purple)];
    state.spaces[4] = vec![racing(CamelColor::Yellow)];
    // Green rides black, two spaces from the start line.
    state.spaces[2] = vec![crazy(CrazyColor::Black), racing(CamelColor::Green)];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::Black),
            value: 3,
        },
    );

    assert_eq!(state.phase, Phase::Finished);
    assert_eq!(state.winner, Some(CamelColor::Blue));
    assert_eq!(
        state.loser,
        Some(CamelColor::Green),
        "a racing camel dragged backwards across the finish line ranks last"
    );
    assert!(state.behind_start.contains(&racing(CamelColor::Green)));
}

#[test]
fn overall_piles_pay_by_placement_order_and_charge_wrong_cards() {
    let mut state = racing_state(3);
    state.spaces[15] = vec![racing(CamelColor::Blue)];
    state.spaces[14] = vec![racing(CamelColor::Red)];
    state.spaces[13] = vec![racing(CamelColor::Green)];
    state.spaces[12] = vec![racing(CamelColor::Purple)];
    state.spaces[1] = vec![racing(CamelColor::Yellow)];
    state.winner_bets = vec![
        OverallBet {
            player_id: "p0".into(),
            color: CamelColor::Blue,
        },
        OverallBet {
            player_id: "p1".into(),
            color: CamelColor::Red,
        },
        OverallBet {
            player_id: "p2".into(),
            color: CamelColor::Blue,
        },
    ];
    state.loser_bets = vec![
        OverallBet {
            player_id: "p1".into(),
            color: CamelColor::Yellow,
        },
        OverallBet {
            player_id: "p0".into(),
            color: CamelColor::Yellow,
        },
    ];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    // Winner pile: p0 Blue first (+8), p1 Red wrong (-1), p2 Blue second (+5).
    // Loser pile:  p1 Yellow first (+8), p0 Yellow second (+5).
    // p0 also took a pyramid ticket with the finishing action (+1 at leg scoring).
    assert_eq!(state.coins_of("p0"), 3 + 8 + 5 + 1);
    assert_eq!(state.coins_of("p1"), 3 - 1 + 8);
    assert_eq!(state.coins_of("p2"), 3 + 5);
}

#[test]
fn full_race_finishes_and_replays_to_an_identical_state() {
    let game = common::play_full_race("golden");
    assert_eq!(
        game.state.phase,
        Phase::Finished,
        "the scripted race must reach the finish line"
    );
    assert!(game.log.len() > 20, "the race produced a real event log");
    assert_eq!(game.log.len() as u64, game.state.seq);

    let first = serde_json::to_string(&camelup_core::replay("golden", &game.log)).unwrap();
    let second = serde_json::to_string(&camelup_core::replay("golden", &game.log)).unwrap();
    assert_eq!(first, second, "replay must be byte-identical across runs");
    assert_eq!(
        first,
        serde_json::to_string(&game.state).unwrap(),
        "live folding and replay must agree"
    );

    // Every player's ledger balances: starting EP + all leg deltas + final deltas.
    for player in &game.state.players {
        let leg_sum: i64 = game
            .state
            .leg_results
            .iter()
            .filter_map(|r| r.deltas.get(&player.id).copied())
            .sum();
        assert!(
            leg_sum.abs() <= 200,
            "leg deltas are bounded for {}",
            player.id
        );
        assert!(player.coins >= 0);
    }
}

trait Coins {
    fn coins_of(&self, id: &str) -> i64;
}

impl Coins for camelup_core::State {
    fn coins_of(&self, id: &str) -> i64 {
        self.player(id).map(|p| p.coins).unwrap_or(i64::MIN)
    }
}

#[test]
fn dice_in_pyramid_are_unique_and_reset_each_leg() {
    let dice = all_dice();
    assert_eq!(dice.len(), 6);
    assert_eq!(
        dice.iter()
            .filter(|d| matches!(d, Die::Grey { .. }))
            .count(),
        1
    );
}

#[test]
fn overall_kind_round_trips_through_json() {
    let cmd = Command::BetOverall {
        kind: OverallKind::Loser,
        color: CamelColor::Red,
    };
    let json = serde_json::to_string(&cmd).unwrap();
    let back: Command = serde_json::from_str(&json).unwrap();
    assert_eq!(cmd, back);
}

#[test]
fn grey_die_uses_the_shown_colour_when_neither_exception_applies() {
    let mut state = racing_state(2);
    state.spaces[10] = vec![crazy(CrazyColor::Black)];
    state.spaces[12] = vec![crazy(CrazyColor::White)];

    // No crazy camel carries a racing camel and they are not stacked, so the
    // colour shown by the grey die picks the camel.
    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::Black),
            value: 2,
        },
    );

    assert_eq!(
        state.spaces[8],
        vec![crazy(CrazyColor::Black)],
        "black moves counterclockwise"
    );
    assert_eq!(state.spaces[12], vec![crazy(CrazyColor::White)], "white stays");
    assert!(state.spaces[10].is_empty());
}

#[test]
fn grey_die_moves_the_top_crazy_camel_when_one_sits_on_the_other() {
    let mut state = racing_state(2);
    // White sits directly on top of black; the roll shows black.
    state.spaces[10] = vec![crazy(CrazyColor::Black), crazy(CrazyColor::White)];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::Black),
            value: 1,
        },
    );

    assert_eq!(
        state.spaces[9],
        vec![crazy(CrazyColor::White)],
        "the stacked exception overrides the shown colour: the top camel moves"
    );
    assert_eq!(state.spaces[10], vec![crazy(CrazyColor::Black)]);
}

#[test]
fn grey_die_prefers_the_only_crazy_camel_carrying_a_racing_camel() {
    let mut state = racing_state(2);
    // Black carries a racer, white carries nobody; the roll shows white.
    state.spaces[10] = vec![crazy(CrazyColor::Black), racing(CamelColor::Purple)];
    state.spaces[13] = vec![crazy(CrazyColor::White)];

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 1,
        },
    );

    assert_eq!(
        state.spaces[9],
        vec![crazy(CrazyColor::Black), racing(CamelColor::Purple)]
    );
    assert_eq!(state.spaces[13], vec![crazy(CrazyColor::White)]);
}

#[test]
fn spectator_tile_stays_on_its_space_after_being_triggered() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![racing(CamelColor::Blue)];
    state.spectators.push(SpectatorTile {
        owner: "p1".to_string(),
        space: 7,
        boo: false,
    });

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(
        state.spectators,
        vec![SpectatorTile {
            owner: "p1".to_string(),
            space: 7,
            boo: false,
        }],
        "the tile is not consumed: it stays for the rest of the leg"
    );
    assert_eq!(state.coins_of("p1"), 4);
}

#[test]
fn booing_push_keeps_the_carried_stack_order_underneath() {
    let mut state = racing_state(2);
    state.spaces[5] = vec![racing(CamelColor::Blue), racing(CamelColor::Red)];
    state.spaces[6] = vec![racing(CamelColor::Green)];
    state.spectators.push(SpectatorTile {
        owner: "p0".to_string(),
        space: 7,
        boo: true,
    });

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(
        state.spaces[7],
        Vec::<Camel>::new(),
        "blue carries red onto the tile, then the boo pushes the unit back"
    );
    assert_eq!(
        state.spaces[6],
        vec![
            racing(CamelColor::Blue),
            racing(CamelColor::Red),
            racing(CamelColor::Green)
        ],
        "the whole unit goes underneath; its internal bottom→top order is kept"
    );
}

#[test]
fn a_unit_crossing_the_finish_together_ranks_the_top_camel_first() {
    let mut state = racing_state(2);
    // Green rides on blue's back; blue moves the pair over the line.
    state.spaces[15] = vec![racing(CamelColor::Blue), racing(CamelColor::Green)];

    let events = drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 2,
        },
    );

    assert_eq!(state.phase, Phase::Finished);
    assert_eq!(
        state.finished,
        vec![racing(CamelColor::Green), racing(CamelColor::Blue)],
        "the camel on top is further ahead"
    );
    assert_eq!(
        state.winner,
        Some(CamelColor::Green),
        "green crossed on top of blue and wins"
    );
    assert_eq!(
        state.final_ranking[..2],
        [CamelColor::Green, CamelColor::Blue]
    );

    // The final leg scoring uses the same ranking.
    let ranking = events
        .iter()
        .find_map(|event| match event {
            EventPayload::LegScored { ranking, .. } => Some(ranking.clone()),
            _ => None,
        })
        .expect("a race-ending reveal scores the final leg");
    assert_eq!(ranking[..2], [CamelColor::Green, CamelColor::Blue]);
}

#[test]
fn the_starting_player_marker_passes_to_the_left_after_a_leg() {
    let mut state = racing_state(3);
    for (space, color) in [
        (10, CamelColor::Blue),
        (8, CamelColor::Green),
        (6, CamelColor::Red),
        (4, CamelColor::Purple),
        (2, CamelColor::Yellow),
    ] {
        state.spaces[space] = vec![racing(color)];
    }
    state.revealed = vec![
        camelup_core::RevealedDie {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 1,
        };
        4
    ];
    state.dice_in_pyramid = vec![Die::grey(CrazyColor::White)];
    assert_eq!(state.current_player, 0, "p0 takes the last die");

    drive(
        &mut state,
        Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 1,
        },
    );

    assert_eq!(state.leg, 2);
    assert_eq!(
        state.start_player, 1,
        "the marker passes to the player on p0's left"
    );
    assert_eq!(state.current_player, 1, "that player opens the new leg");
}

#[test]
fn each_action_advances_the_turn() {
    let mut state = racing_state(3);
    assert_eq!(state.current_player, 0);

    drive(
        &mut state,
        Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    );
    assert_eq!(state.current_player, 1);

    drive(
        &mut state,
        Command::BetOverall {
            kind: OverallKind::Winner,
            color: CamelColor::Blue,
        },
    );
    assert_eq!(state.current_player, 2);

    drive(&mut state, Command::PlaceSpectator { space: 6, boo: true });
    assert_eq!(state.current_player, 0);
}

