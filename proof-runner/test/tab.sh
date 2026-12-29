#!/usr/bin/env bash
# Signs in to an app that remembers it in the browser tab only. Every attempt has to begin signed in,
# and stay signed out after signing out. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const button = (name) => ({ do: "click", role: "button", name });
const open = (path) => ({ do: "open", path });
const sign_in = [open("/"), { do: "fill", label: "Password", text: "only-a-test" }, button("Sign in")];
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in, needs_docker: false };
const item = (id, text, ...steps) => ({ id, kind: "flow", steps, checks: [{ is: "text", text }] });
const items = [
  item("f1", "Invoices", open("/")),
  item("f2", "Invoices", open("/"), open("/other")),
  item("f3", "Welcome", open("/"), button("Sign out"), open("/other")),
  item("f4", "Invoices", open("/#/invoices")),
];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "12", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/tab" "$here/tab" "$work/event.json" "$work/out"
node -e '
const { items } = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
for (const [id, sides] of Object.entries(items)) {
  for (const side of ["old", "new"]) {
    const held = sides[side].map((seen) => !seen.stopped && seen.checks[0] === true);
    console.log(`${id} ${side}: ${held.map((one) => (one ? "holds" : "does not hold")).join(", ") || "not tried"}`);
    if (!held.length || held.includes(false)) process.exitCode = 1;
  }
}
' "$work/out/result.json"
