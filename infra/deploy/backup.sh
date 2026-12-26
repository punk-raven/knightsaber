#!/usr/bin/env bash
# Copies a database backup from the VM into backups/.
#   ./backup.sh          make a new one and copy it
#   ./backup.sh --list   show the ones on the VM
#   ./backup.sh NAME     copy one of those
set -euo pipefail
umask 077
# shellcheck source=connect.sh
. "$(dirname "$0")/connect.sh"

if [ "${1:-}" = --list ]; then
  reviewer list </dev/null
  exit 0
fi
name=${1:-$(reviewer backup manual </dev/null)}
mkdir -p "$here/backups"
reviewer fetch "$name" </dev/null >"$here/backups/.partial"
mv "$here/backups/.partial" "$here/backups/$name"
echo "backup: saved $here/backups/$name"
