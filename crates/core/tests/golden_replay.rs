//! Golden replay: a committed event log must fold to a byte-identical state on
//! every run. Regenerate with `CAMELUP_WRITE_FIXTURE=1 cargo test -p camelup-core
//! --test golden_replay`.

mod common;

use std::path::PathBuf;

use camelup_core::{apply, CamelColor, Event, State};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read_log() -> Vec<Event> {
    let raw = std::fs::read_to_string(fixtures_dir().join("golden_race.jsonl"))
        .expect("golden fixture present (regenerate with CAMELUP_WRITE_FIXTURE=1)");
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture line is a valid Event"))
        .collect()
}

#[test]
fn write_golden_fixture_when_asked() {
    if std::env::var("CAMELUP_WRITE_FIXTURE").is_err() {
        return;
    }
    let game = common::play_full_race("golden");
    assert_eq!(game.state.phase, camelup_core::Phase::Finished);
    std::fs::create_dir_all(fixtures_dir()).unwrap();
    let mut out = String::new();
    for event in &game.log {
        out.push_str(&serde_json::to_string(event).unwrap());
        out.push('\n');
    }
    std::fs::write(fixtures_dir().join("golden_race.jsonl"), out).unwrap();
    std::fs::write(
        fixtures_dir().join("golden_state.json"),
        serde_json::to_string_pretty(&game.state).unwrap(),
    )
    .unwrap();
}

#[test]
fn golden_log_replays_byte_identically() {
    let log = read_log();
    assert!(log.len() > 20, "fixture must contain a real race");

    // Sequence numbers are dense and monotonic: this is an append-only log.
    for (index, event) in log.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1, "seq is dense from 1");
    }

    let mut folded = State::new("golden");
    for event in &log {
        apply(&mut folded, event);
    }

    let first_state = camelup_core::replay("golden", &log);
    let second_state = camelup_core::replay("golden", &log);
    let first = serde_json::to_string(&first_state).unwrap();
    let second = serde_json::to_string(&second_state).unwrap();
    assert_eq!(first, second, "replay is deterministic");
    assert_eq!(
        first,
        serde_json::to_string(&folded).unwrap(),
        "incremental folding equals a fresh replay"
    );

    // Scoring and the coin ledger are part of the determinism guarantee.
    assert_eq!(
        first_state.leg_results, second_state.leg_results,
        "replay always produces the same leg results"
    );
    assert!(
        !first_state.leg_results.is_empty(),
        "the fixture is a complete race and must have scored at least one leg"
    );
    for player in &first_state.players {
        let coins_second = second_state.player(&player.id).unwrap().coins;
        assert_eq!(
            player.coins, coins_second,
            "coin totals are identical across replays for {}",
            player.id
        );
        assert!(player.coins >= 0, "no player can owe the bank");
    }

    // A serde_json value snapshot: the whole final state, not just the parts we
    // remembered to assert on.
    let snapshot_raw = std::fs::read_to_string(fixtures_dir().join("golden_state.json")).unwrap();
    let snapshot: serde_json::Value = serde_json::from_str(&snapshot_raw).unwrap();
    let replayed = serde_json::to_value(&first_state).unwrap();
    assert_eq!(
        replayed, snapshot,
        "replay must reproduce the committed final state value exactly"
    );

    let expected: State = serde_json::from_str(&snapshot_raw).unwrap();
    assert_eq!(
        expected, folded,
        "replay must reproduce the committed final state exactly"
    );
    assert_eq!(folded.phase, camelup_core::Phase::Finished);
    assert!(folded.winner.is_some() && folded.loser.is_some());
    assert_eq!(folded.final_ranking.len(), CamelColor::ALL.len());
    assert_eq!(folded.final_ranking[0], folded.winner.unwrap());
    assert_eq!(*folded.final_ranking.last().unwrap(), folded.loser.unwrap());
    assert!(folded.race_over());
    assert_eq!(folded.seq, log.len() as u64);
}

#[test]
fn tampering_with_the_log_changes_the_state() {
    let mut log = read_log();
    // Flip one movement event: replay must no longer match the snapshot.
    for event in log.iter_mut() {
        if let camelup_core::EventPayload::CamelMoved {
            final_space, from, ..
        } = &mut event.payload
        {
            *from = from.saturating_add(1);
            *final_space = final_space.saturating_add(1).min(16);
            break;
        }
    }
    let tampered = serde_json::to_string(&camelup_core::replay("golden", &log)).unwrap();
    let snapshot = std::fs::read_to_string(fixtures_dir().join("golden_state.json")).unwrap();
    let expected: State = serde_json::from_str(&snapshot).unwrap();
    assert_ne!(tampered, serde_json::to_string(&expected).unwrap());
}
