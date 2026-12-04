"""Bounded, threaded HTTP workload for the TachyonCMS soak harness.

Only the Python standard library is used. Each worker keeps one persistent
``http.client`` connection and sends a configurable mix of the real API calls
verified during the investigation.
"""

from __future__ import annotations

import http.client
import json
import random
import threading
import time
from collections import deque
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from urllib.parse import quote, urlencode, urlsplit

from metrics import RequestRecord


DEFAULT_MIX = {
    "anon_list": 0.20,
    "anon_get": 0.15,
    "global_read": 0.05,
    "auth_draft_list": 0.14,
    "auth_draft_get": 0.10,
    "update": 0.14,
    "create": 0.06,
    "publish": 0.08,
    "schedule": 0.08,
}


def parse_mix(text: str) -> dict[str, float]:
    mix = dict(DEFAULT_MIX)
    if not text:
        return mix
    for part in text.split(","):
        part = part.strip()
        if not part:
            continue
        if "=" not in part:
            raise ValueError(f"mix entry {part!r} is not name=weight")
        name, value = part.split("=", 1)
        name = name.strip()
        if name not in mix:
            raise ValueError(f"unknown workload operation {name!r}")
        mix[name] = float(value)
    if sum(mix.values()) <= 0:
        raise ValueError("at least one workload weight must be positive")
    return mix


def _now_rfc3339(offset_seconds: float = 0.0) -> str:
    when = datetime.now(timezone.utc) + timedelta(seconds=offset_seconds)
    return when.isoformat(timespec="seconds").replace("+00:00", "Z")


class RateLimiter:
    """At most ``per_minute`` events in any rolling 60-second window."""

    def __init__(self, per_minute: int):
        self.per_minute = max(0, per_minute)
        self._times: deque[float] = deque()
        self._lock = threading.Lock()

    def allow(self, now: float | None = None) -> bool:
        if self.per_minute == 0:
            return False
        now = time.monotonic() if now is None else now
        cutoff = now - 60.0
        with self._lock:
            while self._times and self._times[0] <= cutoff:
                self._times.popleft()
            if len(self._times) >= self.per_minute:
                return False
            self._times.append(now)
            return True


class HttpClient:
    """A small keep-alive HTTP client; one instance per worker thread."""

    def __init__(self, base_url: str, timeout: float = 10.0):
        parsed = urlsplit(base_url)
        if parsed.scheme not in ("http", "https"):
            raise ValueError("base URL must start with http:// or https://")
        self.host = parsed.hostname or "127.0.0.1"
        self.port = parsed.port or (443 if parsed.scheme == "https" else 80)
        self.https = parsed.scheme == "https"
        self.prefix = parsed.path.rstrip("/")
        self.timeout = timeout
        self._conn: http.client.HTTPConnection | None = None

    def _connect(self) -> http.client.HTTPConnection:
        if self.https:
            return http.client.HTTPSConnection(
                self.host, self.port, timeout=self.timeout
            )
        return http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)

    def close(self) -> None:
        if self._conn is not None:
            try:
                self._conn.close()
            finally:
                self._conn = None

    def request(
        self,
        method: str,
        path: str,
        body: dict | None = None,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, bytes, float]:
        if not path.startswith("/"):
            path = "/" + path
        target = self.prefix + path
        payload = None if body is None else json.dumps(body).encode("utf-8")
        request_headers = dict(headers or {})
        request_headers.setdefault("Connection", "keep-alive")
        if payload is not None:
            request_headers.setdefault("Content-Type", "application/json")
        attempts = 2 if method in ("GET", "HEAD", "PUT", "DELETE") else 1
        elapsed_ms = 0.0
        for attempt in range(attempts):
            started = time.perf_counter()
            try:
                if self._conn is None:
                    self._conn = self._connect()
                self._conn.request(
                    method, target, body=payload, headers=request_headers
                )
                response = self._conn.getresponse()
                data = response.read()
                elapsed_ms += (time.perf_counter() - started) * 1000.0
                return response.status, data, elapsed_ms
            except (OSError, http.client.HTTPException):
                elapsed_ms += (time.perf_counter() - started) * 1000.0
                self.close()
                if attempt + 1 < attempts:
                    continue
        # Status 0 is the harness's marker for a transport failure. Its elapsed
        # time is retained but metrics keep failed attempts out of percentiles.
        return 0, b"", elapsed_ms


@dataclass
class WorkloadConfig:
    base_url: str
    token: str
    manifest: dict
    concurrency: int = 8
    timeout: float = 10.0
    mix: dict[str, float] = field(default_factory=lambda: dict(DEFAULT_MIX))
    max_created_docs: int = 10_000
    max_creates_per_minute: int = 10
    max_schedule_ops: int = 10_000
    max_schedules_per_minute: int = 4
    schedule_horizon_seconds: float = 15.0
    seed: int = 1


class Workload:
    def __init__(self, config: WorkloadConfig):
        self.config = config
        self.manifest = config.manifest
        self.posts = list(self.manifest.get("posts") or [])
        self.draft_posts = list(self.manifest.get("draft_posts") or self.posts)
        self.scheduled_posts = list(self.manifest.get("scheduled_posts") or [])
        self.authors = list(self.manifest.get("authors") or [])
        self.categories = list(self.manifest.get("categories") or [])
        self.tags = list(self.manifest.get("tags") or [])
        self.global_slug = self.manifest.get("global") or "site"
        if not self.posts:
            raise ValueError("manifest has no post IDs; run seed.py first")
        if not self.authors:
            raise ValueError("manifest has no author IDs; run seed.py first")

        self._stop = threading.Event()
        self._threads: list[threading.Thread] = []
        self._records: list[RequestRecord] = []
        self._records_lock = threading.Lock()
        self._counter_lock = threading.Lock()
        self._created_count = 0
        self._schedule_count = 0
        self._create_limiter = RateLimiter(config.max_creates_per_minute)
        self._schedule_limiter = RateLimiter(config.max_schedules_per_minute)
        self._sequence = 0
        self._created_ids: list[str] = []
        self._schedule_state: dict[str, bool] = {}
        self._schedule_index = 0

    def start(self) -> None:
        for index in range(max(1, self.config.concurrency)):
            thread = threading.Thread(
                target=self._worker,
                args=(index,),
                name=f"soak-worker-{index}",
                daemon=True,
            )
            thread.start()
            self._threads.append(thread)

    def stop(self, timeout: float = 20.0) -> None:
        self._stop.set()
        deadline = time.monotonic() + timeout
        for thread in self._threads:
            remaining = max(0.1, deadline - time.monotonic())
            thread.join(timeout=remaining)
        self._threads.clear()

    def drain(self) -> list[RequestRecord]:
        with self._records_lock:
            records = self._records
            self._records = []
        return records

    def _record(
        self,
        op: str,
        status: int,
        latency_ms: float,
        expected: bool = False,
        error_kind: str | None = None,
    ) -> None:
        if error_kind is None and status == 0:
            error_kind = "transport"
        with self._records_lock:
            self._records.append(
                RequestRecord(
                    op=op,
                    status=status,
                    latency_ms=latency_ms,
                    expected=expected,
                    error_kind=error_kind,
                )
            )

    def _headers(self, auth: bool) -> dict[str, str]:
        if auth and self.config.token:
            return {"Authorization": f"Bearer {self.config.token}"}
        return {}

    def _choose(self, rng: random.Random) -> str:
        mix = self.config.mix
        total = sum(max(0.0, value) for value in mix.values())
        if total <= 0:
            return "anon_list"
        roll = rng.random() * total
        upto = 0.0
        for name, weight in mix.items():
            if weight <= 0:
                continue
            upto += weight
            if roll <= upto:
                return name
        return "anon_list"

    def _pick(self, values: list[str], rng: random.Random) -> str | None:
        if not values:
            return None
        return values[rng.randrange(len(values))]

    def _worker(self, index: int) -> None:
        rng = random.Random(self.config.seed * 1_000_003 + index)
        client = HttpClient(self.config.base_url, timeout=self.config.timeout)
        try:
            while not self._stop.is_set():
                op = self._choose(rng)
                try:
                    self._run(op, client, rng)
                except Exception:
                    # A bug in one operation must not silently stop a worker.
                    self._record(op, 0, 0.0, error_kind="worker")
        finally:
            client.close()

    def _run(self, op: str, client: HttpClient, rng: random.Random) -> None:
        if op == "anon_list":
            self._anon_list(client, rng)
        elif op == "anon_get":
            self._anon_get(client, rng)
        elif op == "global_read":
            self._global_read(client, rng)
        elif op == "auth_draft_list":
            self._draft_list(client, rng)
        elif op == "auth_draft_get":
            self._draft_get(client, rng)
        elif op == "update":
            self._update(client, rng)
        elif op == "create":
            self._create(client, rng)
        elif op == "publish":
            self._publish(client, rng)
        elif op == "schedule":
            self._schedule(client, rng)
        else:
            self._anon_list(client, rng)

    def _get(self, op: str, client: HttpClient, path: str, auth: bool) -> None:
        status, _, latency = client.request("GET", path, headers=self._headers(auth))
        self._record(op, status, latency)

    def _anon_list(self, client: HttpClient, rng: random.Random) -> None:
        query = urlencode(
            [
                ("limit", "20"),
                ("where[featured][equals]", "true"),
                ("sort", "-publishedOn"),
            ]
        )
        self._get("anon_list", client, f"/api/posts?{query}", auth=False)

    def _anon_get(self, client: HttpClient, rng: random.Random) -> None:
        post_id = self._pick(self.posts, rng)
        if post_id is None:
            self._anon_list(client, rng)
            return
        self._get("anon_get", client, f"/api/posts/{post_id}?depth=1", auth=False)

    def _global_read(self, client: HttpClient, rng: random.Random) -> None:
        slug = quote(self.global_slug, safe="")
        self._get("global_read", client, f"/api/globals/{slug}", auth=False)

    def _draft_list(self, client: HttpClient, rng: random.Random) -> None:
        query = urlencode(
            [
                ("draft", "true"),
                ("limit", "20"),
                ("sort", "-updatedAt"),
            ]
        )
        self._get("auth_draft_list", client, f"/api/posts?{query}", auth=True)

    def _draft_get(self, client: HttpClient, rng: random.Random) -> None:
        post_id = self._pick(self.draft_posts, rng)
        if post_id is None:
            self._draft_list(client, rng)
            return
        self._get(
            "auth_draft_get",
            client,
            f"/api/posts/{post_id}?draft=true&depth=1",
            auth=True,
        )

    def _next_sequence(self) -> int:
        with self._counter_lock:
            self._sequence += 1
            return self._sequence

    def _update(self, client: HttpClient, rng: random.Random) -> None:
        post_id = self._pick(self.posts, rng)
        if post_id is None:
            return
        sequence = self._next_sequence()
        body = {"title": f"Soak post {sequence:06d}, edited"}
        status, _, latency = client.request(
            "PATCH",
            f"/api/posts/{post_id}",
            body=body,
            headers=self._headers(True),
        )
        self._record("update", status, latency)

    def _create(self, client: HttpClient, rng: random.Random) -> None:
        with self._counter_lock:
            allowed = self._created_count < self.config.max_created_docs
        if not allowed or not self._create_limiter.allow():
            self._update(client, rng)
            return
        with self._counter_lock:
            self._created_count += 1
            sequence = self._created_count
        author = self._pick(self.authors, rng)
        category = self._pick(self.categories, rng)
        tag = self._pick(self.tags, rng)
        body = {
            "title": f"Soak created {sequence:06d}",
            "slug": f"soak-created-{self.config.seed:06d}-{sequence:06d}",
            "excerpt": "A document created by the soak workload.",
            "body": {
                "format": "markdown",
                "value": f"# Created {sequence}\n\nThis is soak workload content.",
            },
            "featured": bool(sequence % 2),
            "publishedOn": "2026-01-01",
            "wordCount": 8,
        }
        if author:
            body["author"] = author
        if category:
            body["categories"] = [category]
        if tag:
            body["tags"] = [tag]
        status, data, latency = client.request(
            "POST", "/api/posts", body=body, headers=self._headers(True)
        )
        if status in (200, 201) and data:
            try:
                created_id = json.loads(data).get("id")
            except (ValueError, AttributeError):
                created_id = None
            if created_id:
                with self._counter_lock:
                    self._created_ids.append(created_id)
        self._record("create", status, latency)

    def _publish(self, client: HttpClient, rng: random.Random) -> None:
        with self._counter_lock:
            choices = list(self._created_ids) + list(self.draft_posts)
        post_id = self._pick(choices, rng)
        if post_id is None:
            self._anon_get(client, rng)
            return
        status, _, latency = client.request(
            "POST",
            f"/api/posts/{post_id}/publish",
            headers=self._headers(True),
        )
        self._record("publish", status, latency)

    def _schedule(self, client: HttpClient, rng: random.Random) -> None:
        with self._counter_lock:
            allowed = self._schedule_count < self.config.max_schedule_ops
        if not allowed or not self.scheduled_posts or not self._schedule_limiter.allow():
            self._draft_list(client, rng)
            return
        with self._counter_lock:
            self._schedule_count += 1
            post_id = self.scheduled_posts[
                self._schedule_index % len(self.scheduled_posts)
            ]
            self._schedule_index += 1
            publish = not self._schedule_state.get(post_id, False)
            self._schedule_state[post_id] = publish
        when = _now_rfc3339(self.config.schedule_horizon_seconds)
        body = {"publishAt": when} if publish else {"unpublishAt": when}
        status, _, latency = client.request(
            "PUT",
            f"/api/posts/{post_id}/schedule",
            body=body,
            headers=self._headers(True),
        )
        self._record("schedule", status, latency)
