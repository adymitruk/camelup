# Camel Up — Rust + GPUI, event-sourced, token-gated

**Live:** https://apps.dymitruk.com/camelup/ — add `?token=<value from ~/.hermes/credentials/camelup-token>` on the first request; the server swaps it for an `HttpOnly` cookie and redirects to the clean URL.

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
./scripts/build-wasm.sh            # -> dist/camelup.js, dist/camelup_bg.wasm, dist/index.html, debug.html
cargo build --release -p camelup-server

# 3. run
CAMELUP_DATA=~/.local/share/camelup \
CAMELUP_DIST=$PWD/dist \
CAMELUP_TOKEN_FILE=~/.hermes/credentials/camelup-token \
./target/release/camelup-server   # 127.0.0.1:8099
```

`cargo run -p camelup-server` does the same thing with the same environment
variables. On this box the app is installed as a systemd unit
(`deploy/camelup.service`, `CAMELUP_ADDR=127.0.0.1:8099`,
`CAMELUP_DATA=/var/lib/camelup`, `CAMELUP_DIST=/opt/camelup/dist`); see
`DEPLOY.md` for the install script and the nginx `/camelup/` location.

Token resolution order: `CAMELUP_TOKEN` env var, then `$CAMELUP_TOKEN_FILE`
(default `~/.hermes/credentials/camelup-token`). A missing, unreadable or
shorter-than-16-byte token is a hard `exit(1)` — there is no unauthenticated
mode. Open `http://127.0.0.1:8099/?token=<token>`; the server answers `302` to
`/` with an `HttpOnly; SameSite=Strict; Secure` cookie, so the token never stays
in the address bar. Without a valid token (`?token=` or cookie) **every** route
returns `401` — static assets, API, SSE and `/api/health` included.

## Tests

```bash
cargo test -p camelup-core     # rules edge cases + golden replay (deterministic)
cargo test -p camelup-server   # token matrix, hash chain, restart replay, SSE
./verify/run-all.sh            # end-to-end acceptance: curl gate, full race,
                               # restart replay equality, browser screenshots
```

`./verify/run-all.sh` expects a running server on `127.0.0.1:8099`; it empties
the room by moving the log aside (never deleting it), restarts the process with
SIGTERM (the unit's `Restart=always` brings it back), and writes every proof to
`verify/outputs/`. See `verify/ARTIFACTS.md` for the file-by-file inventory.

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
the chain; `verify/check-chain.sh events.json` re-checks it with nothing but
`jq` + `sha256sum`. `GET /api/replay` re-folds the log from disk so a client can
compare it with the live state.

## Replay

Replay is `camelup_core::replay(room, events)` — fold `apply` over the log. The
same function runs at boot, behind `/api/replay`, and in the tests; a test asserts
that incremental folding and a fresh replay serialise byte-identically. The
acceptance run restarts the server on the same `CAMELUP_DATA` and compares
`/api/state` byte-for-byte with the pre-restart response.

## HTTP API (summary)

All routes accept `?room=<id>`; the default room is `camelup`. Every route needs
the token (query or cookie).

| Method | Path | Purpose |
|---|---|---|
| GET | `/` | `index.html`; `?token=` sets the cookie and `302`s to the token-free URL |
| GET | `/camelup.js`, `/camelup_bg.wasm`, `/debug.html` | static wasm bundle (`application/wasm` for the binary) |
| GET | `/api/state` | `{room, seq, state}` — the folded game state |
| GET | `/api/events?since=N` | `{room, events, state}` — stored events with `prev_hash`/`hash` |
| GET | `/api/stream?since=N` | SSE: `hello`, replay, then live `event` frames + 15 s keep-alives |
| GET | `/api/replay` | `{seq, state, verified:true}` — re-folded from disk |
| POST | `/api/command` | `{room, player_id, command}` → `{events, state}`; `200`, `400`, `409` |
| GET | `/api/health` | `{ok:true}` |

Commands are tagged by `type`: `join`, `start`, `take_leg_ticket`, `place_spectator`,
`take_pyramid_ticket`, `bet_overall`. The server fills `start` dice and the
`take_pyramid_ticket` die/value itself. The full contract is `docs/API.md`.

## Layout

```
crates/core    domain + tests/fixtures
crates/server  app.rs (router, token gate), store.rs (JSONL + hash chain), sse.rs, config.rs, token.rs
crates/ui      lib.rs (board), art.rs (projected-3D pieces)
crates/web     lib.rs (GPUI wasm entry), client.rs (fetch + SSE), lobby.rs
web/           index.html boot page, debug.html event feed
deploy/        systemd unit + nginx location + install.sh
verify/        acceptance scripts, browser evidence, outputs/, ARTIFACTS.md
reference/     photos of the physical components the pieces were matched to
docs/          RULES.md (rulebook distilled), API.md (contract)
```

## Known limitations

* Betting partnerships (6+ players in the physical game) are not implemented.
* Money is a single integer per player; the bank is infinite and play is clamped
  at 0 EP, exactly like the rulebook's "you cannot drop below 0".
* Player identity is a random id in `localStorage`; there is no per-player login
  beyond the shared room token.
* GPUI's web backend tries WebGPU, then falls back to WebGL2. Headless CI needs
  `--enable-unsafe-swiftshader`; a normal desktop browser needs nothing.
* `?no_sse=1` disables the event stream — a debug aid for automated screenshots.
* At 390 px the 16-space track and the standings strip overflow to the right and
  are clipped (the rest of the page scrolls). Desktop 1440×900 is unaffected.
  This is a `crates/ui` layout issue, tracked on the board card.
* The GPUI wasm backend renders at `devicePixelRatio = 2` as a 2× zoomed board
  (gpui-pre-web limitation), so screenshots are captured at DPR 1.
* `/favicon.ico` is not shipped: browsers log one `404` console error per load.
* Spectator tiles pay their owner 1 EP mid-leg (`CamelMoved.spectator_owner`);
  those credits are not part of a `LegScored` delta, so a ledger check must add
  them explicitly (the acceptance race prints both forms).
