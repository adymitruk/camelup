#!/usr/bin/env bash
# Token-gate proof. Prints status codes only; never echoes the token.
set -euo pipefail

BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(cat "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
JAR="$(mktemp)"
trap 'rm -f "$JAR"' EXIT

code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }

echo "== 401 without a token =="
for path in / /index.html /camelup.js /camelup_bg.wasm /api/state /api/events /api/health; do
  printf '  %-18s %s\n' "$path" "$(code "$BASE$path")"
done
echo "== wrong token =="
printf '  %-18s %s\n' "/api/state?token=wrong" "$(code "$BASE/api/state?token=wrong-token-0000000000000000")"

echo "== query token on / sets cookie and redirects =="
curl -s -c "$JAR" -o /dev/null -D "$JAR.headers" "$BASE/?token=$TOKEN"
printf '  status: %s\n' "$(awk 'NR==1{print $2}' "$JAR.headers")"
printf '  location: %s\n' "$(awk 'tolower($1)=="location:"{print $2}' "$JAR.headers" | tr -d '\r')"
awk 'tolower($1)=="set-cookie:"{print "  cookie flags: " ($0 ~ /HttpOnly/ ? "HttpOnly " : "") ($0 ~ /SameSite=Strict/ ? "SameSite=Strict " : "") ($0 ~ /Secure/ ? "Secure" : "")}' "$JAR.headers"

echo "== cookie-only requests =="
printf '  %-18s %s %s\n' "/" "$(code -b "$JAR" "$BASE/")" "text/html"
printf '  %-18s %s %s\n' "/camelup_bg.wasm" "$(code -b "$JAR" "$BASE/camelup_bg.wasm")" "$(curl -s -b "$JAR" -o /dev/null -w '%{content_type}' "$BASE/camelup_bg.wasm")"
printf '  %-18s %s\n' "/api/health" "$(code -b "$JAR" "$BASE/api/health")"

echo "== command appends a hash-chained event =="
curl -s -b "$JAR" -H 'content-type: application/json' -X POST "$BASE/api/command" \
  -d '{"room":"camelup","player_id":"probe","command":{"type":"join","name":"Probe"}}' \
  | jq -c '.events[-1] | {seq, actor, prev_hash: (.prev_hash[0:8] + "…"), hash: (.hash[0:8] + "…"), event}'

echo "== events expose the chain =="
curl -s -b "$JAR" "$BASE/api/events?since=0" \
  | jq -c '{room, count: (.events|length), first: (.events[0]|{seq, prev_hash: (.prev_hash[0:8] + "…"), hash: (.hash[0:8] + "…")})}'

echo "== SSE handshake =="
timeout 4 curl -s -N -b "$JAR" "$BASE/api/stream?since=0" | head -3
