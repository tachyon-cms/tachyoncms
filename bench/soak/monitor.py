"""RSS and PostgreSQL monitoring for the TachyonCMS soak harness.

PostgreSQL is queried through the `psql` client, the same client the GitHub
runner already has. Passwords are passed through libpq environment variables,
never argv, and are not printed in errors or reports.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit


class MonitorError(RuntimeError):
    pass


class ServerExited(MonitorError):
    pass


def validate_proc() -> None:
    """Fail clearly when this is not a Linux /proc host."""
    if not Path("/proc/self/status").is_file():
        raise MonitorError(
            "RSS monitoring requires Linux /proc; use Linux, WSL, or the soak workflow"
        )


def read_rss_kib(pid: int) -> int:
    validate_proc()
    path = f"/proc/{pid}/status"
    try:
        with open(path, encoding="ascii", errors="replace") as handle:
            for line in handle:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except FileNotFoundError as exc:
        raise ServerExited(f"server process {pid} is gone") from exc
    except OSError as exc:
        raise MonitorError(f"could not read {path}: {exc}") from exc
    raise MonitorError(f"{path} has no VmRSS field")


def _psql_binary() -> str:
    psql = shutil.which("psql")
    if psql is None:
        raise MonitorError("psql is required for PostgreSQL monitoring; install the PostgreSQL client")
    return psql


def _database_env(database_url: str, application_name: str) -> dict[str, str]:
    parsed = urlsplit(database_url)
    if parsed.scheme not in ("postgres", "postgresql"):
        raise MonitorError("database URL must start with postgres:// or postgresql://")
    env = os.environ.copy()
    env["PGHOST"] = parsed.hostname or "127.0.0.1"
    env["PGPORT"] = str(parsed.port or 5432)
    env["PGDATABASE"] = unquote(parsed.path.lstrip("/")) or unquote(parsed.username or "")
    if parsed.username:
        env["PGUSER"] = unquote(parsed.username)
    if parsed.password:
        env["PGPASSWORD"] = unquote(parsed.password)
    sslmode = (parse_qs(parsed.query).get("sslmode") or [None])[0]
    if sslmode:
        env["PGSSLMODE"] = sslmode
    env["PGAPPNAME"] = application_name
    env["PGCONNECT_TIMEOUT"] = "10"
    return env


def _psql_command() -> list[str]:
    return [_psql_binary(), "-X", "-w", "-A", "-t", "-v", "ON_ERROR_STOP=1"]


CONNECTION_SQL = """
SELECT
  count(*)::text,
  count(*) FILTER (WHERE state = 'active')::text,
  count(*) FILTER (WHERE state = 'idle')::text,
  count(*) FILTER (WHERE state LIKE 'idle in transaction%')::text,
  count(*) FILTER (
    WHERE state = 'idle' AND now() - state_change > interval '60 seconds'
  )::text
FROM pg_stat_activity
WHERE datname = current_database()
  AND pid <> pg_backend_pid()
  AND backend_type = 'client backend'
""".strip()


def query_connection_counts(
    database_url: str, *, timeout: float = 10.0, application_name: str = "tachyon-soak-monitor"
) -> dict[str, int]:
    result = subprocess.run(
        _psql_command() + ["-c", CONNECTION_SQL],
        env=_database_env(database_url, application_name),
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    if result.returncode != 0:
        detail = (result.stderr or result.stdout or "").strip().replace("\n", " ")
        raise MonitorError(f"psql could not read pg_stat_activity: {detail[:300]}")
    lines = [line for line in result.stdout.splitlines() if line.strip()]
    if not lines:
        raise MonitorError("pg_stat_activity query returned no row")
    fields = lines[0].split("|")
    if len(fields) < 5:
        raise MonitorError("pg_stat_activity query returned an unexpected row")
    total, active, idle, idle_in_tx, idle_60s = (int(value or 0) for value in fields[:5])
    return {
        "pg_total": total,
        "pg_active": active,
        "pg_idle": idle,
        "pg_idle_in_tx": idle_in_tx,
        "pg_idle_60s": idle_60s,
    }


@dataclass
class MonitorSample:
    rss_kib: int
    pg_total: int
    pg_active: int
    pg_idle: int
    pg_idle_in_tx: int
    pg_idle_60s: int


class Monitor:
    """Reads the server's RSS and PostgreSQL's connection counters."""

    def __init__(self, pid: int, database_url: str, *, timeout: float = 10.0):
        self.pid = pid
        self.database_url = database_url
        self.timeout = timeout

    def sample(self) -> MonitorSample:
        rss = read_rss_kib(self.pid)
        counts = query_connection_counts(self.database_url, timeout=self.timeout)
        return MonitorSample(
            rss_kib=rss,
            pg_total=counts["pg_total"],
            pg_active=counts["pg_active"],
            pg_idle=counts["pg_idle"],
            pg_idle_in_tx=counts["pg_idle_in_tx"],
            pg_idle_60s=counts["pg_idle_60s"],
        )

    def close(self) -> None:
        return None

    def __enter__(self) -> "Monitor":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()


class HeldConnection:
    """A psql process holding one real PostgreSQL connection open."""

    def __init__(self, database_url: str, *, timeout: float = 10.0):
        self.timeout = timeout
        # Leave psql waiting for input rather than running pg_sleep: an idle
        # client backend closes promptly when the client goes away, while a
        # backend executing pg_sleep may not notice the disconnect.
        self._proc = subprocess.Popen(
            _psql_command(),
            env=_database_env(database_url, "tachyon-soak-selftest-held"),
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def close(self) -> None:
        if self._proc.poll() is not None:
            return
        self._proc.terminate()
        try:
            self._proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self._proc.kill()
            self._proc.wait(timeout=5)
        if self._proc.stdin is not None:
            try:
                self._proc.stdin.close()
            except OSError:
                pass

    def __enter__(self) -> "HeldConnection":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()
