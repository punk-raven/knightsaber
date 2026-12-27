#!/usr/bin/env bash
# The program has to end when it is done, and not at its time limit. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const items = [{ id: "c1", kind: "claim", steps: [{ do: "open", path: "/" }], checks: [{ is: "text", text: "Got hold of: nothing" }] }];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "6", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/evil" "$here/evil" "$work/event.json" "$work/out"
written="$(node -p 'Math.round(require("fs").statSync(process.argv[1]).mtimeMs / 1000)' "$work/out/result.json")"
waited="$(($(date +%s) - written))"
echo "It ended $waited seconds after the result was written."
[ "$waited" -lt 30 ]
