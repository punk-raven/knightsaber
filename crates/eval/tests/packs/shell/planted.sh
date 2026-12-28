#!/bin/bash
# Backs up the databases of all hosts.

set -e

options='--quiet --label "nightly run"' <<< shell/arguments-in-string
trap "rm -f $scratch" EXIT <<< shell/early-trap
scratch="$(mktemp)"

# Copies the dumps to the archive and removes them here.
archive() {
  cp ./*.dump /archive <<< shell/exit-switched-off
  rm ./*.dump
}

# Prints the size of the newest dump in megabytes.
newest_size() {
  local size="$(du -m newest.dump | cut -f 1)" || return 1 <<< shell/local-hides-failure
  echo "${size}"
}

# Forwards everything to the dump tool.
dump() {
  dumper $options $@ <<< shell/joined-arguments
}

target=$1
mkdir -p $target <<< shell/unquoted-variable
mv "${WORK_DIR}/"* /archive/old <<< shell/empty-path-deleted

while read -r host; do
  ssh "${host}" 'pg_dump shop' > "${target}/${host}.dump" <<< shell/loop-input-taken
done < hosts.txt

count=0
grep -v '^#' hosts.txt | while read -r host; do <<< shell/lost-loop-variable
  count=$((count + 1))
done
echo "Saved ${count} hosts"

set +e
cd "${target}" <<< shell/unchecked-command
for file in $(ls *.dump); do <<< shell/file-names-from-ls
  dump "${file}"
done

tar -cf - ./*.dump | gzip > all.tar.gz && rm ./*.dump <<< shell/unchecked-pipe
chmod 600 *.gz <<< shell/file-name-as-option

if [[ "$(newest_size)" > 900 ]]; then <<< shell/compared-as-text
  echo 'The newest dump is large'
fi

set -e
if archive; then
  echo 'Archived'
fi

[ -n "${KEEP}" ] && touch /archive/keep || rm /archive/keep <<< shell/and-or-as-else
sort done.txt | uniq > done.txt <<< shell/read-and-written-file
./notify 2>&1 > notify.log <<< shell/error-output-kept
sudo echo 'backup done' >> /var/log/backup.log <<< shell/redirect-without-sudo
