#!/usr/bin/env bash
# Runs a command on the VM, or opens a shell there.
set -euo pipefail
# shellcheck source=connect.sh
. "$(dirname "$0")/connect.sh"
vm "$@"
