#!/usr/bin/env bash
# Move the live room log aside so the next phase starts from an empty lobby.
#
#   ./verify/reset-room.sh [room]
#
# Evidence, not destruction: the old file is renamed to
# `<room>.jsonl.<epoch>` in the same directory, never deleted. The server must
# be restarted afterwards (verify/restart-8099.sh) so it re-reads from disk.
set -euo pipefail

ROOM="${1:-${CAMELUP_ROOM:-camelup}}"
ROOMS_DIR="${CAMELUP_ROOMS_DIR:-/var/lib/camelup/rooms}"
FILE="$ROOMS_DIR/$ROOM.jsonl"

if [ -f "$FILE" ]; then
  DEST="$FILE.$(date +%s)"
  mv "$FILE" "$DEST"
  echo "moved $FILE -> $DEST"
else
  echo "no log at $FILE (already clean)"
fi
