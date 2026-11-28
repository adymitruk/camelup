#!/usr/bin/env bash
# Public-HTTPS acceptance for the deployed Camel Up instance.
# Never prints the token: only status codes, the redacted redirect target,
# the wasm content type and the first SSE frame are emitted.
#
#   ./verify/deployed-check.sh            # https://apps.dymitruk.com/camelup
#   BASE=http://127.0.0.1:8099 ./verify/deployed-check.sh
set -uo pipefail

BASE="${BASE:-https://apps.dymitruk.com/camelup}"
TOKEN_FILE="${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}"
TOKEN="$(cat "$TOKEN_FILE")"
CJ="$(mktemp)"
fails=0
check() { # label expected actual
  local label="$1" expected="$2" actual="$3"
  if [ "$expected" = "$actual" ]; then
    printf 'PASS  %-34s %s\n' "$label" "$actual"
  else
    printf 'FAIL  %-34s got=%s want=%s\n' "$label" "$actual" "$expected"
    fails=$((fails + 1))
  fi
}

check "no token -> 401" 401 \
  "$(curl -sS -o /dev/null -w '%{http_code}' "$BASE/")"

# Redirect target with the query string stripped (it carries ?token=).
redir="$(curl -sS -o /dev/null -w '%{redirect_url}' "$BASE/?token=$TOKEN")"
check "token -> 302 to app root" "$BASE/" "${redir%%\?*}"

curl -c "$CJ" -sS -o /dev/null "$BASE/?token=$TOKEN"
check "cookie-only -> 200" 200 \
  "$(curl -b "$CJ" -sS -o /dev/null -w '%{http_code}' "$BASE/")"

check "wasm -> 200 application/wasm" "200 application/wasm" \
  "$(curl -b "$CJ" -sS "$BASE/camelup_bg.wasm" -o /dev/null -w '%{http_code} %{content_type}')"

first="$(timeout 5 curl -N -sS -b "$CJ" "$BASE/api/stream?since=0" 2>/dev/null | head -1)"
check "SSE first frame" "event: hello" "$first"

echo "----"
if [ "$fails" -eq 0 ]; then echo "DEPLOYED HTTPS: PASS ($BASE/)"; exit 0; fi
echo "DEPLOYED HTTPS: FAIL ($fails)"; exit 1
