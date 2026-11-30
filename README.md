# Camel Up — Pure Rust + GPUI WebAssembly, Multi-Table Event-Sourced Live Table

**Live:** https://apps.dymitruk.com/camelup/

A consolidated, 100% pure-Rust **Camel Up (2nd edition)** tabletop app for 2–5 players (human + strategic EV AI bots, plus offline Solo / Pass-and-Play mode). Zero Node.js, zero Three.js, zero external CDN dependencies:

| crate | what it is |
|---|---|
| `crates/core` | Pure deterministic rules engine + strategic EV Bot AI (`Action` → `validate` → `GameEvent` → `apply` → `State`), canonical JSON + SHA-256 hash chain. Zero IO, clock, or RNG. |
| `crates/server` | Authoritative `axum` server: multi-table file-per-event hash-chained store with checkpoints, `scrypt` admin auth, signed cookies, per-table invite links (`CML-XXXX-XXXX`), presence heartbeats, host migration, lazy bots & turn timers, long polling + SSE, and static WASM hosting. |
| `crates/ui` | Projected-3D GPUI board: swaying desert palms, 16-space responsive track + runoff, animated hops & Cheer/Boo callouts, end-of-leg & final scoring spotlight ceremonies (confetti & crumbling cookie), persistent scoreboard with rank-change indicators, live turn countdown, inline action trays, chronicle & rules drawers, and Admin History Replay scrubber. |
| `crates/web` | `wasm32-unknown-unknown` entry point: GPUI browser boot, pure-Rust WebAudio procedural sound FX, pure-Rust QR SVG generator (`qrcode`), offline Solo / Pass-and-Play engine, multiplayer & admin client, and text-input overlays. |

## Features

- **Multi-Table Host Admin Console**: First-run `scrypt` password setup, login with IP rate limiting (8 attempts / 10 min), create/delete tables with configurable seats (2–5), AI bots, link lifetime (TTL), and turn timer (0–600s), password rotation with session invalidation, and a protected hash-chained audit log (`important-events/`).
- **Per-Table Invitation Links & QR Pop-Up**: `?t=CML-XXXX-XXXX` invite links with large pure-Rust SVG QR codes, token rotation, and token revocation.
- **Character Picker & Live Lobby**: Live-synced seats (Explorer, Falcon, Cobra, Scribe, Pharaoh), multi-seat shared-screen pass-and-play, spectators, inline rename (lobby & in-game), seat revocation (converts to bot mid-game), Board Peek toggle, presence heartbeats (5s) with automatic host migration, and disconnected-player bot auto-play.
- **Strategic EV Bot AI**: Exact tree enumeration (`<=3` rolls left) + Monte Carlo rollouts (`4–5` rolls left), counterfactual Cheer/Boo tile placement/moving/flipping, and full-race Monte Carlo finish card sniping.
- **Non-Obscuring History Replay Scrubber**: Checkpoint-accelerated server-side replay (`/api/admin/replay?seq=`) with play/pause animation, sound FX, and event payload inspector.
- **Offline Solo & Pass-and-Play**: Runs the exact Rust rules engine & EV Bot AI locally in WASM with zero server needed.

## Build & Run

```bash
# 1. Build GPUI WASM bundle + release server binary
./scripts/build-wasm.sh
cargo build --release -p camelup-server

# 2. Run locally
CAMELUP_ADDR=127.0.0.1:8099 \
CAMELUP_DATA=~/.local/share/camelup \
CAMELUP_DIST=$PWD/dist \
CAMELUP_PASSWORD_FILE=~/.hermes/credentials/camelup-v2-admin-password \
./target/release/camelup-server
```

## Tests

```bash
cargo test --workspace
```

## Deployment

This repo is **source only**. Deployment assets live outside this repo in `~/deploy/camelup/` (`camelup.service`, `nginx-camelup.conf`, `install.sh`, `DEPLOY.md`).
