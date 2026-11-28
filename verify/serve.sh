#!/usr/bin/env bash
# Local lifecycle harness for the acceptance run.
#
#   ./verify/serve.sh start|stop|restart|status|reset|tail
#
# It runs the *repository* release binary on 127.0.0.1:8099 against a scratch
# data dir, so the proofs never touch the deployed /var/lib/camelup data.
# The systemd unit (if installed) must be stopped first; this script never
# calls systemctl.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${CAMELUP_SERVER_BIN:-$ROOT/target/release/camelup-server}"
RUN="${CAMELUP_VERIFY_RUN:-$HOME/.cache/camelup-verify}"
DATA="${CAMELUP_VERIFY_DATA:-$RUN/data}"
DIST="${CAMELUP_VERIFY_DIST:-$ROOT/dist}"
TOKEN_FILE="${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}"
ADDR="${CAMELUP_VERIFY_ADDR:-127.0.0.1:8099}"
PIDFILE="$RUN/server.pid"
LOG="$RUN/server.log"
BASE="http://$ADDR"

token() { tr -d '\n' < "$TOKEN_FILE"; }

is_up() {
  curl -s -o /dev/null --max-time 2 "$BASE/api/health?token=$(token)"
}

wait_health() {
  for _ in $(seq 1 100); do
    if is_up; then return 0; fi
    sleep 0.1
  done
  echo "server did not become healthy; log tail:" >&2
  tail -20 "$LOG" >&2 || true
  return 1
}

start() {
  mkdir -p "$RUN" "$DATA"
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; then
    echo "already running (pid $(cat "$PIDFILE"))"
    return 0
  fi
  : > "$LOG"
  CAMELUP_ADDR="$ADDR" CAMELUP_DATA="$DATA" CAMELUP_DIST="$DIST" \
  CAMELUP_TOKEN_FILE="$TOKEN_FILE" \
    nohup "$BIN" >>"$LOG" 2>&1 &
  local pid=$!
  echo "$pid" > "$PIDFILE"
  sleep 0.3
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "server exited immediately (port already in use?); log:" >&2
    tail -20 "$LOG" >&2 || true
    rm -f "$PIDFILE"
    return 1
  fi
  wait_health
  echo "started pid $(cat "$PIDFILE") addr $ADDR data $DATA dist $DIST"
}

stop() {
  if [ -f "$PIDFILE" ]; then
    local pid; pid="$(cat "$PIDFILE")"
    if kill -0 "$pid" 2>/dev/null; then
      kill -TERM "$pid"
      for _ in $(seq 1 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
      kill -0 "$pid" 2>/dev/null && { echo "pid $pid ignored SIGTERM" >&2; return 1; }
    fi
    rm -f "$PIDFILE"
    echo "stopped"
  else
    echo "not running (no pidfile)"
  fi
}

status() {
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; then
    echo "running pid $(cat "$PIDFILE")"
  else
    echo "not running"
    return 1
  fi
  echo "health: $(curl -s --max-time 2 "$BASE/api/health?token=$(token)")"
}

reset() {
  stop || true
  if [ -d "$DATA" ]; then
    mv "$DATA" "$DATA.old.$(date +%s)"
    echo "moved old data aside"
  fi
  mkdir -p "$DATA"
}

case "${1:-status}" in
  start)   start ;;
  stop)    stop ;;
  restart) stop; start ;;
  status)  status ;;
  reset)   reset ;;
  tail)    tail -n "${2:-40}" "$LOG" ;;
  *) echo "usage: $0 start|stop|restart|status|reset|tail" >&2; exit 2 ;;
esac
