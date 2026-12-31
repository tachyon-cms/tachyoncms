#!/usr/bin/env bash
# Builds the upgrade fixture for a released version: the database and uploads of
# that release's image after security/test-instance/seed.sh, and what its API
# answered for each document.
#
#   scripts/upgrade-fixture.sh v0.6.0
#
# Pulls ghcr.io/tachyon-cms/tachyoncms:<tag>, checks its signature with cosign as
# the Docker docs tell users to, runs it by digest on Postgres 16 in a throwaway
# network, seeds it, and writes crates/tachyon/tests/upgrade-fixtures/<tag>/:
# dump.sql.gz, uploads.tar.gz and expect.json. Refuses to write a file over 1 MB.
# Needs docker, cosign, curl and jq.
set -euo pipefail

TAG=${1:-}
[[ $TAG =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "usage: $0 vX.Y.Z" >&2; exit 2; }
for tool in docker cosign curl jq; do
  command -v "$tool" >/dev/null || { echo "upgrade-fixture: $tool is needed" >&2; exit 2; }
done

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/crates/tachyon/tests/upgrade-fixtures/$TAG"
IMAGE=ghcr.io/tachyon-cms/tachyoncms
IDENTITY=https://github.com/tachyon-cms/tachyoncms/.github/workflows/release.yml@refs/heads/main
ISSUER=https://token.actions.githubusercontent.com
MAX_BYTES=1048576
# What the old server ran with: upload URLs, and so the hashes, carry PUBLIC_URL.
PUBLIC_URL=http://localhost:3000
SITE_URL=http://localhost:4321

say() { echo "upgrade-fixture: $*" >&2; }

# Unique per run, so the cleanup below only ever removes this run's containers.
NAME=${FIXTURE_NAME:-upgrade-fixture}-$$-$RANDOM
WORK=$(mktemp -d)
cleanup() {
  docker rm -f -v "$NAME-cms" "$NAME-pg" >/dev/null 2>&1 || true
  docker network rm "$NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# until TRIES COMMAND...: runs COMMAND once a second until it passes; fails after TRIES.
until_ok() {
  local tries=$1; shift
  for _ in $(seq 1 "$tries"); do "$@" >/dev/null 2>&1 && return 0; sleep 1; done
  return 1
}
pg_failed() { echo "upgrade-fixture: Postgres didn't start" >&2; docker logs "$NAME-pg" >&2; exit 1; }

say "pulling $IMAGE:$TAG"
docker pull -q "$IMAGE:$TAG" >/dev/null
DIGEST=$(docker image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$IMAGE:$TAG" |
  grep "^$IMAGE@sha256:" | head -n1 | cut -d@ -f2)
[ -n "$DIGEST" ] || { echo "upgrade-fixture: no digest for $IMAGE:$TAG" >&2; exit 1; }
say "verifying $IMAGE@$DIGEST"
cosign verify "$IMAGE@$DIGEST" --certificate-identity "$IDENTITY" \
  --certificate-oidc-issuer "$ISSUER" >/dev/null

docker network create "$NAME" >/dev/null
docker run -d --name "$NAME-pg" --network "$NAME" \
  -e POSTGRES_USER=tachyon -e POSTGRES_PASSWORD=fixture -e POSTGRES_DB=tachyon \
  postgres:16 >/dev/null
until_ok 60 docker exec "$NAME-pg" pg_isready -q -U tachyon -d tachyon || pg_failed
# pg_isready passes once during the image's first-start restart; wait for a real query.
until_ok 60 docker exec "$NAME-pg" psql -q -U tachyon -d tachyon -c 'select 1' || pg_failed

docker run -d --name "$NAME-cms" --network "$NAME" -p 127.0.0.1::3000 \
  -e TACHYON_DATABASE_URL="postgres://tachyon:fixture@$NAME-pg:5432/tachyon" \
  -e TACHYON_PUBLIC_URL=$PUBLIC_URL \
  -e TACHYON_AUTH__BREACH_CHECK=false \
  -e TACHYON_LIVE_PREVIEW__SITE_URL=$SITE_URL \
  "$IMAGE@$DIGEST" >/dev/null
PORT=$(docker port "$NAME-cms" 3000/tcp | head -n1 | sed 's/.*://')
URL="http://127.0.0.1:$PORT"

# From v0.7.0, setup needs the token the server only prints once; a fresh one comes
# from the binary in the container, once the server has migrated and answers.
until_ok 120 curl -sf "$URL/api/setup" -o /dev/null ||
  { echo "upgrade-fixture: no answer from $URL/api/setup" >&2; docker logs --tail 50 "$NAME-cms" >&2; exit 1; }
SETUP_TOKEN=
if [ "$(curl -sf "$URL/api/setup" | jq -r '.tokenRequired // false')" = true ]; then
  SETUP_TOKEN=$(docker exec "$NAME-cms" tachyon setup-token | sed -n 's/.*#token=//p' | head -n1)
  [ -n "$SETUP_TOKEN" ] || { echo "upgrade-fixture: tachyon setup-token printed no token" >&2; exit 1; }
fi

say "seeding $URL"
TACHYON_URL=$URL SEED_VERSION=${TAG#v} SEED_SITE_URL=$SITE_URL SEED_SETUP_TOKEN=$SETUP_TOKEN \
  "$ROOT/security/test-instance/seed.sh" >"$WORK/creds.json" ||
  { echo "upgrade-fixture: seed.sh failed; the server said:" >&2; docker logs --tail 50 "$NAME-cms" >&2; exit 1; }
say "recording what $TAG answers"
URL=$URL CREDS="$WORK/creds.json" PG="$NAME-pg" PUBLIC_URL=$PUBLIC_URL SITE_URL=$SITE_URL \
  TAG=$TAG IMAGE="$IMAGE@$DIGEST" "$ROOT/scripts/record-expect.sh" >"$WORK/expect.json"

# Stopped before the dump, so nothing writes while it runs.
docker stop -t 10 "$NAME-cms" >/dev/null

docker exec "$NAME-pg" pg_dump -U tachyon -d tachyon --format=plain --no-owner \
  --no-unlogged-table-data | gzip -n >"$WORK/dump.sql.gz"
docker cp "$NAME-cms:/home/nonroot/uploads" "$WORK/" >/dev/null
# GNU tar, from the Postgres image, so the archive is the same on every machine.
docker run --rm -v "$WORK:/w" -w /w postgres:16 sh -c \
  'tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - uploads | gzip -n' \
  >"$WORK/uploads.tar.gz"

for f in dump.sql.gz uploads.tar.gz expect.json; do
  size=$(wc -c <"$WORK/$f")
  [ "$size" -le $MAX_BYTES ] || { echo "upgrade-fixture: $f is $size bytes, over 1 MB" >&2; exit 1; }
done
mkdir -p "$OUT"
cp "$WORK/dump.sql.gz" "$WORK/uploads.tar.gz" "$WORK/expect.json" "$OUT/"
say "wrote $OUT"
du -k "$OUT"/* >&2
