#!/usr/bin/env bash
# Restart the process that owns 127.0.0.1:8099 and wait until the *new* process
# answers /api/health. Used as RESTART_CMD by verify/full-race.sh.
#
# It sends SIGTERM to the listener; the installed camelup.service has
# Restart=always, so systemd starts a fresh process on the same CAMELUP_DATA.
# No systemctl call is made (and no unit file is touched).
set -euo pipefail

ADDR="${CAMELUP_ADDR:-127.0.0.1:8099}"
BASE="http://$ADDR"
TOKEN_FILE="${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}"
TOKEN="$(tr -d '\n' < "$TOKEN_FILE")"

listener() { ss -ltnp 2>/dev/null | awk -v a="$ADDR" 'index($4, a) { match($0, /pid=([0-9]+)/, m); print m[1] }'; }

old="$(listener)"
[ -n "$old" ] || { echo "none is listening on $ADDR" >&2; exit 1; }
kill -TERM "$old"

for _ in $(seq 1 200); do
  sleep 0.25
  new="$(listener)"
  [ -n "$new" ] && [ "$new" != "$old" ] || continue
  if curl -sf -o /dev/null "$BASE/api/health?token=$TOKEN"; then
    echo "restarted: pid $old -> $new"
    exit 0
  fi
done
echo "restart timed out (old pid $old)" >&2
exit 1
