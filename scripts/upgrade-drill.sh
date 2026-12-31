#!/usr/bin/env bash
# The upgrade drill: what CI's drill-upgrade and drill-roundtrip jobs run, and the
# same thing run by hand.
#
#   scripts/upgrade-drill.sh upgrade crates/tachyon/tests/upgrade-fixtures/v0.6.0
#   scripts/upgrade-drill.sh roundtrip
#
# upgrade    restores a released version's fixture (its dump and uploads) into a new
#            database, serves it with this build, which migrates it, and runs the smoke
#            test (crates/tachyon/tests/upgrade_drill.rs) against it.
# roundtrip  seeds a fresh database with this build and seed.sh, records its
#            expect.json, `pg_dump -Fc`s it, `pg_restore`s it into another database,
#            copies the uploads, serves that, and runs the same smoke test.
#
# PG          the Postgres container; psql, pg_dump and pg_restore run inside it
#             (`docker exec`), so the client is always the server's own version
# PG_URL      the same server from here, without a database, such as
#             postgres://tachyon:tachyon@127.0.0.1:54381; user tachyon
# TACHYON_BIN the tachyon to test, default target/release/tachyon
# DRILL_TEST  the smoke test's binary, default target/release/upgrade_drill
# DRILL_PORT  where the server listens, default 3000
# WORK        where the servers run and log, default a new temporary directory
#
# It drops and remakes its own databases (drill, seeded, restored) on PG, so a run
# can repeat on the same server. Point it at a throwaway Postgres only.
# Needs docker, curl, jq and gzip.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
: "${PG:?the Postgres container}" "${PG_URL:?the Postgres URL, without a database}"
BIN=${TACHYON_BIN:-target/release/tachyon}
# Absolute, as each server runs in its own directory.
[ "${BIN#/}" != "$BIN" ] || BIN=$PWD/$BIN
TEST=${DRILL_TEST:-target/release/upgrade_drill}
PORT=${DRILL_PORT:-3000}
export URL=http://127.0.0.1:$PORT PG SITE_URL=http://localhost:4321
WORK=${WORK:-$(mktemp -d)}
mkdir -p "$WORK"
for f in "$BIN" "$TEST"; do [ -x "$f" ] || { echo "upgrade-drill: $f isn't built" >&2; exit 2; }; done

say() { echo "upgrade-drill: $*" >&2; }
psql_in() { docker exec -i "$PG" psql -v ON_ERROR_STOP=1 -q -U tachyon "$@"; }
# fresh NAME: a new, empty database NAME, dropping the one an earlier run left.
fresh() { psql_in -d tachyon -c "DROP DATABASE IF EXISTS $1 WITH (FORCE)" -c "CREATE DATABASE $1"; }

SERVER=
stop() {
  [ -n "$SERVER" ] || return 0
  kill "$SERVER" 2>/dev/null || true
  wait "$SERVER" 2>/dev/null || true
  SERVER=
}
trap stop EXIT

# serve DATABASE DIR: `tachyon serve` on DATABASE, in DIR (local uploads are DIR/uploads),
# until `tachyon health` says it's ready. A server that exits first, such as on a
# released migration whose checksum changed, fails the run with its log.
serve() {
  local db=$1 dir=$2
  mkdir -p "$dir"
  (cd "$dir" && exec env TACHYON_DATABASE_URL="$PG_URL/$db" TACHYON_LISTEN="127.0.0.1:$PORT" \
    TACHYON_PUBLIC_URL="$URL" TACHYON_AUTH__BREACH_CHECK=false \
    TACHYON_LIVE_PREVIEW__SITE_URL="$SITE_URL" "$BIN" serve >"$dir/serve.log" 2>&1) &
  SERVER=$!
  # A deadline, not a count of tries: a hung server makes each health check wait 3 s.
  local deadline=$((SECONDS + 120))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if ! kill -0 "$SERVER" 2>/dev/null; then
      wait "$SERVER" || true
      SERVER=
      echo "upgrade-drill: the server on $db exited before it was ready:" >&2
      cat "$dir/serve.log" >&2
      exit 1
    fi
    "$BIN" health --url "$URL" >/dev/null 2>&1 && { say "serving $db at $URL"; return 0; }
    sleep 1
  done
  echo "upgrade-drill: the server on $db wasn't ready in 120 s:" >&2
  tail -n 50 "$dir/serve.log" >&2
  exit 1
}

# smoke DATABASE EXPECT: every test in upgrade_drill, and exactly five, so a renamed or
# skipped one fails the run instead of passing with nothing checked.
smoke() {
  TACHYON_DRILL_URL=$URL TACHYON_DRILL_EXPECT=$2 TACHYON_DRILL_DATABASE_URL="$PG_URL/$1" \
    TACHYON_DRILL_BIN=$BIN "$TEST" --ignored 2>&1 | tee "$WORK/smoke-$1.log"
  grep -q "test result: ok. 5 passed; 0 failed" "$WORK/smoke-$1.log"
}

case ${1:-} in
upgrade)
  FIXTURE=$(cd "${2:?usage: $0 upgrade <fixture dir>}" && pwd)
  say "restoring $(basename "$FIXTURE")"
  fresh drill
  gzip -dc "$FIXTURE/dump.sql.gz" | psql_in -d drill >/dev/null
  mkdir -p "$WORK/drill"
  tar -xzf "$FIXTURE/uploads.tar.gz" -C "$WORK/drill"
  serve drill "$WORK/drill"
  smoke drill "$FIXTURE/expect.json"
  ;;
roundtrip)
  fresh seeded
  serve seeded "$WORK/seeded"
  # A fresh server asks for the setup token it prints once; the binary mints another.
  TOKEN=$(env TACHYON_DATABASE_URL="$PG_URL/seeded" TACHYON_PUBLIC_URL="$URL" "$BIN" setup-token |
    sed -n 's/.*#token=//p' | head -n1)
  [ -n "$TOKEN" ] || { echo "upgrade-drill: tachyon setup-token printed no token" >&2; exit 1; }
  TACHYON_URL=$URL SEED_SITE_URL=$SITE_URL SEED_SETUP_TOKEN=$TOKEN \
    "$ROOT/security/test-instance/seed.sh" >"$WORK/creds.json"
  CREDS="$WORK/creds.json" DB=seeded PUBLIC_URL=$URL \
    TAG=current IMAGE="$BIN" "$ROOT/scripts/record-expect.sh" >"$WORK/expect.json"
  # Stopped first, so nothing writes while the dump runs.
  stop
  say "dumping and restoring"
  docker exec "$PG" pg_dump -U tachyon -d seeded -Fc --no-unlogged-table-data >"$WORK/seeded.dump"
  fresh restored
  docker exec -i "$PG" pg_restore -U tachyon -d restored --no-owner --exit-on-error <"$WORK/seeded.dump"
  mkdir -p "$WORK/restored"
  cp -R "$WORK/seeded/uploads" "$WORK/restored/"
  serve restored "$WORK/restored"
  smoke restored "$WORK/expect.json"
  ;;
*)
  echo "usage: $0 upgrade <fixture dir> | roundtrip" >&2
  exit 2
  ;;
esac
say "passed"
