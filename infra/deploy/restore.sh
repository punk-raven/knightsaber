#!/usr/bin/env bash
# Replaces the server's database with a backup: a file on this machine, or a name from ./backup.sh --list.
# The VM keeps a backup of what is replaced. --yes skips the question.
set -euo pipefail
# shellcheck source=connect.sh
. "$(dirname "$0")/connect.sh"

[ -n "${1:-}" ] || fail "name a backup file"
if [ "${2:-}" != --yes ]; then
  read -r -p "Replace the database of $SITE_HOSTNAME with $1? Type yes: " answer
  [ "$answer" = yes ] || fail "nothing was changed"
fi
if [ -f "$1" ]; then
  reviewer restore - <"$1"
else
  reviewer restore "$1" </dev/null
fi
echo "restore: done, the server is healthy"
