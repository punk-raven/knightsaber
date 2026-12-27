#!/usr/bin/env bash
# Downloads the program that belongs to this version of the action, and checks it before anything
# runs it. action.yml calls this.
set -euo pipefail

fail() {
  echo "::error title=knightsaber::$1"
  exit 1
}

case "$RUNNER_OS-$RUNNER_ARCH" in
  Linux-X64) name=knightsaber-action-linux-x64 ;;
  Linux-ARM64) name=knightsaber-action-linux-arm64 ;;
  *) fail "There is no program for $RUNNER_OS on $RUNNER_ARCH. Use a Linux runner with x64 or arm64." ;;
esac

# The files of the action name their version. So a branch, a tag like v1 and the number of a commit
# all find the right release.
version=$(sed -n 's/^version = "\([0-9A-Za-z.+-]*\)"$/\1/p' "$GITHUB_ACTION_PATH/Cargo.toml" | head -n 1)
[ -n "$version" ] || fail "The version of this action cannot be read."
releases="https://github.com/punk-raven/knightsaber/releases"

folder=$(mktemp -d "$RUNNER_TEMP/knightsaber.XXXXXX")

download() {
  local status
  status=$(curl --silent --show-error --location --proto '=https' --retry 3 --max-time 300 \
    --output "$folder/$1" --write-out '%{http_code}' "$releases/download/v$version/$1") ||
    fail "Could not download $1 of version $version from GitHub."
  case "$status" in
    200) ;;
    404) fail "There is no release v$version with $1. Use a version from $releases" ;;
    *) fail "GitHub answered $status to the download of $1 of version $version." ;;
  esac
}

download SHA256SUMS
download "$name"

cd "$folder"
grep -E "^[0-9a-f]{64}  $name\$" SHA256SUMS > expected ||
  fail "The release v$version has no checksum for $name."
sha256sum --check expected > /dev/null 2>&1 ||
  fail "The checksum of $name is wrong, so it was not run."
chmod +x "$name"
echo "program=$folder/$name" >> "$GITHUB_OUTPUT"
echo "Downloaded knightsaber $version."
