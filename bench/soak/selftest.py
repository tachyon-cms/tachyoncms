"""Harness self-test for PostgreSQL connection-growth detection.

This opens real PostgreSQL connections through psql, samples the same
``Monitor`` used by a soak run over time, and verifies that the detector fails
on the growth. Every held connection is closed in a ``finally`` block, and the
script waits for the count to return to its baseline. It never starts, stops or
instruments the Tachyon server.
"""

from __future__ import annotations

import argparse
import json
import os
import time

from analyze import Thresholds, analyze
from metrics import Sample, utc_now_iso
from monitor import HeldConnection, Monitor, MonitorError, validate_proc


def _sample(elapsed_s: float, monitored, *, p95_ms: float = 20.0) -> Sample:
    return Sample(
        timestamp=utc_now_iso(),
        elapsed_s=elapsed_s,
        rss_kib=monitored.rss_kib,
        pg_total=monitored.pg_total,
        pg_active=monitored.pg_active,
        pg_idle=monitored.pg_idle,
        pg_idle_in_tx=monitored.pg_idle_in_tx,
        pg_idle_60s=monitored.pg_idle_60s,
        requests=1,
        http_4xx=0,
        http_5xx=0,
        expected_4xx=0,
        worker_errors=0,
        transport_errors=0,
        unexpected_errors=0,
        error_rate=0.0,
        p50_ms=p95_ms * 0.7,
        p95_ms=p95_ms,
        p99_ms=p95_ms * 1.2,
    )


def _wait_for(monitor: Monitor, predicate, timeout: float):
    deadline = time.monotonic() + timeout
    last = monitor.sample()
    while not predicate(last) and time.monotonic() < deadline:
        time.sleep(0.1)
        last = monitor.sample()
    return last


def run_connection_selftest(
    database_url: str,
    *,
    hold_connections: int = 5,
    samples: int = 5,
    interval: float = 0.2,
) -> dict:
    validate_proc()
    hold_connections = max(3, hold_connections)
    samples = max(3, samples)
    interval = max(0.01, interval)
    monitor = Monitor(os.getpid(), database_url)
    baseline_rows = []
    elevated_rows = []
    held: list[HeldConnection] = []
    after = None
    cleanup_ok = False
    try:
        for index in range(samples):
            baseline_rows.append((index * interval, monitor.sample()))
            time.sleep(interval)
        baseline_total = baseline_rows[-1][1].pg_total

        try:
            for _ in range(hold_connections):
                held.append(HeldConnection(database_url))
            _wait_for(
                monitor,
                lambda row: row.pg_total >= baseline_total + max(1, hold_connections),
                timeout=10.0,
            )
            for index in range(samples):
                elevated_rows.append(
                    ((samples + 1 + index) * interval, monitor.sample())
                )
                time.sleep(interval)
        finally:
            for connection in held:
                connection.close()
            held.clear()

        after = _wait_for(
            monitor,
            lambda row: row.pg_total <= baseline_total + 1,
            timeout=10.0,
        )
        cleanup_ok = after.pg_total <= baseline_total + 1

        thresholds = Thresholds(
            warmup_s=0.0,
            early_window_s=samples * interval,
            late_window_s=samples * interval,
            min_window_samples=samples,
            rss_growth_abs_mib=10_000.0,
            rss_growth_rel=10.0,
            rss_slope_mib_per_min=10_000.0,
            rss_min_r2=1.1,
            conn_growth_abs=2,
            conn_sustained_samples=min(3, samples),
            latency_ratio=100.0,
            latency_abs_ms=100_000.0,
            latency_sustained_fraction=1.1,
            latency_sustained_samples=samples,
            error_rate_abs=1.0,
            error_rate_delta=1.0,
            error_sustained_samples=samples,
        )
        series = [_sample(t, row) for t, row in baseline_rows]
        series.extend(_sample(t, row) for t, row in elevated_rows)
        analysis = analyze(series, thresholds)
        conn_check = next(
            check for check in analysis.checks if check.name == "postgres_connections"
        )
        detected = conn_check.status == "fail"
        return {
            "passed": bool(detected and cleanup_ok),
            "detected": detected,
            "cleanup_ok": cleanup_ok,
            "baseline": baseline_total,
            "elevated": max((row.pg_total for _, row in elevated_rows), default=0),
            "after_cleanup": after.pg_total if after is not None else None,
            "held_connections": hold_connections,
            "analysis": analysis.as_dict(),
        }
    finally:
        for connection in held:
            connection.close()
        monitor.close()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Self-test connection-growth detection")
    parser.add_argument(
        "--database-url",
        default=(
            os.environ.get("TACHYON_SOAK_SELFTEST_DATABASE_URL")
            or os.environ.get("TACHYON_SOAK_DATABASE_URL")
            or os.environ.get("TACHYON_DATABASE_URL")
            or os.environ.get("DATABASE_URL")
        ),
    )
    parser.add_argument("--hold-connections", type=int, default=5)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--interval", type=float, default=0.2)
    args = parser.parse_args(argv)
    if not args.database_url:
        parser.error(
            "set TACHYON_SOAK_SELFTEST_DATABASE_URL, TACHYON_DATABASE_URL or --database-url"
        )
    try:
        result = run_connection_selftest(
            args.database_url,
            hold_connections=args.hold_connections,
            samples=args.samples,
            interval=args.interval,
        )
    except (MonitorError, OSError) as exc:
        print(json.dumps({"passed": False, "error": str(exc)}, indent=2))
        return 1
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
