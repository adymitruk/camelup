//! Command validation: every enforcement rule the server relies on before it
//! appends an event. These tests drive `validate` / `validate_for` directly so
//! they can assert rejections without the harness swallowing the error.

mod common;

use camelup_core::{
    validate, validate_for, CamelColor, Command, CrazyColor, Die, Event, EventPayload, OverallKind,
    Phase, RuleError, State,
};
use common::{racing_dice, racing_state};

fn racing_die(color: CamelColor) -> Die {
    Die::Racing { color }
}

fn start_command() -> Command {
    Command::Start {
        racing_dice: racing_dice(1, 2, 3, 1, 2),
        crazy_dice: vec![(CrazyColor::Black, 1), (CrazyColor::White, 2)],
    }
}

/// Fold the payloads of a legal command, like the server envelope would.
fn drive(state: &mut State, cmd: Command) -> Result<Vec<EventPayload>, RuleError> {
    let payloads = validate(state, &cmd)?;
    for payload in &payloads {
        let seq = state.seq + 1;
        camelup_core::apply(
            state,
            &Event {
                seq,
                ts: seq as i64,
                actor: "driver".into(),
                payload: payload.clone(),
            },
        );
    }
    Ok(payloads)
}

fn assert_illegal(state: &State, cmd: &Command) {
    match validate(state, cmd) {
        Err(RuleError::Illegal(_)) => {}
        other => panic!("expected Illegal for {cmd:?}, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Phase gates
// ---------------------------------------------------------------------------

#[test]
fn lobby_rejects_game_actions() {
    let state = State::new("lobby");
    for cmd in [
        Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
        Command::PlaceSpectator { space: 5, boo: false },
        Command::TakePyramidTicket {
            die: racing_die(CamelColor::Blue),
            value: 1,
        },
        Command::BetOverall {
            kind: OverallKind::Winner,
            color: CamelColor::Blue,
        },
    ] {
        match validate(&state, &cmd) {
            Err(RuleError::WrongPhase(Phase::Lobby)) => {}
            other => panic!("expected WrongPhase(Lobby) for {cmd:?}, got {other:?}"),
        }
    }
}

#[test]
fn racing_rejects_join_and_start() {
    let state = racing_state(2);
    match validate(
        &state,
        &Command::Join {
            player_id: "p9".into(),
            name: "Nine".into(),
        },
    ) {
        Err(RuleError::WrongPhase(Phase::Racing)) => {}
        other => panic!("expected WrongPhase(Racing), got {other:?}"),
    }
    match validate(&state, &start_command()) {
        Err(RuleError::WrongPhase(Phase::Racing)) => {}
        other => panic!("expected WrongPhase(Racing), got {other:?}"),
    }
}

#[test]
fn finished_rejects_further_actions() {
    let mut state = racing_state(2);
    state.phase = Phase::Finished;
    match validate(
        &state,
        &Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    ) {
        Err(RuleError::WrongPhase(Phase::Finished)) => {}
        other => panic!("expected WrongPhase(Finished), got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Lobby
// ---------------------------------------------------------------------------

#[test]
fn join_rejects_duplicates_blank_ids_and_a_full_room() {
    let mut state = State::new("lobby");
    assert_illegal(
        &state,
        &Command::Join {
            player_id: "  ".into(),
            name: "Blank".into(),
        },
    );

    // Fill the room to the eight player cap.
    for index in 0..8 {
        state.players.push(camelup_core::Player {
            id: format!("p{index}"),
            name: format!("Player {index}"),
            coins: 0,
        });
    }
    assert_illegal(
        &state,
        &Command::Join {
            player_id: "p0".into(),
            name: "Duplicate".into(),
        },
    );
    assert_illegal(
        &state,
        &Command::Join {
            player_id: "p9".into(),
            name: "Ninth".into(),
        },
    );
}

#[test]
fn start_requires_two_players_and_well_formed_rolls() {
    let empty = State::new("lobby");
    assert_illegal(&empty, &start_command());

    let mut one = State::new("lobby");
    one.players.push(camelup_core::Player {
        id: "p0".into(),
        name: "Solo".into(),
        coins: 0,
    });
    assert_illegal(&one, &start_command());

    let mut two = State::new("lobby");
    for index in 0..2 {
        two.players.push(camelup_core::Player {
            id: format!("p{index}"),
            name: format!("Player {index}"),
            coins: 0,
        });
    }
    assert!(validate(&two, &start_command()).is_ok());

    let out_of_range = match start_command() {
        Command::Start { mut racing_dice, .. } => {
            racing_dice.insert(CamelColor::Blue, 4);
            Command::Start {
                racing_dice,
                crazy_dice: vec![(CrazyColor::Black, 1), (CrazyColor::White, 2)],
            }
        }
        _ => unreachable!(),
    };
    assert_illegal(&two, &out_of_range);

    let missing = match start_command() {
        Command::Start { mut racing_dice, .. } => {
            racing_dice.remove(&CamelColor::Yellow);
            Command::Start {
                racing_dice,
                crazy_dice: vec![(CrazyColor::Black, 1), (CrazyColor::White, 2)],
            }
        }
        _ => unreachable!(),
    };
    assert_illegal(&two, &missing);

    let bad_crazy = Command::Start {
        racing_dice: racing_dice(1, 2, 3, 1, 2),
        crazy_dice: vec![(CrazyColor::Black, 1)],
    };
    assert_illegal(&two, &bad_crazy);

    let bad_grey = Command::Start {
        racing_dice: racing_dice(1, 2, 3, 1, 2),
        crazy_dice: vec![(CrazyColor::Black, 0), (CrazyColor::White, 2)],
    };
    assert_illegal(&two, &bad_grey);
}

// ---------------------------------------------------------------------------
// Turns
// ---------------------------------------------------------------------------

#[test]
fn actions_belong_to_the_current_player_only() {
    let state = racing_state(3);
    match validate_for(
        &state,
        "p1",
        &Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    ) {
        Err(RuleError::NotYourTurn) => {}
        other => panic!("expected NotYourTurn, got {other:?}"),
    }
    assert!(validate_for(
        &state,
        "p0",
        &Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    )
    .is_ok());

    match validate_for(
        &state,
        "ghost",
        &Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    ) {
        Err(RuleError::UnknownPlayer(id)) => assert_eq!(id, "ghost"),
        other => panic!("expected UnknownPlayer, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Tickets
// ---------------------------------------------------------------------------

#[test]
fn a_colour_only_has_four_leg_tickets() {
    let mut state = racing_state(2);
    for expected in [5, 3, 2, 2] {
        let events = drive(
            &mut state,
            Command::TakeLegTicket {
                color: CamelColor::Blue,
            },
        )
        .expect("ticket available");
        match &events[0] {
            EventPayload::LegTicketTaken { value, .. } => assert_eq!(*value, expected),
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert!(state.ticket_stack(CamelColor::Blue).is_empty());
    assert_illegal(
        &state,
        &Command::TakeLegTicket {
            color: CamelColor::Blue,
        },
    );
    // Other colours are untouched.
    assert_eq!(state.ticket_stack(CamelColor::Green).len(), 4);
}

#[test]
fn pyramid_ticket_needs_a_die_in_the_pyramid_and_a_pip_1_to_3() {
    let mut state = racing_state(2);
    state.dice_in_pyramid.retain(|die| {
        !matches!(die, Die::Racing { color } if *color == CamelColor::Blue)
    });
    assert_illegal(
        &state,
        &Command::TakePyramidTicket {
            die: racing_die(CamelColor::Blue),
            value: 2,
        },
    );

    for value in [0, 4] {
        assert_illegal(
            &state,
            &Command::TakePyramidTicket {
                die: racing_die(CamelColor::Green),
                value,
            },
        );
    }

    // The grey die's colour is decided by the roll, not by its identity.
    assert!(validate(
        &state,
        &Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::Black),
            value: 1,
        },
    )
    .is_ok());
    assert!(validate(
        &state,
        &Command::TakePyramidTicket {
            die: Die::grey(CrazyColor::White),
            value: 3,
        },
    )
    .is_ok());

    let mut empty = racing_state(2);
    empty.pyramid_tickets_left = 0;
    assert_illegal(
        &empty,
        &Command::TakePyramidTicket {
            die: racing_die(CamelColor::Green),
            value: 1,
        },
    );
}

// ---------------------------------------------------------------------------
// Spectator tiles
// ---------------------------------------------------------------------------

#[test]
fn spectator_tiles_need_an_empty_non_adjacent_space_after_one() {
    let mut state = racing_state(2);
    assert_illegal(&state, &Command::PlaceSpectator { space: 1, boo: false });
    assert_illegal(
        &state,
        &Command::PlaceSpectator {
            space: 17,
            boo: false,
        },
    );

    state.spaces[6] = vec![camelup_core::Camel::racing(CamelColor::Blue)];
    assert_illegal(&state, &Command::PlaceSpectator { space: 6, boo: false });

    // Another player's tile blocks its space and both neighbours.
    state.spectators.push(camelup_core::SpectatorTile {
        owner: "p1".into(),
        space: 10,
        boo: false,
    });
    for space in [9, 10, 11] {
        assert_illegal(&state, &Command::PlaceSpectator { space, boo: false });
    }
    // Two apart is fine.
    assert!(validate(&state, &Command::PlaceSpectator { space: 12, boo: true }).is_ok());
    assert!(validate(&state, &Command::PlaceSpectator { space: 8, boo: true }).is_ok());
}

#[test]
fn moving_your_own_spectator_tile_is_one_action() {
    let mut state = racing_state(2);
    state.spectators.push(camelup_core::SpectatorTile {
        owner: "p0".into(),
        space: 6,
        boo: true,
    });

    // Landing right next to (or on) your own tile is legal: it is picked up.
    let payloads = drive(&mut state, Command::PlaceSpectator { space: 7, boo: false })
        .expect("own tile may be moved next to itself");
    assert_eq!(payloads.len(), 1);
    assert_eq!(
        state.spectators,
        vec![camelup_core::SpectatorTile {
            owner: "p0".into(),
            space: 7,
            boo: false,
        }],
        "the old position is vacated"
    );
    assert_eq!(state.current_player, 1, "placing is the player's whole turn");
}

// ---------------------------------------------------------------------------
// Finish cards
// ---------------------------------------------------------------------------

#[test]
fn overall_bets_need_the_matching_card_in_hand() {
    let mut state = racing_state(2);
    state.hands.insert("p0".into(), vec![CamelColor::Blue]);

    assert_illegal(
        &state,
        &Command::BetOverall {
            kind: OverallKind::Winner,
            color: CamelColor::Red,
        },
    );

    drive(
        &mut state,
        Command::BetOverall {
            kind: OverallKind::Winner,
            color: CamelColor::Blue,
        },
    )
    .expect("blue card is in hand");
    assert_eq!(state.winner_bets.len(), 1);
    assert!(state.hands["p0"].is_empty());

    // Back to p0, whose hand is now empty: no further bets are possible.
    state.current_player = 0;
    assert_illegal(
        &state,
        &Command::BetOverall {
            kind: OverallKind::Loser,
            color: CamelColor::Blue,
        },
    );
}

#[test]
fn a_player_starts_with_five_finish_cards_and_can_place_one_per_action() {
    let state = racing_state(3);
    for player in &state.players {
        assert_eq!(state.hands[&player.id].len(), 5);
    }

    let mut state = racing_state(3);
    let mut hand = state.hands["p0"].clone();
    hand.push(CamelColor::Blue);
    // A malformed hand with six cards still only spends one card per action.
    state.hands.insert("p0".into(), hand);
    drive(
        &mut state,
        Command::BetOverall {
            kind: OverallKind::Winner,
            color: CamelColor::Blue,
        },
    )
    .expect("blue card in hand");
    assert_eq!(state.hands["p0"].len(), 5);
}

// ---------------------------------------------------------------------------
// Purity / determinism
// ---------------------------------------------------------------------------

#[test]
fn validate_never_mutates_the_state() {
    let state = racing_state(3);
    let before = state.clone();
    let commands = [
        Command::TakeLegTicket {
            color: CamelColor::Red,
        },
        Command::PlaceSpectator { space: 4, boo: false },
        Command::TakePyramidTicket {
            die: racing_die(CamelColor::Blue),
            value: 3,
        },
        Command::BetOverall {
            kind: OverallKind::Loser,
            color: CamelColor::Yellow,
        },
    ];
    for cmd in &commands {
        let _ = validate(&state, cmd);
    }
    assert_eq!(state, before, "validate must be a pure function");
}

#[test]
fn validate_is_deterministic() {
    let state = racing_state(3);
    let cmd = Command::TakePyramidTicket {
        die: racing_die(CamelColor::Green),
        value: 2,
    };
    let first = validate(&state, &cmd).expect("legal");
    let second = validate(&state, &cmd).expect("legal");
    assert_eq!(first, second);

    let serde_first = serde_json::to_string(&first).unwrap();
    let serde_second = serde_json::to_string(&second).unwrap();
    assert_eq!(serde_first, serde_second);
}
