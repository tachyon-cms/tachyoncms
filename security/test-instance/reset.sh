#!/usr/bin/env bash
# Starts the review instance and puts it back to its seeded state.
#
#   security/test-instance/reset.sh
#
# First run: starts everything, seeds it with seed.sh, writes the credentials to
# state/credentials.json, then saves the seeded database and bucket in state/.
# Every later run: drops the database, restores both from state/ and starts it
# again, in well under a minute. Delete state/ (and run `docker compose down -v`)
# to seed from scratch.
#
# TACHYON_IMAGE              the CMS image, until compose.yml pins a release by digest
# TACHYON_REVIEW_HTTPS_PORT  the host port for https://localhost, default 443
# TACHYON_REVIEW_HTTP_PORT   the host port for the redirect to it, default 80
#
# Needs Docker with Compose v2, curl and jq. Progress goes to stderr.
set -euo pipefail

cd "$(dirname "$0")"
die() { echo "reset.sh: $*" >&2; exit 1; }
say() { echo "reset: $*" >&2; }

for tool in docker curl jq; do
  command -v "$tool" >/dev/null || die "$tool is needed"
done
if [ -z "${TACHYON_IMAGE:-}" ] && grep -q 'tachyoncms@sha256:0\{64\}' compose.yml; then
  die "compose.yml has no released image pinned yet; build one and set TACHYON_IMAGE (see README.md)"
fi

PORT=${TACHYON_REVIEW_HTTPS_PORT:-443}
URL=https://localhost
[ "$PORT" = 443 ] || URL="$URL:$PORT"

compose() { docker compose -f compose.yml "$@"; }
psql_as() { compose exec -T postgres psql -q -v ON_ERROR_STOP=1 -U tachyon "$@"; }

mkdir -p state
SECONDS=0

if [ ! -s state/seed.sql ]; then
  say "no saved state: starting a fresh instance and seeding it"
  compose up -d --wait
  compose cp caddy:/data/caddy/pki/authorities/local/root.crt state/root.crt
  # seed.sh's curl trusts the local root through CURL_CA_BUNDLE, never with -k.
  CURL_CA_BUNDLE=$PWD/state/root.crt TACHYON_URL=$URL ./seed.sh >state/credentials.tmp
  mv state/credentials.tmp state/credentials.json
  # Nothing writes while both are saved, so the files match the rows.
  compose stop cms rustfs
  compose exec -T postgres pg_dump -U tachyon --no-owner --no-unlogged-table-data tachyon >state/seed.tmp
  compose --profile tools run --rm tools 'tar -C /rustfs -cf /state/rustfs.tar .'
  mv state/seed.tmp state/seed.sql
  compose up -d --wait
  say "seeded in ${SECONDS}s; credentials in $PWD/state/credentials.json"
else
  [ -s state/rustfs.tar ] || die "state/rustfs.tar is missing; delete state/ to seed again"
  compose stop cms rustfs
  compose up -d --wait postgres
  psql_as -d postgres -c 'DROP DATABASE IF EXISTS tachyon WITH (FORCE)' -c 'CREATE DATABASE tachyon OWNER tachyon'
  psql_as -d tachyon <state/seed.sql
  compose --profile tools run --rm tools 'find /rustfs -mindepth 1 -delete && tar -C /rustfs -xpf /state/rustfs.tar'
  compose up -d --wait
  # A new Caddy volume makes a new root.
  compose cp caddy:/data/caddy/pki/authorities/local/root.crt state/root.crt
  say "reset in ${SECONDS}s; credentials in $PWD/state/credentials.json"
fi
curl -fsS --cacert state/root.crt -o /dev/null "$URL/readyz" || die "$URL/readyz isn't answering 200"
say "ready at $URL/admin/"
