#!/usr/bin/env python3
"""Fail when a new migration builds an index on a table that already has rows.

A migration runs in one transaction. `CREATE INDEX` there blocks every write to its
table until the build ends, and a deployed database's `documents` can take minutes.
`CREATE INDEX CONCURRENTLY` in a `-- no-transaction` file doesn't help either: servers
run migrations under sqlx's blocking lock, so when two start together the build waits
on the other server's session while that session waits on the lock (#584, #652).

So past the last migration a release shipped (CUTOFF), an index on a table the same
file doesn't create is built at startup instead, under the build lock, the way
`ensure_time_indexes` in crates/tachyon-db/src/indexes.rs builds the time indexes.

    scripts/check_migrations.py [dir]   (default: crates/tachyon-db/migrations)
"""
import re
import sys
from pathlib import Path

# The newest migration in a release (v0.6.0). Those before it ran on databases already.
CUTOFF = "20261214000000"

INDEX = re.compile(
    r"\bcreate\s+(?:unique\s+)?index\s+(concurrently\s+)?(?:if\s+not\s+exists\s+)?"
    r"(?:\w+\s+)?on\s+(?:only\s+)?([\w.\"]+)",
    re.I,
)
TABLE = re.compile(r"\bcreate\s+table\s+(?:if\s+not\s+exists\s+)?([\w.\"]+)", re.I)
HEAL = "build the index at startup under the build lock instead, as ensure_time_indexes in crates/tachyon-db/src/indexes.rs does (its doc comment says how)"


def bare(name: str) -> str:
    """A table's name without its schema or quotes."""
    return name.split(".")[-1].strip('"').lower()


def problems(path: Path) -> list[str]:
    sql = path.read_text()
    # Comments say nothing a check should read.
    code = re.sub(r"--[^\n]*", "", re.sub(r"/\*.*?\*/", "", sql, flags=re.S))
    made = {bare(t) for t in TABLE.findall(code)}
    out = []
    # Any CONCURRENTLY (an index build, DROP, REINDEX) waits out other sessions' snapshots.
    if re.search(r"\bconcurrently\b", code, re.I):
        out.append(f"{path.name}: CONCURRENTLY in a migration deadlocks when two servers start together; {HEAL}")
    for m in INDEX.finditer(code):
        concurrent, table = m.group(1), bare(m.group(2))
        if not concurrent and table not in made:
            out.append(f"{path.name}: an index on {table}, which already has rows, blocks its writes for the whole build; {HEAL}")
    return out


def main(argv: list[str]) -> int:
    root = Path(argv[1]) if len(argv) > 1 else Path(__file__).resolve().parent.parent / "crates/tachyon-db/migrations"
    found = []
    for path in sorted(root.glob("*.sql")):
        if path.name.split("_", 1)[0] > CUTOFF:
            found += problems(path)
    for p in found:
        print(p, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
