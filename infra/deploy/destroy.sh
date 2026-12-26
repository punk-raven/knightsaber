#!/usr/bin/env bash
# Destroys the VM, its disk with all data, its address and its network, then asks Oracle whether anything is left.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
ids=$here/.created-ids
profile=${TF_VAR_oci_profile:-DEFAULT}
export OCI_CLI_AUTH=security_token OCI_CLI_PROFILE=$profile

fail() {
  echo "destroy: $1" >&2
  exit 1
}

command -v jq >/dev/null || fail "jq is needed"
oci session refresh --profile "$profile" >/dev/null 2>&1 || true
oci session validate --profile "$profile" >/dev/null 2>&1 ||
  fail "the Oracle session has expired; run: oci session authenticate --profile-name $profile --region ap-mumbai-1"

# Written before destroying and kept until the check passes, so a second run can still verify a half-finished one.
tofu -chdir="$here" state pull | jq -r '
  .resources[]? | select(.mode == "managed") | .type as $type | .instances[].attributes |
  if $type == "oci_core_instance" then "instance \(.id)", (select(.boot_volume_id) | "boot-volume \(.boot_volume_id)")
  elif $type == "oci_core_vcn" then "vcn \(.id)"
  elif $type == "oci_core_public_ip" then "public-ip \(.id)"
  elif $type == "oci_identity_compartment" then "compartment \(.id)"
  else empty end' >>"$ids"
sort -u -o "$ids" "$ids"
[ -s "$ids" ] || { rm -f "$ids"; echo "destroy: nothing was created, nothing to do"; exit 0; }

read -r -p "This deletes the server and all its data for good. Type destroy: " answer
[ "$answer" = destroy ] || fail "nothing was changed"

# Lifts the protection first, because the disk is kept unless the recorded VM says otherwise.
# Not when a second run finds the VM gone, because this would create it again.
! tofu -chdir="$here" state list | grep -qx oci_core_instance.server ||
  tofu -chdir="$here" apply -var allow_destroy=true -target=oci_core_instance.server
tofu -chdir="$here" destroy -var allow_destroy=true

[ -z "$(tofu -chdir="$here" state list)" ] || fail "resources are still recorded in the state"

state_of() {
  local answer
  case $1 in
    instance) set -- oci compute instance get --instance-id "$2" ;;
    boot-volume) set -- oci bv boot-volume get --boot-volume-id "$2" ;;
    vcn) set -- oci network vcn get --vcn-id "$2" ;;
    public-ip) set -- oci network public-ip get --public-ip-id "$2" ;;
    compartment) set -- oci iam compartment get --compartment-id "$2" ;;
  esac
  if answer=$("$@" 2>&1); then
    printf '%s\n' "$answer" | jq -r '.data["lifecycle-state"]' 2>/dev/null || echo UNKNOWN
  elif printf '%s\n' "$answer" | grep -q '"status": 404'; then
    echo GONE
  else
    echo UNKNOWN
  fi
}

left=0
while read -r kind id; do
  state=$(state_of "$kind" "$id" </dev/null)
  echo "destroy: $kind $state"
  case $kind:$state in
    # Oracle deletes a compartment only when it is empty, so this is the proof that nothing else remains.
    compartment:DELETED) ;;
    compartment:*) left=1 ;;
    *:TERMINATED | *:GONE) ;;
    *) left=1 ;;
  esac
done <"$ids"

[ "$left" -eq 0 ] || fail "something is still there or could not be checked; run this again in a few minutes"
rm -f "$ids"
echo "destroy: verified, nothing is left"
