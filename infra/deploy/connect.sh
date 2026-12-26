# Sourced by the other scripts. Defines vm, which runs a command on the VM over SSH.
# DEPLOY_HOST, SITE_HOSTNAME and SSH_KEY come from OpenTofu's state unless they are already set.
# shellcheck shell=bash disable=SC2034

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

fail() {
  echo "$(basename "$0" .sh): $1" >&2
  exit 1
}

if [ -z "${DEPLOY_HOST:-}" ]; then
  outputs=$(tofu -chdir="$here" output -json)
  DEPLOY_HOST=$(jq -r '.public_ip.value // empty' <<<"$outputs")
  SITE_HOSTNAME=$(jq -r '.hostname.value // empty' <<<"$outputs")
  SSH_KEY=$(jq -r '.ssh_private_key_path.value // empty' <<<"$outputs")
  [ -n "$DEPLOY_HOST" ] || fail "there is no VM yet; run tofu apply first"
  is_oracle=1
fi

# One connection is shared by all commands of a script. A new VM's key is remembered on first contact.
vm() {
  # The arguments are meant to be put together on this side.
  # shellcheck disable=SC2029
  ssh -i "$SSH_KEY" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 \
    -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$here/.known_hosts" \
    -o ControlMaster=auto -o ControlPath="$HOME/.ssh/pr-%C" -o ControlPersist=30 \
    "ubuntu@$DEPLOY_HOST" "$@"
}

reviewer() { vm sudo /opt/knightsaber/current/reviewer "$@"; }
