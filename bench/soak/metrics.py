"""Sample and interval metrics for the TachyonCMS soak harness.

This module is deliberately dependency-free: it uses only the Python standard
library so the harness can run on a stock GitHub-hosted runner without a pip
install.
"""

from __future__ import annotations

import csv
import math
from dataclasses import asdict, dataclass, fields
from datetime import datetime, timezone
from typing import Iterable, Sequence


def utc_now_iso() -> str:
    """An RFC 3339 UTC timestamp with millisecond precision."""
    return (
        datetime.now(timezone.utc)
        .isoformat(timespec="milliseconds")
        .replace("+00:00", "Z")
    )


def percentile(values: Sequence[float], p: float) -> float | None:
    """Linear-interpolated percentile, with ``p`` in the range 0..100."""
    if not values:
        return None
    if p < 0 or p > 100:
        raise ValueError("percentile must be between 0 and 100")
    ordered = sorted(values)
    if len(ordered) == 1:
        return float(ordered[0])
    rank = (len(ordered) - 1) * (p / 100.0)
    low = math.floor(rank)
    high = math.ceil(rank)
    if low == high:
        return float(ordered[low])
    fraction = rank - low
    return float(ordered[low] + (ordered[high] - ordered[low]) * fraction)


def median(values: Sequence[float]) -> float | None:
    return percentile(values, 50.0)


def linear_regression(
    xs: Sequence[float], ys: Sequence[float]
) -> tuple[float, float, float]:
    """Ordinary least squares.

    Returns ``(slope, intercept, r_squared)``. A series with fewer than two
    points, or with no variance in x, has slope/intercept zero and r_squared
    zero: there is no trend to measure.
    """
    n = min(len(xs), len(ys))
    if n < 2:
        return 0.0, 0.0, 0.0
    xs = xs[:n]
    ys = ys[:n]
    mean_x = sum(xs) / n
    mean_y = sum(ys) / n
    var_x = sum((x - mean_x) ** 2 for x in xs)
    if var_x == 0:
        return 0.0, mean_y, 0.0
    cov = sum((x - mean_x) * (y - mean_y) for x, y in zip(xs, ys))
    slope = cov / var_x
    intercept = mean_y - slope * mean_x
    ss_total = sum((y - mean_y) ** 2 for y in ys)
    if ss_total == 0:
        return slope, intercept, 1.0
    ss_resid = sum((y - (intercept + slope * x)) ** 2 for x, y in zip(xs, ys))
    r_squared = 1.0 - ss_resid / ss_total
    return slope, intercept, max(-1.0, min(1.0, r_squared))


@dataclass
class RequestRecord:
    """One request as the load driver saw it."""

    op: str
    status: int
    latency_ms: float
    expected: bool = False
    # "worker" for an exception in the harness, "transport" for a failed
    # connection. HTTP responses keep this unset.
    error_kind: str | None = None


@dataclass
class IntervalStats:
    """The aggregate of one sampling interval's request records."""

    requests: int
    http_4xx: int
    http_5xx: int
    expected_4xx: int
    worker_errors: int
    transport_errors: int
    unexpected_errors: int
    error_rate: float
    p50_ms: float | None
    p95_ms: float | None
    p99_ms: float | None

    @classmethod
    def from_records(cls, records: Iterable[RequestRecord]) -> "IntervalStats":
        records = list(records)
        # Only completed HTTP responses have a meaningful latency. A transport
        # failure or a harness bug is not a zero-millisecond response.
        latencies = [r.latency_ms for r in records if r.status > 0]
        http_4xx = 0
        http_5xx = 0
        expected_4xx = 0
        worker_errors = 0
        transport_errors = 0
        unexpected_errors = 0
        for record in records:
            is_4xx = 400 <= record.status < 500
            is_5xx = record.status >= 500
            is_worker = record.error_kind == "worker"
            is_transport = record.error_kind == "transport" or (
                record.status == 0 and not is_worker
            )
            if is_4xx:
                http_4xx += 1
            if is_5xx:
                http_5xx += 1
            if is_worker:
                worker_errors += 1
            if is_transport:
                transport_errors += 1
            if is_4xx and record.expected:
                expected_4xx += 1
            elif is_4xx or is_5xx or is_worker or is_transport:
                unexpected_errors += 1
        total = len(records)
        return cls(
            requests=total,
            http_4xx=http_4xx,
            http_5xx=http_5xx,
            expected_4xx=expected_4xx,
            worker_errors=worker_errors,
            transport_errors=transport_errors,
            unexpected_errors=unexpected_errors,
            error_rate=(unexpected_errors / total) if total else 0.0,
            p50_ms=percentile(latencies, 50),
            p95_ms=percentile(latencies, 95),
            p99_ms=percentile(latencies, 99),
        )


SAMPLE_FIELDS = [
    "timestamp",
    "elapsed_s",
    "rss_kib",
    "pg_total",
    "pg_active",
    "pg_idle",
    "pg_idle_in_tx",
    "pg_idle_60s",
    "requests",
    "http_4xx",
    "http_5xx",
    "expected_4xx",
    "worker_errors",
    "transport_errors",
    "unexpected_errors",
    "error_rate",
    "p50_ms",
    "p95_ms",
    "p99_ms",
]


@dataclass
class Sample:
    """One row of the timestamped metric series."""

    timestamp: str
    elapsed_s: float
    rss_kib: int | None
    pg_total: int | None
    pg_active: int | None
    pg_idle: int | None
    pg_idle_in_tx: int | None
    pg_idle_60s: int | None
    requests: int
    http_4xx: int
    http_5xx: int
    expected_4xx: int
    worker_errors: int
    transport_errors: int
    unexpected_errors: int
    error_rate: float
    p50_ms: float | None
    p95_ms: float | None
    p99_ms: float | None

    def as_dict(self) -> dict:
        return asdict(self)

    def as_csv_row(self) -> dict[str, str]:
        row: dict[str, str] = {}
        for field in fields(self):
            value = getattr(self, field.name)
            row[field.name] = "" if value is None else str(value)
        return row


class SampleWriter:
    """Writes samples as CSV and keeps them for the final JSON report."""

    def __init__(self, csv_path):
        self.csv_path = csv_path
        self.samples: list[Sample] = []
        self._file = open(csv_path, "w", newline="", encoding="utf-8")
        self._writer = csv.DictWriter(self._file, fieldnames=SAMPLE_FIELDS)
        self._writer.writeheader()

    def write(self, sample: Sample) -> None:
        self.samples.append(sample)
        self._writer.writerow(sample.as_csv_row())
        self._file.flush()

    def close(self) -> None:
        if not self._file.closed:
            self._file.close()

    def __enter__(self) -> "SampleWriter":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()


def read_samples(csv_path) -> list[Sample]:
    """Read back a metrics CSV, for re-analysis without another soak run."""
    samples: list[Sample] = []
    with open(csv_path, newline="", encoding="utf-8") as handle:
        for row in csv.DictReader(handle):
            samples.append(
                Sample(
                    timestamp=row["timestamp"],
                    elapsed_s=float(row["elapsed_s"]),
                    rss_kib=_optional_int(row.get("rss_kib")),
                    pg_total=_optional_int(row.get("pg_total")),
                    pg_active=_optional_int(row.get("pg_active")),
                    pg_idle=_optional_int(row.get("pg_idle")),
                    pg_idle_in_tx=_optional_int(row.get("pg_idle_in_tx")),
                    pg_idle_60s=_optional_int(row.get("pg_idle_60s")),
                    requests=int(row.get("requests") or 0),
                    http_4xx=int(row.get("http_4xx") or 0),
                    http_5xx=int(row.get("http_5xx") or 0),
                    expected_4xx=int(row.get("expected_4xx") or 0),
                    worker_errors=int(row.get("worker_errors") or 0),
                    transport_errors=int(row.get("transport_errors") or 0),
                    unexpected_errors=int(row.get("unexpected_errors") or 0),
                    error_rate=float(row.get("error_rate") or 0.0),
                    p50_ms=_optional_float(row.get("p50_ms")),
                    p95_ms=_optional_float(row.get("p95_ms")),
                    p99_ms=_optional_float(row.get("p99_ms")),
                )
            )
    return samples


def _optional_int(value: str | None) -> int | None:
    if value is None or value == "":
        return None
    return int(value)


def _optional_float(value: str | None) -> float | None:
    if value is None or value == "":
        return None
    return float(value)
