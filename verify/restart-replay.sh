#!/usr/bin/env bash
# Prove that the event log is the only durable truth: snapshot the live state,
# restart the server process on the same data dir, and compare.
#
# Works against a local server (BASE) or the public HTTPS URL.
set -euo pipefail

BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(cat "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
ROOM="${ROOM:-camelup}"
RESTART="${RESTART:-none}"   # "systemd" to restart camelup.service, else no restart

JAR="$(mktemp)"; trap 'rm -f "$JAR"' EXIT
curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"

snap() {
  curl -s -b "$JAR" "$BASE/api/state?room=$ROOM"  | jq -S '.state' > "$1"
  curl -s -b "$JAR" "$BASE/api/replay?room=$ROOM" | jq -S '.state' > "$2"
}

snap /tmp/restart-before-state.json /tmp/restart-before-replay.json
echo "seq before: $(curl -s -b "$JAR" "$BASE/api/state?room=$ROOM" | jq .seq)"

if [ "$RESTART" = "systemd" ]; then
  sudo systemctl restart camelup
  for _ in $(seq 1 30); do
    curl -s -o /dev/null "$BASE/api/health" && break
    sleep 0.5
  done
  curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"
fi

snap /tmp/restart-after-state.json /tmp/restart-after-replay.json

echo "live state after restart == before : $(cmp -s /tmp/restart-before-state.json /tmp/restart-after-state.json && echo IDENTICAL || echo DIFFERENT)"
echo "live state == disk replay (after)   : $(cmp -s /tmp/restart-after-state.json /tmp/restart-after-replay.json && echo IDENTICAL || echo DIFFERENT)"
echo "live state == disk replay (before)  : $(cmp -s /tmp/restart-before-state.json /tmp/restart-before-replay.json && echo IDENTICAL || echo DIFFERENT)"
md5sum /tmp/restart-*.json
