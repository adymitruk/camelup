# Camel Up — Rust Backend + Three.js 3D Live Table

**Live:** https://apps.dymitruk.com/camelup/

A consolidated **Camel Up (2nd edition)** live multiplayer tabletop for 2–5 players (human + strategic EV AI bots, plus offline `solo.html`), powered by a pure-Rust `axum` backend and the full Three.js 3D tabletop client.

## Architecture

| path | what it is |
|---|---|
| `crates/core` | Pure deterministic Rust rules engine + strategic EV Bot AI (`Action` → `validate` → `GameEvent` → `apply` → `State`), canonical JSON + SHA-256 hash chaining. Zero IO, clock, or RNG. |
| `crates/server` | Authoritative Rust `axum` server: multi-table file-per-event hash-chained store with checkpoints, `scrypt` admin auth, HMAC-SHA256 signed cookies, per-table invite links (`CML-XXXX-XXXX`), presence heartbeats, host migration, lazy bots & turn timers, long polling + SSE, and static hosting. |
| `web/` | Three.js 3D tabletop client (`client-template.html`, `scene3d.js`, `client-controller.js`, `solo.html`): circular sandstone track, articulated 3D camels, stepped pyramid & dice eruptions, sculpted 3D character figurines, swaying palms, per-player 3D end-of-leg & final spotlight ceremonies with confetti & crumbling cookies, Tone.js tabletop sound FX, QR code pop-up, Host Admin Console, and 3D Event History Scrubber. |
| `scripts/build-client.py` | Assembles `web/` into `dist/index.html` and `dist/solo.html`. |

## Build & Run

```bash
# 1. Build 3D web client + Rust release server
python3 scripts/build-client.py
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
