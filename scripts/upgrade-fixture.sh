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

say() { echo "upgrade-fixture: $*" >&2; }

NAME=${FIXTURE_NAME:-upgrade-fixture-$$}
WORK=$(mktemp -d)
cleanup() {
  docker rm -f "$NAME-cms" "$NAME-pg" >/dev/null 2>&1 || true
  docker network rm "$NAME" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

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
for _ in $(seq 1 60); do
  docker exec "$NAME-pg" pg_isready -q -U tachyon -d tachyon 2>/dev/null && break
  sleep 1
done
# pg_isready passes once during the image's first-start restart; wait for a real query.
for _ in $(seq 1 60); do
  docker exec "$NAME-pg" psql -q -U tachyon -d tachyon -c 'select 1' >/dev/null 2>&1 && break
  sleep 1
done

docker run -d --name "$NAME-cms" --network "$NAME" -p 127.0.0.1::3000 \
  -e TACHYON_DATABASE_URL="postgres://tachyon:fixture@$NAME-pg:5432/tachyon" \
  -e TACHYON_PUBLIC_URL=http://localhost:3000 \
  -e TACHYON_AUTH__BREACH_CHECK=false \
  -e TACHYON_LIVE_PREVIEW__SITE_URL=http://localhost:4321 \
  "$IMAGE@$DIGEST" >/dev/null
PORT=$(docker port "$NAME-cms" 3000/tcp | head -n1 | sed 's/.*://')
URL="http://127.0.0.1:$PORT"

say "seeding $URL"
TACHYON_URL=$URL SEED_VERSION=${TAG#v} "$ROOT/security/test-instance/seed.sh" >"$WORK/creds.json"
TOKEN=$(jq -r .admin.token "$WORK/creds.json")
get() { curl -sSf -H "Authorization: Bearer $TOKEN" "$URL$1"; }

# Every collection's documents as the old server answers them, drafts where it
# has them. Each hash is of the JSON with its keys sorted.
say "recording what $TAG answers"
collections='{}'
while read -r slug drafts; do
  q=; [ "$drafts" = true ] && q='&draft=true'
  page=$(get "/api/$slug?limit=100$q")
  [ "$(jq -r .hasNextPage <<<"$page")" = false ] || { echo "upgrade-fixture: $slug has over 100 documents" >&2; exit 1; }
  docs='{}'
  for id in $(jq -r '.docs[].id' <<<"$page"); do
    sum=$(get "/api/$slug/$id${q:+?draft=true}" | jq -cS . | shasum -a 256 | cut -d' ' -f1)
    docs=$(jq -c --arg i "$id" --arg s "$sum" '. + {($i): $s}' <<<"$docs")
  done
  trash='[]'
  [ "$slug" != users ] && trash=$(get "/api/$slug/trash?limit=100" | jq -c '[.docs[].id] | sort')
  collections=$(jq -c --arg c "$slug" --argjson d "$docs" --argjson t "$trash" --argjson dr "$drafts" \
    '. + {($c): {count: ($d|length), ids: ($d|keys), sha256: $d, drafts: $dr, trash: $t}}' <<<"$collections")
done < <(get /api/admin/collections |
  jq -r '.docs[].schema | select(.kind == "collection")
    | "\(.slug) \(.versions.drafts // false | . != false)"')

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
  --slurpfile creds "$WORK/creds.json" --arg job "${JOB% *}" --arg at "${JOB#* }" '{
  tag: $tag, image: $image,
  admin: {email: $creds[0].admin.email, password: $creds[0].admin.password},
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
