#!/usr/bin/env bash
# Independently verify the event-log hash chain.
#
#   ./verify/check-chain.sh events.json
#
# `events.json` is either the body of `GET /api/events?since=0`
# (`{"room","events":[...],"state"}`) or a JSON array of stored events.
# For every line it checks
#     sha256(prev_hash || canonical_json({seq,ts,actor,event})) == hash
# and that `prev_hash` links to the previous line's `hash` (genesis = 64 zeros).
# Only jq + sha256sum are used: nothing from the Rust code is reused.
set -euo pipefail

FILE="${1:?usage: check-chain.sh events.json}"
GENESIS="0000000000000000000000000000000000000000000000000000000000000000"

# Normalise either response shape to a JSON array, one event per line.
mapfile -t LINES < <(
  jq -c 'if type == "array" then .[] else .events[] end' "$FILE"
)

echo "events: ${#LINES[@]}"
[ "${#LINES[@]}" -gt 0 ] || { echo "FAIL: no events"; exit 1; }

expected_prev="$GENESIS"
fail=0
i=0
for line in "${LINES[@]}"; do
  i=$((i + 1))
  seq="$(jq -r '.seq' <<<"$line")"
  prev="$(jq -r '.prev_hash' <<<"$line")"
  hash="$(jq -r '.hash' <<<"$line")"

  if [ "$prev" != "$expected_prev" ]; then
    echo "FAIL line $i (seq $seq): prev_hash does not link to the previous hash"
    fail=1
  fi

  canonical="$(jq -S -c '{seq, ts, actor, event}' <<<"$line")"
  computed="$(printf '%s' "$prev$canonical" | sha256sum | awk '{print $1}')"
  if [ "$computed" != "$hash" ]; then
    echo "FAIL line $i (seq $seq): sha256(prev_hash||canonical_json) = $computed, stored hash = $hash"
    fail=1
  fi

  expected_prev="$hash"
done

if [ "$fail" -ne 0 ]; then
  echo "CHAIN INVALID"
  exit 1
fi

last_seq="$(jq -r '.seq' <<<"${LINES[-1]}")"
echo "chain OK: ${#LINES[@]} events, seq 1..$last_seq, every hash = sha256(prev_hash || canonical_json)"
