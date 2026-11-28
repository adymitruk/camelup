//! `apply` must be total: a well-formed (but possibly adversarial) event log
//! may never panic the fold. These tests feed edge values through every payload
//! variant and replay every prefix of the golden log.

use std::collections::BTreeMap;

use camelup_core::{
    apply, Camel, CamelColor, CrazyColor, Die, Event, EventPayload, OverallKind, Player, State,
    TRACK_SPACES,
};

fn event(seq: u64, payload: EventPayload) -> Event {
    Event {
        seq,
        ts: seq as i64,
        actor: "edge".into(),
        payload,
    }
}

fn fold(payloads: Vec<EventPayload>) -> State {
    let mut state = State::new("edge");
    for (index, payload) in payloads.into_iter().enumerate() {
        apply(&mut state, &event(index as u64 + 1, payload));
    }
    state
}

fn assert_invariants(state: &State) {
    assert_eq!(state.spaces.len(), TRACK_SPACES as usize + 1);
    for player in &state.players {
        assert!(player.coins >= 0, "{} lost coins to the bank", player.id);
    }
}

fn player(id: &str) -> Player {
    Player {
        id: id.into(),
        name: id.into(),
        coins: 3,
    }
}

#[test]
fn apply_survives_extreme_values_in_every_payload() {
    let mut dice = BTreeMap::new();
    dice.insert(CamelColor::Blue, 0);
    dice.insert(CamelColor::Green, 255);
    dice.insert(CamelColor::Purple, 1);

    let state = fold(vec![
        EventPayload::RoomOpened {
            room: "edge".into(),
        },
        EventPayload::PlayerJoined {
            player_id: "p0".into(),
            name: "P0".into(),
        },
        // Duplicate join is ignored, never duplicated.
        EventPayload::PlayerJoined {
            player_id: "p0".into(),
            name: "P0 again".into(),
        },
        EventPayload::GameStarted {
            players: vec![player("p0"), player("p1")],
            racing_dice: dice,
            crazy_dice: vec![(CrazyColor::Black, 0), (CrazyColor::White, 255)],
            first_player: 99,
        },
        // A ticket that is not on top of the stack.
        EventPayload::LegTicketTaken {
            player_id: "p0".into(),
            color: CamelColor::Blue,
            value: 99,
        },
        // Spectator tiles on out-of-range spaces.
        EventPayload::SpectatorPlaced {
            player_id: "p0".into(),
            space: 0,
            boo: true,
        },
        EventPayload::SpectatorPlaced {
            player_id: "p1".into(),
            space: 255,
            boo: false,
        },
        // Reveal the same die twice and take tickets that do not exist.
        EventPayload::PyramidTicketTaken {
            player_id: "p0".into(),
        },
        EventPayload::DieRevealed {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 0,
        },
        EventPayload::DieRevealed {
            die: Die::Racing {
                color: CamelColor::Blue,
            },
            value: 4,
        },
        EventPayload::PyramidTicketTaken {
            player_id: "p0".into(),
        },
        // Movements from nowhere, to nowhere, carrying junk.
        EventPayload::CamelMoved {
            camel: Camel::racing(CamelColor::Blue),
            from: 0,
            to: 0,
            carried: vec![Camel::crazy(CrazyColor::Black)],
            spectator_owner: Some("nobody".into()),
            spectator_boo: Some(true),
            final_space: 0,
        },
        EventPayload::CamelMoved {
            camel: Camel::racing(CamelColor::Red),
            from: 16,
            to: 255,
            carried: vec![Camel::racing(CamelColor::Yellow)],
            spectator_owner: None,
            spectator_boo: None,
            final_space: 255,
        },
        // Bets from players whose hands are gone / unknown.
        EventPayload::OverallBetPlaced {
            player_id: "ghost".into(),
            kind: OverallKind::Winner,
            color: CamelColor::Red,
        },
        EventPayload::OverallBetPlaced {
            player_id: "p0".into(),
            kind: OverallKind::Loser,
            color: CamelColor::Red,
        },
        // Scoring with unknown players and impossible deltas.
        EventPayload::LegScored {
            leg: 1,
            ranking: vec![CamelColor::Blue],
            deltas: BTreeMap::from([
                ("ghost".to_string(), -999),
                ("p0".to_string(), -1_000_000),
                ("p1".to_string(), 1_000_000),
            ]),
        },
        EventPayload::RaceFinished {
            winner: CamelColor::Blue,
            loser: CamelColor::Yellow,
            ranking: CamelColor::ALL.to_vec(),
        },
        EventPayload::FinalScored {
            deltas: BTreeMap::from([
                ("ghost".to_string(), -5),
                ("p1".to_string(), -1_000_000),
            ]),
        },
    ]);

    assert_invariants(&state);
    assert_eq!(state.players.len(), 2, "duplicate join ignored");
    assert_eq!(state.room, "edge");
}

#[test]
fn every_prefix_of_a_real_log_folds_without_panicking() {
    let raw = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/golden_race.jsonl"),
    )
    .expect("fixture present");
    let log: Vec<Event> = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    for end in 0..=log.len() {
        let state = camelup_core::replay("golden", &log[..end]);
        assert_invariants(&state);
        assert_eq!(state.seq, end as u64);
    }
}

#[test]
fn repeated_apply_of_the_same_event_is_bounded() {
    let mut state = State::new("repeat");
    let payload = EventPayload::PlayerJoined {
        player_id: "p0".into(),
        name: "P0".into(),
    };
    for seq in 1..=10 {
        apply(&mut state, &event(seq, payload.clone()));
    }
    assert_eq!(state.players.len(), 1);
    assert_invariants(&state);
}
