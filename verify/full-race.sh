#!/usr/bin/env bash
# Play a whole race through the HTTP API, then print the final state.
# Every command is issued by the player the server says is on turn; dice come
# from the server. Prints a compact trace so the run is auditable.
set -euo pipefail

BASE="${BASE:-http://127.0.0.1:8099}"
TOKEN="${TOKEN:-$(cat "${CAMELUP_TOKEN_FILE:-$HOME/.hermes/credentials/camelup-token}")}"
ROOM="${ROOM:-camelup}"
PLAYERS="${PLAYERS:-3}"
JAR="$(mktemp)"
trap 'rm -f "$JAR"' EXIT

curl -s -c "$JAR" -o /dev/null "$BASE/?token=$TOKEN"

api()  { curl -s -b "$JAR" "$@"; }
state(){ api "$BASE/api/state?room=$ROOM"; }
cmd()  { api -H 'content-type: application/json' -X POST "$BASE/api/command" \
           -d "{\"room\":\"$ROOM\",\"player_id\":\"$1\",\"command\":$2}"; }

for ((i = 0; i < PLAYERS; i++)); do
  cmd "p$i" "{\"type\":\"join\",\"name\":\"Player $i\"}" >/dev/null
done
cmd p0 '{"type":"start"}' >/dev/null

turns=0
legs=1
while :; do
  s="$(state)"
  phase="$(jq -r '.state.phase' <<<"$s")"
  if [ "$phase" = "finished" ]; then break; fi
  if [ "$turns" -ge 1200 ]; then echo "race did not finish in 1200 turns" >&2; exit 1; fi

  current="$(jq -r '.state.players[.state.current_player].id' <<<"$s")"
  leg="$(jq -r '.state.leg' <<<"$s")"
  if [ "$leg" != "$legs" ]; then echo "  — leg $leg —"; legs="$leg"; fi

  tickets="$(jq -r '.state.pyramid_tickets_left' <<<"$s")"
  if [ "$tickets" -gt 0 ]; then
    body='{"type":"take_pyramid_ticket"}'
  else
    color="$(jq -r '[.state.leg_tickets | to_entries[] | select(.value | length > 0) | .key][0]' <<<"$s")"
    body="{\"type\":\"take_leg_ticket\",\"color\":\"$color\"}"
  fi

  out="$(cmd "$current" "$body")"
  if jq -e '.error' >/dev/null 2>&1 <<<"$out"; then
    # Fall back to any legal verb for this player.
    out="$(cmd "$current" '{"type":"take_leg_ticket","color":"blue"}')"
    if jq -e '.error' >/dev/null 2>&1 <<<"$out"; then
      out="$(cmd "$current" '{"type":"place_spectator","space":2,"boo":false}')"
    fi
    if jq -e '.error' >/dev/null 2>&1 <<<"$out"; then
      echo "no legal action for $current at turn $turns" >&2
      jq -c . <<<"$out" >&2
      exit 1
    fi
  fi

  turns=$((turns + 1))
  if [ $((turns % 25)) -eq 0 ]; then
    printf '  turn %-4s seq %-4s ranking %s\n' "$turns" \
      "$(jq -r '.state.seq' <<<"$out")" \
      "$(jq -r '[.state.spaces | to_entries[] | .value[] | select(.kind == "racing")] | length' <<<"$out")"
  fi
done

final="$(state)"
echo
echo "race finished after $turns commands"
jq -c '{seq, phase: .state.phase, winner: .state.winner, loser: .state.loser, players: [.state.players[] | {id, coins}], legs: (.state.leg_results | length)}' <<<"$final"
echo "$final" | jq -S '.state' > "${OUT:-/tmp/camelup-final-state.json}"
echo "final state written to ${OUT:-/tmp/camelup-final-state.json}"
