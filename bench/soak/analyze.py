"""Trend analysis and pass/fail decisions for a TachyonCMS soak run.

The comparison is deliberately window-based. A single high sample is not a
leak: RSS and connection checks require a sustained level change, and the RSS
check also requires a reasonably linear trend. Latency and error checks use
medians/percentiles and a run of consecutive samples.
"""

from __future__ import annotations

import argparse
import json
from dataclasses import asdict, dataclass
from typing import Sequence

from metrics import Sample, linear_regression, median, percentile, read_samples


@dataclass
class Thresholds:
    warmup_s: float = 300.0
    early_window_s: float = 600.0
    late_window_s: float = 600.0
    min_window_samples: int = 10

    rss_growth_abs_mib: float = 16.0
    rss_growth_rel: float = 0.10
    rss_slope_mib_per_min: float = 1.0
    rss_min_r2: float = 0.80

    conn_growth_abs: int = 2
    conn_sustained_samples: int = 3

    latency_ratio: float = 1.5
    latency_abs_ms: float = 100.0
    latency_sustained_fraction: float = 0.50

    error_rate_abs: float = 0.01
    error_rate_delta: float = 0.005
    error_sustained_samples: int = 3

    @staticmethod
    def add_arguments(parser: argparse.ArgumentParser) -> None:
        parser.add_argument(
            "--warmup-minutes",
            type=float,
            default=5.0,
            help="discard this much load before measuring (default: 5)",
        )
        parser.add_argument(
            "--early-window-minutes",
            type=float,
            default=10.0,
            help="size of the early comparison window (default: 10)",
        )
        parser.add_argument(
            "--late-window-minutes",
            type=float,
            default=10.0,
            help="size of the late comparison window (default: 10)",
        )
        parser.add_argument("--min-window-samples", type=int, default=10)
        parser.add_argument("--rss-growth-mib", type=float, default=16.0)
        parser.add_argument("--rss-growth-percent", type=float, default=10.0)
        parser.add_argument("--rss-slope-mib-per-min", type=float, default=1.0)
        parser.add_argument("--rss-min-r2", type=float, default=0.80)
        parser.add_argument("--conn-growth", type=int, default=2)
        parser.add_argument("--conn-sustained-samples", type=int, default=3)
        parser.add_argument("--latency-ratio", type=float, default=1.5)
        parser.add_argument("--latency-absolute-ms", type=float, default=100.0)
        parser.add_argument("--latency-sustained-fraction", type=float, default=0.50)
        parser.add_argument("--error-rate", type=float, default=0.01)
        parser.add_argument("--error-rate-delta", type=float, default=0.005)
        parser.add_argument("--error-sustained-samples", type=int, default=3)

    def from_namespace(self, ns: argparse.Namespace) -> "Thresholds":
        return Thresholds(
            warmup_s=ns.warmup_minutes * 60.0,
            early_window_s=ns.early_window_minutes * 60.0,
            late_window_s=ns.late_window_minutes * 60.0,
            min_window_samples=ns.min_window_samples,
            rss_growth_abs_mib=ns.rss_growth_mib,
            rss_growth_rel=ns.rss_growth_percent / 100.0,
            rss_slope_mib_per_min=ns.rss_slope_mib_per_min,
            rss_min_r2=ns.rss_min_r2,
            conn_growth_abs=ns.conn_growth,
            conn_sustained_samples=ns.conn_sustained_samples,
            latency_ratio=ns.latency_ratio,
            latency_abs_ms=ns.latency_absolute_ms,
            latency_sustained_fraction=ns.latency_sustained_fraction,
            error_rate_abs=ns.error_rate,
            error_rate_delta=ns.error_rate_delta,
            error_sustained_samples=ns.error_sustained_samples,
        )


@dataclass
class Check:
    name: str
    status: str  # pass, fail, insufficient, skip
    detail: str
    observed: dict
    threshold: dict


@dataclass
class Analysis:
    status: str  # pass, fail
    summary: str
    checks: list[Check]
    windows: dict
    thresholds: dict
    samples: int

    def as_dict(self) -> dict:
        return {
            "status": self.status,
            "summary": self.summary,
            "samples": self.samples,
            "windows": self.windows,
            "thresholds": self.thresholds,
            "checks": [asdict(check) for check in self.checks],
        }


def _values(samples: Sequence[Sample], name: str) -> list[float]:
    out: list[float] = []
    for sample in samples:
        value = getattr(sample, name)
        if value is not None:
            out.append(float(value))
    return out


def _max_consecutive_above(values: Sequence[float], limit: float) -> int:
    best = 0
    run = 0
    for value in values:
        if value >= limit:
            run += 1
            best = max(best, run)
        else:
            run = 0
    return best


def _fraction_above(values: Sequence[float], limit: float) -> float:
    if not values:
        return 0.0
    return sum(1 for value in values if value >= limit) / len(values)


def select_windows(
    samples: Sequence[Sample], thresholds: Thresholds
) -> tuple[list[Sample], list[Sample], list[Sample], dict]:
    measurement = [s for s in samples if s.elapsed_s >= thresholds.warmup_s]
    if not measurement:
        return measurement, [], [], {
            "measurement_start_s": thresholds.warmup_s,
            "measurement_end_s": thresholds.warmup_s,
            "measurement_samples": 0,
        }
    end = max(s.elapsed_s for s in measurement)
    early = [
        s
        for s in measurement
        if s.elapsed_s < thresholds.warmup_s + thresholds.early_window_s
    ]
    late_start = end - thresholds.late_window_s
    late = [s for s in measurement if s.elapsed_s >= late_start]
    return measurement, early, late, {
        "measurement_start_s": round(thresholds.warmup_s, 3),
        "measurement_end_s": round(end, 3),
        "measurement_samples": len(measurement),
        "early_start_s": round(thresholds.warmup_s, 3),
        "early_end_s": round(thresholds.warmup_s + thresholds.early_window_s, 3),
        "late_start_s": round(late_start, 3),
        "late_end_s": round(end, 3),
        "early_samples": len(early),
        "late_samples": len(late),
    }


def _insufficient(name: str, detail: str, observed: dict | None = None) -> Check:
    return Check(
        name=name,
        status="insufficient",
        detail=detail,
        observed=observed or {},
        threshold={},
    )


def _rss_check(
    measurement: Sequence[Sample], early: Sequence[Sample], late: Sequence[Sample], t: Thresholds
) -> Check:
    early_kib = _values(early, "rss_kib")
    late_kib = _values(late, "rss_kib")
    if not early_kib or not late_kib:
        return _insufficient("rss", "no RSS samples in one or both windows")
    early_mib = [v / 1024.0 for v in early_kib]
    late_mib = [v / 1024.0 for v in late_kib]

    xs: list[float] = []
    ys: list[float] = []
    for sample in measurement:
        if sample.rss_kib is not None:
            xs.append(sample.elapsed_s / 60.0)
            ys.append(sample.rss_kib / 1024.0)
    slope, _, r2 = linear_regression(xs, ys)

    early_med = median(early_mib) or 0.0
    late_med = median(late_mib) or 0.0
    delta = late_med - early_med
    rel = (delta / early_med) if early_med > 0 else 0.0
    level_limit = max(t.rss_growth_abs_mib, t.rss_growth_rel * early_med)
    level_failed = delta >= level_limit
    trend_failed = slope >= t.rss_slope_mib_per_min and r2 >= t.rss_min_r2
    failed = level_failed and trend_failed

    if failed:
        detail = (
            "RSS grew beyond both the level and sustained-slope thresholds "
            f"({delta:.1f} MiB, {slope:.2f} MiB/min, R²={r2:.2f})"
        )
        status = "fail"
    else:
        reasons = []
        if not level_failed:
            reasons.append("level change is below threshold")
        if not trend_failed:
            reasons.append("trend is not a sustained slope")
        detail = "RSS is stable enough: " + "; ".join(reasons)
        status = "pass"
    return Check(
        name="rss",
        status=status,
        detail=detail,
        observed={
            "early_median_mib": round(early_med, 3),
            "late_median_mib": round(late_med, 3),
            "delta_mib": round(delta, 3),
            "relative_delta": round(rel, 4),
            "slope_mib_per_min": round(slope, 4),
            "r_squared": round(r2, 4),
        },
        threshold={
            "level_limit_mib": round(level_limit, 3),
            "slope_mib_per_min": t.rss_slope_mib_per_min,
            "min_r_squared": t.rss_min_r2,
        },
    )


def _connection_check(
    measurement: Sequence[Sample], early: Sequence[Sample], late: Sequence[Sample], t: Thresholds
) -> Check:
    early_values = _values(early, "pg_total")
    late_values = _values(late, "pg_total")
    if not early_values or not late_values:
        return _insufficient("postgres_connections", "no pg_total samples in one or both windows")

    xs: list[float] = []
    ys: list[float] = []
    for sample in measurement:
        if sample.pg_total is not None:
            xs.append(sample.elapsed_s / 60.0)
            ys.append(float(sample.pg_total))
    slope, _, r2 = linear_regression(xs, ys)

    early_med = median(early_values) or 0.0
    early_max = max(early_values)
    late_med = median(late_values) or 0.0
    late_max = max(late_values)
    # Compare medians, not maxima: a single early spike must not desensitize the
    # check, and a single late spike must not fail it.
    threshold = early_med + t.conn_growth_abs
    over = _fraction_above(late_values, threshold)
    run = _max_consecutive_above(late_values, threshold)
    sustained_required = min(t.conn_sustained_samples, len(late_values))
    level_failed = late_med >= threshold
    sustained = run >= sustained_required
    failed = level_failed and sustained

    delta = late_med - early_med
    if failed:
        detail = (
            "PostgreSQL connections sustained a level above the early baseline "
            f"({early_med:.1f} -> {late_med:.1f}, threshold {threshold:.1f})"
        )
        status = "fail"
    else:
        reasons = []
        if not level_failed:
            reasons.append("late median is below the early median plus growth")
        if not sustained:
            reasons.append("the rise is not sustained for enough samples")
        detail = "PostgreSQL connections are stable enough: " + "; ".join(reasons)
        status = "pass"
    return Check(
        name="postgres_connections",
        status=status,
        detail=detail,
        observed={
            "early_median": early_med,
            "early_max": early_max,
            "late_median": late_med,
            "late_max": late_max,
            "delta": delta,
            "fraction_above_threshold": round(over, 4),
            "longest_run_above_threshold": run,
            "slope_per_min": round(slope, 4),
            "r_squared": round(r2, 4),
        },
        threshold={
            "early_median_plus_growth": threshold,
            "sustained_samples": sustained_required,
        },
    )


def _latency_check(early: Sequence[Sample], late: Sequence[Sample], t: Thresholds) -> Check:
    early_values = _values(early, "p95_ms")
    late_values = _values(late, "p95_ms")
    if not early_values or not late_values:
        return _insufficient("latency", "no request latency samples in one or both windows")

    early_med = median(early_values) or 0.0
    late_med = median(late_values) or 0.0
    if early_med <= 0:
        limit = t.latency_abs_ms
    else:
        # min() makes this an OR: either a relative degradation or an absolute one.
        limit = min(early_med * t.latency_ratio, early_med + t.latency_abs_ms)
    fraction = _fraction_above(late_values, limit)
    failed = late_med >= limit and fraction >= t.latency_sustained_fraction
    if failed:
        detail = (
            "p95 latency sustained a degradation "
            f"({early_med:.1f} ms -> {late_med:.1f} ms, limit {limit:.1f} ms)"
        )
        status = "fail"
    else:
        detail = (
            "p95 latency is within the configured degradation limit "
            f"(sustained fraction {fraction:.2f})"
        )
        status = "pass"
    return Check(
        name="latency",
        status=status,
        detail=detail,
        observed={
            "early_median_p95_ms": round(early_med, 3),
            "late_median_p95_ms": round(late_med, 3),
            "late_p50_ms": round(median(_values(late, "p50_ms")) or 0.0, 3),
            "late_p99_ms": round(median(_values(late, "p99_ms")) or 0.0, 3),
            "fraction_above_limit": round(fraction, 4),
        },
        threshold={
            "limit_ms": round(limit, 3),
            "ratio": t.latency_ratio,
            "absolute_ms": t.latency_abs_ms,
            "sustained_fraction": t.latency_sustained_fraction,
        },
    )


def _error_check(early: Sequence[Sample], late: Sequence[Sample], t: Thresholds) -> Check:
    early_values = [s.error_rate for s in early if s.requests > 0]
    late_values = [s.error_rate for s in late if s.requests > 0]
    if not early_values or not late_values:
        return _insufficient("errors", "no requests in one or both windows")

    early_med = median(early_values) or 0.0
    late_med = median(late_values) or 0.0
    limit = max(t.error_rate_abs, early_med + t.error_rate_delta)
    run = _max_consecutive_above(late_values, limit)
    sustained_required = min(t.error_sustained_samples, len(late_values))
    failed = late_med >= limit and run >= sustained_required
    late_4xx = sum(s.http_4xx for s in late)
    late_5xx = sum(s.http_5xx for s in late)
    late_expected = sum(s.expected_4xx for s in late)
    late_unexpected = sum(s.unexpected_errors for s in late)
    if failed:
        detail = (
            "unexpected error rate sustained a level above the early baseline "
            f"({early_med:.2%} -> {late_med:.2%}, limit {limit:.2%})"
        )
        status = "fail"
    else:
        detail = (
            "unexpected error rate is within the configured limit "
            f"(late median {late_med:.2%})"
        )
        status = "pass"
    return Check(
        name="errors",
        status=status,
        detail=detail,
        observed={
            "early_median_rate": round(early_med, 6),
            "late_median_rate": round(late_med, 6),
            "longest_run_above_limit": run,
            "late_4xx": late_4xx,
            "late_5xx": late_5xx,
            "late_expected_4xx": late_expected,
            "late_unexpected_errors": late_unexpected,
        },
        threshold={
            "limit_rate": round(limit, 6),
            "absolute_rate": t.error_rate_abs,
            "delta": t.error_rate_delta,
            "sustained_samples": sustained_required,
        },
    )


def analyze(samples: Sequence[Sample], thresholds: Thresholds) -> Analysis:
    if len(samples) < thresholds.min_window_samples:
        check = _insufficient(
            "samples",
            f"only {len(samples)} sample(s); need at least {thresholds.min_window_samples}",
        )
        return Analysis(
            status="fail",
            summary="insufficient samples for a soak verdict",
            checks=[check],
            windows={},
            thresholds=asdict(thresholds),
            samples=len(samples),
        )

    measurement, early, late, windows = select_windows(samples, thresholds)
    problems: list[Check] = []
    if len(early) < thresholds.min_window_samples or len(late) < thresholds.min_window_samples:
        problems.append(
            _insufficient(
                "windows",
                "early or late window has fewer samples than the configured minimum",
                {
                    "early_samples": len(early),
                    "late_samples": len(late),
                    "required": thresholds.min_window_samples,
                },
            )
        )
    measurement_duration = 0.0
    if measurement:
        measurement_duration = max(s.elapsed_s for s in measurement) - thresholds.warmup_s
    if measurement_duration < max(thresholds.early_window_s, thresholds.late_window_s):
        problems.append(
            _insufficient(
                "windows",
                "measured period is shorter than the configured early/late window size",
                {
                    "measured_s": round(measurement_duration, 3),
                    "window_s": max(thresholds.early_window_s, thresholds.late_window_s),
                },
            )
        )

    if problems:
        return Analysis(
            status="fail",
            summary="insufficient measurement window for a soak verdict",
            checks=problems,
            windows=windows,
            thresholds=asdict(thresholds),
            samples=len(samples),
        )

    checks = [
        _rss_check(measurement, early, late, thresholds),
        _connection_check(measurement, early, late, thresholds),
        _latency_check(early, late, thresholds),
        _error_check(early, late, thresholds),
    ]
    failed = [check for check in checks if check.status == "fail"]
    insufficient = [check for check in checks if check.status == "insufficient"]
    if failed:
        status = "fail"
        summary = "failed: " + ", ".join(check.name for check in failed)
    elif insufficient:
        status = "fail"
        summary = "inconclusive: " + ", ".join(check.name for check in insufficient)
    else:
        status = "pass"
        summary = "all sustained-trend checks passed"
    return Analysis(
        status=status,
        summary=summary,
        checks=checks,
        windows=windows,
        thresholds=asdict(thresholds),
        samples=len(samples),
    )


def render_markdown(analysis: Analysis, meta: dict | None = None) -> str:
    lines: list[str] = ["# TachyonCMS soak report", ""]
    if meta:
        lines.append(f"- Status: **{analysis.status.upper()}**")
        for key in ("started_at", "finished_at", "duration_minutes", "pid", "base_url", "workload"):
            if key in meta:
                lines.append(f"- {key}: `{meta[key]}`")
        lines.append("")
    lines.append(f"**Verdict:** {analysis.summary}")
    lines.append("")
    lines.append("## Measurement windows")
    lines.append("")
    lines.append("| Window | Start (s) | End (s) | Samples |")
    lines.append("| --- | ---: | ---: | ---: |")
    w = analysis.windows
    lines.append(
        f"| early | {w.get('early_start_s', '')} | {w.get('early_end_s', '')} | {w.get('early_samples', '')} |"
    )
    lines.append(
        f"| late | {w.get('late_start_s', '')} | {w.get('late_end_s', '')} | {w.get('late_samples', '')} |"
    )
    lines.append("")
    lines.append("## Checks")
    lines.append("")
    lines.append("| Check | Result | Observed | Threshold | Why |")
    lines.append("| --- | --- | --- | --- | --- |")
    for check in analysis.checks:
        observed = json.dumps(check.observed, sort_keys=True)
        threshold = json.dumps(check.threshold, sort_keys=True)
        lines.append(
            f"| {check.name} | **{check.status}** | `{observed}` | `{threshold}` | {check.detail} |"
        )
    lines.append("")
    lines.append("## Interpretation")
    lines.append("")
    lines.append(
        "A failure means a sustained post-warm-up change crossed a configured threshold. "
        "The raw series is in `metrics.csv` and `metrics.json`; inspect the early/late "
        "windows before assuming a leak."
    )
    lines.append("")
    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Analyze an existing soak metrics CSV")
    parser.add_argument("csv", help="path to metrics.csv")
    parser.add_argument("--json", action="store_true", help="print JSON instead of Markdown")
    Thresholds.add_arguments(parser)
    args = parser.parse_args(argv)
    thresholds = Thresholds().from_namespace(args)
    samples = read_samples(args.csv)
    analysis = analyze(samples, thresholds)
    if args.json:
        print(json.dumps(analysis.as_dict(), indent=2, sort_keys=True))
    else:
        print(render_markdown(analysis))
    return 0 if analysis.status == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
