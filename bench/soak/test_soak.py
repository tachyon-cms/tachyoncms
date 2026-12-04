"""Unit and harness self-tests for bench/soak.

Run from the repository root with:

    python3 -m unittest discover -s bench/soak -p 'test_*.py'

The PostgreSQL cleanup test is skipped unless a database URL is supplied in
TACHYON_SOAK_SELFTEST_DATABASE_URL (or TACHYON_DATABASE_URL / DATABASE_URL).
"""

from __future__ import annotations

import os
import shutil
import sys
import unittest
from pathlib import Path

# Make `python3 -m unittest discover -s bench/soak` work from the repo root.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from analyze import Thresholds, analyze  # noqa: E402
from metrics import IntervalStats, RequestRecord, Sample, percentile  # noqa: E402
from workload import RateLimiter  # noqa: E402
import selftest  # noqa: E402


def _sample(
    t: float,
    *,
    rss_kib: int = 100 * 1024,
    pg_total: int = 5,
    pg_idle_60s: int = 0,
    p95_ms: float = 20.0,
    error_rate: float = 0.0,
    requests: int = 10,
) -> Sample:
    return Sample(
        timestamp="2026-01-01T00:00:00.000Z",
        elapsed_s=float(t),
        rss_kib=rss_kib,
        pg_total=pg_total,
        pg_active=0,
        pg_idle=pg_total,
        pg_idle_in_tx=0,
        pg_idle_60s=pg_idle_60s,
        requests=requests,
        http_4xx=0,
        http_5xx=0,
        expected_4xx=0,
        worker_errors=0,
        transport_errors=0,
        unexpected_errors=int(round(error_rate * requests)),
        error_rate=error_rate,
        p50_ms=p95_ms * 0.7,
        p95_ms=p95_ms,
        p99_ms=p95_ms * 1.2,
    )


def _series(seconds: int = 1200, interval: int = 5, **overrides):
    out: list[Sample] = []
    for t in range(0, seconds + 1, interval):
        values = {
            "rss_kib": 100 * 1024,
            "pg_total": 5,
            "p95_ms": 20.0,
            "error_rate": 0.0,
        }
        for name, fn in overrides.items():
            values[name] = fn(t)
        out.append(_sample(t, **values))
    return out


def _thresholds() -> Thresholds:
    return Thresholds(
        warmup_s=60.0,
        early_window_s=300.0,
        late_window_s=300.0,
        min_window_samples=10,
    )


class MetricTests(unittest.TestCase):
    def test_percentile_interpolates(self) -> None:
        self.assertEqual(percentile([1, 2, 3, 4], 50), 2.5)
        self.assertEqual(percentile([1, 2, 3, 4], 0), 1.0)
        self.assertEqual(percentile([1, 2, 3, 4], 100), 4.0)

    def test_expected_4xx_is_not_an_unexpected_error(self) -> None:
        stats = IntervalStats.from_records(
            [
                RequestRecord("probe", 401, 1.0, expected=True),
                RequestRecord("write", 500, 1.0),
            ]
        )
        self.assertEqual(stats.http_4xx, 1)
        self.assertEqual(stats.http_5xx, 1)
        self.assertEqual(stats.expected_4xx, 1)
        self.assertEqual(stats.unexpected_errors, 1)
        self.assertAlmostEqual(stats.error_rate, 0.5)

    def test_failed_requests_are_not_zero_latency(self) -> None:
        stats = IntervalStats.from_records(
            [
                RequestRecord("get", 200, 10.0),
                RequestRecord("get", 0, 0.0, error_kind="transport"),
                RequestRecord("get", 0, 0.0, error_kind="worker"),
            ]
        )
        self.assertEqual(stats.p50_ms, 10.0)
        self.assertEqual(stats.p95_ms, 10.0)
        self.assertEqual(stats.transport_errors, 1)
        self.assertEqual(stats.worker_errors, 1)
        self.assertEqual(stats.unexpected_errors, 2)

    def test_rate_limiter_is_rolling(self) -> None:
        limiter = RateLimiter(2)
        self.assertTrue(limiter.allow(100.0))
        self.assertTrue(limiter.allow(101.0))
        self.assertFalse(limiter.allow(102.0))
        self.assertTrue(limiter.allow(161.0))


class DetectionTests(unittest.TestCase):
    def test_rss_trend_detection(self) -> None:
        # 0.02 MiB/s = 1.2 MiB/min, above the default slope and growth limits.
        samples = _series(rss_kib=lambda t: int((100 + 0.02 * t) * 1024))
        result = analyze(samples, _thresholds())
        self.assertEqual(result.status, "fail")
        check = next(c for c in result.checks if c.name == "rss")
        self.assertEqual(check.status, "fail")

    def test_connection_growth_detection(self) -> None:
        samples = _series(pg_total=lambda t: 9 if t >= 600 else 5)
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "postgres_connections")
        self.assertEqual(check.status, "fail")

    def test_latency_degradation_detection(self) -> None:
        samples = _series(p95_ms=lambda t: 150.0 if t >= 600 else 20.0)
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "latency")
        self.assertEqual(check.status, "fail")

    def test_small_latency_wobble_is_not_a_failure(self) -> None:
        samples = _series(p95_ms=lambda t: 7.5 if t >= 600 else 5.0)
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "latency")
        self.assertEqual(check.status, "pass", check.detail)

    def test_error_rate_detection(self) -> None:
        samples = _series(error_rate=lambda t: 0.05 if t >= 600 else 0.0)
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "errors")
        self.assertEqual(check.status, "fail")

    def test_high_error_rate_in_both_windows_fails(self) -> None:
        samples = _series(error_rate=lambda t: 1.0)
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "errors")
        self.assertEqual(check.status, "fail", check.detail)

    def test_idle_connection_growth_is_detected(self) -> None:
        samples = _series(
            pg_total=lambda t: 5,
            pg_idle_60s=lambda t: 4 if t >= 600 else 0,
        )
        result = analyze(samples, _thresholds())
        check = next(c for c in result.checks if c.name == "postgres_connections")
        self.assertEqual(check.status, "fail", check.detail)

    def test_overlapping_windows_are_insufficient(self) -> None:
        samples = _series(seconds=300, interval=5)
        thresholds = Thresholds(
            warmup_s=0.0,
            early_window_s=240.0,
            late_window_s=240.0,
            min_window_samples=3,
        )
        result = analyze(samples, thresholds)
        self.assertEqual(result.status, "fail")
        self.assertIn("insufficient", result.summary)

    def test_warmup_is_excluded(self) -> None:
        # A huge rise before warm-up must not be compared with the stable period.
        def rss(t: int) -> int:
            if t < 100:
                return int((100 + 1.0 * t) * 1024)
            return 100 * 1024

        samples = _series(rss_kib=rss)
        thresholds = Thresholds(
            warmup_s=100.0,
            early_window_s=300.0,
            late_window_s=300.0,
            min_window_samples=10,
        )
        result = analyze(samples, thresholds)
        check = next(c for c in result.checks if c.name == "rss")
        self.assertEqual(check.status, "pass", check.detail)

    def test_isolated_spikes_do_not_fail(self) -> None:
        def spike_rss(t: int) -> int:
            return int((100 + (100 if t == 1100 else 0)) * 1024)

        def spike_pg(t: int) -> int:
            return 9 if t == 1100 else 5

        def spike_latency(t: int) -> float:
            return 500.0 if t == 1100 else 20.0

        def spike_error(t: int) -> float:
            return 0.25 if t == 1100 else 0.0

        samples = _series(
            rss_kib=spike_rss,
            pg_total=spike_pg,
            p95_ms=spike_latency,
            error_rate=spike_error,
        )
        result = analyze(samples, _thresholds())
        self.assertEqual(result.status, "pass", result.summary)

    def test_insufficient_samples_fail_clearly(self) -> None:
        result = analyze([_sample(0), _sample(5), _sample(10)], _thresholds())
        self.assertEqual(result.status, "fail")
        self.assertIn("insufficient", result.summary)
        self.assertTrue(any(check.status == "insufficient" for check in result.checks))


class ConnectionCleanupTests(unittest.TestCase):
    def test_selftest_releases_every_connection(self) -> None:
        database_url = (
            os.environ.get("TACHYON_SOAK_SELFTEST_DATABASE_URL")
            or os.environ.get("TACHYON_DATABASE_URL")
            or os.environ.get("DATABASE_URL")
        )
        if not database_url:
            self.skipTest("no PostgreSQL URL in TACHYON_SOAK_SELFTEST_DATABASE_URL")
        if shutil.which("psql") is None:
            self.skipTest("psql is not installed")
        if not Path("/proc/self/status").is_file():
            self.skipTest("RSS monitoring needs Linux /proc")
        result = selftest.run_connection_selftest(
            database_url, hold_connections=3, samples=3, interval=0.05
        )
        self.assertTrue(result["detected"], result)
        self.assertTrue(result["cleanup_ok"], result)


if __name__ == "__main__":
    unittest.main()
