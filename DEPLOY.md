# Deployment

Public URL: **https://apps.dymitruk.com/camelup/**

The box has no wildcard DNS, so `camelup.dymitruk.com` is not an option (it does
not resolve, and certbot cannot issue for it). The app is instead served under
the existing `apps.dymitruk.com` vhost — the same pattern already used for the
server-backed `/wordle/` app — with nginx proxying the prefix to the local
service. The certificate for `apps.dymitruk.com` already exists.

## Pieces

| what | where |
|---|---|
| binary | `/opt/camelup/camelup-server` |
| wasm bundle | `/opt/camelup/dist/` (`index.html`, `camelup.js`, `camelup_bg.wasm`) |
| event logs | `/var/lib/camelup/rooms/<room>.jsonl` (append-only) |
| token | `/home/ubuntu/.hermes/credentials/camelup-token` (mode 600, never committed) |
| service | `/etc/systemd/system/camelup.service` (copy of `deploy/camelup.service`) |
| nginx | `deploy/nginx-camelup.conf` inserted into `sites-enabled/apps.dymitruk.com.conf` |

### Environment (what the binary actually reads)

Set in the unit; the names come from `crates/server/src/config.rs`.

| var | value | note |
|---|---|---|
| `CAMELUP_ADDR` | `127.0.0.1:8099` | loopback only; nginx is the only front door |
| `CAMELUP_DATA` | `/var/lib/camelup` | event store root (`rooms/<room>.jsonl`) |
| `CAMELUP_DIST` | `/opt/camelup/dist` | static bundle dir — **not** `CAMELUP_STATIC`; an unknown var is ignored and the default `dist` would be resolved against `WorkingDirectory` |
| `CAMELUP_TOKEN_FILE` | `/home/ubuntu/.hermes/credentials/camelup-token` | `CAMELUP_TOKEN` (inline) takes precedence if set; with neither the server exits (fail closed) |

## Verified against the public HTTPS URL

```text
GET /camelup/                      -> 401
GET /camelup/?token=<token>        -> 302 Location: /camelup/  + Set-Cookie (HttpOnly; Secure; SameSite=Strict)
GET /camelup/          (cookie)    -> 200 text/html
GET /camelup/camelup_bg.wasm       -> 200 application/wasm
GET /camelup/api/stream?since=0    -> event: hello
GET /camelup (no trailing slash)   -> 301 /camelup/?<args>
```

Reproduce: `TOKEN=$(cat ~/.hermes/credentials/camelup-token)` then the curl
lines under *Verify*. Browser proof against the public URL:
`BASE=https://apps.dymitruk.com/camelup node verify/deployed.mjs` → writes
`verify/deployed.png` + `verify/deployed.console.log`.

## Cookie handling (why multi-path cookies are tolerated)

Browsers send **one `camelup_token` per matching `Path`**, most specific first.
An earlier deploy can leave `camelup_token` at `Path=/camelup` or
`Path=/camelup/`; that stale value arrives *before* the live `Path=/` one, and
taking only the first cookie 401s every request under the prefix.

* the gate compares **every** presented value constant-time and accepts the
  request if **any** of them matches, so a stale cookie can never shadow a valid
  one (a request with only stale/empty values is still 401);
* the `?token=` handshake answers with the live cookie at `Path=/` **and**
  `Max-Age=0` expiries for `Path=/camelup` and `Path=/camelup/`, so a browser
  carrying the stale cookie is repaired on the next visit;
* the handshake answers `HEAD` as well as `GET`, so `curl -I` shows the cookies.

```bash
TOKEN=$(cat ~/.hermes/credentials/camelup-token)
# what the browser sends once the stale cookie exists: must be 200, not 401
curl -s -o /dev/null -w '%{http_code}\n' \
     -H "Cookie: camelup_token=stale-cookie-value; camelup_token=$TOKEN" \
     https://apps.dymitruk.com/camelup/api/state          # 200
# live cookie + two expiries
curl -sS -D- -o /dev/null "https://apps.dymitruk.com/camelup/?token=$TOKEN" \
     | grep -ci '^set-cookie:'                            # 3
```

## Install / update

```bash
cd /home/ubuntu/repos/camelup
./scripts/build-wasm.sh
cargo build --release -p camelup-server

sudo install -d -o ubuntu -g ubuntu /opt/camelup
sudo rsync -a --delete dist/ /opt/camelup/dist/
sudo install -m755 target/release/camelup-server /opt/camelup/camelup-server

sudo systemctl restart camelup
curl -s -o /dev/null -w '%{http_code}\n' https://apps.dymitruk.com/camelup/   # 401
```

First-time only:

```bash
sudo install -d -o ubuntu -g ubuntu /var/lib/camelup/rooms
sudo install -m644 deploy/camelup.service /etc/systemd/system/camelup.service
sudo systemctl daemon-reload && sudo systemctl enable --now camelup
# then add the location block from deploy/nginx-camelup.conf to the apps vhost
sudo nginx -t && sudo systemctl reload nginx
```

## Verify

```bash
TOKEN=$(cat ~/.hermes/credentials/camelup-token)
curl -s -o /dev/null -w '%{http_code}\n' https://apps.dymitruk.com/camelup/            # 401
curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' \
     "https://apps.dymitruk.com/camelup/?token=$TOKEN"                                  # 302 /
curl -c /tmp/cj -b /tmp/cj -s -o /dev/null -w '%{http_code}\n' \
     "https://apps.dymitruk.com/camelup/?token=$TOKEN"                                  # 302
curl -b /tmp/cj -s -o /dev/null -w '%{http_code}\n' https://apps.dymitruk.com/camelup/  # 200
curl -b /tmp/cj -s -o /dev/null -w '%{content_type}\n' \
     https://apps.dymitruk.com/camelup/camelup_bg.wasm                                  # application/wasm
timeout 5 curl -N -b /tmp/cj https://apps.dymitruk.com/camelup/api/stream?since=0       # event: hello
```

## Operations

* logs: `journalctl -u camelup -f` (request lines redact `token=***`)
* state: `curl -b /tmp/cj https://apps.dymitruk.com/camelup/api/replay | jq .seq`
* the event files are the source of truth — back them up, never edit them.

### Data-dir discipline (important)

`/var/lib/camelup/rooms/` holds **exactly one file per room**: `camelup.jsonl`.
It is append-only. Specifically, in that directory:

* **no rotation** — do not rename it to `camelup.jsonl.<epoch>` and start a new
  one; the log *is* the state, boot replays it, and a rename silently resets the
  game;
* **no evidence copies / no second copies** — a stray `camelup.jsonl.<epoch>`
  sitting next to the real file (each starting at `seq: 1`) invites someone to
  "restore" the wrong one. Test/e2e logs belong in the repo under
  `verify/outputs/`, never here;
* **never truncate, recreate or `--delete` it** on redeploy. Restarting the
  service must be the only write path; a restart on the same `CAMELUP_DATA`
  replays the log and comes back with an identical `/api/state`;
* **one instance only** — the unit has `Restart=always`. Never run a second copy
  against `:8099` (or point a test at `/var/lib/camelup`); use a scratch dir and
  a scratch port for verification, and stop it when the test ends.

Historic e2e scratch logs that were found in the production data dir have been
moved to `verify/outputs/prod-data-scratch/` (committed as evidence).

* rollback: `sudo systemctl stop camelup`, put the previous binary/dist back,
  `sudo systemctl start camelup`. The event log stays valid across versions as
  long as the event schema does not change.

## nginx notes

`proxy_pass http://127.0.0.1:8099/;` with the trailing slash strips `/camelup`,
so the app sees `/api/...` and `/camelup.js` at the root. `proxy_buffering off`
plus a long `proxy_read_timeout` keeps SSE working through the proxy.
