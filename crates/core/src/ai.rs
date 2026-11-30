//! Strategic EV-driven Bot AI ported faithfully from `camelup-v2`:
//! - Exact probability tree enumeration when `<= 3` rolls remain in the leg.
//! - Fast Monte-Carlo rollouts (200) for `4..=5` rolls remaining.
//! - Counterfactual Cheer/Boo desert tile evaluation (placement, move, flip).
//! - Full-race Monte-Carlo (150 rollouts) for overall Winner & Loser finish cards
//!   (strictly fair: uses only public board, pile sizes, and the bot's own bets).

use std::collections::BTreeMap;

use crate::rules::{
    current_player, find_camel, get_standings, grey_die_target, random_action, valid_desert_spaces,
    validate_action,
};
use crate::{
    Action, BetType, BotDifficulty, CamelColor, CamelId, DesertTile, DesertTileType, DieType,
    LegBet, RngSource, State, TRACK_SPACES,
};

#[derive(Debug, Clone)]
pub struct LegDistribution {
    pub p1: BTreeMap<CamelColor, f64>,
    pub p2: BTreeMap<CamelColor, f64>,
    pub expected_hits: [f64; TRACK_SPACES],
    pub race_end_prob: f64,
}

#[derive(Debug, Clone)]
pub struct RaceDistribution {
    pub p_win: BTreeMap<CamelColor, f64>,
    pub p_lose: BTreeMap<CamelColor, f64>,
    pub avg_legs_left: f64,
}

fn sim_apply_roll(
    stacks: &mut [Vec<CamelId>],
    finish_runoff: &mut [Vec<CamelId>],
    crazy_runoff: &mut [Vec<CamelId>],
    desert_tiles: &BTreeMap<usize, DesertTile>,
    camel_id: CamelId,
    is_crazy: bool,
    steps: usize,
) -> bool {
    let Some(loc) = find_camel(stacks, camel_id) else {
        return false;
    };
    let moving: Vec<CamelId> = stacks[loc.space].drain(loc.height..).collect();
    let dir: i32 = if is_crazy { -1 } else { 1 };
    let dest = loc.space as i32 + dir * (steps as i32);

    let place = |stacks: &mut [Vec<CamelId>],
                 finish_runoff: &mut [Vec<CamelId>],
                 crazy_runoff: &mut [Vec<CamelId>],
                 moving: &[CamelId],
                 space: i32,
                 on_top: bool| {
        if space >= TRACK_SPACES as i32 {
            let slot = ((space - TRACK_SPACES as i32) as usize).min(2);
            finish_runoff[slot].extend_from_slice(moving);
        } else if space < 0 {
            let slot = ((-1 - space) as usize).min(2);
            crazy_runoff[slot].extend_from_slice(moving);
        } else if on_top {
            stacks[space as usize].extend_from_slice(moving);
        } else {
            let target = &mut stacks[space as usize];
            let mut combined = moving.to_vec();
            combined.append(target);
            *target = combined;
        }
    };

    if !is_crazy && dest >= TRACK_SPACES as i32 {
        place(stacks, finish_runoff, crazy_runoff, &moving, dest.min(18), true);
        return true;
    }
    if is_crazy && dest < 0 {
        place(stacks, finish_runoff, crazy_runoff, &moving, dest.max(-3), true);
        return true;
    }

    let dest_u = dest as usize;
    if let Some(tile) = desert_tiles.get(&dest_u) {
        match tile.tile_type {
            DesertTileType::Oasis => {
                let next = dest + dir;
                if !is_crazy && next >= TRACK_SPACES as i32 {
                    place(stacks, finish_runoff, crazy_runoff, &moving, next.min(18), true);
                    return true;
                }
                if is_crazy && next < 0 {
                    place(stacks, finish_runoff, crazy_runoff, &moving, next.max(-3), true);
                    return true;
                }
                place(stacks, finish_runoff, crazy_runoff, &moving, next, true);
            }
            DesertTileType::Mirage => {
                let back = dest - dir;
                if back < 0 {
                    place(stacks, finish_runoff, crazy_runoff, &moving, back.max(-3), true);
                    return true;
                }
                if back >= TRACK_SPACES as i32 {
                    place(stacks, finish_runoff, crazy_runoff, &moving, back.min(18), true);
                    return true;
                }
                place(stacks, finish_runoff, crazy_runoff, &moving, back, false);
            }
        }
    } else {
        place(stacks, finish_runoff, crazy_runoff, &moving, dest, true);
    }
    false
}

pub fn estimate_leg_distribution<R: RngSource>(
    state: &State,
    rng: &mut R,
    rollouts: usize,
    tiles_override: Option<&BTreeMap<usize, DesertTile>>,
    exact_limit: u32,
) -> LegDistribution {
    let mut p1: BTreeMap<CamelColor, f64> = CamelColor::ALL.into_iter().map(|c| (c, 0.0)).collect();
    let mut p2: BTreeMap<CamelColor, f64> = CamelColor::ALL.into_iter().map(|c| (c, 0.0)).collect();
    let mut expected_hits = [0.0f64; TRACK_SPACES];
    let mut race_end_prob = 0.0f64;

    let tickets_left = state.pyramid_tickets_left;
    let dice = state.pyramid_dice.clone();
    let tiles = tiles_override.unwrap_or(&state.desert_tiles);

    let record_terminal = |stacks: &[Vec<CamelId>],
                           fin: &[Vec<CamelId>],
                           crz: &[Vec<CamelId>],
                           weight: f64,
                           p1: &mut BTreeMap<CamelColor, f64>,
                           p2: &mut BTreeMap<CamelColor, f64>| {
        let st = get_standings(stacks, fin, crz);
        if let Some(first) = st.first() {
            *p1.entry(first.id).or_insert(0.0) += weight;
        }
        if let Some(second) = st.get(1) {
            *p2.entry(second.id).or_insert(0.0) += weight;
        }
    };

    if tickets_left == 0 || dice.is_empty() {
        record_terminal(
            &state.stacks,
            &state.finish_runoff,
            &state.crazy_runoff,
            1.0,
            &mut p1,
            &mut p2,
        );
        return LegDistribution {
            p1,
            p2,
            expected_hits,
            race_end_prob,
        };
    }

    // Exact enumeration when <= exact_limit rolls remain
    if tickets_left <= exact_limit && dice.len() <= (exact_limit as usize) + 1 {
        #[allow(clippy::too_many_arguments)]
        fn recurse(
            stacks: &[Vec<CamelId>],
            fin: &[Vec<CamelId>],
            crz: &[Vec<CamelId>],
            tiles: &BTreeMap<usize, DesertTile>,
            rem_dice: &[DieType],
            rem_rolls: u32,
            weight: f64,
            p1: &mut BTreeMap<CamelColor, f64>,
            p2: &mut BTreeMap<CamelColor, f64>,
            expected_hits: &mut [f64; TRACK_SPACES],
            race_end_prob: &mut f64,
        ) {
            if rem_rolls == 0 || rem_dice.is_empty() {
                let st = get_standings(stacks, fin, crz);
                if let Some(first) = st.first() {
                    *p1.entry(first.id).or_insert(0.0) += weight;
                }
                if let Some(second) = st.get(1) {
                    *p2.entry(second.id).or_insert(0.0) += weight;
                }
                return;
            }
            let d_prob = weight / (rem_dice.len() as f64);
            for (di, &die) in rem_dice.iter().enumerate() {
                let mut next_dice = Vec::with_capacity(rem_dice.len() - 1);
                next_dice.extend_from_slice(&rem_dice[..di]);
                next_dice.extend_from_slice(&rem_dice[di + 1..]);

                let is_crazy = die.is_crazy();
                let colours: &[CamelId] = if is_crazy {
                    &CamelId::CRAZY
                } else {
                    match die {
                        DieType::Blue => &[CamelId::Blue],
                        DieType::Green => &[CamelId::Green],
                        DieType::Yellow => &[CamelId::Yellow],
                        DieType::Purple => &[CamelId::Purple],
                        DieType::Red => &[CamelId::Red],
                        DieType::Crazy => &CamelId::CRAZY,
                    }
                };
                let c_prob = d_prob / ((colours.len() * 3) as f64);
                for &col in colours {
                    let camel_id = if is_crazy {
                        grey_die_target(stacks, col)
                    } else {
                        col
                    };
                    let loc = find_camel(stacks, camel_id);
                    let dir: i32 = if is_crazy { -1 } else { 1 };
                    for step in 1..=3 {
                        if let Some(loc) = loc {
                            let raw_dest = loc.space as i32 + dir * (step as i32);
                            if (1..TRACK_SPACES as i32).contains(&raw_dest) {
                                expected_hits[raw_dest as usize] += c_prob;
                            }
                        }
                        let mut ns = stacks.to_vec();
                        let mut nf = fin.to_vec();
                        let mut nc = crz.to_vec();
                        let ended = sim_apply_roll(
                            &mut ns,
                            &mut nf,
                            &mut nc,
                            tiles,
                            camel_id,
                            is_crazy,
                            step,
                        );
                        if ended {
                            *race_end_prob += c_prob;
                            let st = get_standings(&ns, &nf, &nc);
                            if let Some(first) = st.first() {
                                *p1.entry(first.id).or_insert(0.0) += c_prob;
                            }
                            if let Some(second) = st.get(1) {
                                *p2.entry(second.id).or_insert(0.0) += c_prob;
                            }
                        } else {
                            recurse(
                                &ns,
                                &nf,
                                &nc,
                                tiles,
                                &next_dice,
                                rem_rolls - 1,
                                c_prob,
                                p1,
                                p2,
                                expected_hits,
                                race_end_prob,
                            );
                        }
                    }
                }
            }
        }

        recurse(
            &state.stacks,
            &state.finish_runoff,
            &state.crazy_runoff,
            tiles,
            &dice,
            tickets_left,
            1.0,
            &mut p1,
            &mut p2,
            &mut expected_hits,
            &mut race_end_prob,
        );
        return LegDistribution {
            p1,
            p2,
            expected_hits,
            race_end_prob,
        };
    }

    // Monte-Carlo rollouts for 4..=5 rolls remaining
    let w = 1.0 / (rollouts.max(1) as f64);
    for _ in 0..rollouts.max(1) {
        let mut ns = state.stacks.clone();
        let mut nf = state.finish_runoff.clone();
        let mut nc = state.crazy_runoff.clone();
        let mut rem = dice.clone();
        let mut ended = false;
        for _ in 0..tickets_left {
            if rem.is_empty() || ended {
                break;
            }
            let di = rng.next_usize(rem.len());
            let die = rem.swap_remove(di);
            let is_crazy = die.is_crazy();
            let step = rng.next_usize(3) + 1;
            let camel_id = match die.racing_camel() {
                Some(c) => c,
                None => {
                    let rolled = if rng.next_f64() < 0.5 {
                        CamelId::Black
                    } else {
                        CamelId::White
                    };
                    grey_die_target(&ns, rolled)
                }
            };
            if let Some(loc) = find_camel(&ns, camel_id) {
                let raw_dest = loc.space as i32 + (if is_crazy { -1 } else { 1 }) * (step as i32);
                if (1..TRACK_SPACES as i32).contains(&raw_dest) {
                    expected_hits[raw_dest as usize] += w;
                }
            }
            if sim_apply_roll(&mut ns, &mut nf, &mut nc, tiles, camel_id, is_crazy, step) {
                ended = true;
                race_end_prob += w;
            }
        }
        record_terminal(&ns, &nf, &nc, w, &mut p1, &mut p2);
    }

    LegDistribution {
        p1,
        p2,
        expected_hits,
        race_end_prob,
    }
}

pub fn estimate_race_distribution<R: RngSource>(
    state: &State,
    rng: &mut R,
    rollouts: usize,
) -> RaceDistribution {
    let mut p_win: BTreeMap<CamelColor, f64> =
        CamelColor::ALL.into_iter().map(|c| (c, 0.0)).collect();
    let mut p_lose: BTreeMap<CamelColor, f64> =
        CamelColor::ALL.into_iter().map(|c| (c, 0.0)).collect();
    let empty_tiles = BTreeMap::new();
    let mut total_legs_left = 0.0f64;
    let count = rollouts.max(1);
    let w = 1.0 / (count as f64);

    for _ in 0..count {
        let mut ns = state.stacks.clone();
        let mut nf = state.finish_runoff.clone();
        let mut nc = state.crazy_runoff.clone();
        let mut rem = state.pyramid_dice.clone();
        let mut t_left = state.pyramid_tickets_left;
        let mut use_cur_tiles = true;
        let mut ended = false;
        let mut legs = 0usize;
        let mut safety = 0usize;

        while !ended && safety < 60 {
            safety += 1;
            if t_left == 0 || rem.is_empty() {
                rem = DieType::ALL.to_vec();
                t_left = 5;
                use_cur_tiles = false;
                legs += 1;
            }
            let di = rng.next_usize(rem.len());
            let die = rem.swap_remove(di);
            t_left -= 1;
            let is_crazy = die.is_crazy();
            let step = rng.next_usize(3) + 1;
            let camel_id = match die.racing_camel() {
                Some(c) => c,
                None => {
                    let rolled = if rng.next_f64() < 0.5 {
                        CamelId::Black
                    } else {
                        CamelId::White
                    };
                    grey_die_target(&ns, rolled)
                }
            };
            let tiles = if use_cur_tiles {
                &state.desert_tiles
            } else {
                &empty_tiles
            };
            if sim_apply_roll(&mut ns, &mut nf, &mut nc, tiles, camel_id, is_crazy, step) {
                ended = true;
            }
        }

        total_legs_left += (legs as f64)
            + if state.pyramid_tickets_left > 0 {
                (state.pyramid_tickets_left as f64) / 5.0
            } else {
                0.0
            };
        let st = get_standings(&ns, &nf, &nc);
        if let Some(first) = st.first() {
            *p_win.entry(first.id).or_insert(0.0) += w;
        }
        if let Some(last) = st.last() {
            *p_lose.entry(last.id).or_insert(0.0) += w;
        }
    }

    RaceDistribution {
        p_win,
        p_lose,
        avg_legs_left: total_legs_left / (count as f64),
    }
}

fn interp_payout_tier(tiers: &[f64], idx: f64) -> f64 {
    let cl = idx.clamp(0.0, (tiers.len() - 1) as f64);
    let lo = cl.floor() as usize;
    let hi = (lo + 1).min(tiers.len() - 1);
    let frac = cl - (lo as f64);
    tiers[lo] * (1.0 - frac) + tiers[hi] * frac
}

fn leg_bets_ev(d: &LegDistribution, bets: &[LegBet]) -> f64 {
    let mut sum = 0.0;
    for b in bets {
        let p1 = d.p1.get(&b.camel_id).copied().unwrap_or(0.0);
        let p2 = d.p2.get(&b.camel_id).copied().unwrap_or(0.0);
        sum += p1 * (b.value as f64) + p2 * 1.0 - (1.0 - p1 - p2).max(0.0);
    }
    sum
}

/// Chooses a bot action respecting the current bot's individual difficulty
/// (falling back to `state.bot_difficulty`):
/// - `Hard`: always uses the strategic EV solver (`ai_ev_action`).
/// - `Medium`: takes a random valid decision 1 out of 3 times, EV solver otherwise.
/// - `Easy`: takes a random valid decision 2 out of 3 times, EV solver otherwise.
pub fn ai_action<R: RngSource>(state: &State, rng: &mut R) -> Action {
    let difficulty = current_player(state)
        .and_then(|p| p.bot_difficulty)
        .unwrap_or(state.bot_difficulty);
    let take_random = match difficulty {
        BotDifficulty::Hard => false,
        BotDifficulty::Medium => rng.next_usize(3) == 0,
        BotDifficulty::Easy => rng.next_usize(3) < 2,
    };
    if take_random {
        if let Some(act) = random_action(state, rng) {
            return act;
        }
    }
    ai_ev_action(state, rng)
}

pub fn ai_ev_action<R: RngSource>(state: &State, rng: &mut R) -> Action {
    let Some(player) = current_player(state) else {
        return Action::Shake;
    };

    let t_left = state.pyramid_tickets_left;
    let dist = estimate_leg_distribution(state, rng, 200, None, 3);
    let mut candidates: Vec<(Action, f64)> = Vec::new();

    // 1) SHAKE PYRAMID
    let shake_ev = if t_left == 1 { 0.92 } else { 0.94 };
    candidates.push((Action::Shake, shake_ev));

    // 2) LEG BETS
    for cid in CamelColor::ALL {
        let Some(pile) = state.leg_tiles.get(&cid) else {
            continue;
        };
        let Some(&top_val) = pile.first() else {
            continue;
        };
        let p1 = dist.p1.get(&cid).copied().unwrap_or(0.0);
        let p2 = dist.p2.get(&cid).copied().unwrap_or(0.0);
        let p_other = (1.0 - p1 - p2).max(0.0);
        let mut ev = p1 * (top_val as f64) + p2 - p_other;
        if ev > 1.0 {
            if top_val == 5 {
                ev += 0.16;
            } else if top_val == 3 {
                ev += 0.06;
            }
            if t_left == 1 {
                ev += 0.24;
            }
            if p1 >= 0.85 {
                ev += if t_left == 1 { 0.48 } else { 0.20 };
            }
        }
        candidates.push((Action::LegBet { camel_id: cid }, ev));
    }

    // 3) CHEER / BOO DESERT TILE
    let spaces = valid_desert_spaces(state, &player.id);
    let my_bets = &player.leg_bets;
    let opp_bets: Vec<LegBet> = state
        .players
        .iter()
        .filter(|pl| pl.id != player.id)
        .flat_map(|pl| pl.leg_bets.iter().cloned())
        .collect();
    let has_bets = !my_bets.is_empty() || !opp_bets.is_empty();

    if !spaces.is_empty() && (t_left >= 2 || (t_left == 1 && has_bets)) {
        let existing = state
            .desert_tiles
            .iter()
            .find(|(_, t)| t.player_id == player.id)
            .map(|(&k, t)| (k, t.tile_type));
        let existing_traffic = existing
            .map(|(sp, _)| dist.expected_hits[sp])
            .unwrap_or(0.0);

        let base_my_ev = if my_bets.is_empty() {
            0.0
        } else {
            leg_bets_ev(&dist, my_bets)
        };
        let base_opp_ev = if opp_bets.is_empty() {
            0.0
        } else {
            leg_bets_ev(&dist, &opp_bets)
        };

        let min_hits = if t_left == 1 {
            0.22
        } else if has_bets {
            0.35
        } else {
            0.60
        };
        let mut ranked: Vec<(usize, f64)> = spaces
            .into_iter()
            .map(|s| (s, dist.expected_hits[s]))
            .filter(|&(_, hits)| hits >= min_hits)
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(3);

        let mut best_tile: Option<(Action, f64)> = None;
        for (s, hits) in ranked {
            for tile_type in [DesertTileType::Oasis, DesertTileType::Mirage] {
                if existing == Some((s, tile_type)) {
                    continue;
                }
                let mut net_coins = hits - existing_traffic;
                let tact_swing = if has_bets {
                    let mut sim_tiles = state.desert_tiles.clone();
                    if let Some((prev, _)) = existing {
                        sim_tiles.remove(&prev);
                    }
                    sim_tiles.insert(
                        s,
                        DesertTile {
                            player_id: player.id.clone(),
                            tile_type,
                        },
                    );
                    let d2 = estimate_leg_distribution(state, rng, 64, Some(&sim_tiles), 2);
                    net_coins = d2.expected_hits[s] - existing_traffic;
                    let my_delta = if my_bets.is_empty() {
                        0.0
                    } else {
                        leg_bets_ev(&d2, my_bets) - base_my_ev
                    };
                    let opp_delta = if opp_bets.is_empty() {
                        0.0
                    } else {
                        leg_bets_ev(&d2, &opp_bets) - base_opp_ev
                    };
                    my_delta * 0.80 - opp_delta * 0.18
                } else if tile_type == DesertTileType::Mirage {
                    0.03
                } else {
                    0.0
                };
                let move_cost = if existing.is_some() { 0.14 } else { 0.0 };
                let ev = net_coins + tact_swing - move_cost;
                if ev > 0.85 && best_tile.as_ref().map(|(_, b)| ev > *b).unwrap_or(true) {
                    best_tile = Some((
                        Action::DesertTile {
                            space_idx: s,
                            tile_type,
                        },
                        ev,
                    ));
                }
            }
        }
        if let Some(cand) = best_tile {
            candidates.push(cand);
        }
    }

    // 4) OVERALL WINNER / LOSER FINISH CARDS
    if player.race_cards_left > 0 {
        let race_dist = estimate_race_distribution(state, rng, 150);
        let tiers = [8.0, 5.0, 3.0, 2.0, 1.0];
        let win_pile = &state.overall_winner_bets;
        let lose_pile = &state.overall_loser_bets;
        let my_win_total = win_pile.iter().filter(|b| b.player_id == player.id).count();
        let my_lose_total = lose_pile.iter().filter(|b| b.player_id == player.id).count();
        let other_win = (win_pile.len() - my_win_total) as f64;
        let other_lose = (lose_pile.len() - my_lose_total) as f64;

        let legs_left = race_dist.avg_legs_left;
        let endgame = dist.race_end_prob >= 0.25 || legs_left <= 1.25;
        let card_option_cost = if endgame {
            0.0
        } else {
            let rate = if player.race_cards_left <= 1 {
                0.28
            } else {
                0.10
            };
            rate * (legs_left - 1.0).max(0.0)
        };

        for cid in CamelColor::ALL {
            // Winner card
            let pw = race_dist.p_win.get(&cid).copied().unwrap_or(0.0);
            let own_win_on = win_pile
                .iter()
                .filter(|b| b.player_id == player.id && b.camel_id == cid)
                .count() as f64;
            let min_pw = if endgame {
                0.40
            } else if win_pile.is_empty() {
                0.36
            } else if win_pile.len() == 1 {
                0.45
            } else {
                0.56
            };
            if pw >= min_pw {
                let est_opp_ahead = other_win * (0.28 + 0.45 * pw).min(0.72);
                let est_pay = interp_payout_tier(&tiers, own_win_on + est_opp_ahead);
                let raw_ev = pw * est_pay - (1.0 - pw);
                let ev = raw_ev
                    - card_option_cost
                    - if own_win_on > 0.0 && !endgame {
                        0.18 * own_win_on
                    } else {
                        0.0
                    }
                    + if endgame { 0.25 } else { 0.0 };
                candidates.push((
                    Action::RaceBet {
                        camel_id: cid,
                        bet_type: BetType::Winner,
                    },
                    ev,
                ));
            }

            // Loser card
            let pl = race_dist.p_lose.get(&cid).copied().unwrap_or(0.0);
            let own_lose_on = lose_pile
                .iter()
                .filter(|b| b.player_id == player.id && b.camel_id == cid)
                .count() as f64;
            let min_pl = if endgame {
                0.40
            } else if lose_pile.is_empty() {
                0.36
            } else if lose_pile.len() == 1 {
                0.45
            } else {
                0.56
            };
            if pl >= min_pl {
                let est_opp_ahead = other_lose * (0.28 + 0.45 * pl).min(0.72);
                let est_pay = interp_payout_tier(&tiers, own_lose_on + est_opp_ahead);
                let raw_ev = pl * est_pay - (1.0 - pl);
                let ev = raw_ev
                    - card_option_cost
                    - if own_lose_on > 0.0 && !endgame {
                        0.18 * own_lose_on
                    } else {
                        0.0
                    }
                    + if endgame { 0.25 } else { 0.0 };
                candidates.push((
                    Action::RaceBet {
                        camel_id: cid,
                        bet_type: BetType::Loser,
                    },
                    ev,
                ));
            }
        }
    }

    let mut best: Option<(Action, f64)> = None;
    for (act, ev) in candidates {
        if validate_action(state, &act, &player.id).is_err() {
            continue;
        }
        let score = ev + (rng.next_f64() - 0.5) * 0.04;
        if best.as_ref().map(|(_, b)| score > *b).unwrap_or(true) {
            best = Some((act, score));
        }
    }
    best.map(|(a, _)| a).unwrap_or(Action::Shake)
}
