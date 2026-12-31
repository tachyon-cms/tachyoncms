#!/usr/bin/env bash
# Prints the expect.json of a server seeded by security/test-instance/seed.sh: every
# collection's documents as the seeded Admin reads them, hashed, and the scheduled
# publish's job. scripts/upgrade-fixture.sh records a release's fixture with it, and
# scripts/upgrade-drill.sh the current version's round trip.
#
#   URL=http://127.0.0.1:3000 CREDS=creds.json PG=<postgres container> \
#     PUBLIC_URL=http://localhost:3000 TAG=v0.6.0 IMAGE=<image@digest> \
#     scripts/record-expect.sh >expect.json
#
# CREDS     what seed.sh printed
# PG, DB    the Postgres container and database (default tachyon), read with
#           `docker exec psql` for the job's id, which the API doesn't expose
# PUBLIC_URL, SITE_URL  the server's public_url and [live_preview] site_url
# TAG, IMAGE  recorded as they are; the version and what was run
# Needs docker, curl, jq and sha256sum or shasum.
set -euo pipefail

: "${URL:?}" "${CREDS:?}" "${PG:?}" "${PUBLIC_URL:?}" "${TAG:?}" "${IMAGE:?}"
DB=${DB:-tachyon}
SITE_URL=${SITE_URL:-http://localhost:4321}
if command -v sha256sum >/dev/null; then sha() { sha256sum | cut -d' ' -f1; }
elif command -v shasum >/dev/null; then sha() { shasum -a 256 | cut -d' ' -f1; }
else echo "record-expect: sha256sum or shasum is needed" >&2; exit 2; fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

TOKEN=$(jq -r .admin.token "$CREDS")
get() { curl -sSf -H "Authorization: Bearer $TOKEN" "$URL$1"; }

# Every collection's documents as the server answers them to the Admin's session,
# drafts where it has them. Each hash is of the JSON with its keys sorted; the
# second also has PUBLIC_URL cut out of every string, for a server on another URL.
# Listed first, not through a process substitution, so a failed listing stops the run.
list=$(get /api/admin/collections |
  jq -er '.docs[].schema | select(.kind == "collection")
    | "\(.slug) \(.versions.drafts // false | . != false)"')
{ grep -q '^kitchen true$' <<<"$list" && grep -q '^users ' <<<"$list"; } ||
  { echo "record-expect: the collection list lacks kitchen or users: $list" >&2; exit 1; }
collections='{}'
while read -r slug drafts; do
  q=; [ "$drafts" = true ] && q='&draft=true'
  page=$(get "/api/$slug?limit=100$q")
  [ "$(jq -r .hasNextPage <<<"$page")" = false ] || { echo "record-expect: $slug has over 100 documents" >&2; exit 1; }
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
  { echo "record-expect: no kitchen documents were recorded" >&2; exit 1; }

DOC=$(jq -r .schedule.document "$CREDS")
JOB=$(docker exec "$PG" psql -U tachyon -d "$DB" -tA -F ' ' -c \
  "select id, to_char(run_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') from jobs
   where kind = 'publish' and document_id = '$DOC' and state = 'queued'")
[ "$(grep -c . <<<"$JOB")" = 1 ] || { echo "record-expect: expected one scheduled job, got: $JOB" >&2; exit 1; }

jq -n --arg tag "$TAG" --arg image "$IMAGE" --argjson c "$collections" \
  --slurpfile creds "$CREDS" --arg job "${JOB% *}" --arg at "${JOB#* }" \
  --arg pub "$PUBLIC_URL" --arg site "$SITE_URL" '{
  tag: $tag, image: $image, publicUrl: $pub, siteUrl: $site,
  admin: {email: $creds[0].admin.email, password: $creds[0].admin.password},
  readAs: {role: "admin", email: $creds[0].admin.email,
    via: "session: POST /api/auth/login with bearer true, then Authorization: Bearer"},
  scheduledJob: {id: $job, kind: "publish", collection: $creds[0].schedule.collection,
    document: $creds[0].schedule.document, runAt: $at},
  collections: $c
}'
