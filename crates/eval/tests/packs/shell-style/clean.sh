#!/bin/bash
# Publishes the photos of a folder.

set -o pipefail

readonly OPTIONS=(--compress --comment 'new photos')

# Makes the photos of a folder smaller.
# Arguments: the folder, the width in pixels.
resize() {
  local folder="$1"
  local width="$2"
  if (( width > 900 )); then
    mogrify -quality 71 "${folder}"/*.jpg
  fi
  mogrify -resize "${width}" "${folder}"/*.jpg
}

# Prints the number of the next upload.
next_number() {
  local last
  last="$(tail -n 1 uploads.log)" || return 1
  echo "$(( last + 1 ))"
}

main() {
  local folder="$1"
  if [[ -z "${folder}" ]]; then
    echo 'Give me a folder' >&2
    exit 1
  fi
  local number
  number="$(next_number)" || exit 1
  resize "${folder}" 1200 || exit 1

  local count=0
  local photo
  while read -r photo; do
    uploader "${OPTIONS[@]}" "${photo}" || exit 1
    count=$(( count + 1 ))
  done < <(find "${folder}" -name '*.jpg')
  echo "Sent ${count} photos as ${number}"
}

main "$@"
