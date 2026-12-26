#!/usr/bin/env bash
# Counts the consecutive first-attempt green CI runs on main, newest first.
# Cancelled and in-progress runs are skipped; any other run ends the streak.
# Exits 0 at 50 or more. `--json FILE` reads a saved API response instead of calling gh.
set -euo pipefail

if [ "${1:-}" = "--json" ]; then
  src=$(cat "$2")
else
  src=$(gh api 'repos/tachyon-cms/tachyoncms/actions/workflows/ci.yml/runs?branch=main&event=push&per_page=100' --paginate)
fi

# --paginate emits one JSON object per page, so slurp them into one list.
n=$(printf '%s' "$src" | jq -s '
  [.[].workflow_runs[] | select(.conclusion != "cancelled" and .conclusion != null)]
  | (map(.conclusion == "success" and .run_attempt == 1) | index(false)) // length')

echo "streak: $n"
[ "$n" -ge 50 ]
