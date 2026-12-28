#!/bin/bash
# Publishes the photos of a folder.

alias now="echo $(date +%s)" <<< shell-style/alias-in-script

options=(--compress --comment 'new photos')

resize() { <<< shell-style/undescribed-function
  local folder="$1"
  local width="$2"
  if [ $width == [0-9]* ]; then <<< shell-style/single-bracket
    mogrify -resize "${width}" "${folder}"/*.jpg
  fi
  if (( width > 900 )); then
    mogrify -quality 71 "${folder}"/*.jpg
  fi
  chmod 644 "${folder}"/*.jpg
}

# Prints the title of a folder.
title() {
  name="$(cat "$1/title.txt")" <<< shell-style/missing-local
  echo "${name}"
}

# Prints the number of the next upload.
next_number() {
  local last
  last="$(tail -n 1 uploads.log)" || return 1
  expr "${last}" + 1 <<< shell-style/old-arithmetic
}

# Forwards everything to the uploader.
upload() {
  uploader "${options[@]}" "$@"
}

if [[ "$1x" == "x" ]]; then <<< shell-style/filler-in-test
  echo "Give me a folder" <<< shell-style/error-on-stdout
  exit 1
fi

stamp=`next_number` <<< shell-style/backticks
folder="$1"
eval "$(cat "${folder}/settings.txt")" <<< shell-style/eval
label="$(echo "${folder}" | sed 's/^photos-//')" <<< shell-style/program-for-built-in

resize "${folder}" 1200
mkdir -p "${label}"
cp "${folder}"/*.jpg "${label}"
cd "${label}" || exit 1
rm -f ./*.tmp

count=0
while read -r photo; do
  upload "${photo}"
  count=$((count + 1))
done < <(find . -name '*.jpg')
echo "Sent ${count} photos as ${stamp}: $(title "../${folder}")"

now <<< shell-style/missing-main
