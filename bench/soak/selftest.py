"""Harness self-test for PostgreSQL connection-growth detection.

This opens real connections to PostgreSQL directly from Python, uses the same
monitor query as a soak run, and verifies that the detector fails on the growth.
Every connection is closed in a ``finally`` block, and the script checks that
the count returns to its baseline. It never starts, stops or instruments the
Tachyon server.
"""

from __future__ import annotations

import argparse
import json
import os

from analyze import Thresholds, analyze
from metrics import Sample, utc_now_iso
from monitor import MonitorError, PgConnection, query_connection_counts


def _sample(
    elapsed_s: float, rss_kib: int, pg_total: int, *, p95_ms: float = 20.0
) -> Sample:
    return Sample(
        timestamp=utc_now_iso(),
        elapsed_s=elapsed_s,
        rss_kib=rss_kib,
        pg_total=pg_total,
        pg_active=0,
        pg_idle=pg_total,
        pg_idle_in_tx=0,
        requests=10,
        http_4xx=0,
        http_5xx=0,
        expected_4xx=0,
        unexpected_errors=0,
        error_rate=0.0,
        p50_ms=p95_ms * 0.7,
        p95_ms=p95_ms,
        p99_ms=p95_ms * 1.2,
    )


def _series(baseline: int, elevated: int, samples: int, interval: float) -> list[Sample]:
    out: list[Sample] = []
    for index in range(samples):
        out.append(_sample(index * interval, 100 * 1024, baseline))
    # Start the late samples after the early window, leaving a small gap so the
    # windows cannot accidentally share a sample.
    for index in range(samples):
        out.append(
            _sample((samples + 1 + index) * interval, 100 * 1024, elevated)
        )
    return out


def run_connection_selftest(
    database_url: str,
    *,
    hold_connections: int = 5,
    samples: int = 5,
    interval: float = 0.2,
) -> dict:
    hold_connections = max(3, hold_connections)
    samples = max(3, samples)
    interval = max(0.01, interval)
    probe = PgConnection.connect(
        database_url, application_name="tachyon-soak-selftest-probe"
    )
    held: list[PgConnection] = []
    baseline = 0
    elevated = 0
    after = 0
    detected = False
    cleanup_ok = False
    try:
        baseline = query_connection_counts(probe)["pg_total"]
        try:
            for _ in range(hold_connections):
                conn = PgConnection.connect(
                    database_url, application_name="tachyon-soak-selftest-held"
                )
                conn.execute("SELECT 1")
                held.append(conn)
            elevated = query_connection_counts(probe)["pg_total"]
        finally:
            for conn in held:
                conn.close()
            held.clear()
        after = query_connection_counts(probe)["pg_total"]
        cleanup_ok = after <= baseline + 1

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
            error_rate_abs=1.0,
            error_rate_delta=1.0,
            error_sustained_samples=samples,
        )
        analysis = analyze(_series(baseline, elevated, samples, interval), thresholds)
        conn_check = next(
            check for check in analysis.checks if check.name == "postgres_connections"
        )
        detected = conn_check.status == "fail"
        return {
            "passed": bool(detected and cleanup_ok),
            "detected": detected,
            "cleanup_ok": cleanup_ok,
            "baseline": baseline,
            "elevated": elevated,
            "after_cleanup": after,
            "held_connections": hold_connections,
            "analysis": analysis.as_dict(),
        }
    finally:
        for conn in held:
            conn.close()
        probe.close()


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
