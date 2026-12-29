#!/usr/bin/env bash
# Tries a page again and again whose recordings are large. The one that is kept has to be of the last
# attempt, as the pictures are. Needs Docker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
node -e '
const app = { install: "true", start: "node server.mjs", stop: "true", address: "http://127.0.0.1:3000", ready: "/", ready_seconds: 60, env: {}, sign_in: [], needs_docker: false };
const items = [{ id: "c1", kind: "claim", steps: [{ do: "open", path: "/" }], checks: [{ is: "text", text: "Never" }] }];
const order = JSON.stringify({ proof: "one-time-value", app, items });
console.log(JSON.stringify({ inputs: { minutes: "10", base: "b", head: "h", order } }));
' > "$work/event.json"
"$here/run.sh" "$here/noisy" "$here/noisy" "$work/event.json" "$work/out"
node -e '
const { statSync } = require("fs");
for (const side of ["old", "new"]) {
  const file = (name) => statSync(`${process.argv[1]}/c1-${side}${name}`, { throwIfNoEntry: false });
  const [video, picture] = [file(".webm"), file("-end.png")];
  // A recording ends after the last picture of its attempt.
  const later = video && (video.mtimeMs - picture.mtimeMs) / 1000;
  console.log(`${side}: ${video ? `${video.size} bytes, ended ${later} s after the last picture` : "no recording"}`);
  if (!(later >= 0)) process.exitCode = 1;
}
' "$work/out"
