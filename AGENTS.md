# Camel Up Project Rules

## Architecture
- Pure Rust backend (`crates/core` deterministic event-sourced rules engine + AI; `crates/server` `axum` HTTP/SSE/long-poll server and file-per-event hash-chained store).
- Exact Three.js 3D tabletop frontend (`web/client-template.html`, `web/scene3d.js`, `web/client-controller.js`), assembled into `dist/index.html` via `python3 scripts/build-client.py`. Keep the 3D Three.js visual look intact.

## Event Sourcing & Backward Compatibility
- Prod and staging use separate services and separate event store directories:
  - **Prod**: `camelup.service` (`127.0.0.1:8099`, `/opt/camelup`, event store `/var/lib/camelup/tables/<tableId>/events/*.json`, URL `https://apps.dymitruk.com/camelup/`).
  - **Staging**: `camelup-staging.service` (`127.0.0.1:8101`, `/opt/camelup-staging`, event store `/var/lib/camelup-staging/tables/<tableId>/events/*.json`, URL `https://apps.dymitruk.com/staging/camelup/`).
- Production and staging retain old event versions on disk. Any event schema change or logic reading events (`crates/core`, `crates/server`, `web/`) must continue handling all old event versions and snapshots cleanly.

## Debugging & UI
- Debug and verify strictly via **persisted events on disk** and **visible information on screens / web pages**.
- Do not expose internal bot or engine implementation details in user-facing UI labels.

## Git & Deployment
- Author: `Adam Dymitruk` (`adam@eventsourcing.com`), push via SSH (`git@github.com:adymitruk/camelup.git`). Never add AI attribution or `Co-Authored-By` trailers to commit messages.
- Deploy scripts: `~/deploy/camelup/install.sh` (prod) and `~/deploy/camelup/install-staging.sh` (staging). Whenever deploying to **prod** or **staging**, tag the deployed commit (e.g. `prod-YYYY-MM-DD-<shortsha>` / `staging-YYYY-MM-DD-<shortsha>`) and push the tag via SSH.
