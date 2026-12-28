#!/usr/bin/env bash
# Starts the review instance and puts it back to its seeded state.
#
#   security/test-instance/reset.sh
#
# First run: starts everything, seeds it with seed.sh, writes the credentials to
# state/credentials.json, then saves the seeded database and bucket in state/.
# Every later run: drops the database, restores both from state/ and starts it
# again, in well under a minute. To seed from scratch, run
# `docker compose -p tachyon-review -f compose.yml down -v` and delete state/.
#
# TACHYON_IMAGE              the CMS image, until compose.yml pins a release by digest
# TACHYON_REVIEW_HTTPS_PORT  the host port for https://localhost, default 443
# TACHYON_REVIEW_HTTP_PORT   the host port for the redirect to it, default 80
# TACHYON_REVIEW_PROJECT     the Compose project, default tachyon-review. Every call
#                            names it with -p, so COMPOSE_PROJECT_NAME is never read.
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

PROJECT=${TACHYON_REVIEW_PROJECT:-tachyon-review}
compose() { docker compose -p "$PROJECT" -f compose.yml "$@"; }
psql_as() { compose exec -T postgres psql -q -v ON_ERROR_STOP=1 -U tachyon "$@"; }

# Up, healthy, and answering on the host port. Docker Desktop now and then resets
# connections to a freshly made container's published port until it restarts.
start() {
  compose up -d --wait
  compose cp caddy:/data/caddy/pki/authorities/local/root.crt state/root.crt
  local try
  for try in 1 2; do
    for _ in $(seq 1 20); do
      curl -fsS --cacert state/root.crt -o /dev/null "$URL/readyz" 2>/dev/null && return 0
      sleep 0.5
    done
    [ "$try" = 1 ] && say "$URL doesn't answer from this machine; restarting caddy" && compose restart caddy
  done
  die "$URL/readyz doesn't answer from this machine, though the containers are healthy"
}

mkdir -p state
SECONDS=0

if [ ! -s state/seed.sql ]; then
  # No saved state but volumes left: a first run that stopped partway, which would
  # seed on top of whatever it left.
  if [ -n "$(docker volume ls -q --filter "label=com.docker.compose.project=$PROJECT")" ]; then
    die "there's no saved state, but $PROJECT has volumes from a run that didn't finish; run
  docker compose -p $PROJECT -f $PWD/compose.yml down -v
then reset.sh again to seed from scratch"
  fi
  say "no saved state: starting a fresh instance and seeding it"
  start
  # seed.sh's curl trusts the local root through CURL_CA_BUNDLE, never with -k.
  CURL_CA_BUNDLE=$PWD/state/root.crt TACHYON_URL=$URL ./seed.sh >state/credentials.tmp
  mv state/credentials.tmp state/credentials.json
  # Nothing writes while both are saved, so the files match the rows.
  compose stop cms rustfs
  compose exec -T postgres pg_dump -U tachyon --no-owner --no-unlogged-table-data tachyon >state/seed.tmp
  compose --profile tools run --rm tools 'tar -C /rustfs -cf /state/rustfs.tar .'
  mv state/seed.tmp state/seed.sql
  start
  say "seeded in ${SECONDS}s; credentials in $PWD/state/credentials.json"
else
  [ -s state/rustfs.tar ] || die "state/rustfs.tar is missing; delete state/ to seed again"
  compose stop cms rustfs
  compose up -d --wait postgres
  psql_as -d postgres -c 'DROP DATABASE IF EXISTS tachyon WITH (FORCE)' -c 'CREATE DATABASE tachyon OWNER tachyon'
  psql_as -d tachyon <state/seed.sql
  compose --profile tools run --rm tools 'find /rustfs -mindepth 1 -delete && tar -C /rustfs -xpf /state/rustfs.tar'
  # A new Caddy volume makes a new root; start copies it.
  start
  say "reset in ${SECONDS}s; credentials in $PWD/state/credentials.json"
fi
say "ready at $URL/admin/"
