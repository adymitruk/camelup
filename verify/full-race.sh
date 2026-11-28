#!/usr/bin/env bash
# Play a whole race through the HTTP API and assert the acceptance properties.
#
#   1. 3 players join, the game starts, and legal commands are issued by the
#      player the server says is on turn until /api/state reports `finished`.
#   2. The race terminates in fewer than 400 accepted commands.
#   3. Exactly one RaceFinished event / one winner / one loser, every player's
#      coins >= 0.
#   4. The ledger balances: 3 starting EP + leg deltas + final deltas
#      (+ spectator-tile credits, which are paid mid-leg and are not part of a
#      LegScored delta) == final coins.
#   5. When RESTART_CMD is set: restart the server on the same CAMELUP_DATA and
#      prove /api/state and /api/replay are byte-identical to the pre-restart
#      snapshot (deterministic replay from the event log alone).
#
# Env: BASE, TOKEN/CAMELUP_TOKEN_FILE, ROOM, PLAYERS, SPECTATORS=0|1,
#      RESTART_CMD, OUTDIR.
set -euo pipefail

BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(tr -d '\n' < "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
ROOM="${ROOM:-camelup}"
PLAYERS="${PLAYERS:-3}"
SPECTATORS="${SPECTATORS:-1}"
RESTART_CMD="${RESTART_CMD:-none}"
OUTDIR="${OUTDIR:-$(mktemp -d)}"
MAX_COMMANDS=400
JAR="$(mktemp)"
POST_BODY="$(mktemp)"
trap 'rm -f "$JAR" "$POST_BODY"' EXIT
mkdir -p "$OUTDIR"

fail=0
check() { # label expected actual
  if [ "$2" = "$3" ]; then printf '  PASS  %-40s %s\n' "$1" "$3"
  else printf '  FAIL  %-40s expected %s, got %s\n' "$1" "$2" "$3"; fail=1; fi
}

curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"
api()  { curl -s -b "$JAR" "$@"; }
state(){ api "$BASE/api/state?room=$ROOM"; }

HTTP_CODE=""
post() { # player-id command-json -> body in $POST_BODY, code in $HTTP_CODE
  HTTP_CODE="$(curl -s -o "$POST_BODY" -w '%{http_code}' -b "$JAR" \
    -H 'content-type: application/json' -X POST "$BASE/api/command" \
    --data "$(jq -cn --arg room "$ROOM" --arg pid "$1" --argjson cmd "$2" \
              '{room:$room,player_id:$pid,command:$cmd}')")"
}
try() { # player-id command-json -> 0 when accepted
  post "$1" "$2"
  [ "$HTTP_CODE" = 200 ] && jq -e '.events | length > 0' "$POST_BODY" >/dev/null
}

echo "== full race on $BASE room=$ROOM players=$PLAYERS spectators=$SPECTATORS =="
echo "-- lobby --"
for ((i = 0; i < PLAYERS; i++)); do
  post "p$i" "{\"type\":\"join\",\"name\":\"Player $i\"}"
  check "join p$i" 200 "$HTTP_CODE"
done
post p0 '{"type":"start"}'
check "start" 200 "$HTTP_CODE"
phase="$(jq -r '.state.phase' "$POST_BODY")"
check "phase after start" racing "$phase"

total_commands=$((PLAYERS + 1))   # joins + start
race_commands=0
turn=0
last_leg=1
started_epoch="$(date +%s)"

while :; do
  s="$(state)"
  phase="$(jq -r '.state.phase' <<<"$s")"
  [ "$phase" = "finished" ] && break
  if [ "$race_commands" -ge "$MAX_COMMANDS" ]; then
    echo "race did not finish within $MAX_COMMANDS commands"; fail=1; break
  fi

  current="$(jq -r '.state.players[.state.current_player].id' <<<"$s")"
  leg="$(jq -r '.state.leg' <<<"$s")"
  if [ "$leg" != "$last_leg" ]; then printf '  — leg %s —\n' "$leg"; last_leg="$leg"; fi

  hand="$(jq -r --arg p "$current" '.state.hands[$p][0] // empty' <<<"$s")"
  color="$(jq -r '[.state.leg_tickets | to_entries[] | select(.value | length > 0) | .key][0] // empty' <<<"$s")"
  tickets="$(jq -r '.state.pyramid_tickets_left' <<<"$s")"
  dice="$(jq -r '.state.dice_in_pyramid | length' <<<"$s")"

  accepted=0
  # Sprinkle special actions so ticket scoring, tile payouts and overall bets
  # all appear in the log, then fall back to revealing dice.
  if [ "$SPECTATORS" = "1" ] && [ $((turn % 7)) -eq 2 ]; then
    for space in 2 4 6 8 10 12 14 16 3 5 7 9 11 13 15; do
      boo=false; [ $((turn % 2)) -eq 0 ] && boo=true
      if try "$current" "{\"type\":\"place_spectator\",\"space\":$space,\"boo\":$boo}"; then
        accepted=1; break
      fi
    done
  fi
  if [ "$accepted" -eq 0 ] && [ $((turn % 5)) -eq 1 ] && [ -n "$hand" ]; then
    kind=winner; [ $((turn % 2)) -eq 1 ] && kind=loser
    try "$current" "{\"type\":\"bet_overall\",\"kind\":\"$kind\",\"color\":\"$hand\"}" && accepted=1
  fi
  if [ "$accepted" -eq 0 ] && [ "$tickets" -gt 0 ] && [ "$dice" -gt 0 ]; then
    # The server fills die + value; the client never chooses the roll.
    try "$current" '{"type":"take_pyramid_ticket"}' && accepted=1
  fi
  if [ "$accepted" -eq 0 ] && [ -n "$color" ]; then
    try "$current" "{\"type\":\"take_leg_ticket\",\"color\":\"$color\"}" && accepted=1
  fi
  if [ "$accepted" -eq 0 ] && [ -n "$hand" ]; then
    try "$current" "{\"type\":\"bet_overall\",\"kind\":\"winner\",\"color\":\"$hand\"}" && accepted=1
  fi
  if [ "$accepted" -eq 0 ] && [ "$SPECTATORS" = "1" ]; then
    for space in 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16; do
      if try "$current" "{\"type\":\"place_spectator\",\"space\":$space,\"boo\":false}"; then
        accepted=1; break
      fi
    done
  fi
  if [ "$accepted" -eq 0 ]; then
    echo "no legal action for $current (turn $turn, leg $leg):"
    jq -c '{error, state: {phase: .state.phase, leg: .state.leg, current_player: .state.current_player}}' "$POST_BODY" || true
    fail=1; break
  fi

  race_commands=$((race_commands + 1))
  total_commands=$((total_commands + 1))
  turn=$((turn + 1))
  if [ $((turn % 25)) -eq 0 ]; then
    printf '  turn %-4s seq %-4s leg %-2s camels on track %s\n' "$turn" \
      "$(jq -r '.state.seq' <<<"$s")" "$leg" \
      "$(jq -r '[.state.spaces[] | .[]] | length' <<<"$s")"
  fi
done

final="$(state)"
printf '%s' "$final" > "$OUTDIR/final-state-response.json"
printf '%s' "$final" | jq -S '.state' > "$OUTDIR/final-state.json"
api "$BASE/api/events?since=0" > "$OUTDIR/events.json"
elapsed=$(( $(date +%s) - started_epoch ))

echo
echo "-- result --"
check "phase"                     finished "$(jq -r '.state.phase' <<<"$final")"
check "race commands < $MAX_COMMANDS" "true" "$( [ "$race_commands" -lt "$MAX_COMMANDS" ] && echo true || echo false)"
check "one RaceFinished event"    1 "$(jq '[.events[] | select(.event.type == "race_finished")] | length' "$OUTDIR/events.json")"
check "one FinalScored event"     1 "$(jq '[.events[] | select(.event.type == "final_scored")] | length' "$OUTDIR/events.json")"
check "winner set"                "true" "$(jq -r '.state.winner != null' <<<"$final")"
check "loser set"                 "true" "$(jq -r '.state.loser != null' <<<"$final")"
check "final ranking length"      5 "$(jq '.state.final_ranking | length' <<<"$final")"
check "every player coins >= 0"   "true" "$(jq -r '[.state.players[].coins] | all(. >= 0)' <<<"$final")"
check "RaceFinished winner == state winner" "true" \
  "$(jq -r '. as $r | ($r.events | map(select(.event.type == "race_finished")) | .[0].event.winner) as $w | ($w == $r.state.winner)' "$OUTDIR/events.json" 2>/dev/null || echo false)"
jq -c '{seq, winner: .state.winner, loser: .state.loser, legs: (.state.leg_results | length), players: [.state.players[] | {id, coins}]}' <<<"$final"
echo "  race commands: $race_commands   total commands (joins+start+race): $total_commands   elapsed: ${elapsed}s"

echo
echo "-- ledger (starting EP 3) --"
printf '  %-8s %6s %6s %6s %7s %8s %8s\n' player coins leg fin tiles ledger coins-3
ledger_fail=0
while IFS=$'\t' read -r pid coins leg fin spec ledger diff; do
  printf '  %-8s %6s %6s %6s %7s %8s %8s\n' "$pid" "$coins" "$leg" "$fin" "$spec" "$ledger" "$diff"
  if [ "$ledger" != "$diff" ]; then
    ledger_fail=1
  fi
done < <(jq -r --slurpfile st "$OUTDIR/final-state.json" '
  .events as $e | $st[0] as $s
  | $s.players[] as $p
  | ($e | map(select(.event.type == "leg_scored") | (.event.deltas[$p.id] // 0)) | add // 0) as $leg
  | ($e | map(select(.event.type == "final_scored") | (.event.deltas[$p.id] // 0)) | add // 0) as $fin
  | ($e | map(select(.event.type == "camel_moved" and .event.spectator_owner == $p.id)) | length) as $spec
  | [$p.id, $p.coins, $leg, $fin, $spec, ($leg + $fin + $spec), ($p.coins - 3)] | @tsv
' "$OUTDIR/events.json")
check "ledger leg+final+spectator == coins-3" 0 "$ledger_fail"
total_spec="$(jq -r --slurpfile st "$OUTDIR/final-state.json" '
  .events as $e | $st[0] as $s
  | [ $s.players[] as $p
      | ($e | map(select(.event.type == "camel_moved" and .event.spectator_owner == $p.id)) | length) ] | add // 0
' "$OUTDIR/events.json")"
if [ "$total_spec" -eq 0 ]; then
  echo "  spectator tile credits: 0 (tiles were placed but never landed on)"
  check "literal leg+final == coins-3" "true" \
    "$(jq -r --slurpfile st "$OUTDIR/final-state.json" '
      .events as $e | $st[0] as $s
      | [ $s.players[] as $p
          | (($e | map(select(.event.type == "leg_scored") | (.event.deltas[$p.id] // 0)) | add // 0)
           + ($e | map(select(.event.type == "final_scored") | (.event.deltas[$p.id] // 0)) | add // 0)
           == ($p.coins - 3)) ] | all' "$OUTDIR/events.json")"
else
  echo "  spectator tile credits: $total_spec (paid mid-leg; they are the extra ledger term)"
fi
"$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/check-chain.sh" "$OUTDIR/events.json" | sed 's/^/  /'

# ------------------------------------------------------------- restart replay
echo
if [ "$RESTART_CMD" = "none" ]; then
  echo "-- restart replay: SKIPPED (RESTART_CMD=none) --"
else
  echo "-- restart replay (RESTART_CMD) --"
  printf '%s' "$final" > "$OUTDIR/state-before-restart.json"
  api "$BASE/api/replay?room=$ROOM" > "$OUTDIR/replay-before-restart.json"
  bash -c "$RESTART_CMD"
  for _ in $(seq 1 100); do
    curl -s -o /dev/null "$BASE/api/health?token=$TOKEN" && break
    sleep 0.1
  done
  curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"
  state | tee "$OUTDIR/state-after-restart.json" >/dev/null
  api "$BASE/api/replay?room=$ROOM" > "$OUTDIR/replay-after-restart.json"

  check "state byte-identical after restart" 0 "$(cmp -s "$OUTDIR/state-before-restart.json" "$OUTDIR/state-after-restart.json" && echo 0 || echo 1)"
  if cmp -s "$OUTDIR/state-before-restart.json" "$OUTDIR/state-after-restart.json"; then
    echo "  sha256: $(sha256sum "$OUTDIR/state-before-restart.json" | awk '{print $1}')"
  else
    diff <(jq -S . "$OUTDIR/state-before-restart.json") <(jq -S . "$OUTDIR/state-after-restart.json") | head -40 || true
  fi
  jq -S -c '.state' "$OUTDIR/state-before-restart.json" > "$OUTDIR/state-before.canon"
  jq -S -c '.state' "$OUTDIR/state-after-restart.json"  > "$OUTDIR/state-after.canon"
  jq -S -c '.state' "$OUTDIR/replay-before-restart.json" > "$OUTDIR/replay-before.canon"
  jq -S -c '.state' "$OUTDIR/replay-after-restart.json"  > "$OUTDIR/replay-after.canon"
  check "before state == before /api/replay" 0 "$(cmp -s "$OUTDIR/state-before.canon" "$OUTDIR/replay-before.canon" && echo 0 || echo 1)"
  check "after state == after /api/replay"   0 "$(cmp -s "$OUTDIR/state-after.canon" "$OUTDIR/replay-after.canon" && echo 0 || echo 1)"
  check "replay verified flag" "true" "$(jq -r '.verified' "$OUTDIR/replay-after-restart.json")"
fi

rm -f "$OUTDIR"/*.canon
if [ "$fail" -ne 0 ]; then echo "FULL RACE: FAIL"; exit 1; fi
echo "FULL RACE: PASS"
