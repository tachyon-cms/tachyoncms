# TachyonCMS soak harness

This directory contains a self-contained, standard-library-only soak test for
TachyonCMS. It seeds a fresh server through the public HTTP API, drives a
bounded mix of real requests, samples the server's RSS and PostgreSQL
connections, and compares sustained early/late trends after warm-up.

There is no leak-injection code here, and none belongs in `crates/`. The
harness self-test proves the detector works by holding real PostgreSQL
connections open directly from Python, then releasing them in a guaranteed
cleanup path.

## Files

| File | Purpose |
| --- | --- |
| `seed.py` | Creates authors, categories, tags, posts, drafts, a site global and scheduled-post documents through the API. |
| `workload.py` | Persistent-connection HTTP driver with configurable operation mix and bounded document/job creation. |
| `monitor.py` | Reads `/proc/<pid>/status` and queries `pg_stat_activity` using a small built-in PostgreSQL wire client. |
| `metrics.py` | Per-interval aggregation, percentiles, CSV/JSON samples. |
| `analyze.py` | Warm-up exclusion, early/late windows, regression and pass/fail decisions. |
| `soak.py` | Orchestrates the workload, monitor, metric files and final report. |
| `selftest.py` | Real PostgreSQL connection-growth self-test with cleanup verification. |
| `test_soak.py` | Unit tests for detection, windows, spikes, insufficient samples and cleanup. |
| `README.md` | This document. |

The GitHub Actions workflow lives at `.github/workflows/soak.yml`.

## Requirements

- Linux for `/proc/<pid>/status` monitoring. The workflow uses Ubuntu.
- Python 3.10 or newer, standard library only.
- A built `tachyon` binary.
- A fresh PostgreSQL database.
- `git` and, for the workflow, the same Rust/nasm setup as `.github/workflows/ci.yml`.

The harness speaks plain TCP PostgreSQL. It does not support Unix sockets or
`sslmode=require`; both the local Docker setup and the CI service use TCP
without SSL.

## Local execution

From the repository root:

```bash
# A fresh database (removes the local development volume).
docker compose down -v
docker compose up -d
until pg_isready -h 127.0.0.1 -p 54329 -U tachyon; do sleep 1; done

export TACHYON_DATABASE_URL='postgres://tachyon:tachyon@127.0.0.1:54329/tachyon'
export TACHYON_SOAK_DATABASE_URL="$TACHYON_DATABASE_URL"
export TACHYON_LISTEN='127.0.0.1:3000'
export TACHYON_JOBS__WORKERS='2'
export TACHYON_AUTH__BREACH_CHECK='false'
export TACHYON_SOAK_EMAIL='soak@example.com'
export TACHYON_SOAK_PASSWORD='a long soak passphrase'

cargo build -p tachyon
./target/debug/tachyon serve \
  >"$TMPDIR/tachyon.stdout.log" 2>"$TMPDIR/tachyon.stderr.log" &
SERVER_PID=$!
```

Wait for the server, then seed outside the measured period:

```bash
for _ in $(seq 1 120); do
  curl -fsS http://127.0.0.1:3000/api/setup >/dev/null && break
  sleep 1
done

python3 bench/soak/seed.py \
  --base-url http://127.0.0.1:3000 \
  --manifest "$TMPDIR/seed.json" \
  --posts 3000 \
  | tee "$TMPDIR/seed.log"
```

Run a development-length soak (the workflow default is two hours):

```bash
python3 bench/soak/soak.py \
  --base-url http://127.0.0.1:3000 \
  --pid "$SERVER_PID" \
  --database-url "$TACHYON_SOAK_DATABASE_URL" \
  --manifest "$TMPDIR/seed.json" \
  --out "$TMPDIR/soak" \
  --duration-minutes 10 \
  --warmup-minutes 1 \
  --early-window-minutes 2 \
  --late-window-minutes 2 \
  --concurrency 8
```

Stop the server when finished:

```bash
kill "$SERVER_PID"
wait "$SERVER_PID" 2>/dev/null || true
```

The output directory contains:

- `metrics.csv` — one timestamped row per interval.
- `metrics.json` — the same samples as JSON objects.
- `report.json` — machine-readable verdict and check details.
- `report.md` — human-readable report.

Do not use `cargo run ... &` when the PID is needed: `$!` is Cargo's PID, not
the server's. Build first and launch the binary directly.

## Workflow execution

Open **Actions → Soak → Run workflow**. The workflow is `workflow_dispatch`
only; there is no nightly schedule.

Inputs include:

- `duration_minutes` — default `120`.
- `warmup_minutes` — default `5`.
- `early_window_minutes` / `late_window_minutes` — default `10` each.
- `interval_seconds` — default `5`.
- `concurrency` — default `8`.
- seed sizes: authors, categories, tags, posts, scheduled posts.
- `postgres_version` — default `18`.
- `retention_days` — default `30`.

For a development run, set a shorter duration and smaller windows. The analysis
will fail clearly rather than passing if the measured period is too short for
the configured windows.

The workflow:

1. Starts a fresh PostgreSQL service.
2. Builds the `tachyon` binary.
3. Starts it directly and records its PID.
4. Runs `seed.py` before measurement.
5. Runs `soak.py`.
6. Stops the server with `if: always()`.
7. Uploads metrics, reports, seed log and server logs with `if: always()`.

No secret is uploaded. The ephemeral CI database password is only in the job
environment; the API token is never written to the manifest or artifacts.

## Workload composition

The default mix is:

| Operation | Default weight | Request |
| --- | ---: | --- |
| `anon_list` | 0.20 | `GET /api/posts?limit=20&where[featured][equals]=true&sort=-publishedOn` |
| `anon_get` | 0.15 | `GET /api/posts/{id}?depth=1` |
| `global_read` | 0.05 | `GET /api/globals/site` |
| `auth_draft_list` | 0.14 | `GET /api/posts?draft=true&limit=20&sort=-updatedAt` |
| `auth_draft_get` | 0.10 | `GET /api/posts/{id}?draft=true&depth=1` |
| `update` | 0.14 | `PATCH /api/posts/{id}` with a new title |
| `create` | 0.06 | `POST /api/posts` with relationships |
| `publish` | 0.08 | `POST /api/posts/{id}/publish` |
| `schedule` | 0.08 | `PUT /api/posts/{id}/schedule` |
| `auth_probe` | 0.00 | Signed-out `GET /api/auth/me`, expected 401/403 |

Change the mix without editing code:

```bash
python3 bench/soak/soak.py ... --mix anon_list=0.4,anon_get=0.3,auth_draft_list=0.3
```

Creation is bounded by `--max-created-docs` (default 200). Scheduling is
bounded by `--max-schedule-ops` (default 60) and schedules only the dedicated
`--scheduled-posts` documents. When a cap is reached, that operation falls back
to an update or draft read instead of creating unbounded rows.

The `auth_probe` operation is disabled by default. When enabled, a 401/403 is
recorded as an expected 4xx and is not treated as an unexpected workload
failure.

## Metrics and thresholds

Every sample records:

- UTC timestamp and elapsed seconds.
- Server `VmRSS` in KiB.
- PostgreSQL total, active, idle and idle-in-transaction connections.
- Request count.
- HTTP 4xx and 5xx counts.
- Expected 4xx and unexpected error counts.
- Error rate.
- p50/p95/p99 latency in milliseconds.

The defaults are designed so a single spike does not fail a run:

| Check | Default threshold |
| --- | --- |
| RSS | late median is at least `max(16 MiB, 10% of early median)` **and** post-warm-up slope is at least `1 MiB/min` with `R² >= 0.80` |
| PostgreSQL connections | late median is at least early maximum + `2`, sustained for at least `3` samples |
| Latency | late median p95 reaches `min(1.5 × early p95, early p95 + 100 ms)` for at least half the late window |
| Errors | late median unexpected error rate is at least `max(1%, early + 0.5 percentage points)`, sustained for at least `3` samples |

All values are configurable; see `python3 bench/soak/soak.py --help` and
`python3 bench/soak/analyze.py --help`.

The PostgreSQL check deliberately does **not** assume `database_pool + 1`. That
bound depends on workers, the schema listener and deployment details. The
check compares the late window with the early baseline, then reports the
observed counts so a maintainer can establish the real steady state.

## Interpreting a report

Start with `report.md`:

- **Status** is `pass` only when every check passes.
- **Measurement windows** show exactly which samples were compared.
- **Checks** show observed values beside the thresholds that produced the
  decision.
- A runtime failure, a dead server PID, or too few samples is a clear failure,
  not a pass.

Then inspect `metrics.csv`:

- A gradually increasing `rss_kib` with a high regression `R²` is the strongest
  leak signal.
- A rising `pg_total` while `pg_active` stays low suggests leaked idle
  connections.
- A rising `pg_idle_in_tx` suggests a transaction or connection-lifecycle bug.
- A latency rise limited to one interval is a spike; a sustained p95 shift
  across the late window is a regression.
- Expected 4xx responses are separated from unexpected 4xx/5xx/transport
  failures.

Re-analyze an existing CSV without running a new soak:

```bash
python3 bench/soak/analyze.py /path/to/metrics.csv
python3 bench/soak/analyze.py /path/to/metrics.csv --json
```

## Self-tests

Run the unit and harness tests:

```bash
python3 -m unittest discover -s bench/soak -p 'test_*.py' -v
```

The connection-cleanup test is skipped unless a PostgreSQL URL is available:

```bash
export TACHYON_SOAK_SELFTEST_DATABASE_URL='postgres://tachyon:tachyon@127.0.0.1:54329/tachyon'
python3 -m unittest discover -s bench/soak -p 'test_*.py' -v
```

Run the real connection-growth self-test directly:

```bash
python3 bench/soak/selftest.py \
  --database-url "$TACHYON_SOAK_SELFTEST_DATABASE_URL" \
  --hold-connections 5 \
  --samples 5 \
  --interval 0.2
```

The self-test:

1. Opens a probe connection and records the baseline `pg_stat_activity` count.
2. Opens several additional direct PostgreSQL connections from Python.
3. Samples the elevated count through the same monitor query.
4. Confirms that the connection-growth detector fails on the synthetic early/late
   samples.
5. Closes every held connection in a `finally` block.
6. Samples again and confirms the count returned to the baseline.

It never starts or modifies the Tachyon server.

## Linux `/proc` limitation

Server RSS is read from `/proc/<pid>/status` (`VmRSS`). This is available on
Linux, including the Ubuntu GitHub runner and WSL, but not on native macOS or
Windows. On those platforms the monitor will fail clearly rather than reporting
a false pass. Use a Linux container, WSL, or CI to run a soak with RSS checks.

## Reproducing a real server leak demonstration

The contribution deliberately contains no leak flags, leak environment
variables, or dormant leak code. To demonstrate a real server leak:

1. Create a throwaway branch, separate from the contribution branch.
2. In that branch only, add an intentional leak to the server (for example,
   retain a fixed allocation per request, or open and forget a PostgreSQL
   connection).
3. Build that branch, start it, seed it, and run the same harness with a short
   duration and appropriately small windows.
4. Confirm the report fails with the expected RSS or connection check and
   artifact values. A clean build must still pass.
5. Delete the branch and do not include the leak patch, flag, environment
   variable or commit in the contribution.

The harness self-test is the only leak-like behavior that belongs in this
directory, and it leaks only Python-held PostgreSQL connections, never server
state.
