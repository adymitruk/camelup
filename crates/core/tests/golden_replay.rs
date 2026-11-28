//! Golden replay: a committed event log must fold to a byte-identical state on
//! every run. Regenerate with `CAMELUP_WRITE_FIXTURE=1 cargo test -p camelup-core
//! --test golden_replay`.

mod common;

use std::path::PathBuf;

use camelup_core::{apply, Event, State};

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

    let first = serde_json::to_string(&camelup_core::replay("golden", &log)).unwrap();
    let second = serde_json::to_string(&camelup_core::replay("golden", &log)).unwrap();
    assert_eq!(first, second, "replay is deterministic");
    assert_eq!(
        first,
        serde_json::to_string(&folded).unwrap(),
        "incremental folding equals a fresh replay"
    );

    let snapshot = std::fs::read_to_string(fixtures_dir().join("golden_state.json")).unwrap();
    let expected: State = serde_json::from_str(&snapshot).unwrap();
    assert_eq!(
        expected, folded,
        "replay must reproduce the committed final state exactly"
    );
    assert_eq!(folded.phase, camelup_core::Phase::Finished);
    assert!(folded.winner.is_some() && folded.loser.is_some());
    for player in &folded.players {
        assert!(player.coins >= 0);
    }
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
