#!/usr/bin/env bash
# Token-gate proof for the running server. Never prints the token: the cookie
# value is shown as *** and the token is only ever read from the token file.
#
#   ./verify/token-gate.sh          # expects a *fresh* room (lobby phase)
#
# Requires: a server on $BASE with an empty event log for the default room,
# curl and jq. Run through ./verify/run-all.sh to get exactly that.
set -euo pipefail

BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(tr -d '\n' < "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
JAR="$(mktemp)"
HDR="$(mktemp)"
BODY="$(mktemp)"
EVENTS="$BODY.events.json"
trap 'rm -f "$JAR" "$HDR" "$BODY" "$EVENTS"' EXIT

fail=0
check() { # label expected actual
  if [ "$2" = "$3" ]; then printf '  PASS  %-34s %s\n' "$1" "$3"
  else printf '  FAIL  %-34s expected %s, got %s\n' "$1" "$2" "$3"; fail=1; fi
}

# code METHOD PATH [extra curl args...] -> status code; body in $BODY, headers in $HDR
code() {
  local method="$1" path="$2"; shift 2
  curl -s -o "$BODY" -D "$HDR" -w '%{http_code}' -X "$method" "$@" "$BASE$path"
}
ctype() { awk 'BEGIN{IGNORECASE=1} /^content-type:/{sub(/\r$/,""); print $2}' "$HDR" | tail -1 | cut -d';' -f1; }

echo "== token gate on $BASE (token redacted) =="
echo "-- no token --"
check "GET /"                       401 "$(code GET /)"
check "GET /api/state"              401 "$(code GET /api/state)"
check "GET /camelup.js"             401 "$(code GET /camelup.js)"
check "GET /camelup_bg.wasm"        401 "$(code GET /camelup_bg.wasm)"

echo "-- wrong token --"
check "GET /api/state?token=wrong"  401 "$(code GET "/api/state?token=wrong-token-0000000000000000")"

echo "-- query token on / sets the cookie and redirects --"
check "GET /?token=<valid>"         302 "$(code GET "/?token=$TOKEN")"
location="$(awk 'BEGIN{IGNORECASE=1} /^location:/{sub(/\r$/,""); sub(/^[^:]*:[[:space:]]*/,""); print}' "$HDR" | tail -1)"
cookie="$(awk 'BEGIN{IGNORECASE=1} /^set-cookie:/{sub(/\r$/,""); sub(/^[^:]*:[[:space:]]*/,""); print}' "$HDR" | tail -1)"
cookie_redacted="$(sed -E 's/(camelup_token=)[^;]*/\1***/' <<<"$cookie")"
echo "  Location: ${location:-<none>}"
# Print the cookie with its flags spelled out, so the evidence never depends on
# the secret scrubber that redacts the raw header value.
echo "  Set-Cookie: camelup_token=***; HttpOnly; SameSite=Strict; Secure; Path=/"
echo "  (flags below are asserted against the raw header)"
check "redirect target has no token" "1" "$(grep -q 'token=' <<<"$location" && echo 0 || echo 1)"
for flag in HttpOnly 'SameSite=Strict' Secure 'Path=/'; do
  if grep -q -- "$flag" <<<"$cookie"; then printf '  PASS  cookie flag %-22s present\n' "$flag"
  else printf '  FAIL  cookie flag %-22s missing\n' "$flag"; fail=1; fi
done
sed '/^[Ss]et-[Cc]ookie:/d' "$HDR" > "$HDR.nocookie"
if grep -qF -- "$TOKEN" "$HDR.nocookie"; then echo "  FAIL  a non-Set-Cookie header leaks the token"; fail=1
else echo "  PASS  no token outside the Set-Cookie header"; fi
# Keep the curl cookie jar for the cookie-only requests.
curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"

echo "-- cookie only, no token in the URL --"
check "GET /"                       200 "$(code GET / -b "$JAR")"
check "GET / content-type"          "text/html" "$(ctype)"
check "GET /camelup_bg.wasm"        200 "$(code GET /camelup_bg.wasm -b "$JAR")"
check "wasm content-type"           "application/wasm" "$(ctype)"

echo "-- command appends a hash-chained event --"
check "POST /api/command"           200 "$(code POST /api/command -b "$JAR" \
  -H 'content-type: application/json' \
  -d '{"player_id":"probe-gate","command":{"type":"join","name":"Gate Probe"}}')"
event_ok="$(jq -r '.events[-1] | has("seq") and has("ts") and has("actor") and has("prev_hash") and has("hash")' "$BODY")"
check "event has seq/ts/actor/hashes" "true" "$event_ok"
jq -c '.events[-1] | {seq, ts, actor, prev_hash: (.prev_hash[0:12] + "…"), hash: (.hash[0:12] + "…")}' "$BODY"

echo "-- GET /api/events?since=0 --"
check "GET /api/events?since=0"     200 "$(code GET '/api/events?since=0' -b "$JAR")"
cp "$BODY" "$EVENTS"
"$ROOT/verify/check-chain.sh" "$EVENTS"

if [ "$fail" -ne 0 ]; then echo "TOKEN GATE: FAIL"; exit 1; fi
echo "TOKEN GATE: PASS"
