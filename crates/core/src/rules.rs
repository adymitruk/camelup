//! Deterministic projection (`apply`), scoring, validation, and action→event
//! generation matching the complete Camel Up 2nd Edition + v2 ruleset.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::{
    character_of, initial_leg_tiles, Action, BetType, BotDifficulty, CamelColor, CamelId,
    CamelPlacement, CamelStanding, DesertTile, DesertTileType, DieType, FinalBetBreakdown,
    FinalStanding, GameEvent, GameStartPlayer, LastMove, LegBet, LegBreakdownItem,
    LegPlayerBreakdown, LegResult, OverallBet, PayoutRow, Phase, Player, ReturnedDesertTile,
    RngSource, RolledDie, Seat, SeatKind, State, TileHit, AI_NAMES, FINISH_CARDS_PER_PLAYER,
    OVERALL_PAYOUTS, PYRAMID_TICKETS, SEAT_COUNT_MAX, SEAT_COUNT_MIN, STARTING_COINS,
    TRACK_SPACES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CamelLoc {
    pub space: usize,
    pub height: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegScoringOutput {
    pub order: Vec<CamelColor>,
    pub payouts: Vec<PayoutRow>,
    pub breakdown: Vec<LegPlayerBreakdown>,
    pub lines: Vec<String>,
    pub ended_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverallScoringOutput {
    pub payouts: Vec<PayoutRow>,
    pub breakdown: Vec<FinalBetBreakdown>,
    pub lines: Vec<String>,
    pub final_standings: Vec<FinalStanding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceScoringOutput {
    pub winner: Option<CamelColor>,
    pub loser: Option<CamelColor>,
    pub order: Vec<CamelColor>,
    pub leg_payouts: Vec<PayoutRow>,
    pub leg_lines: Vec<String>,
    pub payouts: Vec<PayoutRow>,
    pub lines: Vec<String>,
    pub final_standings: Vec<FinalStanding>,
}

fn push_log(state: &mut State, text: String) {
    state.logs.insert(0, text);
    if state.logs.len() > 120 {
        state.logs.truncate(120);
    }
}

fn recompute_seats(state: &mut State) {
    state.seat_count = state.seats.len();
    state.ai_count = state.seats.iter().filter(|s| s.kind == SeatKind::Ai).count();
}

fn reset_leg_fields(state: &mut State) {
    state.pyramid_dice = DieType::ALL.to_vec();
    state.pyramid_tickets_left = PYRAMID_TICKETS;
    state.rolled_count = 0;
    state.rolled_dice_history.clear();
    state.leg_tiles = initial_leg_tiles();
    state.desert_tiles.clear();
    for p in &mut state.players {
        p.leg_bets.clear();
        p.pyramid_tickets = 0;
    }
}

pub fn get_standings(
    stacks: &[Vec<CamelId>],
    finish_runoff: &[Vec<CamelId>],
    crazy_runoff: &[Vec<CamelId>],
) -> Vec<CamelStanding> {
    let mut order = Vec::with_capacity(5);
    for f in (0..finish_runoff.len()).rev() {
        for &cid in finish_runoff[f].iter().rev() {
            if let Some(color) = cid.racing_color() {
                order.push(CamelStanding {
                    id: color,
                    space: 17 + f as i32,
                });
            }
        }
    }
    for s in (0..stacks.len().min(TRACK_SPACES)).rev() {
        for &cid in stacks[s].iter().rev() {
            if let Some(color) = cid.racing_color() {
                order.push(CamelStanding {
                    id: color,
                    space: (s + 1) as i32,
                });
            }
        }
    }
    for (c, stack) in crazy_runoff.iter().enumerate() {
        for &cid in stack.iter().rev() {
            if let Some(color) = cid.racing_color() {
                order.push(CamelStanding {
                    id: color,
                    space: -(c as i32),
                });
            }
        }
    }
    order
}

pub fn leading_racing_camel(
    stacks: &[Vec<CamelId>],
    finish_runoff: &[Vec<CamelId>],
    crazy_runoff: &[Vec<CamelId>],
) -> Option<CamelColor> {
    get_standings(stacks, finish_runoff, crazy_runoff)
        .first()
        .map(|s| s.id)
}

fn top_racing_in_group(group: &[CamelId]) -> Option<CamelColor> {
    group.iter().rev().find_map(|c| c.racing_color())
}

fn finish_race(state: &mut State, winner_id: Option<CamelColor>) {
    state.race_finished = true;
    state.winner_camel_id = winner_id.or_else(|| {
        leading_racing_camel(&state.stacks, &state.finish_runoff, &state.crazy_runoff)
    });
}

pub fn find_camel(stacks: &[Vec<CamelId>], camel_id: CamelId) -> Option<CamelLoc> {
    for (s, stack) in stacks.iter().take(TRACK_SPACES).enumerate() {
        if let Some(h) = stack.iter().position(|&c| c == camel_id) {
            return Some(CamelLoc { space: s, height: h });
        }
    }
    None
}

pub fn leg_payout(rank: usize, tile_value: i64) -> i64 {
    match rank {
        1 => tile_value,
        2 => 1,
        _ => -1,
    }
}

pub fn carries_racing(stacks: &[Vec<CamelId>], crazy_id: CamelId) -> bool {
    let Some(loc) = find_camel(stacks, crazy_id) else {
        return false;
    };
    stacks[loc.space][loc.height + 1..]
        .iter()
        .any(|c| c.is_racing())
}

/// 2nd Edition Grey Die rule:
/// 1) If exactly ONE crazy camel carries racing camel(s), move that one.
/// 2) If both crazy camels are stacked on the same space, move the top one.
/// 3) Otherwise move the rolled colour.
pub fn grey_die_target(stacks: &[Vec<CamelId>], rolled_colour: CamelId) -> CamelId {
    let carrying: Vec<CamelId> = CamelId::CRAZY
        .iter()
        .copied()
        .filter(|&id| carries_racing(stacks, id))
        .collect();
    if carrying.len() == 1 {
        return carrying[0];
    }
    if let (Some(black), Some(white)) = (
        find_camel(stacks, CamelId::Black),
        find_camel(stacks, CamelId::White),
    ) {
        if black.space == white.space {
            return if black.height > white.height {
                CamelId::Black
            } else {
                CamelId::White
            };
        }
    }
    rolled_colour
}

pub fn current_player(state: &State) -> Option<&Player> {
    state.players.get(state.current_player_idx)
}

pub fn valid_desert_spaces(state: &State, pid: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for s in 1..TRACK_SPACES {
        if !state.stacks.get(s).map(|v| v.is_empty()).unwrap_or(true) {
            continue;
        }
        let conflict = [s.saturating_sub(1), s, (s + 1).min(TRACK_SPACES - 1)]
            .into_iter()
            .any(|idx| {
                state
                    .desert_tiles
                    .get(&idx)
                    .map(|t| t.player_id != pid)
                    .unwrap_or(false)
            });
        if !conflict {
            out.push(s);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Projection: apply(&State, &GameEvent) -> State
// ---------------------------------------------------------------------------

fn parse_camel_id(v: Option<&Value>) -> Option<CamelId> {
    v.and_then(|x| serde_json::from_value::<CamelId>(x.clone()).ok())
}

fn parse_camel_color(v: Option<&Value>) -> Option<CamelColor> {
    v.and_then(|x| serde_json::from_value::<CamelColor>(x.clone()).ok())
}

fn parse_die_type(v: Option<&Value>) -> Option<DieType> {
    v.and_then(|x| serde_json::from_value::<DieType>(x.clone()).ok())
}

pub fn apply(prev_state: &State, event: &GameEvent) -> State {
    let mut state = prev_state.clone();
    if state.stacks.len() < TRACK_SPACES {
        state.stacks.resize_with(TRACK_SPACES, Vec::new);
    }
    if state.finish_runoff.len() < 3 {
        state.finish_runoff.resize_with(3, Vec::new);
    }
    if state.crazy_runoff.len() < 3 {
        state.crazy_runoff.resize_with(3, Vec::new);
    }

    let p = &event.payload;

    match event.event_type.as_str() {
        "TABLE_OPENED" => {
            if let Some(tid) = p.get("tableId").and_then(Value::as_str) {
                state.table_id = Some(tid.to_string());
            }
            if let Some(lbl) = p.get("label").and_then(Value::as_str) {
                if !lbl.is_empty() {
                    state.label = lbl.to_string();
                }
            }
            if let Some(tok) = p.get("shareToken").and_then(Value::as_str) {
                if !tok.is_empty() {
                    state.share_token = Some(tok.to_string());
                }
            }
            state.token_expires_at = p
                .get("tokenExpiresAt")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            state.token_revoked = false;
            state.turn_timeout_sec = p
                .get("turnTimeoutSec")
                .and_then(Value::as_u64)
                .map(|v| v.min(600) as u32)
                .unwrap_or(60);
            state.bot_difficulty = p
                .get("botDifficulty")
                .and_then(Value::as_str)
                .and_then(BotDifficulty::from_str_lossy)
                .unwrap_or(BotDifficulty::Hard);
            state.phase = Phase::Lobby;
            state.seats.clear();
            state.seat_count = 0;
            state.ai_count = 0;
            state.host_sid = None;
            let disp = p
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| p.get("tableId").and_then(Value::as_str))
                .unwrap_or("Table");
            push_log(&mut state, format!("Table {disp} opened."));
        }

        "PLAYER_JOINED" => {
            let seat = p.get("seat").and_then(Value::as_u64).unwrap_or(0) as usize;
            let sid = p
                .get("sid")
                .and_then(Value::as_str)
                .or_else(|| p.get("pid").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let pid = p
                .get("pid")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("p-{seat}-{}", &sid[..sid.len().min(6)]));
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Explorer")
                .to_string();

            if let Some(row) = state.seats.iter_mut().find(|s| s.seat == seat) {
                if row.kind == SeatKind::Ai || row.sid.is_some() {
                    return state;
                }
                row.sid = Some(sid.clone());
                row.pid = Some(pid);
                row.name = name.clone();
            } else {
                state.seats.push(Seat {
                    seat,
                    kind: SeatKind::Human,
                    sid: Some(sid.clone()),
                    pid: Some(pid),
                    name: name.clone(),
                    bot_difficulty: None,
                });
            }
            state.seats.sort_by_key(|s| s.seat);
            recompute_seats(&mut state);
            if state.host_sid.is_none() && !sid.is_empty() {
                state.host_sid = Some(sid);
            }
            let ch = character_of(seat);
            push_log(
                &mut state,
                format!("{} {} joined as {}.", ch.icon, name, ch.name),
            );
        }

        "PLAYER_RENAMED" => {
            let seat = p.get("seat").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(name) = p.get("name").and_then(Value::as_str) {
                if !name.is_empty() {
                    if let Some(row) = state.seats.iter_mut().find(|s| s.seat == seat) {
                        if row.kind == SeatKind::Human {
                            row.name = name.to_string();
                        }
                    }
                    if let Some(pl) = state.players.iter_mut().find(|x| x.seat == seat) {
                        pl.name = name.to_string();
                    }
                    let ch = character_of(seat);
                    push_log(
                        &mut state,
                        format!("{} Seat {} is now named {}.", ch.icon, seat + 1, name),
                    );
                }
            }
        }

        "TOKEN_ROTATED" => {
            state.share_token = p
                .get("shareToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if let Some(exp) = p.get("tokenExpiresAt").and_then(Value::as_u64) {
                state.token_expires_at = exp;
            }
            state.token_revoked = false;
            push_log(
                &mut state,
                "🔗 A new invitation link was generated.".to_string(),
            );
        }

        "TOKEN_REVOKED" => {
            state.token_revoked = true;
            push_log(
                &mut state,
                "🚫 Invitation token revoked by admin.".to_string(),
            );
        }

        "HOST_TRANSFERRED" => {
            let to_sid = p
                .get("toSid")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            state.host_sid = to_sid.clone();
            let next_name = to_sid
                .as_deref()
                .and_then(|sid| {
                    state
                        .players
                        .iter()
                        .find(|pl| pl.sid == sid)
                        .map(|pl| pl.name.as_str())
                        .or_else(|| {
                            state
                                .seats
                                .iter()
                                .find(|s| s.sid.as_deref() == Some(sid))
                                .map(|s| s.name.as_str())
                        })
                })
                .unwrap_or("The next player")
                .to_string();
            push_log(&mut state, format!("👑 {next_name} is now the host."));
        }

        "AUTO_MOVED" => {
            let pid = p.get("playerId").and_then(Value::as_str).unwrap_or("");
            let name = state
                .players
                .iter()
                .find(|pl| pl.id == pid)
                .map(|pl| pl.name.as_str())
                .unwrap_or("A player")
                .to_string();
            push_log(
                &mut state,
                format!("🤖 {name} is disconnected — bot played their turn."),
            );
        }

        "TURN_TIMER_SET" => {
            let sec = p
                .get("seconds")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(600) as u32;
            state.turn_timeout_sec = sec;
            push_log(
                &mut state,
                if sec > 0 {
                    format!("⏱ Turn timer set to {sec}s.")
                } else {
                    "⏱ Turn timer turned off.".to_string()
                },
            );
        }

        "BOT_DIFFICULTY_SET" => {
            if let Some(level) = p
                .get("botDifficulty")
                .and_then(Value::as_str)
                .and_then(BotDifficulty::from_str_lossy)
            {
                if let Some(seat) = p.get("seat").and_then(Value::as_u64).map(|v| v as usize) {
                    let mut bot_name = None;
                    if let Some(row) = state.seats.iter_mut().find(|s| s.seat == seat && s.kind == SeatKind::Ai) {
                        row.bot_difficulty = Some(level);
                        bot_name = Some(row.name.clone());
                    }
                    if let Some(pl) = state.players.iter_mut().find(|pl| pl.seat == seat && pl.is_ai) {
                        pl.bot_difficulty = Some(level);
                        if bot_name.is_none() {
                            bot_name = Some(pl.name.clone());
                        }
                    }
                    if let Some(name) = bot_name {
                        let display = if name.is_empty() { format!("Seat {}", seat + 1) } else { name };
                        push_log(
                            &mut state,
                            format!("🤖 {display} set to {}.", level.label()),
                        );
                    }
                } else {
                    state.bot_difficulty = level;
                    for row in &mut state.seats {
                        if row.kind == SeatKind::Ai {
                            row.bot_difficulty = Some(level);
                        }
                    }
                    for pl in &mut state.players {
                        if pl.is_ai {
                            pl.bot_difficulty = Some(level);
                        }
                    }
                    push_log(
                        &mut state,
                        format!("🤖 Bot level set to {}.", level.label()),
                    );
                }
            }
        }

        "TURN_TIMED_OUT" => {
            let pid = p.get("playerId").and_then(Value::as_str).unwrap_or("");
            let name = state
                .players
                .iter()
                .find(|pl| pl.id == pid)
                .map(|pl| pl.name.as_str())
                .unwrap_or("Player")
                .to_string();
            push_log(
                &mut state,
                format!("⏱ {name} ran out of time — random action played."),
            );
        }

        "SEAT_ADDED" => {
            let seat = p.get("seat").and_then(Value::as_u64).unwrap_or(0) as usize;
            if state.seats.iter().any(|s| s.seat == seat) {
                return state;
            }
            let kind = match p.get("kind").and_then(Value::as_str) {
                Some("ai") => SeatKind::Ai,
                _ => SeatKind::Human,
            };
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if kind == SeatKind::Ai {
                        AI_NAMES[seat % AI_NAMES.len()].to_string()
                    } else {
                        String::new()
                    }
                });
            let sid = p
                .get("sid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let pid = p
                .get("pid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let bot_difficulty = if kind == SeatKind::Ai {
                Some(
                    p.get("botDifficulty")
                        .and_then(Value::as_str)
                        .and_then(BotDifficulty::from_str_lossy)
                        .unwrap_or(state.bot_difficulty),
                )
            } else {
                None
            };
            state.seats.push(Seat {
                seat,
                kind,
                name: name.clone(),
                sid,
                pid,
                bot_difficulty,
            });
            state.seats.sort_by_key(|s| s.seat);
            recompute_seats(&mut state);
            let ch = character_of(seat);
            let default_lvl = state.bot_difficulty;
            push_log(
                &mut state,
                if kind == SeatKind::Ai {
                    let lvl = bot_difficulty.unwrap_or(default_lvl).label();
                    format!("🤖 {name} ({lvl}) added ({}).", ch.name)
                } else {
                    format!("{} Open human seat added ({}).", ch.icon, ch.name)
                },
            );
        }

        "PLAYER_REVOKED" => {
            let seat_opt = p.get("seat").and_then(Value::as_u64).map(|v| v as usize);
            let sid_opt = p.get("sid").and_then(Value::as_str);
            let mut revoked_seat_num = None;
            let row_idx = seat_opt
                .and_then(|s| state.seats.iter().position(|r| r.seat == s))
                .or_else(|| {
                    sid_opt.and_then(|sid| {
                        state
                            .seats
                            .iter()
                            .position(|r| r.sid.as_deref() == Some(sid))
                    })
                });
            if let Some(idx) = row_idx {
                let row = &mut state.seats[idx];
                revoked_seat_num = Some(row.seat + 1);
                row.sid = None;
                row.pid = None;
                row.name.clear();
            }
            if let Some(sid) = sid_opt {
                if !sid.is_empty() && !state.revoked_sids.iter().any(|x| x == sid) {
                    state.revoked_sids.push(sid.to_string());
                }
                if state.phase == Phase::Playing {
                    let tid = state.table_id.clone().unwrap_or_default();
                    for pl in &mut state.players {
                        if pl.sid == sid && (seat_opt.is_none() || seat_opt == Some(pl.seat)) {
                            pl.is_ai = true;
                            pl.bot_difficulty = Some(state.bot_difficulty);
                            pl.sid = format!("bot-{tid}-{}", pl.seat);
                        }
                    }
                }
            }
            recompute_seats(&mut state);
            let label = revoked_seat_num.map(|n| n.to_string()).unwrap_or_default();
            push_log(&mut state, format!("🚫 Seat {label} access revoked."));
        }

        "SEAT_REMOVED" => {
            let seat = p.get("seat").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(row) = state.seats.iter().find(|s| s.seat == seat) {
                if row.sid.is_some() {
                    return state;
                }
            } else {
                return state;
            }
            state.seats.retain(|s| s.seat != seat);
            recompute_seats(&mut state);
            push_log(&mut state, format!("Seat {} removed.", seat + 1));
        }

        "SEAT_VACATED" => {
            let seat = p.get("seat").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mut left_name = None;
            if let Some(row) = state.seats.iter_mut().find(|s| s.seat == seat && s.kind == SeatKind::Human) {
                if row.sid.is_some() {
                    left_name = Some(row.name.clone());
                    row.sid = None;
                    row.pid = None;
                    row.name.clear();
                }
            }
            if let Some(name) = left_name {
                // Only reassign host_sid if the host no longer holds any seat
                let host_still_seated = state.host_sid.as_deref().map(|hs| {
                    state.seats.iter().any(|s| s.kind == SeatKind::Human && s.sid.as_deref() == Some(hs))
                }).unwrap_or(false);
                if !host_still_seated {
                    state.host_sid = state
                        .seats
                        .iter()
                        .find(|s| s.kind == SeatKind::Human && s.sid.is_some())
                        .and_then(|s| s.sid.clone());
                }
                recompute_seats(&mut state);
                let disp = if name.is_empty() { format!("Seat {}", seat + 1) } else { name };
                push_log(&mut state, format!("{disp} stepped out of seat {}.", seat + 1));
            }
        }

        "PLAYER_LEFT" => {
            let pid = p.get("pid").and_then(Value::as_str);
            let sid = p.get("sid").and_then(Value::as_str);
            let name = p.get("name").and_then(Value::as_str).unwrap_or("Player");
            let before = state.seats.len();
            state
                .seats
                .retain(|s| s.pid.as_deref() != pid && s.sid.as_deref() != sid);
            if state.seats.len() != before {
                push_log(&mut state, format!("{name} left the table."));
            }
            if state.host_sid.as_deref() == sid {
                if let Some(first) = state
                    .seats
                    .iter()
                    .find(|s| s.kind == SeatKind::Human && s.sid.is_some())
                {
                    state.host_sid = first.sid.clone();
                }
            }
            recompute_seats(&mut state);
        }

        "SEAT_CONFIGURED" => {
            let seat_count = p
                .get("seatCount")
                .and_then(Value::as_u64)
                .unwrap_or(SEAT_COUNT_MIN as u64) as usize;
            let ai_count = p.get("aiCount").and_then(Value::as_u64).unwrap_or(0) as usize;
            let total = seat_count.clamp(SEAT_COUNT_MIN, SEAT_COUNT_MAX);
            let bots = ai_count.min(total - 1);
            let humans = total - bots;
            state.seats = (0..total)
                .map(|i| Seat {
                    seat: i,
                    kind: if i < humans {
                        SeatKind::Human
                    } else {
                        SeatKind::Ai
                    },
                    name: if i < humans {
                        String::new()
                    } else {
                        AI_NAMES[i % AI_NAMES.len()].to_string()
                    },
                    sid: None,
                    pid: None,
                    bot_difficulty: if i < humans {
                        None
                    } else {
                        Some(state.bot_difficulty)
                    },
                })
                .collect();
            recompute_seats(&mut state);
        }

        "GAME_STARTED" => {
            state.phase = Phase::Playing;
            state.round += 1;
            let start_players: Vec<GameStartPlayer> = p
                .get("players")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            state.players = start_players
                .into_iter()
                .enumerate()
                .map(|(idx, pl)| {
                    let id = pl
                        .pid
                        .clone()
                        .or_else(|| pl.id.clone())
                        .unwrap_or_else(|| format!("p-{idx}"));
                    let sid = pl.sid.unwrap_or_else(|| id.clone());
                    let seat = pl.seat.unwrap_or(idx);
                    let bot_difficulty = if pl.is_ai {
                        Some(
                            pl.bot_difficulty
                                .or_else(|| {
                                    state
                                        .seats
                                        .iter()
                                        .find(|s| s.seat == seat)
                                        .and_then(|s| s.bot_difficulty)
                                })
                                .unwrap_or(state.bot_difficulty),
                        )
                    } else {
                        None
                    };
                    Player {
                        id,
                        sid,
                        name: pl.name,
                        is_ai: pl.is_ai,
                        bot_difficulty,
                        seat,
                        index: idx,
                        color: character_of(seat).color.to_string(),
                        coins: STARTING_COINS,
                        leg_bets: Vec::new(),
                        pyramid_tickets: 0,
                        race_cards_left: FINISH_CARDS_PER_PLAYER,
                        available_race_cards: CamelColor::ALL.to_vec(),
                    }
                })
                .collect();
            state.stacks = p
                .get("initialStacks")
                .and_then(|v| serde_json::from_value::<Vec<Vec<CamelId>>>(v.clone()).ok())
                .filter(|s| s.len() == TRACK_SPACES)
                .unwrap_or_else(|| vec![Vec::new(); TRACK_SPACES]);
            state.finish_runoff = vec![Vec::new(); 3];
            state.crazy_runoff = vec![Vec::new(); 3];
            state.overall_winner_bets.clear();
            state.overall_loser_bets.clear();
            state.race_finished = false;
            state.winner_camel_id = None;
            state.game_over = false;
            state.paused = false;
            state.final_standings = None;
            state.leg_results.clear();
            state.last_outcome_lines.clear();
            state.last_move = None;
            state.leg = 1;
            state.current_player_idx = p
                .get("firstPlayerIdx")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            reset_leg_fields(&mut state);
            state.logs.clear();
            let round = state.round;
            let count = state.players.len();
            push_log(
                &mut state,
                format!("🐪 Round {round} started — {count} players."),
            );
        }

        "CAMEL_PLACED" => {
            if let Some(camel_id) = parse_camel_id(p.get("camelId")) {
                let space_idx = (p.get("spaceIdx").and_then(Value::as_u64).unwrap_or(0) as usize)
                    .min(TRACK_SPACES - 1);
                let steps = p.get("steps").and_then(Value::as_u64).unwrap_or(1) as u8;
                let is_crazy = p
                    .get("isCrazy")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| camel_id.is_crazy());
                for stack in &mut state.stacks {
                    stack.retain(|&c| c != camel_id);
                }
                state.stacks[space_idx].push(camel_id);
                let prefix = if is_crazy { "🤪 Setup:" } else { "🎲 Setup:" };
                push_log(
                    &mut state,
                    format!(
                        "{prefix} {} rolled {steps} → Space {}.",
                        camel_id.name(),
                        space_idx + 1
                    ),
                );
            }
        }

        "PYRAMID_SHAKEN" => {
            let player_id = p
                .get("playerId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let die_type = parse_die_type(p.get("dieType")).unwrap_or(DieType::Blue);
            let camel_id = parse_camel_id(p.get("camelId")).unwrap_or(CamelId::Blue);
            let rolled_crazy = parse_camel_id(p.get("rolledCrazy"));
            let steps = p.get("steps").and_then(Value::as_u64).unwrap_or(1) as u8;
            let is_crazy = p
                .get("isCrazy")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| camel_id.is_crazy());
            let die_color_hex = p
                .get("dieColorHex")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or_else(|| camel_id.hex());

            let ticket_num = 6u32.saturating_sub(state.pyramid_tickets_left.max(1));
            if state.pyramid_tickets_left > 0 {
                state.pyramid_tickets_left -= 1;
                if let Some(pl) = state.players.iter_mut().find(|pl| pl.id == player_id) {
                    pl.pyramid_tickets += 1;
                }
            }
            if let Some(idx) = state.pyramid_dice.iter().position(|&d| d == die_type) {
                state.pyramid_dice.remove(idx);
            }
            state.rolled_count += 1;
            state.rolled_dice_history.push(RolledDie {
                color_hex: die_color_hex,
                value: steps,
                camel_id,
                crazy: is_crazy,
                rolled_crazy,
            });

            let player_name = state
                .players
                .iter()
                .find(|pl| pl.id == player_id)
                .map(|pl| pl.name.as_str())
                .unwrap_or("Player")
                .to_string();
            let grey_note = if die_type == DieType::Crazy {
                if let Some(rc) = rolled_crazy {
                    if rc != camel_id {
                        format!(
                            " (grey die rolled {}, rule moved {})",
                            rc.name(),
                            camel_id.name()
                        )
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            push_log(
                &mut state,
                format!(
                    "🎲 {player_name} took ticket {ticket_num}/5: {} rolled {steps}{grey_note}!",
                    camel_id.name()
                ),
            );

            if let Some(loc) = find_camel(&state.stacks, camel_id) {
                let start_space = loc.space as i32;
                let moving: Vec<CamelId> = state.stacks[loc.space].drain(loc.height..).collect();
                let dir: i32 = if is_crazy { -1 } else { 1 };
                let mut waypoints = vec![start_space];
                let dest = start_space + dir * (steps as i32);
                let mut ended = false;
                let mut tile_hit: Option<TileHit> = None;
                let mut land_under = false;
                let mut final_space = dest;

                let step_to = |waypoints: &mut Vec<i32>, target: i32| {
                    let clamped = target.clamp(-3, 18);
                    let mut cur = *waypoints.last().unwrap_or(&0);
                    let step_dir = if clamped >= cur { 1 } else { -1 };
                    while cur != clamped {
                        cur += step_dir;
                        waypoints.push(cur);
                    }
                };

                let place = |state: &mut State,
                             moving: &[CamelId],
                             space: i32,
                             on_top: bool,
                             final_space: &mut i32,
                             land_under: &mut bool| {
                    *final_space = space;
                    *land_under = !on_top;
                    if space >= TRACK_SPACES as i32 {
                        let slot = ((space - TRACK_SPACES as i32) as usize).min(2);
                        state.finish_runoff[slot].extend_from_slice(moving);
                    } else if space < 0 {
                        let slot = ((-1 - space) as usize).min(2);
                        state.crazy_runoff[slot].extend_from_slice(moving);
                    } else if on_top {
                        state.stacks[space as usize].extend_from_slice(moving);
                    } else {
                        let target = &mut state.stacks[space as usize];
                        let mut combined = moving.to_vec();
                        combined.append(target);
                        *target = combined;
                    }
                };

                if !is_crazy && dest >= TRACK_SPACES as i32 {
                    let over = dest.min(18);
                    step_to(&mut waypoints, over);
                    place(
                        &mut state,
                        &moving,
                        over,
                        true,
                        &mut final_space,
                        &mut land_under,
                    );
                    finish_race(&mut state, top_racing_in_group(&moving));
                    if let Some(w) = state.winner_camel_id {
                        push_log(
                            &mut state,
                            format!("🏁 {} bursts through the finish line!", w.name()),
                        );
                    }
                    ended = true;
                } else if is_crazy && dest < 0 {
                    let under = dest.max(-3);
                    step_to(&mut waypoints, under);
                    place(
                        &mut state,
                        &moving,
                        under,
                        true,
                        &mut final_space,
                        &mut land_under,
                    );
                    finish_race(&mut state, None);
                    if let Some(w) = state.winner_camel_id {
                        push_log(
                            &mut state,
                            format!(
                                "🏁 {} crossed past Space 1 — {} wins the race!",
                                camel_id.name(),
                                w.name()
                            ),
                        );
                    }
                    ended = true;
                } else {
                    step_to(&mut waypoints, dest);
                    let dest_u = dest as usize;
                    if let Some(tile) = state.desert_tiles.get(&dest_u).cloned() {
                        let owner_name = if let Some(owner) =
                            state.players.iter_mut().find(|pl| pl.id == tile.player_id)
                        {
                            owner.coins += 1;
                            owner.name.clone()
                        } else {
                            "owner".to_string()
                        };
                        tile_hit = Some(TileHit {
                            space: dest_u,
                            tile_type: tile.tile_type,
                            owner_id: tile.player_id.clone(),
                            owner_name: owner_name.clone(),
                        });
                        match tile.tile_type {
                            DesertTileType::Oasis => {
                                push_log(
                                    &mut state,
                                    format!(
                                        "📣 Cheer (+1): {owner_name} +1💰, stack surges forward!"
                                    ),
                                );
                                let next = dest + dir;
                                if !is_crazy && next >= TRACK_SPACES as i32 {
                                    let over = next.min(18);
                                    step_to(&mut waypoints, over);
                                    place(
                                        &mut state,
                                        &moving,
                                        over,
                                        true,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                    finish_race(&mut state, top_racing_in_group(&moving));
                                    if let Some(w) = state.winner_camel_id {
                                        push_log(
                                            &mut state,
                                            format!(
                                                "🏁 {} bursts through the finish line!",
                                                w.name()
                                            ),
                                        );
                                    }
                                    ended = true;
                                } else if is_crazy && next < 0 {
                                    let under = next.max(-3);
                                    step_to(&mut waypoints, under);
                                    place(
                                        &mut state,
                                        &moving,
                                        under,
                                        true,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                    finish_race(&mut state, None);
                                    if let Some(w) = state.winner_camel_id {
                                        push_log(
                                            &mut state,
                                            format!(
                                                "🏁 Crazy camel surged past Space 1 — {} wins!",
                                                w.name()
                                            ),
                                        );
                                    }
                                    ended = true;
                                } else {
                                    waypoints.push(next);
                                    place(
                                        &mut state,
                                        &moving,
                                        next,
                                        true,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                }
                            }
                            DesertTileType::Mirage => {
                                push_log(
                                    &mut state,
                                    format!(
                                        "👎 Boo (−1): {owner_name} +1💰, stack slips back underneath!"
                                    ),
                                );
                                let back = dest - dir;
                                if back < 0 {
                                    let under = back.max(-3);
                                    step_to(&mut waypoints, under);
                                    place(
                                        &mut state,
                                        &moving,
                                        under,
                                        true,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                    finish_race(&mut state, None);
                                    if let Some(w) = state.winner_camel_id {
                                        push_log(
                                            &mut state,
                                            format!(
                                                "🏁 Camel pushed past Space 1 — {} wins!",
                                                w.name()
                                            ),
                                        );
                                    }
                                    ended = true;
                                } else if back >= TRACK_SPACES as i32 {
                                    let over = back.min(18);
                                    step_to(&mut waypoints, over);
                                    place(
                                        &mut state,
                                        &moving,
                                        over,
                                        true,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                    finish_race(&mut state, top_racing_in_group(&moving));
                                    if let Some(w) = state.winner_camel_id {
                                        push_log(
                                            &mut state,
                                            format!(
                                                "🏁 {} bursts through the finish line!",
                                                w.name()
                                            ),
                                        );
                                    }
                                    ended = true;
                                } else {
                                    waypoints.push(back);
                                    place(
                                        &mut state,
                                        &moving,
                                        back,
                                        false,
                                        &mut final_space,
                                        &mut land_under,
                                    );
                                }
                            }
                        }
                    } else {
                        place(
                            &mut state,
                            &moving,
                            dest,
                            true,
                            &mut final_space,
                            &mut land_under,
                        );
                    }
                }

                state.move_counter += 1;
                let slot_idx = state.rolled_dice_history.len().saturating_sub(1);
                state.last_move = Some(LastMove {
                    id: state.move_counter,
                    player_id,
                    camel_id,
                    moving_group: moving,
                    crazy: is_crazy,
                    steps,
                    die_color_hex,
                    slot_idx,
                    path: waypoints,
                    final_space,
                    land_under,
                    tile_hit,
                    ended,
                });
            }

            if !state.race_finished && state.pyramid_tickets_left > 0 && !state.players.is_empty() {
                state.current_player_idx = (state.current_player_idx + 1) % state.players.len();
            }
        }

        "LEG_BET_TAKEN" => {
            let player_id = p.get("playerId").and_then(Value::as_str).unwrap_or("");
            if let Some(camel_id) = parse_camel_color(p.get("camelId")) {
                let val_opt = state
                    .leg_tiles
                    .get_mut(&camel_id)
                    .and_then(|pile| if pile.is_empty() { None } else { Some(pile.remove(0)) });
                if let Some(val) = val_opt {
                    if let Some(pl) = state.players.iter_mut().find(|pl| pl.id == player_id) {
                        pl.leg_bets.push(LegBet {
                            camel_id,
                            value: val,
                        });
                        let pname = pl.name.clone();
                        push_log(
                            &mut state,
                            format!("🎟️ {pname} took {} leg bet ({val}💰).", camel_id.name()),
                        );
                    }
                }
            }
            if !state.players.is_empty() {
                state.current_player_idx = (state.current_player_idx + 1) % state.players.len();
            }
        }

        "DESERT_TILE_PLACED" => {
            let player_id = p
                .get("playerId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let space_idx = p.get("spaceIdx").and_then(Value::as_u64).unwrap_or(1) as usize;
            let tile_type = p
                .get("tileType")
                .and_then(|v| serde_json::from_value::<DesertTileType>(v.clone()).ok())
                .unwrap_or(DesertTileType::Oasis);

            let prev_space = state
                .desert_tiles
                .iter()
                .find(|(_, t)| t.player_id == player_id)
                .map(|(&k, _)| k);
            if let Some(prev) = prev_space {
                state.desert_tiles.remove(&prev);
            }
            state.desert_tiles.insert(
                space_idx,
                DesertTile {
                    player_id: player_id.clone(),
                    tile_type,
                },
            );
            let who = state
                .players
                .iter()
                .find(|pl| pl.id == player_id)
                .map(|pl| pl.name.as_str())
                .unwrap_or("Player")
                .to_string();
            let (icon, label) = match tile_type {
                DesertTileType::Oasis => ("📣", "Cheer (+1)"),
                DesertTileType::Mirage => ("👎", "Boo (−1)"),
            };
            let msg = match prev_space {
                Some(prev) if prev == space_idx => {
                    format!("{icon} {who} flipped S{} to {label}.", space_idx + 1)
                }
                Some(prev) => format!(
                    "{icon} {who} moved {label} from S{} → S{}.",
                    prev + 1,
                    space_idx + 1
                ),
                None => format!("{icon} {who} placed {label} on S{}.", space_idx + 1),
            };
            push_log(&mut state, msg);
            if !state.players.is_empty() {
                state.current_player_idx = (state.current_player_idx + 1) % state.players.len();
            }
        }

        "RACE_BET_PLACED" => {
            let player_id = p
                .get("playerId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let bet_type = p
                .get("betType")
                .and_then(|v| serde_json::from_value::<BetType>(v.clone()).ok())
                .unwrap_or(BetType::Winner);
            if let Some(camel_id) = parse_camel_color(p.get("camelId")) {
                let mut placed_by = None;
                if let Some(pl) = state.players.iter_mut().find(|pl| pl.id == player_id) {
                    if pl.race_cards_left > 0 {
                        pl.race_cards_left -= 1;
                        placed_by = Some(pl.name.clone());
                    }
                }
                if let Some(name) = placed_by {
                    let bet = OverallBet {
                        player_id,
                        camel_id,
                    };
                    match bet_type {
                        BetType::Winner => state.overall_winner_bets.push(bet),
                        BetType::Loser => state.overall_loser_bets.push(bet),
                    }
                    let kind_label = match bet_type {
                        BetType::Winner => "WINNER",
                        BetType::Loser => "LOSER",
                    };
                    push_log(
                        &mut state,
                        format!("🏆 {name} placed a secret {kind_label} finish card."),
                    );
                }
            }
            if !state.players.is_empty() {
                state.current_player_idx = (state.current_player_idx + 1) % state.players.len();
            }
        }

        "LEG_SCORED" => {
            let leg_number = p.get("legNumber").and_then(Value::as_u64).unwrap_or(1) as u32;
            let ended_by = p
                .get("endedBy")
                .and_then(Value::as_str)
                .unwrap_or("tickets")
                .to_string();
            let order: Vec<CamelColor> = p
                .get("order")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let payouts: Vec<PayoutRow> = p
                .get("payouts")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let breakdown: Vec<LegPlayerBreakdown> = p
                .get("breakdown")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let lines: Vec<String> = p
                .get("lines")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            for row in &payouts {
                if let Some(pl) = state.players.iter_mut().find(|pl| pl.id == row.player_id) {
                    pl.coins = (pl.coins + row.amount).max(0);
                }
            }
            state.leg_results.push(LegResult {
                leg: leg_number,
                ended_by: ended_by.clone(),
                order,
                payouts,
                breakdown,
                lines: lines.clone(),
            });
            state.last_outcome_lines = lines;
            let why = if ended_by == "finish" {
                "race finished"
            } else {
                "5 tickets taken"
            };
            push_log(&mut state, format!("🏜️ Leg {leg_number} scored ({why})."));
        }

        "LEG_STARTED" => {
            let leg_number = p.get("legNumber").and_then(Value::as_u64).unwrap_or(1) as u32;
            let first_idx = p
                .get("firstPlayerIdx")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            state.leg = leg_number;
            reset_leg_fields(&mut state);
            state.current_player_idx = if state.players.is_empty() {
                0
            } else {
                first_idx % state.players.len()
            };
            let starter = state
                .players
                .get(state.current_player_idx)
                .map(|pl| pl.name.as_str())
                .unwrap_or("Player 1")
                .to_string();
            push_log(
                &mut state,
                format!("🐪 Leg {leg_number} begins — {starter} starts."),
            );
        }

        "RACE_SCORED" => {
            let payouts: Vec<PayoutRow> = p
                .get("payouts")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let final_standings: Vec<FinalStanding> = p
                .get("finalStandings")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let lines: Vec<String> = p
                .get("lines")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            for row in &payouts {
                if let Some(pl) = state.players.iter_mut().find(|pl| pl.id == row.player_id) {
                    pl.coins = (pl.coins + row.amount).max(0);
                }
            }
            state.game_over = true;
            state.race_finished = true;
            state.paused = false;
            state.phase = Phase::Finished;
            let top_rank: Vec<&FinalStanding> = final_standings
                .iter()
                .filter(|x| x.rank == 1 || x.rank == 0)
                .collect();
            let summary = if top_rank.len() > 1 {
                let names: Vec<&str> = top_rank.iter().map(|w| w.name.as_str()).collect();
                Some(format!(
                    "🏆 {} tie for 1st with {}💰!",
                    names.join(" & "),
                    top_rank[0].coins
                ))
            } else if let Some(w) = top_rank.first() {
                Some(format!("🏆 {} wins with {}💰!", w.name, w.coins))
            } else {
                None
            };
            state.final_standings = Some(final_standings);
            state.last_outcome_lines = lines;
            if let Some(msg) = summary {
                push_log(&mut state, msg);
            }
        }

        "ROUND_RESET" => {
            state.phase = Phase::Lobby;
            state.players.clear();
            state.game_over = false;
            state.race_finished = false;
            state.paused = false;
            state.final_standings = None;
            state.leg_results.clear();
            state.last_outcome_lines.clear();
            state.last_move = None;
            state.leg = 1;
            state.current_player_idx = 0;
            state.stacks = vec![Vec::new(); TRACK_SPACES];
            state.finish_runoff = vec![Vec::new(); 3];
            state.crazy_runoff = vec![Vec::new(); 3];
            state.rolled_dice_history.clear();
            reset_leg_fields(&mut state);
            push_log(&mut state, "Table reopened for a new round.".to_string());
        }

        "GAME_PAUSED" => {
            state.paused = true;
            let who = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Player");
            push_log(&mut state, format!("⏸️ {who} paused the game."));
        }

        "GAME_RESUMED" => {
            state.paused = false;
            let who = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Player");
            push_log(&mut state, format!("▶️ {who} resumed the game."));
        }

        _ => {}
    }

    state
}

pub fn project(events: &[GameEvent]) -> State {
    let mut state = State::new();
    for ev in events {
        state = apply(&state, ev);
    }
    state
}

// ---------------------------------------------------------------------------
// Scoring
// ---------------------------------------------------------------------------

pub fn leg_scoring(state: &State, leg_number: u32, ended_by: &str) -> LegScoringOutput {
    let standings = get_standings(&state.stacks, &state.finish_runoff, &state.crazy_runoff);
    let mut rank_of: BTreeMap<CamelColor, usize> = BTreeMap::new();
    for (i, s) in standings.iter().enumerate() {
        rank_of.insert(s.id, i + 1);
    }

    let first_name = standings
        .first()
        .map(|s| s.id.name())
        .unwrap_or("Blue");
    let second_name = standings
        .get(1)
        .map(|s| s.id.name())
        .unwrap_or("Green");
    let mut lines = vec![format!(
        "🏁 Leg {leg_number}: 1st {first_name} · 2nd {second_name}"
    )];
    let mut payouts = Vec::new();
    let mut breakdown = Vec::new();

    for pl in &state.players {
        let tickets = pl.pyramid_tickets;
        let mut delta = tickets as i64;
        let mut detail = Vec::new();
        let mut items = Vec::new();
        if tickets > 0 {
            detail.push(format!(
                "{tickets} ticket{} +{tickets}",
                if tickets == 1 { "" } else { "s" }
            ));
            items.push(LegBreakdownItem::Ticket {
                count: tickets,
                delta: tickets as i64,
                label: format!("+{tickets}💰"),
            });
        }
        for bet in &pl.leg_bets {
            let rank = *rank_of.get(&bet.camel_id).unwrap_or(&5);
            let pay = leg_payout(rank, bet.value);
            delta += pay;
            detail.push(format!(
                "{} {}{pay}",
                bet.camel_id.name(),
                if pay >= 0 { "+" } else { "" }
            ));
            items.push(LegBreakdownItem::LegBet {
                camel_id: bet.camel_id,
                value: bet.value,
                delta: pay,
                label: format!("{}{}💰", if pay >= 0 { "+" } else { "−" }, pay.abs()),
            });
        }

        let desert_tile = state
            .desert_tiles
            .iter()
            .find(|(_, tile)| tile.player_id == pl.id)
            .map(|(&space_idx, tile)| ReturnedDesertTile {
                space_idx,
                tile_type: tile.tile_type,
            });

        if !pl.leg_bets.is_empty() || tickets > 0 {
            payouts.push(PayoutRow {
                player_id: pl.id.clone(),
                amount: delta,
            });
            lines.push(format!(
                "{}: {}{delta}💰 ({})",
                pl.name,
                if delta >= 0 { "+" } else { "" },
                detail.join(", ")
            ));
        }

        if !items.is_empty() || desert_tile.is_some() {
            breakdown.push(LegPlayerBreakdown {
                player_id: pl.id.clone(),
                seat: pl.seat,
                name: pl.name.clone(),
                items,
                desert_tile,
                net: delta,
            });
        }
    }

    LegScoringOutput {
        order: standings.into_iter().map(|s| s.id).collect(),
        payouts,
        breakdown,
        lines,
        ended_by: ended_by.to_string(),
    }
}

pub fn overall_scoring(
    state: &State,
    winner: CamelColor,
    loser: CamelColor,
) -> OverallScoringOutput {
    let mut payouts = Vec::new();
    let mut breakdown = Vec::new();
    let mut lines = vec![format!(
        "🏆 Race winner: {} · Loser: {}",
        winner.name(),
        loser.name()
    )];

    let mut settle = |bets: &[OverallBet], target: CamelColor, bet_type: BetType| {
        let mut correct = 0usize;
        let label = match bet_type {
            BetType::Winner => "winner",
            BetType::Loser => "loser",
        };
        for (idx, b) in bets.iter().enumerate() {
            let Some(pl) = state.players.iter().find(|x| x.id == b.player_id) else {
                continue;
            };
            let is_hit = b.camel_id == target;
            let pay = if is_hit {
                let reward = OVERALL_PAYOUTS[correct.min(OVERALL_PAYOUTS.len() - 1)];
                correct += 1;
                lines.push(format!(
                    "{} nailed {label} ({}) +{reward}💰",
                    pl.name,
                    target.name()
                ));
                reward
            } else {
                lines.push(format!(
                    "{} missed {label} ({}) −1💰",
                    pl.name,
                    b.camel_id.name()
                ));
                -1
            };
            payouts.push(PayoutRow {
                player_id: pl.id.clone(),
                amount: pay,
            });
            breakdown.push(FinalBetBreakdown {
                bet_type,
                target_camel_id: target,
                player_id: pl.id.clone(),
                seat: pl.seat,
                name: pl.name.clone(),
                camel_id: b.camel_id,
                correct: is_hit,
                delta: pay,
                order_idx: idx,
            });
        }
    };

    settle(&state.overall_winner_bets, winner, BetType::Winner);
    settle(&state.overall_loser_bets, loser, BetType::Loser);

    let mut merged: BTreeMap<String, i64> = BTreeMap::new();
    for row in &payouts {
        *merged.entry(row.player_id.clone()).or_insert(0) += row.amount;
    }
    let rows: Vec<PayoutRow> = merged
        .iter()
        .map(|(player_id, &amount)| PayoutRow {
            player_id: player_id.clone(),
            amount,
        })
        .collect();

    let mut final_standings: Vec<FinalStanding> = state
        .players
        .iter()
        .map(|pl| FinalStanding {
            player_id: pl.id.clone(),
            name: pl.name.clone(),
            seat: pl.seat,
            is_ai: pl.is_ai,
            coins: (pl.coins + merged.get(&pl.id).copied().unwrap_or(0)).max(0),
            rank: 0,
        })
        .collect();
    final_standings.sort_by(|a, b| b.coins.cmp(&a.coins));

    let mut rank = 0usize;
    let mut prev_coins: Option<i64> = None;
    for (i, row) in final_standings.iter_mut().enumerate() {
        if prev_coins != Some(row.coins) {
            rank = i + 1;
            prev_coins = Some(row.coins);
        }
        row.rank = rank;
    }

    let tied_first: Vec<&FinalStanding> = final_standings.iter().filter(|r| r.rank == 1).collect();
    if tied_first.len() > 1 {
        let names: Vec<&str> = tied_first.iter().map(|r| r.name.as_str()).collect();
        lines.push(format!(
            "🤝 Tie for 1st: {} share the cup ({}💰 each)!",
            names.join(" & "),
            tied_first[0].coins
        ));
    }

    OverallScoringOutput {
        payouts: rows,
        breakdown,
        lines,
        final_standings,
    }
}

pub fn race_scoring(state: &State) -> RaceScoringOutput {
    let standings = get_standings(&state.stacks, &state.finish_runoff, &state.crazy_runoff);
    let winner = state
        .winner_camel_id
        .or_else(|| standings.first().map(|s| s.id));
    let loser = standings.last().map(|s| s.id);
    let leg = leg_scoring(state, state.leg, "finish");
    let overall = overall_scoring(
        state,
        winner.unwrap_or(CamelColor::Blue),
        loser.unwrap_or(CamelColor::Red),
    );
    RaceScoringOutput {
        winner,
        loser,
        order: standings.into_iter().map(|s| s.id).collect(),
        leg_payouts: leg.payouts,
        leg_lines: leg.lines,
        payouts: overall.payouts,
        lines: overall.lines,
        final_standings: overall.final_standings,
    }
}

// ---------------------------------------------------------------------------
// Validation & Action -> Event
// ---------------------------------------------------------------------------

pub fn validate_action(state: &State, action: &Action, pid: &str) -> Result<(), String> {
    if state.phase != Phase::Playing {
        return Err("No game in progress.".to_string());
    }
    if state.game_over || state.race_finished {
        return Err("The race is over.".to_string());
    }
    if state.paused {
        return Err("The game is paused. Resume to take your turn.".to_string());
    }
    let Some(player) = current_player(state) else {
        return Err("No current player.".to_string());
    };
    if player.id != pid {
        return Err("It is not your turn.".to_string());
    }

    match action {
        Action::Shake => {
            if state.pyramid_dice.is_empty() {
                return Err("The pyramid is empty.".to_string());
            }
            if state.pyramid_tickets_left == 0 {
                return Err("No pyramid tickets left this leg.".to_string());
            }
            Ok(())
        }
        Action::LegBet { camel_id } => {
            let pile = state.leg_tiles.get(camel_id);
            if pile.map(|v| v.is_empty()).unwrap_or(true) {
                return Err("No ticket left for that camel.".to_string());
            }
            Ok(())
        }
        Action::DesertTile {
            space_idx,
            tile_type,
        } => {
            if *space_idx < 1 || *space_idx >= TRACK_SPACES {
                return Err("Invalid space.".to_string());
            }
            if let Some(existing) = state.desert_tiles.get(space_idx) {
                if existing.player_id == pid && existing.tile_type == *tile_type {
                    return Err("Your tile is already placed there with that side.".to_string());
                }
            }
            if !valid_desert_spaces(state, pid).contains(space_idx) {
                return Err("That space is occupied or adjacent to another tile.".to_string());
            }
            Ok(())
        }
        Action::RaceBet { .. } => {
            if player.race_cards_left == 0 {
                return Err("You have used all five finish cards.".to_string());
            }
            Ok(())
        }
    }
}

pub fn action_to_event<R: RngSource>(
    state: &State,
    action: &Action,
    _pid: &str,
    rng: &mut R,
) -> Option<GameEvent> {
    let player = current_player(state)?;

    match action {
        Action::Shake => {
            if state.pyramid_dice.is_empty() {
                return None;
            }
            let die_type = state.pyramid_dice[rng.next_usize(state.pyramid_dice.len())];
            let steps = (rng.next_usize(3) + 1) as u8;
            let (camel_id, rolled_crazy) = match die_type.racing_camel() {
                Some(cid) => (cid, None),
                None => {
                    let rolled = if rng.next_usize(2) == 0 {
                        CamelId::Black
                    } else {
                        CamelId::White
                    };
                    let target = grey_die_target(&state.stacks, rolled);
                    (target, Some(rolled))
                }
            };
            Some(GameEvent::new(
                "PYRAMID_SHAKEN",
                json!({
                    "playerId": player.id,
                    "dieType": die_type,
                    "camelId": camel_id,
                    "rolledCrazy": rolled_crazy,
                    "steps": steps,
                    "isCrazy": camel_id.is_crazy(),
                    "dieColorHex": camel_id.hex()
                }),
            ))
        }
        Action::LegBet { camel_id } => {
            let value = state.leg_tiles.get(camel_id)?.first().copied()?;
            Some(GameEvent::new(
                "LEG_BET_TAKEN",
                json!({
                    "playerId": player.id,
                    "camelId": camel_id,
                    "value": value
                }),
            ))
        }
        Action::DesertTile {
            space_idx,
            tile_type,
        } => Some(GameEvent::new(
            "DESERT_TILE_PLACED",
            json!({
                "playerId": player.id,
                "spaceIdx": space_idx,
                "tileType": tile_type
            }),
        )),
        Action::RaceBet { camel_id, bet_type } => Some(GameEvent::new(
            "RACE_BET_PLACED",
            json!({
                "playerId": player.id,
                "camelId": camel_id,
                "betType": bet_type
            }),
        )),
    }
}

pub fn random_action<R: RngSource>(state: &State, rng: &mut R) -> Option<Action> {
    let me = current_player(state)?;
    let mut options = vec![Action::Shake];
    for cid in CamelColor::ALL {
        if state
            .leg_tiles
            .get(&cid)
            .map(|p| !p.is_empty())
            .unwrap_or(false)
        {
            options.push(Action::LegBet { camel_id: cid });
        }
    }
    let spaces = valid_desert_spaces(state, &me.id);
    if !spaces.is_empty() {
        let space_idx = spaces[rng.next_usize(spaces.len())];
        let tile_type = if rng.next_f64() < 0.5 {
            DesertTileType::Oasis
        } else {
            DesertTileType::Mirage
        };
        let cand = Action::DesertTile {
            space_idx,
            tile_type,
        };
        if validate_action(state, &cand, &me.id).is_ok() {
            options.push(cand);
        }
    }
    if me.race_cards_left > 0 {
        let camel_id = CamelColor::ALL[rng.next_usize(CamelColor::ALL.len())];
        let bet_type = if rng.next_f64() < 0.5 {
            BetType::Winner
        } else {
            BetType::Loser
        };
        options.push(Action::RaceBet { camel_id, bet_type });
    }
    let idx = rng.next_usize(options.len());
    Some(options.swap_remove(idx))
}

fn shuffle<T, R: RngSource>(arr: &mut [T], rng: &mut R) {
    for i in (1..arr.len()).rev() {
        let j = rng.next_usize(i + 1);
        arr.swap(i, j);
    }
}

/// Rolls the 7 individual `CAMEL_PLACED` opening setup placements (5 racing + 2 crazy).
pub fn roll_initial_placements<R: RngSource>(rng: &mut R) -> Vec<CamelPlacement> {
    let mut racing = CamelId::RACING.to_vec();
    shuffle(&mut racing, rng);
    let mut crazy = CamelId::CRAZY.to_vec();
    shuffle(&mut crazy, rng);

    let mut placements = Vec::with_capacity(7);
    for camel_id in racing {
        let steps = (rng.next_usize(3) + 1) as u8;
        placements.push(CamelPlacement {
            camel_id,
            is_crazy: false,
            steps,
            space_idx: (steps - 1) as usize,
            die_color_hex: camel_id.hex(),
        });
    }
    for camel_id in crazy {
        let steps = (rng.next_usize(3) + 1) as u8;
        placements.push(CamelPlacement {
            camel_id,
            is_crazy: true,
            steps,
            space_idx: TRACK_SPACES - (steps as usize),
            die_color_hex: camel_id.hex(),
        });
    }
    placements
}
