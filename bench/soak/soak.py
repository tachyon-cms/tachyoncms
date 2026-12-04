"""Run a soak test against an already-seeded TachyonCMS server.

The harness is intentionally boring: start the workload, sample once per
interval, write every sample immediately, then analyze the early and late
measurement windows after warm-up.
"""

from __future__ import annotations

import argparse
import json
import os
import time
from dataclasses import asdict
from pathlib import Path

from analyze import Analysis, Check, Thresholds, analyze, render_markdown
from metrics import IntervalStats, Sample, SampleWriter, utc_now_iso
from monitor import Monitor, validate_proc
from seed import login
from workload import Workload, WorkloadConfig, parse_mix


def _failure_analysis(
    error: BaseException, samples: int, thresholds: Thresholds
) -> Analysis:
    return Analysis(
        status="fail",
        summary=f"run failed: {error}",
        checks=[
            Check(
                name="runtime",
                status="fail",
                detail=str(error),
                observed={},
                threshold={},
            )
        ],
        windows={},
        thresholds=asdict(thresholds),
        samples=samples,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run the TachyonCMS soak harness")
    parser.add_argument("--base-url", default="http://127.0.0.1:3000")
    parser.add_argument("--pid", type=int, required=True, help="server process PID")
    parser.add_argument(
        "--database-url",
        default=(
            os.environ.get("TACHYON_SOAK_DATABASE_URL")
            or os.environ.get("TACHYON_DATABASE_URL")
            or os.environ.get("DATABASE_URL")
        ),
        help="PostgreSQL URL used only for pg_stat_activity",
    )
    parser.add_argument("--manifest", default="bench/soak/seed.json")
    parser.add_argument("--out", default="bench/soak/results")
    parser.add_argument(
        "--duration-minutes",
        type=float,
        default=120.0,
        help="total run length, including warm-up (default: 120)",
    )
    parser.add_argument("--interval-seconds", type=float, default=5.0)
    parser.add_argument("--concurrency", type=int, default=8)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--mix", default="", help="name=weight,... overrides")
    parser.add_argument("--max-created-docs", type=int, default=10_000)
    parser.add_argument("--max-creates-per-minute", type=int, default=10)
    parser.add_argument("--max-schedule-ops", type=int, default=10_000)
    parser.add_argument("--max-schedules-per-minute", type=int, default=4)
    parser.add_argument("--schedule-horizon-seconds", type=float, default=15.0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--email", default=os.environ.get("TACHYON_SOAK_EMAIL", "soak@example.com"))
    parser.add_argument(
        "--password",
        default=os.environ.get("TACHYON_SOAK_PASSWORD"),
        help="admin password; defaults to TACHYON_SOAK_PASSWORD",
    )
    Thresholds.add_arguments(parser)
    args = parser.parse_args(argv)

    if args.duration_minutes <= 0:
        parser.error("duration-minutes must be positive")
    if args.interval_seconds <= 0:
        parser.error("interval-seconds must be positive")
    if args.concurrency < 1:
        parser.error("concurrency must be at least 1")
    if not args.database_url:
        parser.error("set TACHYON_SOAK_DATABASE_URL, TACHYON_DATABASE_URL or --database-url")
    if not args.password:
        parser.error("set TACHYON_SOAK_PASSWORD or pass --password")

    thresholds = Thresholds().from_namespace(args)
    if thresholds.warmup_s >= args.duration_minutes * 60:
        parser.error("warm-up must be shorter than the total duration")

    if args.max_created_docs < 0 or args.max_creates_per_minute < 0:
        parser.error("create limits must not be negative")
    if args.max_schedule_ops < 0 or args.max_schedules_per_minute < 0:
        parser.error("schedule limits must not be negative")

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    writer = SampleWriter(out / "metrics.csv")
    monitor = Monitor(args.pid, args.database_url, timeout=args.timeout)
    started_at = utc_now_iso()
    started = time.monotonic()
    duration_s = args.duration_minutes * 60.0
    next_tick = started + args.interval_seconds
    failure: BaseException | None = None
    workload: Workload | None = None
    mix: dict[str, float] = {}

    try:
        validate_proc()
        manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
        token = login(args.base_url, args.email, args.password, timeout=args.timeout)
        mix = parse_mix(args.mix)
        workload = Workload(
            WorkloadConfig(
                base_url=args.base_url,
                token=token,
                manifest=manifest,
                concurrency=args.concurrency,
                timeout=args.timeout,
                mix=mix,
                max_created_docs=args.max_created_docs,
                max_creates_per_minute=args.max_creates_per_minute,
                max_schedule_ops=args.max_schedule_ops,
                max_schedules_per_minute=args.max_schedules_per_minute,
                schedule_horizon_seconds=args.schedule_horizon_seconds,
                seed=args.seed,
            )
        )
        print(
            f"soak: {args.duration_minutes:.1f} min, warm-up {thresholds.warmup_s / 60:.1f} min, "
            f"interval {args.interval_seconds:.1f}s, concurrency {args.concurrency}",
            flush=True,
        )
        workload.start()
        while True:
            now = time.monotonic()
            if now - started >= duration_s:
                break
            delay = next_tick - now
            if delay > 0:
                time.sleep(delay)
            monitored = monitor.sample()
            records = workload.drain()
            stats = IntervalStats.from_records(records)
            sample = Sample(
                timestamp=utc_now_iso(),
                elapsed_s=round(time.monotonic() - started, 3),
                rss_kib=monitored.rss_kib,
                pg_total=monitored.pg_total,
                pg_active=monitored.pg_active,
                pg_idle=monitored.pg_idle,
                pg_idle_in_tx=monitored.pg_idle_in_tx,
                pg_idle_60s=monitored.pg_idle_60s,
                requests=stats.requests,
                http_4xx=stats.http_4xx,
                http_5xx=stats.http_5xx,
                expected_4xx=stats.expected_4xx,
                worker_errors=stats.worker_errors,
                transport_errors=stats.transport_errors,
                unexpected_errors=stats.unexpected_errors,
                error_rate=stats.error_rate,
                p50_ms=stats.p50_ms,
                p95_ms=stats.p95_ms,
                p99_ms=stats.p99_ms,
            )
            writer.write(sample)
            next_tick += args.interval_seconds
            if next_tick < time.monotonic():
                # Do not sleep zero for every missed tick after a slow sample.
                next_tick = time.monotonic() + args.interval_seconds
    except BaseException as exc:  # noqa: BLE001 - preserve the failure in the report
        failure = exc
    finally:
        if workload is not None:
            workload.stop()
        monitor.close()
        writer.close()

    metrics_json = [sample.as_dict() for sample in writer.samples]
    (out / "metrics.json").write_text(
        json.dumps(metrics_json, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )

    finished_at = utc_now_iso()
    meta = {
        "started_at": started_at,
        "finished_at": finished_at,
        "duration_minutes": args.duration_minutes,
        "warmup_minutes": thresholds.warmup_s / 60.0,
        "early_window_minutes": thresholds.early_window_s / 60.0,
        "late_window_minutes": thresholds.late_window_s / 60.0,
        "interval_seconds": args.interval_seconds,
        "pid": args.pid,
        "base_url": args.base_url,
        "concurrency": args.concurrency,
        "workload_mix": mix,
        "max_created_docs": args.max_created_docs,
        "max_creates_per_minute": args.max_creates_per_minute,
        "max_schedule_ops": args.max_schedule_ops,
        "max_schedules_per_minute": args.max_schedules_per_minute,
        "samples": len(writer.samples),
    }
    if failure is not None:
        analysis = _failure_analysis(failure, len(writer.samples), thresholds)
    else:
        analysis = analyze(writer.samples, thresholds)

    report = {"meta": meta, "analysis": analysis.as_dict()}
    (out / "report.json").write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    (out / "report.md").write_text(render_markdown(analysis, meta) + "\n", encoding="utf-8")
    print(f"soak report: {analysis.status.upper()}: {analysis.summary}", flush=True)
    print(f"wrote {out / 'metrics.csv'}, {out / 'metrics.json'}, {out / 'report.json'}", flush=True)
    if failure is not None:
        print(f"soak failed: {failure}", flush=True)
        return 2
    return 0 if analysis.status == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
