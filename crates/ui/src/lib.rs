//! Camel Up pure-Rust GPUI board view (WASM + native).
//!
//! Renders the complete tabletop experience: projected-3D pieces, animated
//! palm trees, hop/tile-hit animations, end-of-leg & final spotlight ceremonies
//! with confetti & crumbling cookies, persistent scoreboard with rank-change
//! indicators, live turn countdown, inline action trays, rules/chronicle
//! drawers, and the non-obscuring Admin History Replay scrubber.

pub mod art;
pub mod logic;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use camelup_core::{
    character_of, valid_desert_spaces, Action, BetType, CamelColor, CamelId, DesertTileType,
    DieType, FinalBetBreakdown, LegBreakdownItem, LegPlayerBreakdown, Phase, Player, State,
    TRACK_SPACES,
};
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, rgb, AnyElement, ClickEvent, Context, Div,
    FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window,
};

pub use art::{camel_color, camel_name, crazy_color, crazy_name};
pub use logic::{demo_state, format_countdown, phase_name};

pub const FONT_FAMILY: &str = "DejaVu Sans";

trait When: Sized {
    fn when(self, condition: bool, then: impl FnOnce(Self) -> Self) -> Self {
        if condition {
            then(self)
        } else {
            self
        }
    }
}
impl<T> When for T {}

/// Every user interaction leaving the GPUI board goes through this sink.
#[derive(Debug, Clone)]
pub enum UiIntent {
    GameAction(Action),
    ResetRound,
    OpenAdmin,
    OpenQr,
    OpenLobby,
    RequestRename { seat: usize, current_name: String },
    ToggleSound,
    EnterSolo,
    ExitSolo,
    ReplaySeek(u64),
    ReplayStep(i64),
    ReplayPlayToggle,
    ReplayExit,
}

pub type UiSink = Rc<dyn Fn(UiIntent)>;

#[derive(Debug, Clone, Default)]
pub struct YouMeta {
    pub sid: Option<String>,
    pub is_admin: bool,
    pub spectating: bool,
    pub is_host: bool,
    pub is_player: bool,
    pub is_current: bool,
    pub seat: Option<usize>,
    pub my_seats: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct BoardMeta {
    pub table_id: Option<String>,
    pub label: String,
    pub seq: u64,
    pub share_token: Option<String>,
    pub turn_deadline_ms: Option<u64>,
    pub you: YouMeta,
    pub connected_sids: HashSet<String>,
    pub sound_enabled: bool,
    pub solo_mode: bool,
    pub peeking: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ReplayHudState {
    pub table_id: String,
    pub label: String,
    pub seq: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub pruned_before: u64,
    pub checkpoints: Vec<u64>,
    pub playing: bool,
    pub event_type: String,
    pub event_actor: String,
    pub event_payload_pretty: String,
    pub show_inspector: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionTray {
    None,
    LegBet,
    DesertTile,
    RaceBet,
}

#[derive(Debug, Clone)]
struct MoveAnim {
    started_ms: f64,
    camel_id: CamelId,
    path: Vec<i32>,
    tile_callout: Option<String>,
}

#[derive(Debug, Clone)]
enum CeremonySlide {
    Leg {
        leg: u32,
        player_name: String,
        seat: usize,
        items: Vec<String>,
        net: i64,
    },
    FinalBet {
        bet_type: BetType,
        player_name: String,
        seat: usize,
        camel: CamelColor,
        correct: bool,
        delta: i64,
    },
}

#[derive(Debug, Clone)]
struct CeremonyAnim {
    slides: Vec<CeremonySlide>,
    started_ms: f64,
    per_slide_ms: f64,
}

#[derive(Debug, Clone, Copy)]
struct RankFlash {
    delta: i32, // positive = moved up
    expires_ms: f64,
}

pub struct Board {
    pub state: State,
    pub meta: BoardMeta,
    pub status: String,
    pub replay: Option<ReplayHudState>,
    on_intent: UiSink,
    tray: ActionTray,
    tile_side: DesertTileType,
    bet_type: BetType,
    show_chronicle: bool,
    show_rules: bool,
    show_scoreboard_mobile: bool,
    now_ms: f64,
    last_move_id: u64,
    move_anim: Option<MoveAnim>,
    ceremony: Option<CeremonyAnim>,
    prev_ranks: HashMap<String, usize>,
    rank_flashes: HashMap<String, RankFlash>,
}

impl Board {
    pub fn new(state: State, on_intent: UiSink) -> Self {
        let last_move_id = state.last_move.as_ref().map(|m| m.id).unwrap_or(0);
        Board {
            state,
            meta: BoardMeta {
                sound_enabled: true,
                ..Default::default()
            },
            status: "ready".to_string(),
            replay: None,
            on_intent,
            tray: ActionTray::None,
            tile_side: DesertTileType::Oasis,
            bet_type: BetType::Winner,
            show_chronicle: false,
            show_rules: false,
            show_scoreboard_mobile: false,
            now_ms: 0.0,
            last_move_id,
            move_anim: None,
            ceremony: None,
            prev_ranks: HashMap::new(),
            rank_flashes: HashMap::new(),
        }
    }

    pub fn standalone(state: State) -> Self {
        Board::new(state, Rc::new(|_| {}))
    }

    pub fn tick(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        self.now_ms = now_ms;
        // Expire finished move animation
        if let Some(ref anim) = self.move_anim {
            let dur = (anim.path.len().max(2) as f64) * 320.0 + 900.0;
            if now_ms - anim.started_ms > dur {
                self.move_anim = None;
            }
        }
        // Expire finished ceremony
        if let Some(ref cer) = self.ceremony {
            let total = (cer.slides.len() as f64) * cer.per_slide_ms;
            if now_ms - cer.started_ms > total {
                self.ceremony = None;
            }
        }
        self.rank_flashes.retain(|_, f| f.expires_ms > now_ms);
        cx.notify();
    }

    pub fn apply_update(&mut self, state: State, meta: BoardMeta, cx: &mut Context<Self>) {
        // Detect new move for animation
        let new_move_id = state.last_move.as_ref().map(|m| m.id).unwrap_or(0);
        if new_move_id > self.last_move_id {
            if let Some(ref lm) = state.last_move {
                let tile_callout = lm.tile_hit.as_ref().map(|hit| match hit.tile_type {
                    DesertTileType::Oasis => format!("📣 CHEER! {} +1💰", hit.owner_name),
                    DesertTileType::Mirage => format!("👎 BOO! {} +1💰", hit.owner_name),
                });
                self.move_anim = Some(MoveAnim {
                    started_ms: self.now_ms,
                    camel_id: lm.camel_id,
                    path: lm.path.clone(),
                    tile_callout,
                });
            }
        }
        self.last_move_id = new_move_id;

        // Detect leaderboard rank changes
        if !state.players.is_empty() {
            let new_ranks = compute_player_ranks(&state.players);
            if !self.prev_ranks.is_empty() {
                for (pid, &new_r) in &new_ranks {
                    if let Some(&old_r) = self.prev_ranks.get(pid) {
                        if old_r != new_r {
                            let delta = (old_r as i32) - (new_r as i32);
                            self.rank_flashes.insert(
                                pid.clone(),
                                RankFlash {
                                    delta,
                                    expires_ms: self.now_ms + 4500.0,
                                },
                            );
                        }
                    }
                }
            }
            self.prev_ranks = new_ranks;
        }

        // Detect new leg scored ceremony
        if state.leg_results.len() > self.state.leg_results.len() {
            if let Some(lr) = state.leg_results.last() {
                let slides = build_leg_slides(lr.leg, &lr.breakdown);
                if !slides.is_empty() {
                    self.ceremony = Some(CeremonyAnim {
                        slides,
                        started_ms: self.now_ms,
                        per_slide_ms: 2100.0,
                    });
                }
            }
        }

        // Close tray if it's no longer our turn
        if !meta.you.is_current {
            self.tray = ActionTray::None;
        }

        self.state = state;
        self.meta = meta;
        cx.notify();
    }

    pub fn trigger_final_ceremony(&mut self, breakdown: &[FinalBetBreakdown], cx: &mut Context<Self>) {
        if breakdown.is_empty() {
            return;
        }
        let slides: Vec<CeremonySlide> = breakdown
            .iter()
            .map(|b| CeremonySlide::FinalBet {
                bet_type: b.bet_type,
                player_name: b.name.clone(),
                seat: b.seat,
                camel: b.camel_id,
                correct: b.correct,
                delta: b.delta,
            })
            .collect();
        self.ceremony = Some(CeremonyAnim {
            slides,
            started_ms: self.now_ms,
            per_slide_ms: 1900.0,
        });
        cx.notify();
    }

    pub fn set_replay(&mut self, replay: Option<ReplayHudState>, state: Option<State>, cx: &mut Context<Self>) {
        self.replay = replay;
        if let Some(st) = state {
            self.state = st;
        }
        self.tray = ActionTray::None;
        cx.notify();
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    pub fn set_sound(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.meta.sound_enabled = enabled;
        cx.notify();
    }

    fn emit(&self, intent: UiIntent) {
        (self.on_intent)(intent);
    }

    fn can_act(&self) -> bool {
        self.replay.is_none()
            && self.state.phase == Phase::Playing
            && !self.state.game_over
            && !self.state.race_finished
            && self.meta.you.is_current
            && self
                .state
                .current_player()
                .map(|p| !p.is_ai)
                .unwrap_or(false)
    }

    fn active_player(&self) -> Option<&Player> {
        self.state.current_player()
    }

    fn my_active_pid(&self) -> Option<String> {
        if self.can_act() {
            self.active_player().map(|p| p.id.clone())
        } else {
            self.meta.you.sid.as_deref().and_then(|sid| {
                self.state
                    .players
                    .iter()
                    .find(|p| p.sid == sid)
                    .map(|p| p.id.clone())
            })
        }
    }

    fn my_placed_tile(&self) -> Option<(usize, DesertTileType)> {
        let pid = self.my_active_pid()?;
        self.state
            .desert_tiles
            .iter()
            .find(|(_, t)| t.player_id == pid)
            .map(|(&sp, t)| (sp, t.tile_type))
    }

    fn valid_tile_spaces(&self) -> Vec<usize> {
        match self.my_active_pid() {
            Some(pid) => valid_desert_spaces(&self.state, &pid),
            None => Vec::new(),
        }
    }

    fn active_hop_space(&self) -> Option<(i32, CamelId)> {
        let anim = self.move_anim.as_ref()?;
        if anim.path.is_empty() {
            return None;
        }
        let elapsed = (self.now_ms - anim.started_ms).max(0.0);
        let idx = ((elapsed / 320.0) as usize).min(anim.path.len() - 1);
        Some((anim.path[idx], anim.camel_id))
    }

    fn pyramid_shake_glow(&self) -> f32 {
        if let Some(ref anim) = self.move_anim {
            let elapsed = self.now_ms - anim.started_ms;
            if elapsed < 500.0 {
                return 0.75 + 0.25 * ((elapsed * 0.04).sin() as f32).abs();
            }
        }
        if self.can_act() {
            0.35 + 0.25 * ((self.now_ms * 0.004).sin() as f32 + 1.0) * 0.5
        } else {
            0.0
        }
    }
}

fn compute_player_ranks(players: &[Player]) -> HashMap<String, usize> {
    let mut sorted: Vec<(&String, i64)> = players.iter().map(|p| (&p.id, p.coins)).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));
    let mut out = HashMap::new();
    let mut rank = 0usize;
    let mut prev = None;
    for (i, (id, coins)) in sorted.into_iter().enumerate() {
        if prev != Some(coins) {
            rank = i + 1;
            prev = Some(coins);
        }
        out.insert(id.clone(), rank);
    }
    out
}

fn build_leg_slides(leg: u32, breakdown: &[LegPlayerBreakdown]) -> Vec<CeremonySlide> {
    breakdown
        .iter()
        .map(|row| {
            let mut items = Vec::new();
            for item in &row.items {
                match item {
                    LegBreakdownItem::Ticket { count, label, .. } => {
                        items.push(format!("🎟 {count}× ({label})"));
                    }
                    LegBreakdownItem::LegBet {
                        camel_id,
                        value,
                        label,
                        ..
                    } => {
                        items.push(format!("{} {value} ({label})", camel_id.name()));
                    }
                }
            }
            if let Some(ref dt) = row.desert_tile {
                let kind = match dt.tile_type {
                    DesertTileType::Oasis => "📣 Cheer",
                    DesertTileType::Mirage => "👎 Boo",
                };
                items.push(format!("{kind} S{} returned", dt.space_idx + 1));
            }
            CeremonySlide::Leg {
                leg,
                player_name: row.name.clone(),
                seat: row.seat,
                items,
                net: row.net,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Render helpers
// ---------------------------------------------------------------------------

fn hsla(hex: u32, alpha: f32) -> Hsla {
    art::hsla_of(hex, alpha)
}

fn panel(radius: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(radius))
        .bg(hsla(art::TABLE_WARM, 0.92))
        .border_1()
        .border_color(hsla(0xF5B956, 0.22))
}

fn chip_btn(
    id: impl Into<gpui::ElementId>,
    label: impl Into<String>,
    bg: u32,
    fg: u32,
) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .px(px(9.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .child(label.into())
}

// ---------------------------------------------------------------------------
// Main Render
// ---------------------------------------------------------------------------

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp = window.viewport_size();
        let vw = f32::from(vp.width);
        let compact = vw < 900.0;

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(linear_gradient(
                180.0,
                linear_color_stop(rgb(0x1E150D), 0.0),
                linear_color_stop(rgb(0x120C07), 1.0),
            ))
            .text_color(rgb(art::CREAM))
            .font_family(FONT_FAMILY)
            .overflow_hidden()
            .child(self.render_top_bar(compact, cx))
            .child(self.render_body(compact, cx))
            .child(self.render_bottom_bar(compact, cx))
    }
}

impl Board {
    fn render_top_bar(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let leg = self.state.leg;
        let tickets_left = self.state.pyramid_tickets_left;
        let in_replay = self.replay.is_some();

        let title = if in_replay {
            format!(
                "🎞️ HISTORY · {}",
                self.replay
                    .as_ref()
                    .map(|r| r.label.as_str())
                    .unwrap_or("Table")
            )
        } else if self.meta.solo_mode {
            "🐪 CAMEL UP · SOLO".to_string()
        } else if !self.meta.label.is_empty() {
            format!("🐪 {}", self.meta.label)
        } else {
            "🐪 CAMEL UP".to_string()
        };

        let mut dice_strip = div().flex().flex_row().items_center().gap(px(4.));
        for die in DieType::ALL {
            let remaining = self.state.pyramid_dice.contains(&die);
            let col = match die {
                DieType::Blue => 0x3B82F6,
                DieType::Green => 0x22C55E,
                DieType::Yellow => 0xEAB308,
                DieType::Purple => 0xA855F7,
                DieType::Red => 0xEF4444,
                DieType::Crazy => 0x9CA3AF,
            };
            dice_strip = dice_strip.child(
                div()
                    .w(px(12.))
                    .h(px(12.))
                    .rounded(px(3.))
                    .bg(if remaining {
                        hsla(col, 1.0)
                    } else {
                        hsla(col, 0.22)
                    })
                    .border_1()
                    .border_color(if remaining {
                        hsla(0xFFFFFF, 0.55)
                    } else {
                        hsla(0xFFFFFF, 0.12)
                    }),
            );
        }

        let mut right_tools = div().flex().flex_row().items_center().gap(px(5.)).flex_wrap();

        if self.meta.peeking && !in_replay {
            right_tools = right_tools.child(
                chip_btn("btn-unpeek", "← Lobby", 0xE8C060, 0x1E140A)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::OpenLobby);
                    })),
            );
        }

        if self.meta.share_token.is_some() && !self.meta.solo_mode && !in_replay {
            right_tools = right_tools.child(
                chip_btn("btn-qr", "📱 QR", 0x38281A, art::CREAM)
                    .border_1()
                    .border_color(hsla(0xF5B956, 0.35))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::OpenQr);
                    })),
            );
        }

        let sound_lbl = if self.meta.sound_enabled { "🔊" } else { "🔇" };
        right_tools = right_tools.child(
            chip_btn("btn-sound", sound_lbl, 0x38281A, art::CREAM)
                .border_1()
                .border_color(hsla(0xFFFFFF, 0.15))
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                    this.emit(UiIntent::ToggleSound);
                })),
        );

        if !in_replay {
            if compact {
                right_tools = right_tools.child(
                    chip_btn(
                        "btn-sb-mob",
                        if self.show_scoreboard_mobile { "👥✕" } else { "👥" },
                        if self.show_scoreboard_mobile { 0xC4923F } else { 0x38281A },
                        if self.show_scoreboard_mobile { 0x1E140A } else { art::CREAM },
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_scoreboard_mobile = !this.show_scoreboard_mobile;
                        cx.notify();
                    })),
                );
            }

            right_tools = right_tools
                .child(
                    chip_btn(
                        "btn-chronicle",
                        "📜",
                        if self.show_chronicle { 0xC4923F } else { 0x38281A },
                        if self.show_chronicle { 0x1E140A } else { art::CREAM },
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_chronicle = !this.show_chronicle;
                        if this.show_chronicle {
                            this.show_rules = false;
                        }
                        cx.notify();
                    })),
                )
                .child(
                    chip_btn(
                        "btn-rules",
                        "📖",
                        if self.show_rules { 0xC4923F } else { 0x38281A },
                        if self.show_rules { 0x1E140A } else { art::CREAM },
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_rules = !this.show_rules;
                        if this.show_rules {
                            this.show_chronicle = false;
                        }
                        cx.notify();
                    })),
                );

            if self.meta.solo_mode {
                right_tools = right_tools.child(
                    chip_btn("btn-exit-solo", "Exit Solo", 0x991B1B, 0xFEF3C7)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(UiIntent::ExitSolo);
                        })),
                );
            } else {
                right_tools = right_tools
                    .child(
                        chip_btn("btn-solo", "🎮 Solo", 0x38281A, art::CREAM)
                            .border_1()
                            .border_color(hsla(0xFFFFFF, 0.15))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                this.emit(UiIntent::EnterSolo);
                            })),
                    )
                    .child(
                        chip_btn("btn-admin", "🛡️ Admin", 0x5C3A16, 0xFDE68A)
                            .border_1()
                            .border_color(hsla(0xF5B956, 0.45))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                this.emit(UiIntent::OpenAdmin);
                            })),
                    );
            }
        } else {
            let insp_on = self
                .replay
                .as_ref()
                .map(|r| r.show_inspector)
                .unwrap_or(false);
            right_tools = right_tools
                .child(
                    chip_btn(
                        "btn-replay-insp",
                        "📋 Event",
                        if insp_on { 0xC4923F } else { 0x38281A },
                        if insp_on { 0x1E140A } else { art::CREAM },
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(ref mut r) = this.replay {
                            r.show_inspector = !r.show_inspector;
                            cx.notify();
                        }
                    })),
                )
                .child(
                    chip_btn("btn-replay-exit", "← Exit History", 0x991B1B, 0xFEF3C7)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(UiIntent::ReplayExit);
                        })),
                );
        }

        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(10.))
            .py(px(7.))
            .bg(hsla(0x160F09, 0.96))
            .border_b_1()
            .border_color(hsla(0xF5B956, 0.25))
            .flex_wrap()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xF5C469))
                            .child(title),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(hsla(0xF5B956, 0.16))
                            .text_size(px(11.))
                            .text_color(rgb(0xFDE68A))
                            .child(format!("Leg {leg} · 🎟 {tickets_left}/5")),
                    )
                    .child(dice_strip),
            )
            .child(right_tools)
    }

    fn render_body(&self, compact: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let mut body = div()
            .id("board-body")
            .flex_1()
            .w_full()
            .min_h(px(0.))
            .flex()
            .when(compact, |d| d.flex_col().overflow_y_scroll())
            .when(!compact, |d| d.flex_row().overflow_hidden())
            .gap(px(8.))
            .p(px(8.));

        // Left Scoreboard (persistent on desktop, collapsible on mobile)
        if !compact || self.show_scoreboard_mobile {
            body = body.child(self.render_scoreboard(compact, cx));
        }

        // Center Tabletop
        body = body.child(self.render_tabletop(compact, cx));

        // Right Drawer (Standings/Chronicle, Rules, or Replay Event Inspector)
        if let Some(ref rep) = self.replay {
            if rep.show_inspector {
                body = body.child(self.render_replay_inspector(rep, compact));
            }
        } else if self.show_rules {
            body = body.child(self.render_rules_drawer(compact));
        } else if self.show_chronicle || !compact {
            body = body.child(self.render_chronicle_drawer(compact));
        }

        body
    }

    fn render_scoreboard(&self, compact: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let mut sorted: Vec<&Player> = self.state.players.iter().collect();
        sorted.sort_by(|a, b| b.coins.cmp(&a.coins).then_with(|| a.seat.cmp(&b.seat)));

        let cur_id = self.state.current_player().map(|p| p.id.as_str());
        let host_sid = self.state.host_sid.as_deref();

        let mut box_div = panel(10.)
            .id("scoreboard-panel")
            .when(!compact, |d| {
                d.w(px(228.)).flex_shrink_0().h_full().overflow_y_scroll()
            })
            .when(compact, |d| d.w_full().flex_shrink_0());

        box_div = box_div.child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hsla(art::CREAM, 0.6))
                        .child("PLAYERS & SCOREBOARD"),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(hsla(0xF5B956, 0.8))
                        .child(format!("Round {}", self.state.round.max(1))),
                ),
        );

        if sorted.is_empty() {
            box_div = box_div.child(
                div()
                    .text_size(px(11.))
                    .text_color(hsla(art::CREAM, 0.5))
                    .child("Waiting for players in lobby…"),
            );
            return box_div;
        }

        let mut rank = 0usize;
        let mut prev_coins = None;
        for (idx, pl) in sorted.into_iter().enumerate() {
            if prev_coins != Some(pl.coins) {
                rank = idx + 1;
                prev_coins = Some(pl.coins);
            }
            let is_turn = cur_id == Some(pl.id.as_str()) && self.state.phase == Phase::Playing;
            let is_host = !pl.is_ai && host_sid == Some(pl.sid.as_str());
            let connected = pl.is_ai || self.meta.connected_sids.contains(&pl.sid);
            let ch = character_of(pl.seat);
            let can_rename = !pl.is_ai
                && self.replay.is_none()
                && !self.meta.solo_mode
                && (self.meta.you.is_admin
                    || self.meta.you.is_host
                    || self.meta.you.sid.as_deref() == Some(pl.sid.as_str()));
            let flash = self.rank_flashes.get(&pl.id).copied();

            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(7.))
                .rounded(px(8.))
                .bg(if is_turn {
                    hsla(0xF5B956, 0.20)
                } else {
                    hsla(0x16100A, 0.72)
                })
                .border_1()
                .border_color(if is_turn {
                    hsla(0xF5B956, 1.0)
                } else {
                    hsla(ch.hex, 0.35)
                });

            let mut header = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.));

            let presence_col = if pl.is_ai {
                0x38BDF8
            } else if connected {
                0x22C55E
            } else {
                0xEF4444
            };

            let mut name_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .min_w(px(0.))
                .child(
                    div()
                        .w(px(7.))
                        .h(px(7.))
                        .rounded_full()
                        .bg(rgb(presence_col))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(ch.hex))
                        .child(format!("#{rank} {}", ch.icon)),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(art::CREAM))
                        .child(format!(
                            "{}{}",
                            if is_host { "👑 " } else { "" },
                            pl.name
                        )),
                );

            if can_rename {
                let seat_idx = pl.seat;
                let cur_name = pl.name.clone();
                name_row = name_row.child(
                    div()
                        .id(("rename-pl", seat_idx))
                        .px(px(3.))
                        .text_size(px(10.))
                        .cursor_pointer()
                        .text_color(hsla(art::CREAM, 0.65))
                        .child("✏️")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            this.emit(UiIntent::RequestRename {
                                seat: seat_idx,
                                current_name: cur_name.clone(),
                            });
                        })),
                );
            }

            let mut coins_row = div().flex().flex_row().items_center().gap(px(4.));
            if let Some(fl) = flash {
                let (txt, col) = if fl.delta > 0 {
                    (format!("▲+{}", fl.delta), 0x34D399)
                } else {
                    (format!("▼{}", fl.delta), 0xFB7185)
                };
                coins_row = coins_row.child(
                    div()
                        .px(px(4.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(hsla(col, 0.22))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(col))
                        .child(txt),
                );
            }
            coins_row = coins_row.child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xFACC15))
                    .child(format!("{}💰", pl.coins)),
            );

            header = header.child(name_row).child(coins_row);
            card = card.child(header);

            // Sub-row: tickets, leg bets, finish cards left
            let mut meta_row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .text_size(px(10.))
                .text_color(hsla(art::CREAM, 0.72))
                .child(format!("🎟{}", pl.pyramid_tickets))
                .child(format!("🏆{}/5", pl.race_cards_left));

            for lb in &pl.leg_bets {
                meta_row = meta_row.child(
                    div()
                        .px(px(4.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(rgb(logic::camel_css_hex(lb.camel_id)))
                        .text_color(rgb(if lb.camel_id == CamelColor::Yellow {
                            0x1E140A
                        } else {
                            0xFFFFFF
                        }))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .child(format!("{}", lb.value)),
                );
            }
            card = card.child(meta_row);

            box_div = box_div.child(card);
        }

        box_div
    }

    fn render_tabletop(&self, compact: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let sway = (self.now_ms * 0.0018).sin() as f32;
        let sway2 = (self.now_ms * 0.0014 + 1.3).sin() as f32;

        let valid_spaces = if self.tray == ActionTray::DesertTile && self.can_act() {
            self.valid_tile_spaces()
        } else {
            Vec::new()
        };
        let hop_info = self.active_hop_space();
        let my_pid = self.my_active_pid();

        let mut arena = div()
            .id("tabletop-arena")
            .flex_1()
            .min_w(px(0.))
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(linear_gradient(
                160.0,
                linear_color_stop(rgb(0xE9C98E), 0.0),
                linear_color_stop(rgb(0xC6934C), 1.0),
            ))
            .border_2()
            .border_color(rgb(art::SAND_EDGE))
            .when(!compact, |d| d.h_full().overflow_y_scroll());

        // Top ambient desert palms + Move/Tile callout bar
        let callout = self
            .move_anim
            .as_ref()
            .and_then(|a| a.tile_callout.clone())
            .or_else(|| self.state.logs.first().cloned())
            .unwrap_or_else(|| "Desert Track · Spaces 1–16".to_string());

        arena = arena.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            art::paint_palm_tree(art::Pen::fit(bounds), window, sway);
                        },
                    )
                    .w(px(36.))
                    .h(px(36.))
                    .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .bg(hsla(0x21160C, 0.82))
                        .text_color(rgb(0xFEF3C7))
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .child(callout),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            art::paint_palm_tree(art::Pen::fit(bounds), window, sway2);
                        },
                    )
                    .w(px(36.))
                    .h(px(36.))
                    .flex_shrink_0(),
                ),
        );

        // 16-space Track (responsive: 4 rows of 4 on compact <900px so it NEVER overflows 390px;
        // 2 rows of 8 on desktop for spacious projected-3D camel towers!)
        let cols = if compact { 4 } else { 8 };
        let rows = TRACK_SPACES / cols;
        let tile_h = if compact { 82.0 } else { 108.0 };

        let mut track_grid = div().w_full().flex().flex_col().gap(px(5.));
        for r in 0..rows {
            let mut row_div = div().w_full().flex().flex_row().gap(px(5.));
            for c in 0..cols {
                let s = r * cols + c;
                let stack = self
                    .state
                    .stacks
                    .get(s)
                    .cloned()
                    .unwrap_or_default();
                let desert_tile = self.state.desert_tiles.get(&s).cloned();
                let is_valid = valid_spaces.contains(&s);
                let is_hop = hop_info.map(|(sp, _)| sp == s as i32).unwrap_or(false);
                let is_my_tile = desert_tile
                    .as_ref()
                    .and_then(|t| my_pid.as_deref().map(|pid| t.player_id == pid))
                    .unwrap_or(false);
                let owner_color = desert_tile
                    .as_ref()
                    .and_then(|t| {
                        self.state
                            .players
                            .iter()
                            .find(|p| p.id == t.player_id)
                            .map(|p| logic::seat_color_hex(p.seat))
                    })
                    .unwrap_or(0xF5B956);

                let space_num = (s + 1) as u8;
                let tile_side = self.tile_side;
                let can_click = is_valid || (is_my_tile && self.can_act());

                let mut cell = div()
                    .id(("track-space", s))
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(tile_h))
                    .relative()
                    .rounded(px(8.))
                    .bg(if is_hop {
                        hsla(0xFACC15, 0.42)
                    } else if is_valid {
                        hsla(0x10B981, 0.28)
                    } else {
                        hsla(art::PATH_SAND, 0.92)
                    })
                    .border_2()
                    .border_color(if is_hop {
                        hsla(0xFACC15, 1.0)
                    } else if is_valid {
                        hsla(0x10B981, 1.0)
                    } else if space_num == 16 {
                        hsla(0xDC2626, 1.0)
                    } else if space_num == 1 {
                        hsla(0x2563EB, 1.0)
                    } else {
                        hsla(art::SAND_EDGE, 0.55)
                    })
                    .when(can_click, |d| d.cursor_pointer());

                if is_valid {
                    cell = cell.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.emit(UiIntent::GameAction(Action::DesertTile {
                            space_idx: s,
                            tile_type: tile_side,
                        }));
                        this.tray = ActionTray::None;
                        cx.notify();
                    }));
                } else if is_my_tile && self.can_act() {
                    cell = cell.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.tray = ActionTray::DesertTile;
                        cx.notify();
                    }));
                }

                // Vector painted sand space + camels OR desert tile
                let dt_copy = desert_tile.clone();
                let stack_copy = stack.clone();
                cell = cell
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                art::paint_space(art::Pen::stretched(bounds), window, space_num);
                                if let Some(ref dt) = dt_copy {
                                    art::paint_spectator(
                                        art::Pen::fit(bounds),
                                        window,
                                        dt.tile_type == DesertTileType::Mirage,
                                        owner_color,
                                    );
                                }
                                if !stack_copy.is_empty() {
                                    art::paint_stack(
                                        art::Pen::stacked(bounds, stack_copy.len()),
                                        window,
                                        &stack_copy,
                                    );
                                }
                            },
                        )
                        .w_full()
                        .h_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(px(4.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(hsla(0x1E140A, 0.72))
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(if space_num == 16 {
                                0xFCA5A5
                            } else {
                                art::CREAM
                            }))
                            .child(if space_num == 16 {
                                "16 🏁".to_string()
                            } else if space_num == 1 {
                                "1 ▶".to_string()
                            } else {
                                format!("{space_num}")
                            }),
                    );

                if let Some(ref dt) = desert_tile {
                    let badge = match dt.tile_type {
                        DesertTileType::Oasis => "📣+1",
                        DesertTileType::Mirage => "👎-1",
                    };
                    cell = cell.child(
                        div()
                            .absolute()
                            .bottom(px(3.))
                            .right(px(3.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(rgb(if dt.tile_type == DesertTileType::Oasis {
                                0x059669
                            } else {
                                0xBE123C
                            }))
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFFFFFF))
                            .child(badge),
                    );
                }

                row_div = row_div.child(cell);
            }
            track_grid = track_grid.child(row_div);
        }
        arena = arena.child(track_grid);

        // Finish Runoff / Crazy Runoff banner if any camel crossed finish/start
        let fin_camels: Vec<CamelId> = self
            .state
            .finish_runoff
            .iter()
            .flatten()
            .copied()
            .collect();
        let crz_camels: Vec<CamelId> = self
            .state
            .crazy_runoff
            .iter()
            .flatten()
            .copied()
            .collect();
        if !fin_camels.is_empty() || !crz_camels.is_empty() {
            let mut runoff = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .bg(hsla(0x1E140A, 0.82))
                .text_size(px(11.));
            if !fin_camels.is_empty() {
                let names: Vec<&str> = fin_camels.iter().map(|c| c.name()).collect();
                runoff = runoff.child(
                    div()
                        .text_color(rgb(0xFACC15))
                        .font_weight(FontWeight::BOLD)
                        .child(format!("🏁 Past Finish: {}", names.join(", "))),
                );
            }
            if !crz_camels.is_empty() {
                let names: Vec<&str> = crz_camels.iter().map(|c| c.name()).collect();
                runoff = runoff.child(
                    div()
                        .text_color(rgb(0xFCA5A5))
                        .font_weight(FontWeight::BOLD)
                        .child(format!("↩ Reverse Runoff: {}", names.join(", "))),
                );
            }
            arena = arena.child(runoff);
        }

        // Center Pyramid, Rolled Dice Rug, Leg Bet Tents, and Finish Card Piles
        arena = arena.child(self.render_center_props(compact, cx));

        // Spotlight Ceremony overlay (Leg or Final scoring with confetti & crumbling cookie)
        if let Some(ref cer) = self.ceremony {
            if let Some(el) = self.render_ceremony_overlay(cer, cx) {
                arena = arena.child(el);
            }
        }

        arena
    }

    fn render_center_props(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let can_act = self.can_act();
        let glow = self.pyramid_shake_glow();
        let tickets_left = self.state.pyramid_tickets_left as usize;
        let rolled = self.state.rolled_dice_history.clone();

        // 1. Pyramid + Tickets + Dice Rug
        let mut pyramid_card = div()
            .id("pyramid-click")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(hsla(0x21160C, 0.85))
            .border_1()
            .border_color(if can_act {
                hsla(0xF5B956, 1.0)
            } else {
                hsla(0xF5B956, 0.25)
            })
            .when(can_act, |d| d.cursor_pointer());

        if can_act {
            pyramid_card = pyramid_card.on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                this.emit(UiIntent::GameAction(Action::Shake));
            }));
        }

        let mut dice_row = div().flex().flex_row().flex_wrap().gap(px(4.));
        if rolled.is_empty() {
            dice_row = dice_row.child(
                div()
                    .text_size(px(10.))
                    .text_color(hsla(art::CREAM, 0.5))
                    .child("No dice rolled this leg"),
            );
        } else {
            for rd in rolled {
                let hex = rd.color_hex;
                let val = rd.value;
                let crazy = rd.crazy;
                dice_row = dice_row.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            if crazy {
                                art::paint_grey_die(art::Pen::fit(bounds), window, val);
                            } else {
                                art::paint_die(art::Pen::fit(bounds), window, hex, val, false);
                            }
                        },
                    )
                    .w(px(28.))
                    .h(px(28.)),
                );
            }
        }

        pyramid_card = pyramid_card
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        art::paint_pyramid(art::Pen::fit(bounds), window, glow);
                    },
                )
                .w(px(58.))
                .h(px(58.))
                .flex_shrink_0(),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFDE68A))
                            .child(format!(
                                "Pyramid ({tickets_left}/5 🎟){}",
                                if can_act { " · Click to Shake" } else { "" }
                            )),
                    )
                    .child(dice_row),
            );

        // 2. 5 Leg Betting Tents (directly clickable!)
        let mut tents = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(5.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(hsla(0x21160C, 0.85))
            .border_1()
            .border_color(hsla(0xF5B956, 0.25));

        for (i, cid) in CamelColor::ALL.into_iter().enumerate() {
            let pile = self.state.leg_tiles.get(&cid);
            let rem = pile.map(|v| v.len()).unwrap_or(0);
            let top = pile.and_then(|v| v.first().copied());
            let hex = art::camel_color(cid);
            let clickable = can_act && top.is_some();

            let mut tent_btn = div()
                .id(("tent", i))
                .w(px(if compact { 52. } else { 58. }))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .p(px(4.))
                .rounded(px(7.))
                .bg(hsla(hex, if top.is_some() { 0.22 } else { 0.06 }))
                .border_1()
                .border_color(hsla(hex, if clickable { 0.85 } else { 0.25 }))
                .when(clickable, |d| d.cursor_pointer());

            if clickable {
                tent_btn = tent_btn.on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                    this.emit(UiIntent::GameAction(Action::LegBet { camel_id: cid }));
                }));
            }

            tent_btn = tent_btn
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            art::paint_tent(art::Pen::fit(bounds), window, hex, rem);
                        },
                    )
                    .w(px(36.))
                    .h(px(30.)),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(if top.is_some() { 0xFEF3C7 } else { 0x78716C }))
                        .child(match top {
                            Some(v) => format!("{v}💰"),
                            None => "—".to_string(),
                        }),
                );

            tents = tents.child(tent_btn);
        }

        // 3. Finish Winner / Loser Piles
        let win_count = self.state.overall_winner_bets.len();
        let lose_count = self.state.overall_loser_bets.len();
        let finish_piles = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(hsla(0x21160C, 0.85))
            .border_1()
            .border_color(hsla(0xF5B956, 0.25))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        canvas(
                            |_, _, _| {},
                            |bounds, _, window, _| {
                                art::paint_finish_card(art::Pen::fit(bounds), window, 0xF59E0B);
                            },
                        )
                        .w(px(34.))
                        .h(px(34.)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFDE68A))
                            .child(format!("🥇 {win_count}")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        canvas(
                            |_, _, _| {},
                            |bounds, _, window, _| {
                                art::paint_finish_card(art::Pen::fit(bounds), window, 0xEF4444);
                            },
                        )
                        .w(px(34.))
                        .h(px(34.)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFCA5A5))
                            .child(format!("🐢 {lose_count}")),
                    ),
            );

        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_stretch()
            .gap(px(8.))
            .child(pyramid_card)
            .child(tents)
            .child(finish_piles)
    }

    fn render_ceremony_overlay(
        &self,
        cer: &CeremonyAnim,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let elapsed = (self.now_ms - cer.started_ms).max(0.0);
        let idx = (elapsed / cer.per_slide_ms) as usize;
        let slide = cer.slides.get(idx)?;
        let phase = ((elapsed % cer.per_slide_ms) / cer.per_slide_ms) as f32;

        let (title, subtitle, positive, seat, delta_txt) = match slide {
            CeremonySlide::Leg {
                leg,
                player_name,
                seat,
                items,
                net,
            } => (
                format!("🏜️ Leg {leg} Spotlight · {} {player_name}", character_of(*seat).icon),
                items.join("  ·  "),
                *net >= 0,
                *seat,
                format!("{}{}💰", if *net >= 0 { "+" } else { "−" }, net.abs()),
            ),
            CeremonySlide::FinalBet {
                bet_type,
                player_name,
                seat,
                camel,
                correct,
                delta,
            } => (
                format!(
                    "🏆 {} Finish Card · {} {player_name}",
                    match bet_type {
                        BetType::Winner => "WINNER",
                        BetType::Loser => "LOSER",
                    },
                    character_of(*seat).icon
                ),
                format!(
                    "Backed {} — {}",
                    camel.name(),
                    if *correct { "NAILED IT!" } else { "Missed!" }
                ),
                *correct,
                *seat,
                format!("{}{}💰", if *delta >= 0 { "+" } else { "−" }, delta.abs()),
            ),
        };

        let ch_hex = character_of(seat).hex;
        let card = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(hsla(0x1C130A, 0.94))
            .border_2()
            .border_color(rgb(if positive { 0x34D399 } else { 0xFB7185 }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let pen = art::Pen::fit(bounds);
                        if positive {
                            art::paint_confetti(pen, window, phase);
                        } else {
                            art::paint_crumbling_cookie(pen, window, phase);
                        }
                    },
                )
                .w(px(58.))
                .h(px(58.))
                .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(ch_hex))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(art::CREAM))
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(hsla(if positive { 0x10B981 } else { 0xE11D48 }, 0.25))
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(if positive { 0x6EE7B7 } else { 0xFDA4AF }))
                            .child(delta_txt),
                    )
                    .child(
                        chip_btn("btn-skip-cer", "Skip", 0x3A2C1E, art::CREAM).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.ceremony = None;
                                cx.notify();
                            }),
                        ),
                    ),
            );

        Some(card.into_any_element())
    }

    fn render_chronicle_drawer(&self, compact: bool) -> gpui::Stateful<Div> {
        let standings = self.state.standings();
        let mut d = panel(10.)
            .id("chronicle-drawer")
            .when(!compact, |x| {
                x.w(px(260.)).flex_shrink_0().h_full().overflow_y_scroll()
            })
            .when(compact, |x| x.w_full().flex_shrink_0());

        d = d.child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(hsla(art::CREAM, 0.6))
                .child("CAMEL STANDINGS"),
        );

        let mut st_row = div().flex().flex_row().flex_wrap().gap(px(4.));
        for (i, s) in standings.iter().enumerate() {
            let col = logic::camel_css_hex(s.id);
            st_row = st_row.child(
                div()
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(hsla(col, 0.25))
                    .border_1()
                    .border_color(rgb(col))
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .child(format!("#{} {} S{}", i + 1, s.id.name(), s.space)),
            );
        }
        d = d.child(st_row);

        d = d.child(
            div()
                .mt(px(4.))
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(hsla(art::CREAM, 0.6))
                .child("DESERT CHRONICLE"),
        );

        for line in self.state.logs.iter().take(35) {
            d = d.child(
                div()
                    .text_size(px(10.))
                    .text_color(hsla(art::CREAM, 0.85))
                    .child(line.clone()),
            );
        }
        d
    }

    fn render_rules_drawer(&self, compact: bool) -> gpui::Stateful<Div> {
        let rules = [
            "• 4 actions per turn (pick 1):",
            "  1) Shake Pyramid: take 1 of 5 tickets (+1💰 at leg end) & roll 1 die (1–3).",
            "  2) Leg Bet: claim top tile (5/3/2/2). 1st pays printed, 2nd pays +1💰, 3rd+ pays −1💰.",
            "  3) Cheer / Boo Tile: place, move, or flip on empty non-adjacent S2–S16. Earn +1💰 when hit! Cheer pushes +1 on top; Boo slips −1 UNDERNEATH.",
            "  4) Finish Bet: secret Winner or Loser card (5 cards; duplicates allowed!). Correct pays 8/5/3/2/1; wrong pays −1💰.",
            "• Grey Die: moves Black/White counter-clockwise. If 1 crazy camel carries a racing camel, it moves; if stacked together, top moves.",
            "• Race ends when a camel crosses S16 OR a crazy camel crosses past S1.",
        ];
        let mut d = panel(10.)
            .id("rules-drawer")
            .when(!compact, |x| {
                x.w(px(260.)).flex_shrink_0().h_full().overflow_y_scroll()
            })
            .when(compact, |x| x.w_full().flex_shrink_0())
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xF5C469))
                    .child("📖 CAMEL UP 2ND ED RULES"),
            );
        for line in rules {
            d = d.child(
                div()
                    .text_size(px(11.))
                    .text_color(hsla(art::CREAM, 0.88))
                    .child(line),
            );
        }
        d
    }

    fn render_replay_inspector(&self, rep: &ReplayHudState, compact: bool) -> gpui::Stateful<Div> {
        panel(10.)
            .id("replay-inspector")
            .when(!compact, |x| {
                x.w(px(280.)).flex_shrink_0().h_full().overflow_y_scroll()
            })
            .when(compact, |x| x.w_full().flex_shrink_0())
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xF5C469))
                    .child(format!(
                        "📋 Event #{} · {}",
                        rep.seq,
                        if rep.event_type.is_empty() {
                            "—"
                        } else {
                            &rep.event_type
                        }
                    )),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(hsla(art::CREAM, 0.7))
                    .child(format!(
                        "Actor: {} · Checkpoints: {}",
                        rep.event_actor,
                        rep.checkpoints.len()
                    )),
            )
            .child(
                div()
                    .p(px(6.))
                    .rounded(px(6.))
                    .bg(hsla(0x0E0905, 0.85))
                    .text_size(px(10.))
                    .text_color(rgb(0xCBD5E1))
                    .child(rep.event_payload_pretty.clone()),
            )
    }

    fn render_bottom_bar(&self, _compact: bool, cx: &mut Context<Self>) -> Div {
        if let Some(ref rep) = self.replay {
            return self.render_replay_scrubber(rep, cx);
        }

        let mut dock = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .bg(hsla(0x160F09, 0.96))
            .border_t_1()
            .border_color(hsla(0xF5B956, 0.28));

        // Turn Banner + Live Countdown
        let turn_text = if self.state.phase == Phase::Finished {
            if let Some(ref fs) = self.state.final_standings {
                let winners: Vec<&str> = fs
                    .iter()
                    .filter(|r| r.rank == 1)
                    .map(|r| r.name.as_str())
                    .collect();
                let coins = fs.first().map(|r| r.coins).unwrap_or(0);
                if winners.len() > 1 {
                    format!("🏆 Tie! {} share victory ({coins}💰)", winners.join(" & "))
                } else if let Some(w) = winners.first() {
                    format!("🏆 {w} wins the Camel Cup ({coins}💰)!")
                } else {
                    "🏆 Race Finished!".to_string()
                }
            } else {
                "🏆 Race Finished!".to_string()
            }
        } else if self.state.phase == Phase::Lobby {
            "Lobby open — waiting for host to start the race".to_string()
        } else if let Some(cur) = self.state.current_player() {
            let ch = character_of(cur.seat);
            if self.can_act() {
                format!("✨ Your turn — {} {}!", ch.icon, cur.name)
            } else if self.meta.you.spectating {
                format!("👁️ Spectating · {} {}'s turn", ch.icon, cur.name)
            } else {
                format!("⏳ {} {}'s turn", ch.icon, cur.name)
            }
        } else {
            self.status.clone()
        };

        let countdown = self.meta.turn_deadline_ms.and_then(|dl| {
            if self.state.phase != Phase::Playing || self.state.game_over {
                return None;
            }
            let rem = (dl as f64 - self.now_ms).max(0.0) as u64;
            Some(format!("⏱ {}", format_countdown(rem)))
        });

        let mut banner = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if self.can_act() {
                        0xFACC15
                    } else {
                        art::CREAM
                    }))
                    .child(turn_text),
            );

        if let Some(cd) = countdown {
            banner = banner.child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(hsla(0xF59E0B, 0.22))
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xFDE68A))
                    .child(cd),
            );
        } else {
            banner = banner.child(
                div()
                    .text_size(px(10.))
                    .text_color(hsla(art::CREAM, 0.55))
                    .child(self.status.clone()),
            );
        }
        dock = dock.child(banner);

        // Post-game dock
        if self.state.phase == Phase::Finished {
            let mut post_row = div().flex().flex_row().flex_wrap().gap(px(8.));
            if self.meta.you.is_host || self.meta.you.is_admin || self.meta.solo_mode {
                post_row = post_row.child(
                    chip_btn("btn-reset-round", "🐪 Open Table for New Round", 0xE8C060, 0x1E140A)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(UiIntent::ResetRound);
                        })),
                );
            }
            if !self.meta.solo_mode {
                post_row = post_row.child(
                    chip_btn("btn-post-admin", "🛡️ Admin Console", 0x38281A, 0xFDE68A)
                        .border_1()
                        .border_color(hsla(0xF5B956, 0.4))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(UiIntent::OpenAdmin);
                        })),
                );
            }
            return dock.child(post_row);
        }

        // Inline Single-Row Action Tray (when expanded)
        if self.can_act() {
            match self.tray {
                ActionTray::LegBet => {
                    let mut tray = div().flex().flex_row().flex_wrap().items_center().gap(px(6.));
                    for (i, cid) in CamelColor::ALL.into_iter().enumerate() {
                        if let Some(&val) = self.state.leg_tiles.get(&cid).and_then(|v| v.first()) {
                            let bg = logic::camel_css_hex(cid);
                            let fg = if cid == CamelColor::Yellow {
                                0x1E140A
                            } else {
                                0xFFFFFF
                            };
                            tray = tray.child(
                                chip_btn(("tray-leg", i), format!("{} ({val}💰)", cid.name()), bg, fg)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.emit(UiIntent::GameAction(Action::LegBet {
                                            camel_id: cid,
                                        }));
                                        this.tray = ActionTray::None;
                                        cx.notify();
                                    })),
                            );
                        }
                    }
                    dock = dock.child(tray);
                }
                ActionTray::DesertTile => {
                    let mut tray = div().flex().flex_row().flex_wrap().items_center().gap(px(6.));
                    let is_oasis = self.tile_side == DesertTileType::Oasis;
                    tray = tray
                        .child(
                            chip_btn(
                                "tile-cheer",
                                "📣 Cheer (+1)",
                                if is_oasis { 0x059669 } else { 0x2A2018 },
                                0xFFFFFF,
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.tile_side = DesertTileType::Oasis;
                                cx.notify();
                            })),
                        )
                        .child(
                            chip_btn(
                                "tile-boo",
                                "👎 Boo (−1)",
                                if !is_oasis { 0xBE123C } else { 0x2A2018 },
                                0xFFFFFF,
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.tile_side = DesertTileType::Mirage;
                                cx.notify();
                            })),
                        );

                    // One-click flip shortcut if player already placed a tile!
                    if let Some((sp, cur_type)) = self.my_placed_tile() {
                        let flipped = match cur_type {
                            DesertTileType::Oasis => DesertTileType::Mirage,
                            DesertTileType::Mirage => DesertTileType::Oasis,
                        };
                        tray = tray.child(
                            chip_btn(
                                "tile-flip",
                                format!("🔄 Flip S{}", sp + 1),
                                0xD97706,
                                0x1E140A,
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.emit(UiIntent::GameAction(Action::DesertTile {
                                    space_idx: sp,
                                    tile_type: flipped,
                                }));
                                this.tray = ActionTray::None;
                                cx.notify();
                            })),
                        );
                    }

                    let side = self.tile_side;
                    for sp in self.valid_tile_spaces() {
                        tray = tray.child(
                            div()
                                .id(("tile-sp", sp))
                                .px(px(6.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .bg(hsla(0x10B981, 0.28))
                                .border_1()
                                .border_color(rgb(0x10B981))
                                .text_size(px(10.))
                                .font_weight(FontWeight::BOLD)
                                .cursor_pointer()
                                .child(format!("S{}", sp + 1))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.emit(UiIntent::GameAction(Action::DesertTile {
                                        space_idx: sp,
                                        tile_type: side,
                                    }));
                                    this.tray = ActionTray::None;
                                    cx.notify();
                                })),
                        );
                    }
                    dock = dock.child(tray);
                }
                ActionTray::RaceBet => {
                    let cards_left = self
                        .active_player()
                        .map(|p| p.race_cards_left)
                        .unwrap_or(0);
                    let is_win = self.bet_type == BetType::Winner;
                    let mut tray = div().flex().flex_row().flex_wrap().items_center().gap(px(6.));
                    tray = tray
                        .child(
                            chip_btn(
                                "rb-win",
                                "🥇 Winner",
                                if is_win { 0xD97706 } else { 0x2A2018 },
                                0xFFFFFF,
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.bet_type = BetType::Winner;
                                cx.notify();
                            })),
                        )
                        .child(
                            chip_btn(
                                "rb-lose",
                                "🐢 Loser",
                                if !is_win { 0xBE123C } else { 0x2A2018 },
                                0xFFFFFF,
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.bet_type = BetType::Loser;
                                cx.notify();
                            })),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(hsla(art::CREAM, 0.7))
                                .child(format!("{cards_left}/5 left (duplicates ok)")),
                        );

                    if cards_left > 0 {
                        let bt = self.bet_type;
                        for (i, cid) in CamelColor::ALL.into_iter().enumerate() {
                            let bg = logic::camel_css_hex(cid);
                            let fg = if cid == CamelColor::Yellow {
                                0x1E140A
                            } else {
                                0xFFFFFF
                            };
                            tray = tray.child(
                                chip_btn(("rb-cam", i), cid.name(), bg, fg).on_click(
                                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.emit(UiIntent::GameAction(Action::RaceBet {
                                            camel_id: cid,
                                            bet_type: bt,
                                        }));
                                        this.tray = ActionTray::None;
                                        cx.notify();
                                    }),
                                ),
                            );
                        }
                    }
                    dock = dock.child(tray);
                }
                ActionTray::None => {}
            }
        }

        // 4 Main Gameplay Buttons
        if self.state.phase == Phase::Playing {
            let enabled = self.can_act();
            let tile_lbl = match self.my_placed_tile() {
                Some((sp, _)) => format!("📣 Move Tile S{}", sp + 1),
                None => "📣 Cheer / Boo".to_string(),
            };
            let mut row = div().flex().flex_row().flex_wrap().gap(px(6.));

            let shake = chip_btn(
                "dock-shake",
                "🎲 Shake (+1🎟)",
                if enabled { 0xE8C060 } else { 0x33271D },
                if enabled { 0x1E140A } else { 0x7A6A58 },
            );
            let shake = if enabled {
                shake.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.tray = ActionTray::None;
                    this.emit(UiIntent::GameAction(Action::Shake));
                    cx.notify();
                }))
            } else {
                shake
            };

            let leg_btn = chip_btn(
                "dock-leg",
                "🎟️ Leg Bet",
                if !enabled {
                    0x33271D
                } else if self.tray == ActionTray::LegBet {
                    0x2563EB
                } else {
                    0x3A2C1E
                },
                if enabled { 0xFEF3C7 } else { 0x7A6A58 },
            );
            let leg_btn = if enabled {
                leg_btn.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.tray = if this.tray == ActionTray::LegBet {
                        ActionTray::None
                    } else {
                        ActionTray::LegBet
                    };
                    cx.notify();
                }))
            } else {
                leg_btn
            };

            let tile_btn = chip_btn(
                "dock-tile",
                tile_lbl,
                if !enabled {
                    0x33271D
                } else if self.tray == ActionTray::DesertTile {
                    0x059669
                } else {
                    0x3A2C1E
                },
                if enabled { 0xFEF3C7 } else { 0x7A6A58 },
            );
            let tile_btn = if enabled {
                tile_btn.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.tray = if this.tray == ActionTray::DesertTile {
                        ActionTray::None
                    } else {
                        ActionTray::DesertTile
                    };
                    cx.notify();
                }))
            } else {
                tile_btn
            };

            let race_btn = chip_btn(
                "dock-race",
                "🏆 Finish Bet",
                if !enabled {
                    0x33271D
                } else if self.tray == ActionTray::RaceBet {
                    0x9333EA
                } else {
                    0x3A2C1E
                },
                if enabled { 0xFEF3C7 } else { 0x7A6A58 },
            );
            let race_btn = if enabled {
                race_btn.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.tray = if this.tray == ActionTray::RaceBet {
                        ActionTray::None
                    } else {
                        ActionTray::RaceBet
                    };
                    cx.notify();
                }))
            } else {
                race_btn
            };

            row = row.child(shake).child(leg_btn).child(tile_btn).child(race_btn);
            dock = dock.child(row);
        }

        dock
    }

    fn render_replay_scrubber(&self, rep: &ReplayHudState, cx: &mut Context<Self>) -> Div {
        let first = rep.pruned_before.max(rep.first_seq).max(1);
        let last = rep.last_seq.max(first);
        let pct = if last > first {
            ((rep.seq.saturating_sub(first)) as f32 / (last - first) as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let mut bar = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .bg(hsla(0x160F09, 0.96))
            .border_t_1()
            .border_color(hsla(0xF5B956, 0.35));

        bar = bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xFDE68A))
                        .child(format!(
                            "🎞️ Seq {} / {} · {}",
                            rep.seq, rep.last_seq, rep.event_type
                        )),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(hsla(art::CREAM, 0.65))
                        .child(format!("Checkpoints: {}", rep.checkpoints.len())),
                ),
        );

        // Progress strip with clickable jump steps
        let mut ticks = div()
            .w_full()
            .h(px(14.))
            .rounded(px(7.))
            .bg(hsla(0xFFFFFF, 0.08))
            .flex()
            .flex_row()
            .overflow_hidden();
        let steps = 20usize;
        for i in 0..steps {
            let target = first + ((last - first) * (i as u64 + 1)) / (steps as u64);
            let filled = ((i as f32 + 0.5) / steps as f32) <= pct;
            ticks = ticks.child(
                div()
                    .id(("scrub-seg", i))
                    .flex_1()
                    .h_full()
                    .cursor_pointer()
                    .bg(if filled {
                        hsla(0xE8C060, 1.0)
                    } else {
                        hsla(0xFFFFFF, 0.04)
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::ReplaySeek(target));
                    })),
            );
        }
        bar = bar.child(ticks);

        // Transport buttons
        let controls = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                chip_btn("rep-start", "⏮ Start", 0x38281A, art::CREAM).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::ReplaySeek(first));
                    },
                )),
            )
            .child(
                chip_btn("rep-prev", "◀ Prev", 0x38281A, art::CREAM).on_click(cx.listener(
                    |this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::ReplayStep(-1));
                    },
                )),
            )
            .child(
                chip_btn(
                    "rep-play",
                    if rep.playing { "⏸ Pause" } else { "▶ Play" },
                    0xE8C060,
                    0x1E140A,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                    this.emit(UiIntent::ReplayPlayToggle);
                })),
            )
            .child(
                chip_btn("rep-next", "Next ▶", 0x38281A, art::CREAM).on_click(cx.listener(
                    |this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::ReplayStep(1));
                    },
                )),
            )
            .child(
                chip_btn("rep-end", "End ⏭", 0x38281A, art::CREAM).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, _| {
                        this.emit(UiIntent::ReplaySeek(last));
                    },
                )),
            );

        bar.child(controls)
    }
}
