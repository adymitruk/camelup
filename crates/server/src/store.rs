//! Multi-table file-per-event hash-chained event store (100% compatible with
//! `camelup-v2` on-disk layout):
//!
//! ```text
//! <data>/tables/<tableId>/events/000001-<TYPE>-<hash12>.json
//! <data>/tables/<tableId>/snapshots/000050.json
//! <data>/tables/<tableId>/index.json
//! <data>/tables/<tableId>/state.json
//! <data>/index/tables.json
//! <data>/index/tokens.json
//! <data>/important-events/000001-<TYPE>-<hash12>.json
//! <data>/audit.log
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use camelup_core::{
    apply, canonical_json, compute_event_hash, sha256_hex, verify_stored_event, BotDifficulty,
    GameEvent, Phase, SeatKind, State, StoredEvent, GENESIS_HASH,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::now_ms;

const SEQ_WIDTH: usize = 6;
const CHECKPOINT_EVERY: u64 = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatSummary {
    pub seat: usize,
    #[serde(default)]
    pub kind: SeatKind,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_difficulty: Option<BotDifficulty>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableSummary {
    pub table_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub share_token: Option<String>,
    #[serde(default)]
    pub token_expires_at: u64,
    #[serde(default)]
    pub token_revoked: bool,
    #[serde(default)]
    pub phase: Phase,
    #[serde(default)]
    pub round: u32,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub seat_count: usize,
    #[serde(default)]
    pub ai_count: usize,
    #[serde(default = "default_timeout")]
    pub turn_timeout_sec: u32,
    #[serde(default)]
    pub bot_difficulty: BotDifficulty,
    #[serde(default)]
    pub players: Vec<String>,
    #[serde(default)]
    pub seats: Vec<SeatSummary>,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_timeout() -> u32 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenRecord {
    pub table_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundRef {
    pub round: u32,
    pub seq: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableIndex {
    #[serde(default)]
    pub table_id: String,
    #[serde(default)]
    pub first_seq: u64,
    #[serde(default)]
    pub last_seq: u64,
    #[serde(default)]
    pub checkpoints: Vec<u64>,
    #[serde(default)]
    pub rounds: Vec<RoundRef>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotFile {
    #[serde(default)]
    table_id: Option<String>,
    seq: u64,
    hash: String,
    #[serde(default)]
    last_ts: u64,
    #[serde(default)]
    updated_at: u64,
    state: State,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportantEvent {
    pub seq: u64,
    pub ts: u64,
    pub protected: bool,
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: Value,
    pub prev_hash: String,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub struct LoadedTable {
    pub state: State,
    pub seq: u64,
    pub hash: String,
    pub last_ts: u64,
    pub recent_events: Vec<StoredEvent>,
    pub gapped: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayEventSummary {
    pub seq: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
    pub ts: u64,
    pub actor: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayResult {
    pub table_id: String,
    pub seq: u64,
    pub requested_seq: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub pruned_before: u64,
    pub checkpoints: Vec<u64>,
    pub state: State,
    pub event: Option<ReplayEventSummary>,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    state: State,
    seq: u64,
    hash: String,
    last_ts: u64,
    events: Vec<StoredEvent>,
    gapped: bool,
}

pub struct Store {
    root: PathBuf,
    tables_dir: PathBuf,
    important_dir: PathBuf,
    tables_file: PathBuf,
    tokens_file: PathBuf,
    cache: Mutex<HashMap<String, CacheEntry>>,
    table_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    index_lock: Mutex<()>,
    important_lock: Mutex<()>,
}

impl Store {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let tables_dir = root.join("tables");
        let index_dir = root.join("index");
        let important_dir = root.join("important-events");
        let tables_file = index_dir.join("tables.json");
        let tokens_file = index_dir.join("tokens.json");

        fs::create_dir_all(&tables_dir).context("create tables dir")?;
        fs::create_dir_all(&index_dir).context("create index dir")?;
        fs::create_dir_all(&important_dir).context("create important-events dir")?;

        if !tables_file.exists() {
            atomic_json(&tables_file, &json!({}))?;
        }
        if !tokens_file.exists() {
            atomic_json(&tokens_file, &json!({}))?;
        }

        Ok(Store {
            root,
            tables_dir,
            important_dir,
            tables_file,
            tokens_file,
            cache: Mutex::new(HashMap::new()),
            table_locks: Mutex::new(HashMap::new()),
            index_lock: Mutex::new(()),
            important_lock: Mutex::new(()),
        })
    }

    fn lock_for(&self, table_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.table_locks.lock().unwrap();
        map.entry(table_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn table_dir(&self, table_id: &str) -> PathBuf {
        self.tables_dir.join(table_id)
    }

    fn events_dir(&self, table_id: &str) -> PathBuf {
        self.table_dir(table_id).join("events")
    }

    fn snapshots_dir(&self, table_id: &str) -> PathBuf {
        self.table_dir(table_id).join("snapshots")
    }

    fn index_file(&self, table_id: &str) -> PathBuf {
        self.table_dir(table_id).join("index.json")
    }

    pub fn validate_table_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 48
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }

    pub fn new_table_id(&self) -> String {
        let ts = now_ms();
        let b36 = base36_upper(ts);
        let tail = if b36.len() > 4 {
            &b36[b36.len() - 4..]
        } else {
            &b36
        };
        let n: u32 = rand::rng().random_range(100..999);
        format!("G-{tail}{n}")
    }

    // -----------------------------------------------------------------------
    // Global indexes
    // -----------------------------------------------------------------------

    pub fn tables(&self) -> BTreeMap<String, TableSummary> {
        fs::read_to_string(&self.tables_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn tokens(&self) -> BTreeMap<String, TokenRecord> {
        fs::read_to_string(&self.tokens_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn resolve_token(&self, token: &str) -> Option<(String, TokenRecord)> {
        let norm = token.trim().to_uppercase();
        if norm.is_empty() {
            return None;
        }
        let map = self.tokens();
        if let Some(rec) = map.get(&norm) {
            return Some((norm, rec.clone()));
        }
        for table_id in self.tables().keys() {
            if let Some(st) = self.state(table_id) {
                if st.share_token.as_deref() == Some(norm.as_str()) {
                    let rec = TokenRecord {
                        table_id: table_id.clone(),
                        label: st.label.clone(),
                        expires_at: st.token_expires_at,
                        revoked: st.token_revoked,
                        updated_at: now_ms(),
                        revoked_at: None,
                    };
                    self.index_token(&norm, rec.clone());
                    return Some((norm, rec));
                }
            }
        }
        None
    }

    pub fn index_token(&self, token: &str, mut entry: TokenRecord) {
        let norm = token.trim().to_uppercase();
        if norm.is_empty() {
            return;
        }
        let _g = self.index_lock.lock().unwrap();
        let mut map = self.tokens();
        entry.updated_at = now_ms();
        map.insert(norm, entry);
        let _ = atomic_json(&self.tokens_file, &map);
    }

    pub fn mark_table_tokens_revoked(&self, table_id: &str, keep_token: Option<&str>) {
        let _g = self.index_lock.lock().unwrap();
        let mut map = self.tokens();
        let mut changed = false;
        let now = now_ms();
        for (tok, rec) in &mut map {
            if rec.table_id == table_id && keep_token != Some(tok.as_str()) && !rec.revoked {
                rec.revoked = true;
                rec.revoked_at = Some(now);
                changed = true;
            }
        }
        if changed {
            let _ = atomic_json(&self.tokens_file, &map);
        }
    }

    fn save_table_summary(&self, table_id: &str, state: &State, seq: u64) {
        {
            let _g = self.index_lock.lock().unwrap();
            let mut tables = self.tables();
            tables.insert(
                table_id.to_string(),
                TableSummary {
                    table_id: table_id.to_string(),
                    label: state.label.clone(),
                    share_token: state.share_token.clone(),
                    token_expires_at: state.token_expires_at,
                    token_revoked: state.token_revoked,
                    phase: state.phase,
                    round: state.round,
                    seq,
                    seat_count: state.seat_count,
                    ai_count: state.ai_count,
                    turn_timeout_sec: state.turn_timeout_sec,
                    bot_difficulty: state.bot_difficulty,
                    players: state.players.iter().map(|p| p.name.clone()).collect(),
                    seats: state
                        .seats
                        .iter()
                        .map(|s| SeatSummary {
                            seat: s.seat,
                            kind: s.kind,
                            name: s.name.clone(),
                            bot_difficulty: s.bot_difficulty,
                        })
                        .collect(),
                    updated_at: now_ms(),
                },
            );
            let _ = atomic_json(&self.tables_file, &tables);
        }
        if let Some(tok) = &state.share_token {
            self.index_token(
                tok,
                TokenRecord {
                    table_id: table_id.to_string(),
                    label: state.label.clone(),
                    expires_at: state.token_expires_at,
                    revoked: state.token_revoked,
                    updated_at: now_ms(),
                    revoked_at: None,
                },
            );
        }
    }

    // -----------------------------------------------------------------------
    // Table lifecycle
    // -----------------------------------------------------------------------

    pub fn create_table(
        &self,
        table_id: Option<String>,
        label: String,
        share_token: Option<String>,
        token_expires_at: u64,
        turn_timeout_sec: u32,
        bot_difficulty: BotDifficulty,
    ) -> Result<String> {
        let id = table_id.unwrap_or_else(|| self.new_table_id());
        if !Self::validate_table_id(&id) {
            bail!("invalid table id");
        }
        fs::create_dir_all(self.events_dir(&id))?;
        self.append(
            &id,
            GameEvent::new(
                "TABLE_OPENED",
                json!({
                    "tableId": id,
                    "label": if label.is_empty() { "Camel Up Table".to_string() } else { label },
                    "shareToken": share_token,
                    "tokenExpiresAt": token_expires_at,
                    "turnTimeoutSec": turn_timeout_sec,
                    "botDifficulty": bot_difficulty,
                }),
            ),
            "system",
        )?;
        Ok(id)
    }

    pub fn remove_table(&self, table_id: &str) {
        self.cache.lock().unwrap().remove(table_id);
        let dir = self.table_dir(table_id);
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        {
            let _g = self.index_lock.lock().unwrap();
            let mut tables = self.tables();
            tables.remove(table_id);
            let _ = atomic_json(&self.tables_file, &tables);
        }
        self.mark_table_tokens_revoked(table_id, None);
    }

    // -----------------------------------------------------------------------
    // Important events (protected security/admin audit log)
    // -----------------------------------------------------------------------

    pub fn audit(&self, event_type: &str, data: Value) -> Result<ImportantEvent> {
        let _g = self.important_lock.lock().unwrap();
        fs::create_dir_all(&self.important_dir)?;
        let files = list_seq_files(&self.important_dir, 0);
        let mut prev_hash = GENESIS_HASH.to_string();
        let mut seq = 1u64;
        if let Some((last_seq, last_name)) = files.last() {
            seq = last_seq + 1;
            if let Ok(raw) = fs::read_to_string(self.important_dir.join(last_name)) {
                if let Ok(prev) = serde_json::from_str::<ImportantEvent>(&raw) {
                    if !prev.hash.is_empty() {
                        prev_hash = prev.hash;
                    }
                }
            }
        }
        let ts = now_ms();
        let ty = event_type.to_uppercase();
        let body = json!({
            "seq": seq,
            "ts": ts,
            "protected": true,
            "type": ty,
            "data": data,
        });
        let mut preimage = String::with_capacity(prev_hash.len() + 256);
        preimage.push_str(&prev_hash);
        preimage.push_str(&canonical_json(&body));
        let hash = sha256_hex(preimage.as_bytes());
        let record = ImportantEvent {
            seq,
            ts,
            protected: true,
            event_type: ty.clone(),
            data: data.clone(),
            prev_hash,
            hash: hash.clone(),
        };
        let filename = format!(
            "{:0width$}-{}-{}.json",
            seq,
            safe_type(&ty),
            &hash[..12],
            width = SEQ_WIDTH
        );
        atomic_json(&self.important_dir.join(filename), &record)?;

        // Mirror to audit.log
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("audit.log"))
        {
            let line = json!({ "seq": seq, "ts": ts, "type": ty, "data": data });
            let _ = writeln!(f, "{line}");
        }
        Ok(record)
    }

    pub fn read_important_events(&self) -> Vec<ImportantEvent> {
        let files = list_seq_files(&self.important_dir, 0);
        let mut out = Vec::with_capacity(files.len());
        for (_, name) in files {
            if let Ok(raw) = fs::read_to_string(self.important_dir.join(name)) {
                if let Ok(rec) = serde_json::from_str::<ImportantEvent>(&raw) {
                    out.push(rec);
                }
            }
        }
        out
    }

    pub fn prune_redundant_important(&self) -> usize {
        let _g = self.important_lock.lock().unwrap();
        let files = list_seq_files(&self.important_dir, 0);
        let pw_files: Vec<&String> = files
            .iter()
            .filter(|(_, name)| {
                name.contains("-ADMIN_PASSWORD_SET-") || name.contains("-ADMIN_PASSWORD_CHANGED-")
            })
            .map(|(_, name)| name)
            .collect();
        if pw_files.len() <= 1 {
            return 0;
        }
        let mut removed = 0;
        for name in &pw_files[..pw_files.len() - 1] {
            if fs::remove_file(self.important_dir.join(name)).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    // -----------------------------------------------------------------------
    // Checkpoints, index, events, projection & replay
    // -----------------------------------------------------------------------

    pub fn read_index(&self, table_id: &str) -> Option<TableIndex> {
        fs::read_to_string(self.index_file(table_id))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    fn list_checkpoints(&self, table_id: &str) -> Vec<(u64, String)> {
        let dir = self.snapshots_dir(table_id);
        let Ok(rd) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = name.strip_suffix(".json") {
                if let Ok(seq) = stem.parse::<u64>() {
                    out.push((seq, name));
                }
            }
        }
        out.sort_by_key(|(seq, _)| *seq);
        out
    }

    fn read_checkpoint(&self, table_id: &str, name: &str) -> Option<SnapshotFile> {
        let raw = fs::read_to_string(self.snapshots_dir(table_id).join(name)).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn read_events(&self, table_id: &str, since: u64, limit: Option<usize>) -> Vec<StoredEvent> {
        let dir = self.events_dir(table_id);
        let files = list_seq_files(&dir, since);
        let slice = match limit {
            Some(n) if files.len() > n => &files[files.len() - n..],
            _ => &files[..],
        };
        let mut out = Vec::with_capacity(slice.len());
        for (_, name) in slice {
            if let Ok(raw) = fs::read_to_string(dir.join(name)) {
                if let Ok(rec) = serde_json::from_str::<StoredEvent>(&raw) {
                    out.push(rec);
                }
            }
        }
        out
    }

    pub fn verify_chain(&self, table_id: &str) -> Result<u64> {
        let events = self.read_events(table_id, 0, None);
        let mut prev = GENESIS_HASH.to_string();
        let mut count = 0u64;
        for rec in &events {
            if rec.seq != count + 1 {
                bail!("gap at seq {}, expected {}", rec.seq, count + 1);
            }
            if !verify_stored_event(&prev, rec) {
                bail!("hash mismatch at seq {}", rec.seq);
            }
            prev = rec.hash.clone();
            count = rec.seq;
        }
        Ok(count)
    }

    pub fn load(&self, table_id: &str) -> Option<LoadedTable> {
        if !Self::validate_table_id(table_id) {
            return None;
        }
        let dir = self.table_dir(table_id);
        if !dir.exists() {
            return None;
        }

        let mut cache = self.cache.lock().unwrap();
        let entry = cache.entry(table_id.to_string()).or_insert_with(|| {
            let mut e = CacheEntry {
                state: State::new(),
                seq: 0,
                hash: GENESIS_HASH.to_string(),
                last_ts: 0,
                events: Vec::new(),
                gapped: false,
            };
            let state_file = dir.join("state.json");
            let mut restored = false;
            if let Ok(raw) = fs::read_to_string(&state_file) {
                if let Ok(snap) = serde_json::from_str::<SnapshotFile>(&raw) {
                    e.state = snap.state;
                    e.seq = snap.seq;
                    if !snap.hash.is_empty() {
                        e.hash = snap.hash;
                    }
                    e.last_ts = snap.last_ts;
                    restored = true;
                }
            }
            if !restored {
                let cks = self.list_checkpoints(table_id);
                if let Some((ck_seq, ck_name)) = cks.last() {
                    if let Some(snap) = self.read_checkpoint(table_id, ck_name) {
                        e.state = snap.state;
                        e.seq = if snap.seq > 0 { snap.seq } else { *ck_seq };
                        if !snap.hash.is_empty() {
                            e.hash = snap.hash;
                        }
                        e.last_ts = snap.last_ts;
                    }
                }
            }
            e.events = self.read_events(table_id, e.seq.saturating_sub(25), None);
            e
        });

        // Apply any newer event files on disk
        let ev_dir = self.events_dir(table_id);
        let tail = list_seq_files(&ev_dir, entry.seq);
        let mut expected = entry.seq + 1;
        for (_, name) in tail {
            let Ok(raw) = fs::read_to_string(ev_dir.join(&name)) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<StoredEvent>(&raw) else {
                continue;
            };
            if rec.seq <= entry.seq {
                continue;
            }
            if rec.seq != expected {
                entry.gapped = true;
                let cks = self.list_checkpoints(table_id);
                if let Some((ck_seq, ck_name)) = cks.last() {
                    if *ck_seq > entry.seq {
                        if let Some(snap) = self.read_checkpoint(table_id, ck_name) {
                            entry.state = snap.state;
                            entry.seq = if snap.seq > 0 { snap.seq } else { *ck_seq };
                            if !snap.hash.is_empty() {
                                entry.hash = snap.hash;
                            }
                            entry.last_ts = snap.last_ts;
                            expected = entry.seq + 1;
                            continue;
                        }
                    }
                }
                break;
            }
            entry.state = apply(&entry.state, &rec.event);
            entry.seq = rec.seq;
            entry.hash = rec.hash.clone();
            entry.last_ts = rec.ts;
            entry.events.push(rec);
            if entry.events.len() > 40 {
                let drop_n = entry.events.len() - 40;
                entry.events.drain(..drop_n);
            }
            expected = entry.seq + 1;
        }

        let recent_start = entry.events.len().saturating_sub(30);
        Some(LoadedTable {
            state: entry.state.clone(),
            seq: entry.seq,
            hash: entry.hash.clone(),
            last_ts: entry.last_ts,
            recent_events: entry.events[recent_start..].to_vec(),
            gapped: entry.gapped,
        })
    }

    pub fn state(&self, table_id: &str) -> Option<State> {
        self.load(table_id).map(|t| t.state)
    }

    pub fn replay_to(&self, table_id: &str, upto_seq: Option<u64>) -> Option<ReplayResult> {
        if !Self::validate_table_id(table_id) {
            return None;
        }
        let dir = self.table_dir(table_id);
        if !dir.exists() {
            return None;
        }
        let ev_dir = self.events_dir(table_id);
        let all_files = list_seq_files(&ev_dir, 0);
        let checkpoints = self.list_checkpoints(table_id);
        let loaded = self.load(table_id);
        let last_seq = loaded
            .as_ref()
            .map(|l| l.seq)
            .unwrap_or(0)
            .max(all_files.last().map(|(s, _)| *s).unwrap_or(0));
        let first_file_seq = all_files
            .first()
            .map(|(s, _)| *s)
            .or_else(|| checkpoints.first().map(|(s, _)| *s))
            .unwrap_or(0);
        let target = match upto_seq {
            None => last_seq,
            Some(v) => v.min(last_seq),
        };

        let mut state = State::new();
        let mut cur_seq = 0u64;
        let mut shown: Option<StoredEvent> = None;

        let best_ck = checkpoints.iter().rev().find(|(s, _)| *s <= target);
        if let Some((ck_seq, ck_name)) = best_ck {
            if let Some(snap) = self.read_checkpoint(table_id, ck_name) {
                state = snap.state;
                cur_seq = if snap.seq > 0 { snap.seq } else { *ck_seq };
            }
        }

        let pruned_before = if first_file_seq > 1 && best_ck.is_none() {
            first_file_seq
        } else {
            0
        };

        for (seq, name) in &all_files {
            if *seq <= cur_seq {
                if *seq == target {
                    if let Ok(raw) = fs::read_to_string(ev_dir.join(name)) {
                        shown = serde_json::from_str(&raw).ok();
                    }
                }
                continue;
            }
            if *seq > target {
                break;
            }
            let Ok(raw) = fs::read_to_string(ev_dir.join(name)) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<StoredEvent>(&raw) else {
                continue;
            };
            state = apply(&state, &rec.event);
            cur_seq = rec.seq;
            shown = Some(rec);
        }

        Some(ReplayResult {
            table_id: table_id.to_string(),
            seq: cur_seq,
            requested_seq: target,
            first_seq: first_file_seq,
            last_seq,
            pruned_before,
            checkpoints: checkpoints.into_iter().map(|(s, _)| s).collect(),
            state,
            event: shown.map(|rec| ReplayEventSummary {
                seq: rec.seq,
                event_type: rec.event.event_type,
                payload: rec.event.payload,
                ts: rec.ts,
                actor: rec.actor,
            }),
        })
    }

    pub fn append(&self, table_id: &str, event: GameEvent, actor: &str) -> Result<StoredEvent> {
        if !Self::validate_table_id(table_id) {
            bail!("invalid table id {table_id}");
        }
        let dir = self.table_dir(table_id);
        if !dir.exists() {
            bail!("unknown table {table_id}");
        }
        let events_dir = self.events_dir(table_id);
        fs::create_dir_all(&events_dir)?;

        let lock = self.lock_for(table_id);
        let _guard = lock.lock().unwrap();

        let loaded = self
            .load(table_id)
            .ok_or_else(|| anyhow::anyhow!("unknown table {table_id}"))?;
        let seq = loaded.seq + 1;
        let ts = now_ms();
        let prev_hash = loaded.hash;
        let hash = compute_event_hash(&prev_hash, seq, ts, actor, &event);
        let record = StoredEvent {
            seq,
            ts,
            actor: actor.to_string(),
            event: event.clone(),
            prev_hash,
            hash: hash.clone(),
        };

        // 1. Atomic event file write + directory fsync
        let name = format!(
            "{:0width$}-{}-{}.json",
            seq,
            safe_type(&event.event_type),
            &hash[..12],
            width = SEQ_WIDTH
        );
        atomic_json(&events_dir.join(name), &record)?;
        if let Ok(dir_file) = File::open(&events_dir) {
            let _ = dir_file.sync_all();
        }

        // 2. Project next state
        let next_state = apply(&loaded.state, &event);

        // 3. Periodic or boundary checkpoint
        let is_checkpoint = seq % CHECKPOINT_EVERY == 0
            || event.event_type == "GAME_STARTED"
            || event.event_type == "RACE_SCORED";
        if is_checkpoint {
            let snaps = self.snapshots_dir(table_id);
            fs::create_dir_all(&snaps)?;
            let snap = SnapshotFile {
                table_id: Some(table_id.to_string()),
                seq,
                hash: hash.clone(),
                last_ts: ts,
                updated_at: ts,
                state: next_state.clone(),
            };
            atomic_json(&snaps.join(format!("{seq:0SEQ_WIDTH$}.json")), &snap)?;
        }

        // 4. Update index.json, state.json, and global tables/tokens indexes
        let mut idx = self.read_index(table_id).unwrap_or_default();
        idx.table_id = table_id.to_string();
        if idx.first_seq == 0 {
            idx.first_seq = 1;
        }
        idx.last_seq = seq;
        if is_checkpoint && !idx.checkpoints.contains(&seq) {
            idx.checkpoints.push(seq);
            idx.checkpoints.sort();
        }
        if event.event_type == "GAME_STARTED" {
            idx.rounds.push(RoundRef {
                round: next_state.round,
                seq,
            });
        }
        idx.updated_at = ts;
        let _ = atomic_json(&self.index_file(table_id), &idx);

        let latest_snap = SnapshotFile {
            table_id: Some(table_id.to_string()),
            seq,
            hash: hash.clone(),
            last_ts: ts,
            updated_at: ts,
            state: next_state.clone(),
        };
        atomic_json(&dir.join("state.json"), &latest_snap)?;
        self.save_table_summary(table_id, &next_state, seq);

        // 5. ONLY AFTER disk writes succeed, update write-through cache
        {
            let mut cache = self.cache.lock().unwrap();
            let entry = cache.entry(table_id.to_string()).or_insert_with(|| CacheEntry {
                state: next_state.clone(),
                seq: 0,
                hash: GENESIS_HASH.to_string(),
                last_ts: 0,
                events: Vec::new(),
                gapped: false,
            });
            entry.state = next_state;
            entry.seq = seq;
            entry.hash = hash;
            entry.last_ts = ts;
            entry.events.push(record.clone());
            if entry.events.len() > 40 {
                let drop_n = entry.events.len() - 40;
                entry.events.drain(..drop_n);
            }
        }

        Ok(record)
    }
}

fn atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let n: u64 = rand::rng().random();
    let tmp = path.with_extension(format!("tmp-{}-{n:016x}", std::process::id()));
    let bytes = serde_json::to_vec(value)?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn seq_of_file(name: &str) -> Option<u64> {
    let (prefix, _) = name.split_once('-')?;
    prefix.parse::<u64>().ok()
}

fn list_seq_files(dir: &Path, since: u64) -> Vec<(u64, String)> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(seq) = seq_of_file(&name) {
            if seq > since {
                out.push((seq, name));
            }
        }
    }
    out.sort_by_key(|(seq, _)| *seq);
    out
}

fn safe_type(ty: &str) -> String {
    let clean: String = ty
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(48)
        .collect();
    if clean.is_empty() {
        "EVENT".to_string()
    } else {
        clean
    }
}

fn base36_upper(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    if n == 0 {
        return "0".to_string();
    }
    let mut chars = Vec::new();
    while n > 0 {
        chars.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    chars.into_iter().rev().collect()
}
