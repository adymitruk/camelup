# HTTP API contract (server ⇄ wasm client)

Everything is served from one origin by `camelup-server` (axum). No CORS.
Default bind: `127.0.0.1:8099`. Behind nginx the public URL is
`https://apps.dymitruk.com/camelup/` with the `/camelup` prefix stripped by
`proxy_pass http://127.0.0.1:8099/`.

## Token gate (fail closed)

* Token source at boot, in order: `CAMELUP_TOKEN` env var, then
  `$CAMELUP_TOKEN_FILE` (default `~/.hermes/credentials/camelup-token`).
  If neither exists or the value is shorter than 16 bytes → **exit(1)** with a
  clear message. Never log the token; redact `token=` from any URL in logs.
* Accepted on every request as `?token=<t>` **or** cookie `camelup_token=<t>`.
  Compare with `subtle::ConstantTimeEq`.
* Missing/invalid → `401` for every route, including `/health`, static assets,
  API and SSE. Error body: `{"error":"unauthorized"}` (JSON) or `unauthorized`
  (text) — never leak state.
* `?token=` hit on any route that returns HTML (i.e. `/`):
  `Set-Cookie: camelup_token=<t>; HttpOnly; SameSite=Strict; Secure; Path=/; Max-Age=2592000`
  then `302` to the same path+query **without** `token`. API/SSE requests with
  `?token=` are answered directly (no redirect) so scripts stay simple.

## Event store

* One file per room: `$CAMELUP_DATA/rooms/<room>.jsonl` (default
  `$CAMELUP_DATA=/var/lib/camelup`). `O_APPEND` writes, one JSON object per line,
  `fsync` after each append. Never rewritten, never compacted.
* Line shape:

```json
{"seq":1,"ts":1795858000000,"actor":"p1","prev_hash":"00…00","hash":"…","event":{"type":"player_joined","player_id":"p1","name":"Ada"}}
```

* `hash = sha256(prev_hash || canonical_json({"seq","ts","actor","event"}))`,
  lowercase hex. First line's `prev_hash` is 64 zeros. `GET /api/events`
  exposes the chain so a client can verify it.
* Boot replays every room log → in-memory `State`. Nothing else is durable truth.

## Routes

All query strings also accept `room=<id>`; default room is `camelup`.

| Method | Path | Body / params | Response |
|---|---|---|---|
| GET | `/` | — | `index.html` (wasm glue references `./camelup.js`) |
| GET | `/camelup.js`, `/camelup_bg.wasm` | — | static bundle, correct MIME |
| GET | `/api/state` | `room` | `{"room","seq","state"}` |
| GET | `/api/events` | `room`,`since` (default 0) | `{"room","events":[StoredEvent…],"state"}` |
| GET | `/api/stream` | `room`,`since` | SSE, see below |
| POST | `/api/command` | `{"room","player_id","command":Command}` | `{"events":[StoredEvent…],"state"}` |
| GET | `/api/health` | — | `{"ok":true}` (token required) |
| GET | `/api/replay` | `room` | `{"seq","state","verified":true}` — re-folds the log from disk and reports state |

`StoredEvent` = the JSONL line shape above.

Status codes for `POST /api/command`: `200` accepted; `400` malformed JSON;
`409` rule violation (`{"error":"…"}`); `401` bad token; `404` unknown room file
when `room` is not the default room and no log exists yet (default room is
created on first command).

### Command envelope

```json
{"room":"camelup","player_id":"p-abc","command":{"type":"take_leg_ticket","color":"blue"}}
```

`player_id` must match the `actor` that will be written to the log. The server
fills any randomness (`start.racing_dice`, `start.crazy_dice`,
`take_pyramid_ticket.die`/`value`) after validating that the player may act:
clients only ever send `{"type":"take_pyramid_ticket"}` and
`{"type":"start"}`, and the server overwrites the random fields.

### SSE

```
event: hello
data: {"seq":12}

event: event
data: {"seq":13,"ts":…,"actor":…,"prev_hash":…,"hash":…,"event":{…}}

: keep-alive
```

`since` replays stored events first, then live ones. Server sends a `: keep-alive`
comment every 15 s. Client reconnects with `last-seen seq`.

## Client rules

* Client never mutates state locally. It renders `state` from `/api/state` plus
  events folded with `camelup_core::apply`.
* `player_id` is a random 16-byte hex id kept in `localStorage`; the player name
  is chosen in the lobby.
* All requests send `credentials: "same-origin"` (cookie) — no token in the URL
  after the initial redirect.
