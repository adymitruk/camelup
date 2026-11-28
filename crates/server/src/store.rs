//! Append-only, hash-chained JSONL event store.
//!
//! One file per room at `$CAMELUP_DATA/rooms/<room>.jsonl`. Lines are only ever
//! appended (`O_APPEND`, one JSON object per line, `fsync` after each batch) and
//! never rewritten, so the file *is* the audit trail.
//!
//! Line shape (field order below is also the serialised order):
//!
//! ```json
//! {"seq":1,"ts":1795858000000,"actor":"p1","prev_hash":"00…00","hash":"…","event":{…}}
//! ```
//!
//! `hash = sha256(prev_hash || canonical_json({seq,ts,actor,event}))`, lowercase
//! hex. `prev_hash` of the first line is 64 zeros. `canonical_json` is
//! `serde_json`'s deterministic object encoding (keys sorted, no whitespace).
//!
//! A room whose chain does not verify is marked *broken* at load time: the
//! server refuses to serve it rather than guessing at the missing history.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use camelup_core::{apply, Event, EventPayload, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{broadcast, Mutex};

/// `prev_hash` of the very first event in a room log.
pub const GENESIS_PREV_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// How many events a slow SSE subscriber may fall behind before it is told to
/// resubscribe (`RecvError::Lagged`). Lagging clients re-fetch `/api/events`.
pub const BROADCAST_CAPACITY: usize = 512;

/// Longest accepted room id; keeps file names sane.
pub const MAX_ROOM_NAME: usize = 64;

/// One durable line of a room log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEvent {
    pub seq: u64,
    pub ts: i64,
    pub actor: String,
    pub prev_hash: String,
    pub hash: String,
    pub event: EventPayload,
}

impl StoredEvent {
    /// The domain view of this line, as folded by `camelup_core::apply`.
    pub fn to_event(&self) -> Event {
        Event {
            seq: self.seq,
            ts: self.ts,
            actor: self.actor.clone(),
            payload: self.event.clone(),
        }
    }
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("unknown room: {0}")]
    RoomNotFound(String),
    #[error("invalid room name: {0:?}")]
    InvalidRoomName(String),
    #[error("room {room} log is not a valid hash chain: {reason}")]
    BrokenChain { room: String, reason: String },
    #[error("event store io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("event store json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Result of loading one room from disk.
#[derive(Debug, Clone)]
pub struct RoomLoad {
    pub events: usize,
    pub broken: Option<String>,
}

/// Room ids end up in file names, so they are restricted to an unambiguous,
/// traversal-free alphabet.
pub fn validate_room_name(name: &str) -> Result<(), StoreError> {
    let ok = !name.is_empty()
        && name.len() <= MAX_ROOM_NAME
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(StoreError::InvalidRoomName(name.to_string()))
    }
}

/// `sha256(prev_hash || canonical_json({seq,ts,actor,event}))`, lowercase hex.
pub fn event_digest(prev_hash: &str, seq: u64, ts: i64, actor: &str, event: &EventPayload) -> String {
    let canonical = serde_json::json!({
        "seq": seq,
        "ts": ts,
        "actor": actor,
        "event": event,
    });
    let bytes = serde_json::to_vec(&canonical).expect("event payload always serialises");
    let mut hasher = Sha256::new();
    hasher.update(prev_hash.as_bytes());
    hasher.update(&bytes);
    hex_lower(&hasher.finalize())
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Read a room log and verify every line before trusting it.
///
/// A missing file is an empty (valid) chain. Any parse error, sequence gap,
/// `prev_hash` mismatch or hash mismatch is a hard error — the caller then
/// refuses to serve the room.
pub fn verify_chain(path: &Path, room: &str) -> Result<Vec<StoredEvent>, StoreError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    let mut events: Vec<StoredEvent> = Vec::new();
    let mut prev = GENESIS_PREV_HASH.to_string();

    for (index, line) in BufReader::new(file).lines().enumerate() {
        let lineno = index + 1;
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let stored: StoredEvent = serde_json::from_str(&line).map_err(|err| StoreError::BrokenChain {
            room: room.to_string(),
            reason: format!("line {lineno}: malformed JSON ({err})"),
        })?;

        let expected_seq = events.len() as u64 + 1;
        if stored.seq != expected_seq {
            return Err(StoreError::BrokenChain {
                room: room.to_string(),
                reason: format!(
                    "line {lineno}: seq {} does not follow {}",
                    stored.seq,
                    expected_seq - 1
                ),
            });
        }
        if stored.prev_hash != prev {
            return Err(StoreError::BrokenChain {
                room: room.to_string(),
                reason: format!(
                    "line {lineno}: prev_hash {} does not match previous hash {prev}",
                    stored.prev_hash
                ),
            });
        }
        let digest = event_digest(
            &stored.prev_hash,
            stored.seq,
            stored.ts,
            &stored.actor,
            &stored.event,
        );
        if digest != stored.hash {
            return Err(StoreError::BrokenChain {
                room: room.to_string(),
                reason: format!(
                    "line {lineno}: stored hash {} does not match recomputed {digest}",
                    stored.hash
                ),
            });
        }

        prev = stored.hash.clone();
        events.push(stored);
    }

    Ok(events)
}

/// Fold a verified log into a state, trusting the log's own sequence numbers.
pub fn replay_state(room: &str, events: &[StoredEvent]) -> State {
    let domain: Vec<Event> = events.iter().map(StoredEvent::to_event).collect();
    let mut state = camelup_core::replay(room, &domain);
    if let Some(last) = events.last() {
        if state.seq < last.seq {
            state.seq = last.seq;
        }
    }
    state
}

/// A snapshot of one room, cheap to clone for a response body.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub room: String,
    pub events: Vec<StoredEvent>,
    pub state: State,
}

impl Snapshot {
    pub fn seq(&self) -> u64 {
        self.state.seq
    }
}

#[derive(Debug)]
pub struct RoomInner {
    pub room: String,
    pub path: PathBuf,
    pub events: Vec<StoredEvent>,
    pub state: State,
    pub broken: Option<String>,
}

impl RoomInner {
    fn last_hash(&self) -> String {
        self.events
            .last()
            .map(|event| event.hash.clone())
            .unwrap_or_else(|| GENESIS_PREV_HASH.to_string())
    }

    fn next_seq(&self) -> u64 {
        self.events.last().map(|event| event.seq + 1).unwrap_or(1)
    }

    /// Highest sequence number appended so far (0 for an empty log).
    pub fn last_seq(&self) -> u64 {
        self.events.last().map(|event| event.seq).unwrap_or(0)
    }

    /// Append one batch of payloads as chained lines.
    ///
    /// The bytes hit disk (and are `fsync`ed) before the in-memory state is
    /// advanced, so a failed write can never leave memory ahead of the log.
    /// The caller holds the room mutex, which makes validate+append atomic per
    /// room.
    pub fn append(
        &mut self,
        actor: &str,
        payloads: Vec<EventPayload>,
        ts: i64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        if let Some(reason) = &self.broken {
            return Err(StoreError::BrokenChain {
                room: self.room.clone(),
                reason: reason.clone(),
            });
        }
        if payloads.is_empty() {
            return Ok(Vec::new());
        }

        let start_seq = self.next_seq();
        let mut prev = self.last_hash();
        let mut appended = Vec::with_capacity(payloads.len());
        let mut buffer = String::new();

        for (offset, payload) in payloads.into_iter().enumerate() {
            let seq = start_seq + offset as u64;
            let hash = event_digest(&prev, seq, ts, actor, &payload);
            let stored = StoredEvent {
                seq,
                ts,
                actor: actor.to_string(),
                prev_hash: prev.clone(),
                hash: hash.clone(),
                event: payload,
            };
            prev = hash;
            buffer.push_str(&serde_json::to_string(&stored)?);
            buffer.push('\n');
            appended.push(stored);
        }

        let mut file = OpenOptions::new().append(true).create(true).open(&self.path)?;
        file.write_all(buffer.as_bytes())?;
        file.sync_data()?;

        for stored in &appended {
            apply(&mut self.state, &stored.to_event());
            if self.state.seq < stored.seq {
                self.state.seq = stored.seq;
            }
            self.events.push(stored.clone());
        }

        Ok(appended)
    }
}

/// One room: the append lock plus the live broadcast fan-out.
#[derive(Debug)]
pub struct Room {
    pub name: String,
    path: PathBuf,
    pub inner: Mutex<RoomInner>,
    pub tx: broadcast::Sender<StoredEvent>,
}

impl Room {
    fn load(name: String, path: PathBuf) -> (Self, RoomLoad) {
        let (events, state, broken) = match verify_chain(&path, &name) {
            Ok(events) => {
                let state = replay_state(&name, &events);
                (events, state, None)
            }
            Err(err) => (
                Vec::new(),
                State::new(name.clone()),
                Some(err.to_string()),
            ),
        };
        let load = RoomLoad {
            events: events.len(),
            broken: broken.clone(),
        };
        let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
        let room = Room {
            name: name.clone(),
            path: path.clone(),
            inner: Mutex::new(RoomInner {
                room: name,
                path,
                events,
                state,
                broken,
            }),
            tx,
        };
        (room, load)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Fan out freshly appended events to SSE subscribers.
    pub fn broadcast(&self, events: &[StoredEvent]) {
        for event in events {
            // A send with zero subscribers is fine.
            let _ = self.tx.send(event.clone());
        }
    }
}

/// All rooms known to this process, keyed by room id.
#[derive(Debug)]
pub struct Store {
    rooms_dir: PathBuf,
    default_room: String,
    rooms: RwLock<HashMap<String, Arc<Room>>>,
}

impl Store {
    /// Open the store rooted at `root` (`$CAMELUP_DATA`), creating
    /// `root/rooms` if needed and replaying every existing room log.
    pub fn open(root: impl AsRef<Path>, default_room: &str) -> Result<Self, StoreError> {
        validate_room_name(default_room)?;
        let rooms_dir = root.as_ref().join("rooms");
        std::fs::create_dir_all(&rooms_dir)?;
        let store = Store {
            rooms_dir,
            default_room: default_room.to_string(),
            rooms: RwLock::new(HashMap::new()),
        };
        store.load_existing()?;
        Ok(store)
    }

    fn load_existing(&self) -> Result<(), StoreError> {
        let entries = std::fs::read_dir(&self.rooms_dir)?;
        let mut rooms = self.rooms.write().expect("store lock poisoned");
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if validate_room_name(name).is_err() {
                tracing::warn!(path = %path.display(), "ignoring room log with invalid name");
                continue;
            }
            let name = name.to_string();
            let (room, load) = Room::load(name.clone(), path);
            match &load.broken {
                Some(reason) => {
                    tracing::error!(
                        room = %name,
                        "FATAL: refusing to serve room, log is not a valid hash chain: {reason}"
                    );
                }
                None => {
                    tracing::info!(room = %name, events = load.events, "replayed room");
                }
            }
            rooms.insert(name.to_string(), Arc::new(room));
        }
        Ok(())
    }

    pub fn default_room(&self) -> &str {
        &self.default_room
    }

    pub fn rooms_dir(&self) -> &Path {
        &self.rooms_dir
    }

    pub fn room_path(&self, name: &str) -> PathBuf {
        self.rooms_dir.join(format!("{name}.jsonl"))
    }

    /// Get (or lazily load) a room handle. Never creates a file on disk.
    pub fn handle(&self, name: &str) -> Result<Arc<Room>, StoreError> {
        validate_room_name(name)?;
        if let Some(room) = self.rooms.read().expect("store lock poisoned").get(name) {
            return Ok(room.clone());
        }

        let mut rooms = self.rooms.write().expect("store lock poisoned");
        if let Some(room) = rooms.get(name) {
            return Ok(room.clone());
        }
        let (room, load) = Room::load(name.to_string(), self.room_path(name));
        if let Some(reason) = &load.broken {
            tracing::error!(
                room = %name,
                "FATAL: refusing to serve room, log is not a valid hash chain: {reason}"
            );
        }
        let room = Arc::new(room);
        rooms.insert(name.to_string(), room.clone());
        Ok(room)
    }

    /// Room handle for a command. Per `docs/API.md`, a non-default room with no
    /// log yet is a 404; the default room is created by its first command.
    pub fn command_handle(&self, name: &str) -> Result<Arc<Room>, StoreError> {
        validate_room_name(name)?;
        // A room is only addressable for commands once it has a log on disk; the
        // default room is created on demand. (In-memory handles from reads do not
        // count: `/api/state` on an unknown room must not conjure one.)
        if name != self.default_room && !self.room_path(name).exists() {
            return Err(StoreError::RoomNotFound(name.to_string()));
        }
        self.handle(name)
    }

    /// Read-only snapshot of a room. Unknown rooms yield an empty state rather
    /// than an error, so a client can poll `/api/state` before the first command.
    pub async fn snapshot(&self, name: &str) -> Result<Snapshot, StoreError> {
        let room = self.handle(name)?;
        let inner = room.inner.lock().await;
        if let Some(reason) = &inner.broken {
            return Err(StoreError::BrokenChain {
                room: name.to_string(),
                reason: reason.clone(),
            });
        }
        Ok(Snapshot {
            room: name.to_string(),
            events: inner.events.clone(),
            state: inner.state.clone(),
        })
    }

    /// Re-fold a room log straight from disk, verifying the chain again.
    pub fn replay_from_disk(&self, name: &str) -> Result<Snapshot, StoreError> {
        validate_room_name(name)?;
        let events = verify_chain(&self.room_path(name), name)?;
        let state = replay_state(name, &events);
        Ok(Snapshot {
            room: name.to_string(),
            events,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use camelup_core::EventPayload;

    fn joined(player: &str, name: &str) -> EventPayload {
        EventPayload::PlayerJoined {
            player_id: player.to_string(),
            name: name.to_string(),
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path(), "camelup").expect("store");
        (dir, store)
    }

    fn append(store: &Store, payloads: Vec<EventPayload>) -> Vec<StoredEvent> {
        let room = store.handle("camelup").expect("room");
        let mut inner = room.inner.blocking_lock();
        inner.append("p1", payloads, 1_700_000_000_000).expect("append")
    }

    #[test]
    fn room_names_reject_traversal() {
        assert!(validate_room_name("camelup").is_ok());
        assert!(validate_room_name("room_2-a").is_ok());
        for bad in ["", ".", "..", "../etc/passwd", "a/b", "a b", "a.b", &"x".repeat(65)] {
            assert!(validate_room_name(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn appended_lines_form_a_valid_chain() {
        let (dir, store) = store();
        append(&store, vec![joined("p1", "Ada")]);
        append(&store, vec![joined("p2", "Bob")]);

        let path = store.room_path("camelup");
        let events = verify_chain(&path, "camelup").expect("valid chain");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[0].prev_hash, GENESIS_PREV_HASH);
        assert_eq!(events[1].prev_hash, events[0].hash);
        assert_eq!(events[1].seq, 2);

        let raw = std::fs::read_to_string(&path).expect("read log");
        assert_eq!(raw.lines().count(), 2, "one event per line");
        assert!(raw.ends_with('\n'));

        // Re-opening from the same dir replays the same chain.
        let reopened = Store::open(dir.path(), "camelup").expect("reopen");
        let snapshot = reopened.replay_from_disk("camelup").expect("replay");
        assert_eq!(snapshot.events, events);
        assert_eq!(snapshot.state.seq, 2);
    }

    #[test]
    fn tampering_with_a_line_is_detected() {
        let (dir, store) = store();
        append(&store, vec![joined("p1", "Ada")]);
        append(&store, vec![joined("p2", "Bob")]);

        let path = store.room_path("camelup");
        let raw = std::fs::read_to_string(&path).expect("read");
        let tampered = raw.replacen("\"Ada\"", "\"Eve\"", 1);
        assert_ne!(raw, tampered);
        std::fs::write(&path, tampered).expect("write tampered");

        let err = verify_chain(&path, "camelup").expect_err("tamper must be detected");
        assert!(matches!(err, StoreError::BrokenChain { .. }), "{err:?}");

        // And the store refuses to serve it after a restart.
        let reopened = Store::open(dir.path(), "camelup").expect("reopen");
        let room = reopened.handle("camelup").expect("handle");
        let inner = room.inner.blocking_lock();
        assert!(inner.broken.is_some());
        drop(inner);
        assert!(reopened.replay_from_disk("camelup").is_err());
    }

    #[test]
    fn deleted_line_breaks_the_chain() {
        let (dir, store) = store();
        append(&store, vec![joined("p1", "Ada"), joined("p2", "Bob")]);
        let path = store.room_path("camelup");
        let raw = std::fs::read_to_string(&path).expect("read");
        let mut lines: Vec<&str> = raw.lines().collect();
        lines.remove(0);
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("truncate");

        let reopened = Store::open(dir.path(), "camelup").expect("reopen");
        assert!(reopened.replay_from_disk("camelup").is_err());
    }

    #[test]
    fn unknown_room_is_empty_for_reads_but_404_for_commands() {
        let (_dir, store) = store();
        let snapshot = futures::executor::block_on(store.snapshot("elsewhere")).expect("snapshot");
        assert_eq!(snapshot.events.len(), 0);
        assert_eq!(snapshot.state.seq, 0);
        assert!(!store.room_path("elsewhere").exists());

        let err = store.command_handle("elsewhere").expect_err("404 for commands");
        assert!(matches!(err, StoreError::RoomNotFound(_)), "{err:?}");
        // The default room is created on demand.
        assert!(store.command_handle("camelup").is_ok());
    }

    #[test]
    fn digest_is_stable_and_sensitive() {
        let ev = joined("p1", "Ada");
        let a = event_digest(GENESIS_PREV_HASH, 1, 5, "p1", &ev);
        let b = event_digest(GENESIS_PREV_HASH, 1, 5, "p1", &ev);
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, event_digest(GENESIS_PREV_HASH, 2, 5, "p1", &ev));
        assert_ne!(a, event_digest(GENESIS_PREV_HASH, 1, 6, "p1", &ev));
    }
}
