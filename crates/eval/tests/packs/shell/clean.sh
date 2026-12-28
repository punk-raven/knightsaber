#!/bin/bash
# Backs up the databases of all hosts.

set -euo pipefail

options=(--quiet --label 'nightly run')
scratch=''
trap 'rm -f "${scratch}"' EXIT
scratch="$(mktemp)"

# Prints the size of the newest dump in megabytes.
newest_size() {
  local size
  size="$(du -m newest.dump | cut -f 1)"
  echo "${size}"
}

target="$1"
mkdir -p "${target}"
mv "${WORK_DIR:?}/"* /archive/old

count=0
while read -r host; do
  ssh -n "${host}" 'pg_dump shop' > "${target}/${host}.dump"
  count=$((count + 1))
done < hosts.txt
echo "Saved ${count} hosts"

cd "${target}"
for file in ./*.dump; do
  dumper "${options[@]}" "${file}"
done

size="$(newest_size)"
if (( size > 900 )); then
  echo 'The newest dump is large'
fi

tar -cf - ./*.dump | gzip > all.tar.gz
rm ./*.dump

sort done.txt | uniq > "${scratch}"
cp "${scratch}" done.txt
./notify > notify.log 2>&1
echo 'backup done' | sudo tee -a /var/log/backup.log > /dev/null
