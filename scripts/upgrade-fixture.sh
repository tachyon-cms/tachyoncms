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
if command -v sha256sum >/dev/null; then sha() { sha256sum | cut -d' ' -f1; }
elif command -v shasum >/dev/null; then sha() { shasum -a 256 | cut -d' ' -f1; }
else echo "upgrade-fixture: sha256sum or shasum is needed" >&2; exit 2; fi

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
TOKEN=$(jq -r .admin.token "$WORK/creds.json")
get() { curl -sSf -H "Authorization: Bearer $TOKEN" "$URL$1"; }

# Every collection's documents as the old server answers them to the Admin's
# session, drafts where it has them. Each hash is of the JSON with its keys sorted;
# the second also has PUBLIC_URL cut out of every string, for a server on another URL.
say "recording what $TAG answers"
# Listed first, not through a process substitution, so a failed listing stops the run.
list=$(get /api/admin/collections |
  jq -er '.docs[].schema | select(.kind == "collection")
    | "\(.slug) \(.versions.drafts // false | . != false)"')
{ grep -q '^kitchen true$' <<<"$list" && grep -q '^users ' <<<"$list"; } ||
  { echo "upgrade-fixture: the collection list lacks kitchen or users: $list" >&2; exit 1; }
collections='{}'
while read -r slug drafts; do
  q=; [ "$drafts" = true ] && q='&draft=true'
  page=$(get "/api/$slug?limit=100$q")
  [ "$(jq -r .hasNextPage <<<"$page")" = false ] || { echo "upgrade-fixture: $slug has over 100 documents" >&2; exit 1; }
  docs='{}' cut='{}'
  for id in $(jq -r '.docs[].id' <<<"$page"); do
    get "/api/$slug/$id${q:+?draft=true}" >"$WORK/doc.json"
    sum=$(jq -cS . "$WORK/doc.json" | sha)
    sum_cut=$(jq -cS --arg u "$PUBLIC_URL" \
      'walk(if type == "string" then split($u) | join("") else . end)' "$WORK/doc.json" | sha)
    docs=$(jq -c --arg i "$id" --arg s "$sum" '. + {($i): $s}' <<<"$docs")
    cut=$(jq -c --arg i "$id" --arg s "$sum_cut" '. + {($i): $s}' <<<"$cut")
  done
  trash='[]'
  [ "$slug" != users ] && trash=$(get "/api/$slug/trash?limit=100" | jq -c '[.docs[].id] | sort')
  collections=$(jq -c --arg c "$slug" --argjson d "$docs" --argjson u "$cut" --argjson t "$trash" \
    --argjson dr "$drafts" '. + {($c): {count: ($d|length), ids: ($d|keys), sha256: $d,
      sha256WithoutPublicUrl: $u, drafts: $dr, trash: $t}}' <<<"$collections")
done <<<"$list"
[ "$(jq -r '.kitchen.count' <<<"$collections")" -gt 0 ] ||
  { echo "upgrade-fixture: no kitchen documents were recorded" >&2; exit 1; }

DOC=$(jq -r .schedule.document "$WORK/creds.json")
JOB=$(docker exec "$NAME-pg" psql -U tachyon -d tachyon -tA -F ' ' -c \
  "select id, to_char(run_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') from jobs
   where kind = 'publish' and document_id = '$DOC' and state = 'queued'")
[ "$(grep -c . <<<"$JOB")" = 1 ] || { echo "upgrade-fixture: expected one scheduled job, got: $JOB" >&2; exit 1; }

# Stopped before the dump, so nothing writes while it runs.
docker stop -t 10 "$NAME-cms" >/dev/null

docker exec "$NAME-pg" pg_dump -U tachyon -d tachyon --format=plain --no-owner \
  --no-unlogged-table-data | gzip -n >"$WORK/dump.sql.gz"
docker cp "$NAME-cms:/home/nonroot/uploads" "$WORK/" >/dev/null
# GNU tar, from the Postgres image, so the archive is the same on every machine.
docker run --rm -v "$WORK:/w" -w /w postgres:16 sh -c \
  'tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - uploads | gzip -n' \
  >"$WORK/uploads.tar.gz"

jq -n --arg tag "$TAG" --arg image "$IMAGE@$DIGEST" --argjson c "$collections" \
  --slurpfile creds "$WORK/creds.json" --arg job "${JOB% *}" --arg at "${JOB#* }" \
  --arg pub "$PUBLIC_URL" --arg site "$SITE_URL" '{
  tag: $tag, image: $image, publicUrl: $pub, siteUrl: $site,
  admin: {email: $creds[0].admin.email, password: $creds[0].admin.password},
  readAs: {role: "admin", email: $creds[0].admin.email,
    via: "session: POST /api/auth/login with bearer true, then Authorization: Bearer"},
  scheduledJob: {id: $job, kind: "publish", collection: $creds[0].schedule.collection,
    document: $creds[0].schedule.document, runAt: $at},
  collections: $c
}' >"$WORK/expect.json"

for f in dump.sql.gz uploads.tar.gz expect.json; do
  size=$(wc -c <"$WORK/$f")
  [ "$size" -le $MAX_BYTES ] || { echo "upgrade-fixture: $f is $size bytes, over 1 MB" >&2; exit 1; }
done
mkdir -p "$OUT"
cp "$WORK/dump.sql.gz" "$WORK/uploads.tar.gz" "$WORK/expect.json" "$OUT/"
say "wrote $OUT"
du -k "$OUT"/* >&2
