#!/usr/bin/env bash
# Downloads files from an app and looks into them. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const link = (name) => ({ do: "click", role: "link", name });
const open = (path) => ({ do: "open", path });
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const item = (id, name, text, ...steps) => ({ id, kind: "flow", steps: [open("/"), ...steps], checks: [{ is: "file", name, text }] });
const items = [
  item("f1", "invoices", "ID,Tax", link("Small")),
  item("f2", "", "last,line", link("Long")),
  item("f3", "invoices", "1,50,450", link("New tab")),
  item("f4", "invoices", "id,tax", open("/small")),
  item("f5", "", "id,tax", link("Binary")),
  item("f6", "", "id,tax"),
];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "12", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/files" "$here/files" "$work/event.json" "$work/out"
node -e '
const { items } = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
const fail = (text) => { console.log(text); process.exitCode = 1; };
for (const [id, sides] of Object.entries(items)) {
  const wanted = !["f5", "f6"].includes(id);
  for (const side of ["old", "new"]) {
    const held = sides[side].map((seen) => !seen.stopped && seen.checks[0] === true);
    console.log(`${id} ${side}: ${held.map((one) => (one ? "holds" : "does not hold")).join(", ") || "not tried"}`);
    if (!held.length || held.some((one) => one !== wanted)) fail(`${id} should ${wanted ? "" : "not "}hold`);
  }
}
const [long] = items.f2.new[0].files;
if (long.text.length > 8000 || !long.text.includes("last,line")) fail("the long file is not cut well");
const [binary] = items.f5.new[0].files;
if (binary.text !== null) fail("a file that is no text has a text");
' "$work/out/result.json"
