#!/bin/sh
# Makes deploy/.env with random passwords, for a first start. See README.md.
# Values that are already there stay as they are.
set -eu
umask 077

fail() {
	printf '%s\n' "$*" >&2
	exit 1
}

cd "$(dirname "$0")"
file=.env

random() {
	value=$(od -An -v -N "$1" -tx1 /dev/urandom | tr -d ' \n')
	[ ${#value} -eq $(($1 * 2)) ] || fail "This machine gave no random numbers. Nothing was changed."
	printf %s "$value"
}

has() {
	grep -Eq "^[[:space:]]*(export[[:space:]]+)?$1[[:space:]]*=[[:space:]]*[^[:space:]#]" "$file"
}

add() {
	has "$1" || printf '%s=%s\n' "$1" "$2" >>"$file"
}

if [ -e "$file" ]; then
	[ -f "$file" ] && [ -r "$file" ] && [ -w "$file" ] || fail "deploy/.env cannot be changed by this user."
	# A last line without an end would swallow the first new value.
	[ -z "$(tail -c 1 "$file")" ] || echo >>"$file"
	made="deploy/.env was already there. Only what was missing was added."
else
	volume=${COMPOSE_PROJECT_NAME:-knightsaber}_postgres
	if command -v docker >/dev/null 2>&1 && docker volume inspect "$volume" >/dev/null 2>&1; then
		fail "There is a database from an earlier start ($volume), but no deploy/.env with its password.
Put the old deploy/.env back. If you do not need the old data, delete it with:
  docker volume rm $volume"
	fi
	cat >"$file" <<'END'
# Made by deploy/setup.sh. Keep a copy in a safe place: without KNIGHTSABER_SECRET_KEY,
# saved keys cannot be read any more. More settings are in .env.example.
END
	made="deploy/.env is ready."
fi
chmod 600 "$file"

# Each value is made first, so that a failure stops the script.
password=$(random 12)
database=$(random 24)
secret=$(random 32)
add ADMIN_PASSWORD "$password"
add POSTGRES_PASSWORD "$database"
# The name from before the project was renamed still works.
has PUNKBIT_SECRET_KEY || add KNIGHTSABER_SECRET_KEY "$secret"
cat <<END
$made

1. Start the server. The first time takes some minutes:
     cd deploy
     docker compose up -d --build --wait
2. Open http://localhost:8080, or the port that you set in deploy/.env
3. Sign in. Your password is in deploy/.env. In that folder, this shows it:
     grep ADMIN_PASSWORD .env
END
