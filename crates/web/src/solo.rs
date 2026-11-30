//! Offline Solo & Pass-and-Play engine running `camelup-core` directly in WASM.

use camelup_core::{
    action_to_event, ai_action, apply, current_player, leg_scoring, overall_scoring,
    roll_initial_placements, validate_action, Action, CamelColor, CamelId, FinalBetBreakdown,
    GameEvent, Phase, SeededRng, State, AI_NAMES,
};
use serde_json::json;

pub struct SoloEngine {
    pub state: State,
    pub humans: usize,
    pub bots: usize,
    rng: SeededRng,
    pub last_final_breakdown: Vec<FinalBetBreakdown>,
}

impl SoloEngine {
    pub fn start(humans: usize, bots: usize, seed: u64) -> Self {
        let humans = humans.clamp(1, 5);
        let bots = bots.min(5 - humans);
        let mut rng = SeededRng::new(seed);
        let mut state = State::new();
        state = apply(
            &state,
            &GameEvent::new(
                "TABLE_OPENED",
                json!({
                    "tableId": "SOLO",
                    "label": if bots > 0 { "Solo vs Bots" } else { "Pass & Play" },
                    "turnTimeoutSec": 0
                }),
            ),
        );

        let mut players = Vec::new();
        for i in 0..humans {
            let name = if humans == 1 {
                "You".to_string()
            } else {
                format!("Player {}", i + 1)
            };
            players.push(json!({
                "pid": format!("solo-h-{i}"),
                "sid": "solo-local",
                "name": name,
                "seat": i,
                "isAI": false
            }));
        }
        for b in 0..bots {
            let seat = humans + b;
            players.push(json!({
                "pid": format!("solo-ai-{seat}"),
                "sid": format!("solo-bot-{seat}"),
                "name": AI_NAMES[b % AI_NAMES.len()],
                "seat": seat,
                "isAI": true
            }));
        }

        state = apply(
            &state,
            &GameEvent::new(
                "GAME_STARTED",
                json!({
                    "players": players,
                    "initialStacks": vec![Vec::<CamelId>::new(); 16],
                    "firstPlayerIdx": 0
                }),
            ),
        );

        for placement in roll_initial_placements(&mut rng) {
            state = apply(
                &state,
                &GameEvent::new(
                    "CAMEL_PLACED",
                    serde_json::to_value(placement).unwrap_or_default(),
                ),
            );
        }

        SoloEngine {
            state,
            humans,
            bots,
            rng,
            last_final_breakdown: Vec::new(),
        }
    }

    pub fn human_action(&mut self, action: Action) -> Result<Vec<GameEvent>, String> {
        let Some(cur) = current_player(&self.state).cloned() else {
            return Err("No active player.".to_string());
        };
        if cur.is_ai {
            return Err("Wait for bot turn.".to_string());
        }
        validate_action(&self.state, &action, &cur.id)?;
        let Some(ev) = action_to_event(&self.state, &action, &cur.id, &mut self.rng) else {
            return Err("Invalid action.".to_string());
        };
        let mut emitted = vec![ev.clone()];
        self.state = apply(&self.state, &ev);
        emitted.extend(self.post_process());
        Ok(emitted)
    }

    pub fn step_bot(&mut self) -> Vec<GameEvent> {
        if self.state.phase != Phase::Playing || self.state.game_over {
            return Vec::new();
        }
        let Some(cur) = current_player(&self.state).cloned() else {
            return Vec::new();
        };
        if !cur.is_ai {
            return Vec::new();
        }
        let mut act = ai_action(&self.state, &mut self.rng);
        if validate_action(&self.state, &act, &cur.id).is_err() {
            act = Action::Shake;
        }
        let Some(ev) = action_to_event(&self.state, &act, &cur.id, &mut self.rng) else {
            return Vec::new();
        };
        let mut emitted = vec![ev.clone()];
        self.state = apply(&self.state, &ev);
        emitted.extend(self.post_process());
        emitted
    }

    pub fn is_bot_turn(&self) -> bool {
        self.state.phase == Phase::Playing
            && !self.state.game_over
            && current_player(&self.state)
                .map(|p| p.is_ai)
                .unwrap_or(false)
    }

    fn post_process(&mut self) -> Vec<GameEvent> {
        let mut emitted = Vec::new();
        if self.state.race_finished {
            let leg_part = leg_scoring(&self.state, self.state.leg, "finish");
            let leg_ev = GameEvent::new(
                "LEG_SCORED",
                json!({
                    "legNumber": self.state.leg,
                    "endedBy": "finish",
                    "order": leg_part.order,
                    "payouts": leg_part.payouts,
                    "breakdown": leg_part.breakdown,
                    "lines": leg_part.lines,
                }),
            );
            self.state = apply(&self.state, &leg_ev);
            emitted.push(leg_ev);

            let standings = self.state.standings();
            let winner = self
                .state
                .winner_camel_id
                .or_else(|| standings.first().map(|s| s.id))
                .unwrap_or(CamelColor::Blue);
            let loser = standings
                .last()
                .map(|s| s.id)
                .unwrap_or(CamelColor::Red);
            let overall = overall_scoring(&self.state, winner, loser);
            self.last_final_breakdown = overall.breakdown.clone();
            let mut lines = leg_part.lines;
            lines.extend(overall.lines);
            let race_ev = GameEvent::new(
                "RACE_SCORED",
                json!({
                    "winner": winner,
                    "loser": loser,
                    "order": standings.iter().map(|s| s.id).collect::<Vec<_>>(),
                    "payouts": overall.payouts,
                    "breakdown": overall.breakdown,
                    "lines": lines,
                    "finalStandings": overall.final_standings,
                }),
            );
            self.state = apply(&self.state, &race_ev);
            emitted.push(race_ev);
        } else if self.state.pyramid_tickets_left == 0 {
            let leg_part = leg_scoring(&self.state, self.state.leg, "tickets");
            let leg_ev = GameEvent::new(
                "LEG_SCORED",
                json!({
                    "legNumber": self.state.leg,
                    "endedBy": "tickets",
                    "order": leg_part.order,
                    "payouts": leg_part.payouts,
                    "breakdown": leg_part.breakdown,
                    "lines": leg_part.lines,
                }),
            );
            self.state = apply(&self.state, &leg_ev);
            emitted.push(leg_ev);

            let next_leg = self.state.leg + 1;
            let first_idx = (self.state.leg as usize) % self.state.players.len().max(1);
            let start_ev = GameEvent::new(
                "LEG_STARTED",
                json!({
                    "legNumber": next_leg,
                    "firstPlayerIdx": first_idx,
                }),
            );
            self.state = apply(&self.state, &start_ev);
            emitted.push(start_ev);
        }
        emitted
    }
}
