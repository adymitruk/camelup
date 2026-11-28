#!/usr/bin/env bash
# One-shot acceptance run against the server on 127.0.0.1:8099.
#
#   ./verify/run-all.sh
#
# This box runs the installed camelup.service on 8099 (Restart=always). The
# script never calls systemctl: it clears the room by moving the log aside
# (verify/reset-room.sh) and restarts the process with SIGTERM
# (verify/restart-8099.sh), letting systemd start it again on the same
# CAMELUP_DATA.
#
# Phases:
#   1  token gate + hash chain        -> verify/outputs/token-gate.log
#   2  full race + restart replay     -> verify/outputs/full-race.log, verify/outputs/race/
#   3  headless browser screenshots   -> verify/board-1440x900.png, board-390x844.png,
#                                        verify/console.log, verify/outputs/browser.log
#   4  spectator-free race            -> verify/outputs/full-race-nospectators.log
#      (proves the literal leg+final == coins-3 identity)
set -euo pipefail
set -o pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(tr -d '\n' < "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
ROOMS_DIR="${CAMELUP_ROOMS_DIR:-/var/lib/camelup/rooms}"
OUT="$HERE/outputs"
mkdir -p "$OUT"

if ! curl -sf -o /dev/null "$BASE/api/health?token=$TOKEN"; then
  echo "no healthy server on $BASE; start camelup.service first" >&2
  exit 1
fi

step() { printf '\n===== %s =====\n' "$1"; }
run() { # logfile command...
  local log="$1"; shift
  set +e
  "$@" 2>&1 | tee "$log"
  local rc=${PIPESTATUS[0]}
  set -e
  if [ "$rc" -ne 0 ]; then
    echo "phase failed (exit $rc)" >&2
    exit "$rc"
  fi
}
fresh() { # empty lobby on the same CAMELUP_DATA
  "$HERE/reset-room.sh" | sed 's/^/  /'
  "$HERE/restart-8099.sh" | sed 's/^/  /'
}

step "1/4 token gate"
fresh
run "$OUT/token-gate.log" "$HERE/token-gate.sh"
[ -f "$ROOMS_DIR/camelup.jsonl" ] && cp "$ROOMS_DIR/camelup.jsonl" "$OUT/gate-room.jsonl"

step "2/4 full race + restart replay equality"
fresh
OUTDIR="$OUT/race" RESTART_CMD="$HERE/restart-8099.sh" SPECTATORS=1 \
  run "$OUT/full-race.log" "$HERE/full-race.sh"
[ -f "$ROOMS_DIR/camelup.jsonl" ] && cp "$ROOMS_DIR/camelup.jsonl" "$OUT/race/room.jsonl"

step "3/4 browser evidence"
run "$OUT/browser.log" node "$HERE/browser.mjs"

step "4/4 spectator-free race (literal ledger identity)"
fresh
OUTDIR="$OUT/race-nospectators" SPECTATORS=0 \
  run "$OUT/full-race-nospectators.log" "$HERE/full-race.sh"
[ -f "$ROOMS_DIR/camelup.jsonl" ] && cp "$ROOMS_DIR/camelup.jsonl" "$OUT/race-nospectators/room.jsonl"

# Journal tail (best effort; needs read access to the unit's journal).
journalctl -u camelup --no-pager -n 400 > "$OUT/server.log" 2>/dev/null || true

printf '\nALL PHASES PASSED. Artifacts under %s\n' "$OUT"
ls -la "$OUT" "$OUT/race" "$OUT/race-nospectators" | sed 's/^/  /'
