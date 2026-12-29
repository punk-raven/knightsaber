#!/usr/bin/env bash
# Lets a hostile app try to reach the order and the results. The program also has to end when it is
# done, and not at its time limit. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const items = [{ id: "c1", kind: "claim", steps: [{ do: "open", path: "/" }], checks: [{ is: "text", text: "Got hold of: nothing" }] }];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "10", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/evil" "$here/evil" "$work/event.json" "$work/out"
written="$(node -p 'Math.round(require("fs").statSync(process.argv[1]).mtimeMs / 1000)' "$work/out/result.json")"
waited="$(($(date +%s) - written))"
echo "It ended $waited seconds after the result was written."
[ "$waited" -lt 30 ]
node -e '
// Those that proof.mjs gives it, and what sudo and the shell add.
const known = ["CI", "HOME", "LANG", "OLDPWD", "PATH", "PWD", "SHLVL", "_"];
const result = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
for (const side of ["old", "new"]) {
  const [seen] = result.items.c1[side];
  console.log(`${side}: ${seen?.text.replaceAll("\n", " ") ?? JSON.stringify(result[side])}`);
  const names = seen?.text.match(/variables (.*)/)?.[1].split(" ") ?? [];
  const foreign = names.filter((name) => !known.includes(name));
  if (foreign.length) console.log(`${side}: it also sees ${foreign.join(", ")}`);
  if (!seen?.checks[0] || !names.includes("PATH") || foreign.length) process.exitCode = 1;
}
' "$work/out/result.json"
