#!/usr/bin/env bash
# Builds the server image here, copies it to the VM and starts it. Goes back by itself if it does not become healthy.
#   ./deploy.sh                                   deploy, or deploy again
#   ./deploy.sh --rollback [--restore-database]   return to the release before the current one
# ENV_FILE names another settings file. DEPLOY_IMAGE names a local image to use instead of building one.
set -euo pipefail
# shellcheck source=connect.sh
. "$(dirname "$0")/connect.sh"
repository=$(cd "$here/../.." && pwd)
env_file=${ENV_FILE:-$repository/.env}

if [ "${1:-}" = --rollback ]; then
  shift
  reviewer rollback "$@"
  echo "deploy: the previous release runs again"
  exit 0
fi
[ $# -eq 0 ] || fail "unknown option $1"

required="ALLOWED_ACCOUNTS ADMIN_PASSWORD GITHUB_CLIENT_ID GITHUB_WEBHOOK_SECRET"
optional="OPENROUTER_API_KEY ANTHROPIC_API_KEY MESHAPI_API_KEY GEMINI_API_KEY REVIEW_BOTS FIRST_START_REVIEWS
  PARALLEL_REVIEWS REVIEW_RETENTION_DAYS DATABASE_CONNECTIONS"

# Reads only the named settings from the file, never from this shell. Values go to standard output, not to arguments.
settings() (
  # shellcheck disable=SC2086
  unset $required $optional GITHUB_PRIVATE_KEY_PATH
  cd "$repository"
  set +u
  # shellcheck source=/dev/null
  . "$env_file"
  set -u
  for name in "$@"; do
    value=${!name:-}
    case $value in *$'\n'*) fail "$name has more than one line" ;; esac
    [ -z "$value" ] || printf '%s=%s\n' "$name" "$value"
  done
)

[ -f "$env_file" ] || fail "$env_file does not exist"
for name in $required GITHUB_PRIVATE_KEY_PATH; do
  [ -n "$(settings "$name")" ] || fail "$name is empty in $env_file"
done
key=$(settings GITHUB_PRIVATE_KEY_PATH)
key=${key#*=}
case $key in /*) ;; *) key=$repository/$key ;; esac
grep -q "PRIVATE KEY-----" "$key" || fail "GITHUB_PRIVATE_KEY_PATH does not name a private key"

# Without the right record the certificate cannot be issued, and failed attempts count against a limit.
if [ -n "${is_oracle:-}" ]; then
  address=$(dig +short A "$SITE_HOSTNAME" @1.1.1.1 | tail -1)
  [ "$address" = "$DEPLOY_HOST" ] ||
    fail "$SITE_HOSTNAME points to '${address:-nothing}', not to $DEPLOY_HOST. At Cloudflare the record must be \"DNS only\""
fi

echo "deploy: waiting for the VM"
for _ in {1..60}; do
  vm test -e /var/lib/server-ready </dev/null 2>/dev/null && break
  sleep 5
done
vm test -e /var/lib/server-ready </dev/null || fail "the VM is not set up. Look at: ./vm.sh sudo tail -50 /var/log/cloud-init-output.log. Try again with: ./vm.sh sudo /usr/local/sbin/server-setup"

release=/opt/knightsaber/releases/$(date -u +%Y%m%dT%H%M%SZ)
base=${DEPLOY_IMAGE:-knightsaber:build}

if [ -z "${DEPLOY_IMAGE:-}" ]; then
  echo "deploy: building the image"
  docker build --platform linux/arm64 --provenance=false -t "$base" "$repository" &
  building=$!
fi
COPYFILE_DISABLE=1 tar --no-xattrs -C "$here/vm" -cf - . |
  vm "sudo sh -c 'umask 077 && mkdir -p $release && tar --no-same-owner -xf - -C $release'"
[ -z "${building:-}" ] || wait "$building" || fail "the image could not be built"

[ "$(docker image inspect -f '{{.Architecture}}' "$base")" = arm64 ] || fail "$base is not an arm64 image"
image=knightsaber:$(docker image inspect -f '{{.Id}}' "$base" | cut -d: -f2 | cut -c1-12)

copy_image() {
  if vm sudo docker image inspect "$image" </dev/null >/dev/null 2>&1; then return; fi
  docker tag "$base" "$image"
  docker save "$image" | gzip -1 | vm sudo docker load >/dev/null
  docker image rm "$image" >/dev/null
}

echo "deploy: copying $image"
copy_image &
copying=$!
vm sudo "$release/reviewer" prepare "$SITE_HOSTNAME" "$image" </dev/null
wait "$copying" || fail "the image could not be copied"

# shellcheck disable=SC2086
settings $required $optional | vm sudo "$release/reviewer" settings
vm sudo "$release/reviewer" app_key <"$key"

echo "deploy: starting"
vm sudo "$release/reviewer" activate </dev/null

echo "deploy: healthy on the VM, waiting for https://$SITE_HOSTNAME"
for _ in {1..24}; do
  if curl -fsS --max-time 10 -o /dev/null "https://$SITE_HOSTNAME/health" 2>/dev/null; then
    echo "deploy: https://$SITE_HOSTNAME is up"
    exit 0
  fi
  sleep 5
done
fail "the server runs, but https://$SITE_HOSTNAME does not answer. Look at: ./vm.sh sudo docker compose -p knightsaber logs --tail 50 caddy"
