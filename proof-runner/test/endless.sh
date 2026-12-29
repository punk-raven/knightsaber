#!/usr/bin/env bash
# Opens pages whose scripts never end. Only their own attempts may be lost, and not the whole proof.
# Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const item = (id, ...steps) => ({ id, kind: "flow", steps, checks: [{ is: "text", text: "Ready" }] });
const click = { do: "click", role: "button", name: "Start" };
const items = [
  item("f1", { do: "open", path: "/" }),
  item("f2", { do: "open", path: "/endless" }),
  item("f3", { do: "open", path: "/click" }, click),
  item("f4", { do: "open", path: "/click" }, click, { do: "press", key: "Enter" }),
  item("f5", { do: "open", path: "/" }),
];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "12", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/endless" "$here/endless" "$work/event.json" "$work/out" || echo "The runner ended with $?."
node -e '
const { items } = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
for (const [id, sides] of Object.entries(items)) {
  for (const side of ["old", "new"]) {
    const held = sides[side].map((seen) => !seen.stopped && seen.checks[0] === true);
    console.log(`${id} ${side}: ${held.map((one) => (one ? "holds" : "does not hold")).join(", ") || "not tried"}`);
    if (!held.length || held.some((one) => one !== ["f1", "f5"].includes(id))) process.exitCode = 1;
  }
}
' "$work/out/result.json"
