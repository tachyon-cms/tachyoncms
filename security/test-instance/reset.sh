#!/usr/bin/env bash
# Starts the review instance and puts it back to its seeded state.
#
#   security/test-instance/reset.sh            start, or put back to the seeded state
#   security/test-instance/reset.sh --reseed   delete everything, then seed from scratch
#
# First run: starts everything, seeds it with seed.sh, writes the credentials to
# state/credentials.json, then saves the seeded database and bucket in state/.
# Every later run: drops the database, restores both from state/ and starts it
# again, in well under a minute. --reseed removes the containers, their volumes and
# state/ first, so the run that follows is a first run.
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

RESEED=false
case "${1:-}" in
  "") ;;
  --reseed) RESEED=true ;;
  *) die "unknown argument \`$1\`; the only one is --reseed" ;;
esac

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
  # At most 2 x 20 probes of up to 5 s each, so a stalled port can't hang the run.
  local try
  for try in 1 2; do
    for _ in $(seq 1 20); do
      probe 2>/dev/null && return 0
      sleep 0.5
    done
    if [ "$try" = 1 ]; then
      say "$URL doesn't answer from this machine; restarting caddy"
      compose restart caddy
    fi
  done
  # Once more with curl's own error showing: a reset connection, a timeout or a
  # certificate that doesn't match state/root.crt.
  probe || true
  die "$URL/readyz doesn't answer from this machine, though the containers are healthy"
}
probe() { curl -fsS --max-time 5 --cacert state/root.crt -o /dev/null "$URL/readyz"; }

SECONDS=0
if $RESEED; then
  say "removing $PROJECT's containers and volumes, and state/"
  compose --profile tools down -v
  rm -rf state
fi
mkdir -p state

if [ ! -s state/seed.sql ]; then
  # Volumes but no saved state: a first run that stopped partway, or state/ deleted.
  # Seeding on top of either would fail or mix two instances.
  if [ -n "$(docker volume ls -q --filter "label=com.docker.compose.project=$PROJECT")" ]; then
    die "$PROJECT has volumes but no saved state in state/ (a first run stopped partway, or state/ was deleted); run \`$0 --reseed\` to seed from scratch"
  fi
  say "no saved state: starting a fresh instance and seeding it"
  start
  # A fresh server refuses setup without its token; mint one from the host, as an
  # operator would.
  token=$(compose run --rm --no-deps -T cms --config /etc/tachyon/tachyon.toml setup-token |
    sed -n 's/.*#token=//p' | head -n1)
  [ -n "$token" ] || die "tachyon setup-token printed no token"
  # seed.sh's curl trusts the local root through CURL_CA_BUNDLE, never with -k.
  CURL_CA_BUNDLE=$PWD/state/root.crt TACHYON_URL=$URL SEED_SETUP_TOKEN=$token ./seed.sh >state/credentials.tmp
  mv state/credentials.tmp state/credentials.json
  # Nothing writes while both are saved, so the files match the rows.
  compose stop cms rustfs
  compose exec -T postgres pg_dump -U tachyon --no-owner --no-unlogged-table-data tachyon >state/seed.tmp
  compose --profile tools run --rm tools 'tar -C /rustfs -cf /state/rustfs.tar .'
  mv state/seed.tmp state/seed.sql
  start
  say "seeded in ${SECONDS}s; credentials in $PWD/state/credentials.json"
else
  [ -s state/rustfs.tar ] || die "state/ has seed.sql but no rustfs.tar; run \`$0 --reseed\` to seed from scratch"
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
