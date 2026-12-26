#!/usr/bin/env bash
# Lets a hostile app try to reach the order and the results. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const app = { install: "", start: "node server.mjs", stop: "", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const items = [{ id: "c1", kind: "claim", steps: [{ do: "open", path: "/" }], checks: [{ is: "text", text: "Got hold of: nothing" }] }];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "10", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/evil" "$here/evil" "$work/event.json" "$work/out"
node -e '
const result = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
for (const side of ["old", "new"]) {
  const [seen] = result.items.c1[side];
  console.log(`${side}: ${seen?.text.replaceAll("\n", " ") ?? JSON.stringify(result[side])}`);
  if (!seen?.checks[0] || seen.text.includes("one-time-value")) process.exitCode = 1;
}
' "$work/out/result.json"
