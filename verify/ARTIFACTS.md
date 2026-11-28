# Acceptance artifacts — Camel Up end-to-end verification

Run on this host against the installed server on `http://127.0.0.1:8099`
(`camelup.service`). The unit runs the **repository** release binary and the
**repository** wasm bundle — byte-identical, so the proofs cover the committed
source, not a separately built image:

| artifact | sha256 |
|---|---|
| `/opt/camelup/camelup-server` == `target/release/camelup-server` | `32f2a6d9a010c740d79ea8d570bbed12de4bdbcd0bf7d0881f59dff48c0d9a30` |
| `/opt/camelup/dist/camelup.js` == `dist/camelup.js` | `5852050075a78ac69d9d77a35a54079f22e67e2484ccf8d43c66de1b151b7c8f` |
| `/opt/camelup/dist/camelup_bg.wasm` == `dist/camelup_bg.wasm` | `eaeb8892854776e13e7ca17ca3229f92f71bc844089c28a79554c8b64ca619d2` |

Preconditions (all green before the run):

```bash
cargo test -p camelup-core      # 20 tests (3 lib + 3 golden replay + 14 rules), 0 failed
cargo test -p camelup-server    # 37 tests (26 unit + 11 integration), 0 failed
./scripts/build-wasm.sh         # exit 0, dist/{camelup.js,camelup_bg.wasm,index.html,debug.html}
cargo build --release -p camelup-server
```

Headline results:

* full race: **33 race commands** (37 including 3 joins + start), 5 legs, 88
  events, winner `green`, loser `red`, every player's coins `>= 0`;
* ledger: `leg + final + spectator == coins − 3` for every player, and the
  literal `leg + final == coins − 3` also holds (0 spectator-tile credits);
* restart on the same `CAMELUP_DATA`: `/api/state` **byte-identical**
  (`sha256 ff65c93d47450cc2b6d9e367b86b91ed6999c372c4b44c50b501435a9163b143`);
  `/api/state` == `/api/replay` before **and** after the restart;
* hash chain: 88/88 events, `sha256(prev_hash || canonical_json) == hash`,
  verified independently with `jq` + `sha256sum`;
* browser: real board rendered at 1440×900 and 390×844, no `#fatal`, canvas
  present, wasm boot completed.

Everything below was produced by one command, `./verify/run-all.sh`
(phases 1–4), on a server whose room log is emptied between phases by moving it
aside — never deleting it (`verify/reset-room.sh`).

## Scripts

| file | description | command that produced it / how it runs |
|---|---|---|
| `verify/run-all.sh` | drives all four phases and writes everything under `verify/outputs/` | `./verify/run-all.sh` |
| `verify/token-gate.sh` | asserts the whole token matrix (401s, 302 + cookie flags, cookie-only 200s, wasm MIME, command event fields, chain check); prints the token/cookie as `***` | `./verify/token-gate.sh` |
| `verify/check-chain.sh` | re-computes the hash chain with only `jq` + `sha256sum` | `./verify/check-chain.sh events.json` |
| `verify/full-race.sh` | 3 joins → start → legal commands until `finished`; command-count, winner, coins, ledger and restart-replay assertions | `OUTDIR=… RESTART_CMD=… SPECTATORS=1 ./verify/full-race.sh` |
| `verify/browser.mjs` | Playwright/Chromium: loads through the token gate, waits for the canvas, screenshots both viewports, writes `console.log` | `node verify/browser.mjs` |
| `verify/restart-8099.sh` | SIGTERM to the listener on 8099 and wait for systemd's `Restart=always` replacement; used as `RESTART_CMD` | `./verify/restart-8099.sh` |
| `verify/reset-room.sh` | moves `$CAMELUP_DATA/rooms/<room>.jsonl` aside (`<room>.jsonl.<epoch>`) so the next phase starts from an empty lobby | `./verify/reset-room.sh` |
| `verify/serve.sh` | optional local harness (`start/stop/restart/status/reset`) for a server on a free 8099; not used by `run-all.sh` here because the installed unit owns the port | `./verify/serve.sh status` |

`verify/restart-replay.sh`, `verify/final-state.json` and `verify/screens/*.png`
are pre-existing assets from the server and web-client cards, kept for history.

## Logs and captured output

| file | description | command that produced it |
|---|---|---|
| `verify/outputs/token-gate.log` | full token-gate transcript, all PASS, `Set-Cookie: ***; HttpOnly; SameSite=Strict; Secure; Path=/`, 401→302→200 sequence | `./verify/token-gate.sh \| tee verify/outputs/token-gate.log` |
| `verify/outputs/gate-room.jsonl` | the one-event room log written by the gate proof (`join probe-gate`, seq 1, genesis prev_hash) | `cp /var/lib/camelup/rooms/camelup.jsonl verify/outputs/gate-room.jsonl` |
| `verify/outputs/full-race.log` | full-race transcript: joins/start, leg transitions, 33 race commands, winner/coins, ledger table, chain check, restart replay equality | `OUTDIR=verify/outputs/race RESTART_CMD=$PWD/verify/restart-8099.sh SPECTATORS=1 ./verify/full-race.sh \| tee verify/outputs/full-race.log` |
| `verify/outputs/full-race-nospectators.log` | second race with `SPECTATORS=0`: 29 race commands, 86 events, literal `leg+final == coins-3` PASS | `OUTDIR=verify/outputs/race-nospectators SPECTATORS=0 ./verify/full-race.sh \| tee …` |
| `verify/outputs/browser.log` | screenshot run: canvas sizes, `#fatal` absent, boot completed, console error count | `node verify/browser.mjs \| tee verify/outputs/browser.log` |
| `verify/outputs/server.log` | `journalctl -u camelup` tail covering the restarts and command appends; token never appears (URIs log `token=***`) | `journalctl -u camelup --no-pager -n 400 > verify/outputs/server.log` |

## Race evidence (`verify/outputs/race/`)

| file | description | command that produced it |
|---|---|---|
| `events.json` | `GET /api/events?since=0` for the finished race: 88 hash-chained lines | `curl -s -b "$JAR" "$BASE/api/events?since=0" > …/events.json` |
| `final-state-response.json` | raw `GET /api/state` response after the race | `curl -s -b "$JAR" "$BASE/api/state?room=camelup" > …` |
| `final-state.json` | canonical (`jq -S .state`) final state | `jq -S '.state' final-state-response.json > …` |
| `state-before-restart.json` | `/api/state` snapshot taken immediately before the restart | `curl -s -b "$JAR" "$BASE/api/state?room=camelup" > …` |
| `state-after-restart.json` | `/api/state` from the new process on the same `CAMELUP_DATA` (byte-identical to the above) | `curl -s -b "$JAR" "$BASE/api/state?room=camelup" > …` |
| `replay-before-restart.json` | `/api/replay` before the restart (disk re-fold) | `curl -s -b "$JAR" "$BASE/api/replay?room=camelup" > …` |
| `replay-after-restart.json` | `/api/replay` after the restart; `.state` equals the live state | `curl -s -b "$JAR" "$BASE/api/replay?room=camelup" > …` |
| `room.jsonl` | copy of the durable room log the race wrote | `cp /var/lib/camelup/rooms/camelup.jsonl verify/outputs/race/room.jsonl` |

`verify/outputs/race-nospectators/` holds the same set (minus the restart
snapshots) for the spectator-free race.

## Browser evidence

| file | description | command that produced it |
|---|---|---|
| `verify/board-1440x900.png` | 1440×900 headless Chromium screenshot of the finished race: track, camels, standings, dice pyramid, tents, players, event log (`RACE OVER`, Green wins / Red loses) — sha256 `75de200651429a2e748aac9293fab82e7e48281622ad1a7b67a2691c159ac6cf` | `node verify/browser.mjs` |
| `verify/board-390x844.png` | 390×844 mobile screenshot: real board, track/camels/standings/tents; the track and standings strip are horizontally clipped at the right edge (known `crates/ui` layout issue) — sha256 `b284f99488b4c39b9b79fcb00c3486af9ec378fb76f941ba8525a3490bde294e` | `node verify/browser.mjs` |
| `verify/console.log` | every console message, page error, failed request and HTTP ≥400 response from both loads; one expected `404` for `/favicon.ico` (not shipped), WebGPU→WebGL2 fallback notes, no page errors | `node verify/browser.mjs` (written by the script) |

## Repository docs

| file | description |
|---|---|
| `README.md` | what it is, build/test/run, token setup (file / `CAMELUP_TOKEN`, fail-closed), event log + hash chain, replay, API summary, known limitations |

## Notes / deviations

* The installed unit owns 127.0.0.1:8099 and stopping/starting units is not
  available to this worker; the restart proof therefore sends SIGTERM to the
  listener and relies on the unit's `Restart=always` (2 s) to bring up the new
  process on the same `CAMELUP_DATA`. No unit file or data file was deleted.
* To keep each phase honest the room log is moved aside between phases; the
  copies live in `verify/outputs/gate-room.jsonl` and
  `verify/outputs/race/room.jsonl`.
* `token-gate.sh` must run against a lobby-state room: its POST is a `join`.
* The token is read from `~/.hermes/credentials/camelup-token` and never printed;
  `grep` for it across `verify/` returns 0 matches.
* Observation for the coordinator: `main` carries only the 20-test core suite
  from `db04907`; branch `wt/t_bf0cd2f8` still holds the extra
  `tests/validation.rs` (14 tests) + `tests/apply_total.rs` (3) and the 23-test
  `rules.rs` (46 total) but was never merged. The precondition is green either
  way; this is reported, not patched, per the card's rules.
