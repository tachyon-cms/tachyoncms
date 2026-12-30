#!/usr/bin/env bash
# Seeds a fresh TachyonCMS instance with realistic, synthetic content through the
# HTTP API alone, then prints the credentials it made as JSON on stdout.
#
#   TACHYON_URL=http://127.0.0.1:3000 SEED_VERSION=0.6.0 security/test-instance/seed.sh
#
# TACHYON_URL   the server, default http://127.0.0.1:3000
# SEED_VERSION  the server's version, such as 0.6.0; features a version lacks are
#               skipped. Default: main, which seeds everything.
# SEED_SITE_URL the server's [live_preview] site_url, default http://localhost:4321
# SEED_SETUP_TOKEN the setup token, for a server that asks for one (v0.7.0 on):
#               what follows token= in `tachyon setup-token`'s link
#
# The server must run with [live_preview] site_url set (share links and preview
# tokens need it), which is probed before anything is written. Run it with
# [auth] breach_check = false too, for example
# TACHYON_LIVE_PREVIEW__SITE_URL=http://localhost:4321 and
# TACHYON_AUTH__BREACH_CHECK=false. With the check on, nothing half-seeds:
# setup checks the Admin's password before its first write, and every other
# account gets 48 random hex digits, which no breach list holds.
#
# Setup is the first write, so a second run stops at its 409 ("already seeded")
# before it changes anything. A run that fails after setup leaves a partly seeded
# instance: start again from a fresh database. Needs curl and jq. Progress goes
# to stderr.
set -euo pipefail

URL=${TACHYON_URL:-http://127.0.0.1:3000}
URL=${URL%/}
VERSION=${SEED_VERSION:-main}
VERSION=${VERSION#v}
SITE=${SEED_SITE_URL:-http://localhost:4321}
# What the server compares a request's Origin with: scheme://host[:port], no path.
ORIGIN=$(sed -E 's|^([A-Za-z][A-Za-z0-9+.-]*://[^/?#]+).*|\1|' <<<"$SITE")

for tool in curl jq; do
  command -v "$tool" >/dev/null || { echo "seed.sh: $tool is needed" >&2; exit 2; }
done

say() { echo "seed: $*" >&2; }
die() { echo "seed.sh: $*" >&2; exit 1; }

# Whether the server is at least version $1 (main is newer than every release).
at_least() {
  [ "$VERSION" = main ] && return 0
  [ "$(printf '%s\n%s\n' "$1" "$VERSION" | sort -V | head -n1)" = "$1" ]
}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# call METHOD PATH [BODY] [TOKEN]: the response body on stdout; any status but
# 2xx fails the run, with the server's answer on stderr. BODY is JSON, or empty.
# TOKEN defaults to $TOKEN; an empty TOKEN means none (`-`, not `:-`).
STATUS=0
call() {
  local method=$1 path=$2 body=${3:-} token=${4-${TOKEN:-}}
  local args=(-sS -o "$WORK/out" -w '%{http_code}' -X "$method" "$URL$path")
  [ -n "$token" ] && args+=(-H "Authorization: Bearer $token")
  [ -n "$body" ] && args+=(-H 'Content-Type: application/json' --data-binary "$body")
  STATUS=$(curl "${args[@]}")
  if [ "${STATUS:0:1}" != 2 ]; then
    echo "seed.sh: $method $path answered $STATUS: $(cat "$WORK/out")" >&2
    return 1
  fi
  cat "$WORK/out"
}

# upload COLLECTION FILE MIME DATA [TOKEN]: a multipart create; the new document.
upload() {
  local c=$1 file=$2 mime=$3 data=$4 token=${5:-$TOKEN}
  STATUS=$(curl -sS -o "$WORK/out" -w '%{http_code}' -X POST "$URL/api/$c" \
    -H "Authorization: Bearer $token" \
    -F "file=@$file;type=$mime" --form-string "_payload=$data")
  [ "${STATUS:0:1}" = 2 ] || die "upload to $c answered $STATUS: $(cat "$WORK/out")"
  cat "$WORK/out"
}

login() {
  call POST /api/auth/login "$(jq -nc --arg e "$1" --arg p "$2" '{email:$e,password:$p,bearer:true}')" "" |
    jq -er .token
}

# --- Setup: the first Admin, or stop. ---------------------------------------
say "waiting for $URL"
for _ in $(seq 1 120); do
  needed=$(curl -sf "$URL/api/setup" 2>/dev/null | jq -r .needed 2>/dev/null) && break
  sleep 0.5
done
[ -n "${needed:-}" ] || die "no answer from $URL/api/setup"
[ "$needed" = true ] || die "already seeded: $URL has accounts"
SETUP_TOKEN=${SEED_SETUP_TOKEN:-}
if [ "$(curl -sf "$URL/api/setup" | jq -r '.tokenRequired // false')" = true ] && [ -z "$SETUP_TOKEN" ]; then
  die "setup needs its token: set SEED_SETUP_TOKEN from tachyon setup-token on the host"
fi

# The live preview routes answer a preflight from site_url's origin before any
# sign-in, and only when site_url is set: proof that shares and previews will work.
# Headers read with -D, which every curl has.
allowed=$(curl -sS -o /dev/null -D - -X OPTIONS \
  -H "Origin: $ORIGIN" -H 'Access-Control-Request-Method: POST' \
  "$URL/api/probe/00000000-0000-0000-0000-000000000000/live-preview" |
  tr -d '\r' | awk 'tolower($1) == "access-control-allow-origin:" { print $2 }')
[ "$allowed" = "$ORIGIN" ] ||
  die "the server's [live_preview] site_url isn't on $ORIGIN; set it (or SEED_SITE_URL) before seeding"

ADMIN_EMAIL=admin@example.com
ADMIN_PASSWORD=fixture-admin-password-1
if ! call POST /api/setup "$(jq -nc --arg e $ADMIN_EMAIL --arg p $ADMIN_PASSWORD \
  --arg t "$SETUP_TOKEN" '{email:$e,name:"Ada Admin",password:$p} + (if $t == "" then {} else {token:$t} end)')" "" >/dev/null; then
  [ "$STATUS" = 409 ] && die "already seeded: setup answered 409"
  exit 1
fi
TOKEN=$(login $ADMIN_EMAIL $ADMIN_PASSWORD)
say "admin made"

# --- Roles and accounts. ------------------------------------------------------
call POST /api/admin/roles '{"slug":"reviewer","name":"Reviewer","abilities":{"content":"own","schemas":false,"users":false}}' >/dev/null
users='[]'
for role in editor author viewer reviewer; do
  email="$role@example.com"
  # Checked against breach lists only here, after setup, so random: never listed.
  password="seed-$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"
  id=$(call POST /api/users "$(jq -nc --arg e "$email" --arg p "$password" --arg r "$role" \
    '{email:$e,password:$p,role:$r,name:(($r[0:1]|ascii_upcase) + $r[1:] + " Example")}')" | jq -r .id)
  users=$(jq -c --arg r "$role" --arg e "$email" --arg p "$password" --arg i "$id" \
    '. + [{role:$r,email:$e,password:$p,id:$i}]' <<<"$users")
done
say "users made"

# --- Schemas. ---------------------------------------------------------------
schema() { call POST /api/admin/collections "$1" >/dev/null; }
staff='{"role":["admin","editor"]}'

schema '{"slug":"cta","kind":"block","fields":[{"name":"label","type":"text","required":true},{"name":"href","type":"url"}]}'
schema '{"slug":"tags","fields":[{"name":"name","type":"text","required":true,"unique":true},{"name":"slug","type":"slug","from":"name"}],"admin":{"useAsTitle":"name"}}'
schema '{"slug":"media","upload":{"mimeTypes":["image/svg+xml","image/png"]},"fields":[{"name":"alt","type":"text"}]}'
schema "$(jq -nc --argjson s "$staff" '{slug:"private_files",upload:true,
  access:{read:$s,create:$s,update:$s,delete:$s},fields:[{name:"note",type:"text"}]}')"
schema '{"slug":"contact","access":{"read":{"role":"admin"},"create":{"or":[{"signedIn":true},{"signedIn":false}]}},
  "fields":[{"name":"name","type":"text","required":true},{"name":"email","type":"email","required":true},{"name":"message","type":"textarea"}]}'

# Every field type, with drafts, a preview and share URL, and field rules that
# hide `internal` and `budget` from Viewers and Authors.
kitchen=$(jq -nc --argjson s "$staff" '{
  slug: "kitchen",
  versions: {drafts: true, maxVersions: 20},
  admin: {useAsTitle: "title", preview: {url: "/kitchen/{id}", shareUrl: "/share/{token}"}},
  fields: [
    {name: "title", type: "text", required: true, maxLength: 120},
    {name: "tagsText", type: "text", hasMany: true},
    {name: "summary", type: "textarea"},
    {name: "rating", type: "number", min: 0, max: 5},
    {name: "scores", type: "number", hasMany: true, integer: true},
    {name: "featured", type: "boolean"},
    {name: "flag", type: "checkbox"},
    {name: "publishOn", type: "date"},
    {name: "birthday", type: "date", dateOnly: true},
    {name: "contactEmail", type: "email"},
    {name: "website", type: "url"},
    {name: "category", type: "select", options: ["news", {label: "How-to", value: "howto"}]},
    {name: "colours", type: "select", multiple: true, options: ["red", "green", "blue"]},
    {name: "size", type: "radio", options: ["s", "m", "l"]},
    {name: "snippet", type: "code", language: "rust"},
    {name: "location", type: "point"},
    {name: "slug", type: "slug", from: "title"},
    {name: "tag", type: "relationship", relationTo: "tags"},
    {name: "tagList", type: "relationship", relationTo: "tags", hasMany: true},
    {name: "anyLink", type: "relationship", relationTo: ["tags", "media"]},
    {name: "parent", type: "relationship", relationTo: "kitchen"},
    {name: "children", type: "join", collection: "kitchen", on: "parent"},
    {name: "hero", type: "upload", relationTo: "media"},
    {name: "extra", type: "json"},
    {name: "seo", type: "group", fields: [{name: "metaTitle", type: "text"}, {name: "noIndex", type: "boolean"}]},
    {name: "steps", type: "array", fields: [{name: "text", type: "text"}]},
    {name: "layout", type: "blocks", blocks: [
      {slug: "quote", fields: [{name: "text", type: "textarea"}, {name: "by", type: "text"}]},
      {blockRef: "cta"}]},
    {name: "body", type: "richText"},
    {type: "row", fields: [{name: "left", type: "text"}, {name: "right", type: "text"}]},
    {type: "collapsible", label: "More", fields: [{name: "aside", type: "text"}]},
    {type: "tabs", tabs: [
      {label: "Plain", fields: [{name: "plainTab", type: "text"}]},
      {name: "social", label: "Social", fields: [{name: "handle", type: "text"}]}]},
    {name: "internal", type: "text", access: {read: $s, create: $s, update: $s}},
    {name: "budget", type: "number", access: {read: $s, create: $s, update: $s}}
  ]}')
schema "$kitchen"
say "schemas made"

# --- Keys, one per scope. -------------------------------------------------------
keys='[]'
for scope in kitchen:read kitchen:read:drafts kitchen:write kitchen:publish kitchen:share '*:read' admin; do
  key=$(call POST /api/auth/keys "$(jq -nc --arg s "$scope" '{name:("fixture " + $s),scopes:[$s]}')" | jq -r .key)
  keys=$(jq -c --arg s "$scope" --arg k "$key" '. + [{scope:$s,key:$k}]' <<<"$keys")
done
say "keys made"

# --- Documents. -----------------------------------------------------------------
id_of() { jq -er .id; }
tag1=$(call POST /api/tags '{"name":"Alpha"}' | id_of)
tag2=$(call POST /api/tags '{"name":"Beta"}' | id_of)
tag3=$(call POST /api/tags '{"name":"Gamma"}' | id_of)

printf '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#f60"/></svg>\n' >"$WORK/dot.svg"
# A 1x1 transparent PNG.
printf 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==' |
  base64 -d >"$WORK/pixel.png"
printf 'A private note for the fixture.\n' >"$WORK/note.txt"
svg=$(upload media "$WORK/dot.svg" image/svg+xml '{"alt":"An orange square"}' | id_of)
png=$(upload media "$WORK/pixel.png" image/png '{"alt":"One pixel"}' | id_of)
private=$(upload private_files "$WORK/note.txt" text/plain '{"note":"staff only"}' | id_of)
say "uploads made"

rich='{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Hello, "},{"type":"text","marks":[{"type":"bold"}],"text":"fixture"}]}]}'
full=$(jq -nc --arg t1 "$tag1" --arg t2 "$tag2" --arg t3 "$tag3" --arg svg "$svg" --arg png "$png" --argjson rich "$rich" '{
  title: "Everything at once", tagsText: ["one", "two"], summary: "Two\nlines",
  rating: 4.5, scores: [1, 2, 3], featured: true, flag: false,
  publishOn: "2026-01-02T03:04:05.000Z", birthday: "1990-05-17",
  contactEmail: "someone@example.com", website: "https://example.com/page",
  category: "howto", colours: ["red", "blue"], size: "m",
  snippet: "fn main() {}", location: [-105.27, 40.01],
  tag: $t1, tagList: [$t2, $t3], anyLink: {relationTo: "media", value: $png},
  hero: $svg, extra: {nested: {list: [1, "two", null]}},
  seo: {metaTitle: "Meta", noIndex: false}, steps: [{text: "First"}, {text: "Second"}],
  layout: [{blockType: "quote", text: "Be brief.", by: "Someone"}, {blockType: "cta", label: "Go", href: "https://example.com"}],
  body: $rich, left: "L", right: "R", aside: "Folded", plainTab: "Plain", social: {handle: "@example"},
  internal: "staff eyes only", budget: 1200}')
k1=$(call POST /api/kitchen "$full" | id_of)
# History: two more saves, a publish, then a draft ahead of what's published.
call PATCH "/api/kitchen/$k1" '{"summary":"Second save"}' >/dev/null
call PATCH "/api/kitchen/$k1" '{"rating":5}' >/dev/null
call POST "/api/kitchen/$k1/publish" '' >/dev/null
call PATCH "/api/kitchen/$k1" '{"title":"Everything at once, edited"}' >/dev/null

k2=$(call POST /api/kitchen "$(jq -nc --arg p "$k1" '{title:"A child, published",parent:$p}')" | id_of)
call POST "/api/kitchen/$k2/publish" '' >/dev/null
k3=$(call POST /api/kitchen '{"title":"Waiting for its date"}' | id_of)
# Five years (of 365 days) from now, to the second: never in the past, which the
# server refuses, and well inside schedule.rs's 10-year cap. jq's clock, so it's the
# same on macOS and GNU. Each fixture records the time it got as scheduledJob.runAt.
PUBLISH_AT=$(jq -nr '(now + 5 * 365 * 86400) | floor | todate')
call PUT "/api/kitchen/$k3/schedule" "{\"publishAt\":\"$PUBLISH_AT\"}" >/dev/null
say "drafts, history and schedule made"

author_password=$(jq -r '.[] | select(.role=="author") | .password' <<<"$users")
author=$(login author@example.com "$author_password")
k4=$(call POST /api/kitchen '{"title":"An Author wrote this"}' "$author" | id_of)

c1=$(call POST /api/contact '{"name":"Visitor","email":"visitor@example.com","message":"Hello from the form"}' "" | id_of)

# The Trash: a published document, a draft-only one and a tag.
k5=$(call POST /api/kitchen '{"title":"Binned after publishing"}' | id_of)
call POST "/api/kitchen/$k5/publish" '' >/dev/null
k6=$(call POST /api/kitchen '{"title":"Binned as a draft"}' | id_of)
tag4=$(call POST /api/tags '{"name":"Binned"}' | id_of)
call DELETE "/api/kitchen/$k5" >/dev/null
call DELETE "/api/kitchen/$k6" >/dev/null
call DELETE "/api/tags/$tag4" >/dev/null
say "trash made"

share=$(call POST "/api/kitchen/$k1/share" '{"expiresIn":604800,"note":"fixture review"}')
preview=$(call POST "/api/kitchen/$k1/preview" '{"previewToken":true}')
say "share link and preview token made"

jq -n --arg url "$URL" --arg v "$VERSION" --arg e $ADMIN_EMAIL --arg p $ADMIN_PASSWORD --arg t "$TOKEN" \
  --argjson users "$users" --argjson keys "$keys" --argjson share "$share" --argjson preview "$preview" \
  --arg k1 "$k1" --arg k2 "$k2" --arg k3 "$k3" --arg k4 "$k4" --arg k5 "$k5" --arg k6 "$k6" \
  --arg tag1 "$tag1" --arg tag2 "$tag2" --arg tag3 "$tag3" --arg tag4 "$tag4" \
  --arg svg "$svg" --arg png "$png" --arg private "$private" --arg c1 "$c1" --arg at "$PUBLISH_AT" '{
  url: $url, seedVersion: $v,
  admin: {email: $e, password: $p, token: $t},
  users: $users, keys: $keys,
  documents: {
    kitchen: {history: $k1, child: $k2, scheduled: $k3, byAuthor: $k4},
    tags: [$tag1, $tag2, $tag3], media: [$svg, $png], private_files: [$private], contact: [$c1]
  },
  trash: {kitchen: [$k5, $k6], tags: [$tag4]},
  schedule: {collection: "kitchen", document: $k3, publishAt: $at},
  share: {document: $k1, id: $share.id, token: $share.token, expiresAt: $share.expiresAt},
  previewToken: {document: $k1, token: $preview.previewToken.token, expiresAt: $preview.previewToken.expiresAt}
}'
