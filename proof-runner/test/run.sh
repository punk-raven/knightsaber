#!/usr/bin/env bash
# Does what the workflow does, in a container: run.sh <old folder> <new folder> <event.json> <result folder>
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
old="$(cd "$1" && pwd)" new="$(cd "$2" && pwd)" event="$(cd "$(dirname "$3")" && pwd)/$(basename "$3")"
mkdir -p "$4"
out="$(cd "$4" && pwd)"
image=knightsaber-proof-runner-test
docker image inspect "$image" >/dev/null 2>&1 || docker build -q -t "$image" -f "$here/Dockerfile" "$here/.." >&2
name="knightsaber-proof-$$-$RANDOM"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
docker create --name "$name" --init --cpus 4 --memory 4g --shm-size 1g \
  -e GITHUB_RUN_ID="${GITHUB_RUN_ID:-1}" -e GITHUB_RUN_ATTEMPT=1 \
  -e GITHUB_WORKSPACE=/home/runner/work -e RUNNER_TEMP=/home/runner/temp \
  -e GITHUB_EVENT_PATH=/home/runner/temp/event.json \
  -e PROOF_OLD=/home/runner/work/old -e PROOF_NEW=/home/runner/work/new \
  -e PROOF_OUT=/home/runner/temp/knightsaber-proof \
  "$image" bash -c 'until [ -e /home/runner/go ]; do sleep 0.1; done; exec node /opt/trusted/proof.mjs' >/dev/null
docker start "$name" >/dev/null
docker exec "$name" mkdir -p /home/runner/work /home/runner/temp
# The image can be older than the program.
docker cp -q "${RUNNER_PROGRAM:-$here/../.knightsaber/runner/proof.mjs}" "$name:/opt/trusted/proof.mjs"
docker cp -q "$old" "$name:/home/runner/work/old"
docker cp -q "$new" "$name:/home/runner/work/new"
docker cp -q "$event" "$name:/home/runner/temp/event.json"
docker exec -u root "$name" chown -R runner /home/runner
docker exec "$name" touch /home/runner/go
docker logs -f "$name" >&2
status="$(docker wait "$name")"
docker cp -q "$name:/home/runner/temp/knightsaber-proof/." "$out"
exit "$status"
