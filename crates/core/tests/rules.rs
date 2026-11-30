use camelup_core::{
    action_to_event, ai_action, ai_ev_action, apply, compute_event_hash, current_player,
    get_standings, grey_die_target, leg_scoring, overall_scoring, project, random_action,
    roll_initial_placements, valid_desert_spaces, validate_action, verify_stored_event, Action,
    BetType, BotDifficulty, CamelColor, CamelId, DesertTileType, GameEvent, Phase, SeededRng,
    State, StoredEvent, GENESIS_HASH,
};
use serde_json::json;

fn setup_two_player_game(rng: &mut SeededRng) -> (State, Vec<GameEvent>) {
    let mut events = vec![
        GameEvent::new(
            "TABLE_OPENED",
            json!({
                "tableId": "T-1",
                "label": "Test Table",
                "shareToken": "CML-TEST-1234",
                "tokenExpiresAt": 0,
                "turnTimeoutSec": 60
            }),
        ),
        GameEvent::new(
            "PLAYER_JOINED",
            json!({ "seat": 0, "sid": "s1", "pid": "p1", "name": "Alice" }),
        ),
        GameEvent::new(
            "SEAT_ADDED",
            json!({ "seat": 1, "kind": "ai", "name": "Cleopatra AI" }),
        ),
        GameEvent::new(
            "GAME_STARTED",
            json!({
                "players": [
                    { "pid": "p1", "sid": "s1", "name": "Alice", "seat": 0, "isAI": false },
                    { "pid": "p2", "sid": "bot-1", "name": "Cleopatra AI", "seat": 1, "isAI": true }
                ],
                "initialStacks": vec![Vec::<CamelId>::new(); 16],
                "firstPlayerIdx": 0
            }),
        ),
    ];
    for placement in roll_initial_placements(rng) {
        events.push(GameEvent::new(
            "CAMEL_PLACED",
            serde_json::to_value(placement).unwrap(),
        ));
    }
    let state = project(&events);
    (state, events)
}

#[test]
fn initial_camel_placements_and_standings() {
    let mut rng = SeededRng::new(42);
    let (state, events) = setup_two_player_game(&mut rng);
    assert_eq!(state.phase, Phase::Playing);
    assert_eq!(state.players.len(), 2);
    assert_eq!(state.players[0].coins, 3);
    assert_eq!(state.pyramid_tickets_left, 5);
    assert_eq!(state.pyramid_dice.len(), 6);

    // Every camel placed once
    let total_camels: usize = state.stacks.iter().map(|s| s.len()).sum();
    assert_eq!(total_camels, 7);
    assert_eq!(state.standings().len(), 5);

    // Deterministic replay
    assert_eq!(project(&events), state);
}

#[test]
fn boo_tile_pushes_underneath_and_pays_owner() {
    let mut rng = SeededRng::new(7);
    let (mut state, _) = setup_two_player_game(&mut rng);
    state.stacks = vec![Vec::new(); 16];
    state.stacks[2] = vec![CamelId::Blue];
    state.stacks[3] = vec![CamelId::Green];
    // Place Mirage (Boo) on space 4 (index 4, which is S5)
    state = apply(
        &state,
        &GameEvent::new(
            "DESERT_TILE_PLACED",
            json!({ "playerId": "p1", "spaceIdx": 4, "tileType": "mirage" }),
        ),
    );
    assert_eq!(state.players[0].coins, 3);
    // Blue rolls 2 from index 2 -> lands on index 4 (mirage) -> pushed back to index 3 UNDER Green
    state = apply(
        &state,
        &GameEvent::new(
            "PYRAMID_SHAKEN",
            json!({
                "playerId": "p2",
                "dieType": "blue",
                "camelId": "blue",
                "rolledCrazy": null,
                "steps": 2,
                "isCrazy": false,
                "dieColorHex": CamelId::Blue.hex()
            }),
        ),
    );
    assert_eq!(state.stacks[3], vec![CamelId::Blue, CamelId::Green]);
    assert_eq!(state.players[0].coins, 4); // +1 coin to tile owner
    let lm = state.last_move.as_ref().unwrap();
    assert!(lm.land_under);
    assert_eq!(lm.path, vec![2, 3, 4, 3]);
}

#[test]
fn cheer_tile_surges_forward_on_top() {
    let mut rng = SeededRng::new(8);
    let (mut state, _) = setup_two_player_game(&mut rng);
    state.stacks = vec![Vec::new(); 16];
    state.stacks[2] = vec![CamelId::Blue];
    state.stacks[5] = vec![CamelId::Red];
    state = apply(
        &state,
        &GameEvent::new(
            "DESERT_TILE_PLACED",
            json!({ "playerId": "p1", "spaceIdx": 4, "tileType": "oasis" }),
        ),
    );
    state = apply(
        &state,
        &GameEvent::new(
            "PYRAMID_SHAKEN",
            json!({
                "playerId": "p2",
                "dieType": "blue",
                "camelId": "blue",
                "rolledCrazy": null,
                "steps": 2,
                "isCrazy": false,
                "dieColorHex": CamelId::Blue.hex()
            }),
        ),
    );
    assert_eq!(state.stacks[5], vec![CamelId::Red, CamelId::Blue]);
    assert_eq!(state.players[0].coins, 4);
}

#[test]
fn grey_die_exceptions() {
    // 1. Only black carries a racing camel -> moves black even if rolled white
    let mut stacks = vec![Vec::new(); 16];
    stacks[10] = vec![CamelId::Black, CamelId::Red];
    stacks[12] = vec![CamelId::White];
    assert_eq!(grey_die_target(&stacks, CamelId::White), CamelId::Black);

    // 2. Both crazy camels stacked on same space -> top moves
    let mut stacks2 = vec![Vec::new(); 16];
    stacks2[10] = vec![CamelId::Black, CamelId::White];
    assert_eq!(grey_die_target(&stacks2, CamelId::Black), CamelId::White);

    // 3. Neither carries, separate spaces -> rolled color moves
    let mut stacks3 = vec![Vec::new(); 16];
    stacks3[10] = vec![CamelId::Black];
    stacks3[12] = vec![CamelId::White];
    assert_eq!(grey_die_target(&stacks3, CamelId::Black), CamelId::Black);
    assert_eq!(grey_die_target(&stacks3, CamelId::White), CamelId::White);
}

#[test]
fn crazy_camel_off_start_ends_race_and_ranks_dragged_camels_last() {
    let mut rng = SeededRng::new(9);
    let (mut state, _) = setup_two_player_game(&mut rng);
    state.stacks = vec![Vec::new(); 16];
    state.stacks[0] = vec![CamelId::Black, CamelId::Blue];
    state.stacks[5] = vec![CamelId::Green];
    state.stacks[3] = vec![CamelId::Yellow];
    state.stacks[2] = vec![CamelId::Purple];
    state.stacks[1] = vec![CamelId::Red];

    state = apply(
        &state,
        &GameEvent::new(
            "PYRAMID_SHAKEN",
            json!({
                "playerId": "p1",
                "dieType": "crazy",
                "camelId": "black",
                "rolledCrazy": "black",
                "steps": 2,
                "isCrazy": true,
                "dieColorHex": CamelId::Black.hex()
            }),
        ),
    );
    assert!(state.race_finished);
    assert_eq!(state.winner_camel_id, Some(CamelColor::Green));
    let standings = get_standings(&state.stacks, &state.finish_runoff, &state.crazy_runoff);
    assert_eq!(standings[0].id, CamelColor::Green);
    assert_eq!(standings.last().unwrap().id, CamelColor::Blue);
}

#[test]
fn desert_tile_flip_allowed_but_same_side_rejected() {
    let mut rng = SeededRng::new(11);
    let (mut state, _) = setup_two_player_game(&mut rng);
    state.stacks = vec![Vec::new(); 16];
    state.stacks[0] = vec![CamelId::Blue];

    let place = Action::DesertTile {
        space_idx: 5,
        tile_type: DesertTileType::Oasis,
    };
    assert!(validate_action(&state, &place, "p1").is_ok());
    state = apply(
        &state,
        &GameEvent::new(
            "DESERT_TILE_PLACED",
            json!({ "playerId": "p1", "spaceIdx": 5, "tileType": "oasis" }),
        ),
    );
    // Advance back to p1
    state.current_player_idx = 0;

    // Same space + same side rejected
    assert!(validate_action(&state, &place, "p1").is_err());

    // Same space + flipped side allowed
    let flip = Action::DesertTile {
        space_idx: 5,
        tile_type: DesertTileType::Mirage,
    };
    assert!(validate_action(&state, &flip, "p1").is_ok());
    assert!(valid_desert_spaces(&state, "p1").contains(&5));
    // Adjacent spaces blocked for p2
    let p2_valid = valid_desert_spaces(&state, "p2");
    assert!(!p2_valid.contains(&4));
    assert!(!p2_valid.contains(&5));
    assert!(!p2_valid.contains(&6));
}

#[test]
fn multiple_finish_cards_on_same_camel_and_ties_share_rank() {
    let mut rng = SeededRng::new(12);
    let (mut state, _) = setup_two_player_game(&mut rng);
    // p1 places 2 winner bets on Blue!
    for _ in 0..2 {
        state.current_player_idx = 0;
        let act = Action::RaceBet {
            camel_id: CamelColor::Blue,
            bet_type: BetType::Winner,
        };
        assert!(validate_action(&state, &act, "p1").is_ok());
        let ev = action_to_event(&state, &act, "p1", &mut rng).unwrap();
        state = apply(&state, &ev);
    }
    assert_eq!(state.players[0].race_cards_left, 3);
    assert_eq!(state.overall_winner_bets.len(), 2);

    // Equal coins tie for rank 1
    state.players[0].coins = 10;
    state.players[1].coins = 10;
    state.overall_winner_bets.clear();
    let res = overall_scoring(&state, CamelColor::Blue, CamelColor::Red);
    assert_eq!(res.final_standings[0].rank, 1);
    assert_eq!(res.final_standings[1].rank, 1);
}

#[test]
fn full_ai_bot_race_and_replay_equality() {
    let mut rng = SeededRng::new(1337);
    let (mut state, mut events) = setup_two_player_game(&mut rng);
    let mut steps = 0usize;

    while !state.game_over && steps < 500 {
        steps += 1;
        let cur = current_player(&state).unwrap().id.clone();
        let mut act = ai_action(&state, &mut rng);
        if validate_action(&state, &act, &cur).is_err() {
            act = random_action(&state, &mut rng).unwrap();
        }
        let ev = action_to_event(&state, &act, &cur, &mut rng).unwrap();
        state = apply(&state, &ev);
        events.push(ev);

        if state.race_finished {
            let leg_part = leg_scoring(&state, state.leg, "finish");
            let leg_ev = GameEvent::new(
                "LEG_SCORED",
                json!({
                    "legNumber": state.leg,
                    "endedBy": "finish",
                    "order": leg_part.order,
                    "payouts": leg_part.payouts,
                    "breakdown": leg_part.breakdown,
                    "lines": leg_part.lines,
                }),
            );
            state = apply(&state, &leg_ev);
            events.push(leg_ev);

            let standings = state.standings();
            let winner = state.winner_camel_id.unwrap_or(standings[0].id);
            let loser = standings.last().unwrap().id;
            let overall = overall_scoring(&state, winner, loser);
            let race_ev = GameEvent::new(
                "RACE_SCORED",
                json!({
                    "winner": winner,
                    "loser": loser,
                    "order": standings.iter().map(|s| s.id).collect::<Vec<_>>(),
                    "payouts": overall.payouts,
                    "breakdown": overall.breakdown,
                    "lines": overall.lines,
                    "finalStandings": overall.final_standings,
                }),
            );
            state = apply(&state, &race_ev);
            events.push(race_ev);
        } else if state.pyramid_tickets_left == 0 {
            let leg_part = leg_scoring(&state, state.leg, "tickets");
            let leg_ev = GameEvent::new(
                "LEG_SCORED",
                json!({
                    "legNumber": state.leg,
                    "endedBy": "tickets",
                    "order": leg_part.order,
                    "payouts": leg_part.payouts,
                    "breakdown": leg_part.breakdown,
                    "lines": leg_part.lines,
                }),
            );
            state = apply(&state, &leg_ev);
            events.push(leg_ev);

            let next_leg = state.leg + 1;
            let first_idx = (state.leg as usize) % state.players.len();
            let start_ev = GameEvent::new(
                "LEG_STARTED",
                json!({
                    "legNumber": next_leg,
                    "firstPlayerIdx": first_idx,
                }),
            );
            state = apply(&state, &start_ev);
            events.push(start_ev);
        }
    }

    assert!(state.game_over, "race should finish within 500 actions");
    assert_eq!(state.phase, Phase::Finished);
    assert!(state.final_standings.is_some());
    assert_eq!(project(&events), state);
}

#[test]
fn hash_chain_matches_camelup_v2_event_format() {
    // Exact event #1 from a real camelup-v2 table log!
    let raw = r#"{"seq":1,"ts":1795938105893,"actor":"system","event":{"type":"TABLE_OPENED","payload":{"tableId":"G-6FC3199","label":"Table 00:41","shareToken":"CML-AL68-NYYE","tokenExpiresAt":1796024505890,"turnTimeoutSec":60}},"prev_hash":"0000000000000000000000000000000000000000000000000000000000000000","hash":"f66ede9083c15b1b1e46b7617448190003f9b8d3ba9c67e142dca0ba0bceeb75"}"#;
    let rec: StoredEvent = serde_json::from_str(raw).unwrap();
    assert!(verify_stored_event(GENESIS_HASH, &rec));
    let recomputed = compute_event_hash(GENESIS_HASH, rec.seq, rec.ts, &rec.actor, &rec.event);
    assert_eq!(recomputed, rec.hash);
}

#[test]
fn bot_difficulty_levels_and_events() {
    // Default is Hard when omitted from TABLE_OPENED
    let st0 = apply(&State::new(), &GameEvent::new("TABLE_OPENED", json!({ "tableId": "T-B" })));
    assert_eq!(st0.bot_difficulty, BotDifficulty::Hard);

    // Explicit botDifficulty on TABLE_OPENED and updates via BOT_DIFFICULTY_SET
    let st_easy = apply(
        &State::new(),
        &GameEvent::new("TABLE_OPENED", json!({ "tableId": "T-B", "botDifficulty": "easy" })),
    );
    assert_eq!(st_easy.bot_difficulty, BotDifficulty::Easy);

    let st_med = apply(
        &st_easy,
        &GameEvent::new("BOT_DIFFICULTY_SET", json!({ "botDifficulty": "medium" })),
    );
    assert_eq!(st_med.bot_difficulty, BotDifficulty::Medium);

    // Per-bot difficulty: two AI seats tailored independently
    let st_two = apply(
        &apply(
            &st0,
            &GameEvent::new(
                "SEAT_ADDED",
                json!({ "seat": 1, "kind": "ai", "name": "Cleopatra AI", "botDifficulty": "easy" }),
            ),
        ),
        &GameEvent::new(
            "SEAT_ADDED",
            json!({ "seat": 2, "kind": "ai", "name": "Ramses AI", "botDifficulty": "hard" }),
        ),
    );
    assert_eq!(st_two.seats[0].bot_difficulty, Some(BotDifficulty::Easy));
    assert_eq!(st_two.seats[1].bot_difficulty, Some(BotDifficulty::Hard));

    // Changing only seat 1 leaves seat 2 untouched!
    let st_tailored = apply(
        &st_two,
        &GameEvent::new("BOT_DIFFICULTY_SET", json!({ "seat": 1, "botDifficulty": "medium" })),
    );
    assert_eq!(st_tailored.seats[0].bot_difficulty, Some(BotDifficulty::Medium));
    assert_eq!(st_tailored.seats[1].bot_difficulty, Some(BotDifficulty::Hard));

    // Construct a crystal-clear EV position: Blue is far ahead on space 10, 1 roll left, Blue 5-coin tile available.
    let mut rng = SeededRng::new(42);
    let (mut base, _) = setup_two_player_game(&mut rng);
    base.stacks = vec![Vec::new(); 16];
    base.stacks[10] = vec![CamelId::Blue];
    base.stacks[2] = vec![CamelId::Red, CamelId::Green, CamelId::Yellow, CamelId::Purple];
    base.stacks[14] = vec![CamelId::Black, CamelId::White];
    base.pyramid_tickets_left = 1;
    base.pyramid_dice = vec![camelup_core::DieType::Red, camelup_core::DieType::Green];

    let cur_id = current_player(&base).unwrap().id.clone();
    let optimal = ai_ev_action(&base, &mut SeededRng::new(99));
    assert_eq!(optimal, Action::LegBet { camel_id: CamelColor::Blue });

    // Verify per-player bot_difficulty overrides table default
    let trials = 600usize;
    let count_non_optimal = |diff: BotDifficulty| -> usize {
        let mut s = base.clone();
        s.bot_difficulty = BotDifficulty::Hard;
        s.players[0].bot_difficulty = Some(diff);
        let mut r = SeededRng::new(2026);
        let mut non_opt = 0usize;
        for _ in 0..trials {
            let act = ai_action(&s, &mut r);
            assert!(validate_action(&s, &act, &cur_id).is_ok());
            if act != optimal {
                non_opt += 1;
            }
        }
        non_opt
    };

    let hard_diff = count_non_optimal(BotDifficulty::Hard);
    let med_diff = count_non_optimal(BotDifficulty::Medium);
    let easy_diff = count_non_optimal(BotDifficulty::Easy);

    assert_eq!(hard_diff, 0, "Hard must always choose the EV-optimal action");
    // In this position random_action has 8 choices (1/8 hits optimal), so:
    // Medium non-optimal rate ≈ (1/3)*(7/8) ≈ 29.2% (~175/600)
    // Easy non-optimal rate   ≈ (2/3)*(7/8) ≈ 58.3% (~350/600)
    assert!((130..=225).contains(&med_diff), "Medium non-optimal count unexpected: {med_diff}");
    assert!((300..=400).contains(&easy_diff), "Easy non-optimal count unexpected: {easy_diff}");
    assert!(hard_diff < med_diff && med_diff < easy_diff);
}
