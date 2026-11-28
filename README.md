# Camel Up — Rust + GPUI, event-sourced, token-gated

A playable **Camel Up (2nd edition)** for 2–8 players. The domain, the server and
the board are all Rust:

| crate | what it is |
|---|---|
| `crates/core` | pure rules engine: `Command` → `validate` → `Event` → `apply` → `State`. No IO, no clock, no RNG. |
| `crates/server` | axum server: append-only hash-chained JSONL event store, token gate, SSE, static wasm hosting. |
| `crates/ui` | GPUI board (projected-3D pieces), shared by the wasm target and a native binary. |
| `crates/web` | `wasm32-unknown-unknown` entry point + browser client (fetch + EventSource). |

**The event log is the only durable truth.** Boot replays it; the server keeps no
other state. Every dice result is chosen by the server and carried *inside* the
event payload, so a replay always produces the same state.

## Quick start

```bash
# 1. token (fail-closed: the server refuses to start without one)
mkdir -p ~/.hermes/credentials
openssl rand -hex 24 > ~/.hermes/credentials/camelup-token
chmod 600 ~/.hermes/credentials/camelup-token

# 2. build the board and the server
./scripts/build-wasm.sh            # -> dist/camelup.js, dist/camelup_bg.wasm, dist/index.html
cargo build --release -p camelup-server

# 3. run
CAMELUP_DATA=~/.local/share/camelup \
CAMELUP_STATIC=$PWD/dist \
CAMELUP_TOKEN_FILE=~/.hermes/credentials/camelup-token \
./target/release/camelup-server   # 127.0.0.1:8099
```

Open `http://127.0.0.1:8099/?token=<token>`; the server answers `302` to `/` with
an `HttpOnly; SameSite=Strict; Secure` cookie, so the token never stays in the
address bar. Without a valid token (`?token=` or cookie) **every** route returns
`401` — static assets, API, SSE and `/api/health` included.

## Tests

```bash
cargo test -p camelup-core     # rules edge cases + golden replay (deterministic)
cargo test -p camelup-server   # token matrix, hash chain, restart replay, SSE
./verify/token-gate.sh         # live curl proof (needs a running server)
./verify/full-race.sh          # plays a whole race through the HTTP API
```

The golden replay fixture lives in `crates/core/tests/fixtures/`: a 90-event log
and the exact state it folds to. Regenerate with
`CAMELUP_WRITE_FIXTURE=1 cargo test -p camelup-core --test golden_replay`.

## Event log format

One JSONL file per room (`$CAMELUP_DATA/rooms/<room>.jsonl`), append-only,
`fsync`ed, never rewritten or compacted:

```json
{"seq":7,"ts":1795858900123,"actor":"p1","prev_hash":"<64 hex>","hash":"<64 hex>","event":{"type":"die_revealed","die":{"die":"racing","color":"blue"},"value":2}}
```

`hash = sha256(prev_hash || canonical_json({seq,ts,actor,event}))`, and the first
line chains from 64 zeros — tampering with any line breaks the chain and the
server refuses to serve that room rather than guessing. `GET /api/events` exposes
the chain; `GET /api/replay` re-folds the log from disk so a client can compare
it with the live state.

## Replay

Replay is `camelup_core::replay(room, events)` — fold `apply` over the log. The
same function runs at boot, behind `/api/replay`, and in the tests; a test asserts
that incremental folding and a fresh replay serialise byte-identically.

## Layout

```
crates/core    domain + tests/fixtures
crates/server  app.rs (router, token gate), store.rs (JSONL + hash chain), sse.rs, config.rs, token.rs
crates/ui      lib.rs (board), art.rs (projected-3D pieces) when present
crates/web     lib.rs (GPUI wasm entry), client.rs (fetch + SSE)
web/           index.html boot page
deploy/        systemd unit + nginx location
verify/        curl proof, full-race script, screenshots
reference/     photos of the physical components the pieces were matched to
docs/          RULES.md (rulebook distilled), API.md (contract)
```

## Notes / limitations

* Betting partnerships (6+ players in the physical game) are not implemented.
* Money is a single integer per player; the bank is infinite and play is clamped
  at 0 EP, exactly like the rulebook's "you cannot drop below 0".
* Player identity is a random id in `localStorage`; there is no per-player login
  beyond the shared room token.
* GPUI's web backend tries WebGPU, then falls back to WebGL2. Headless CI needs
  `--enable-unsafe-swiftshader`; a normal desktop browser needs nothing.
* `?no_sse=1` disables the event stream — a debug aid so headless screenshots of
  the board terminate (the page keeps a live SSE socket open otherwise).
