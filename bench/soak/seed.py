"""Seed a fresh TachyonCMS server with deterministic soak data over HTTP.

The seed deliberately uses the public API only. It creates authors, categories,
tags, posts with relationships, a site global, draft edits and a small set of
dedicated posts for scheduled publishing. It must run against a fresh database:
re-running it on a populated database creates another deterministic data set.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Callable

from workload import HttpClient


class SeedError(RuntimeError):
    pass


def request_json(
    client: HttpClient,
    method: str,
    path: str,
    *,
    body: dict | None = None,
    token: str | None = None,
    expected: tuple[int, ...] = (200, 201, 202),
) -> dict | None:
    headers = {"Authorization": f"Bearer {token}"} if token else {}
    status, data, _ = client.request(method, path, body=body, headers=headers)
    if status not in expected:
        text = data.decode("utf-8", "replace")[:1000]
        raise SeedError(f"{method} {path} returned {status}: {text}")
    if not data:
        return None
    try:
        return json.loads(data)
    except ValueError as exc:
        raise SeedError(f"{method} {path} returned invalid JSON: {exc}") from exc


def login(base_url: str, email: str, password: str, timeout: float = 10.0) -> str:
    client = HttpClient(base_url, timeout=timeout)
    try:
        payload = request_json(
            client,
            "POST",
            "/api/auth/login",
            body={"email": email, "password": password, "bearer": True},
            expected=(200,),
        )
        token = (payload or {}).get("token")
        if not token:
            raise SeedError("login did not return a bearer token")
        return token
    finally:
        client.close()


def setup_or_login(
    base_url: str,
    email: str,
    name: str,
    password: str,
    setup_token: str,
    timeout: float = 10.0,
) -> str:
    client = HttpClient(base_url, timeout=timeout)
    try:
        state = request_json(client, "GET", "/api/setup", expected=(200,)) or {}
        if state.get("needed"):
            request_json(
                client,
                "POST",
                "/api/setup",
                body={"email": email, "name": name, "password": password, "token": setup_token},
                expected=(201,),
            )
    finally:
        client.close()
    return login(base_url, email, password, timeout=timeout)


class ThreadClients:
    def __init__(self, base_url: str, timeout: float):
        self.base_url = base_url
        self.timeout = timeout
        self.local = threading.local()
        self.clients: list[HttpClient] = []
        self.lock = threading.Lock()

    def get(self) -> HttpClient:
        client = getattr(self.local, "client", None)
        if client is None:
            client = HttpClient(self.base_url, timeout=self.timeout)
            self.local.client = client
            with self.lock:
                self.clients.append(client)
        return client

    def close_all(self) -> None:
        with self.lock:
            clients = list(self.clients)
            self.clients.clear()
        for client in clients:
            client.close()


def author_schema() -> dict:
    return {
        "slug": "authors",
        "fields": [
            {"name": "name", "type": "text", "required": True},
            {"name": "bio", "type": "richText"},
        ],
    }


def category_schema() -> dict:
    return {
        "slug": "categories",
        "fields": [
            {"name": "name", "type": "text", "required": True, "unique": True},
            {"name": "slug", "type": "slug", "from": "name", "unique": True},
        ],
    }


def tag_schema() -> dict:
    return {
        "slug": "tags",
        "fields": [
            {"name": "name", "type": "text", "required": True, "unique": True},
            {"name": "slug", "type": "slug", "from": "name", "unique": True},
        ],
    }


def post_schema() -> dict:
    return {
        "slug": "posts",
        "versions": {"drafts": True, "maxVersions": 5},
        "fields": [
            {"name": "title", "type": "text", "required": True, "maxLength": 160},
            {"name": "slug", "type": "slug", "from": "title", "unique": True},
            {"name": "excerpt", "type": "textarea", "maxLength": 500},
            {"name": "body", "type": "richText"},
            {
                "name": "author",
                "type": "relationship",
                "relationTo": "authors",
                "required": True,
            },
            {
                "name": "categories",
                "type": "relationship",
                "relationTo": "categories",
                "hasMany": True,
            },
            {
                "name": "tags",
                "type": "relationship",
                "relationTo": "tags",
                "hasMany": True,
            },
            {"name": "publishedOn", "type": "date", "dateOnly": True, "filterable": True},
            {"name": "featured", "type": "boolean", "filterable": True},
            {"name": "wordCount", "type": "number", "integer": True, "filterable": True},
        ],
    }


def site_schema() -> dict:
    return {
        "slug": "site",
        "kind": "global",
        "fields": [
            {"name": "title", "type": "text"},
            {"name": "description", "type": "textarea"},
        ],
    }


def ensure_collection(
    client: HttpClient, token: str, schema: dict, existing: set[str]
) -> None:
    slug = schema["slug"]
    if slug in existing:
        return
    result = request_json(
        client,
        "POST",
        "/api/admin/collections",
        body=schema,
        token=token,
        expected=(201, 202, 409),
    )
    _ = result
    existing.add(slug)


def run_many(
    clients: ThreadClients,
    token: str,
    method: str,
    path_for: Callable[[int], str],
    bodies: list[dict | None],
    *,
    label: str,
    verb: str,
    expected: tuple[int, ...],
    progress_every: int = 500,
) -> list[dict]:
    results: list[dict | None] = [None] * len(bodies)
    if not bodies:
        return []

    def task(index: int) -> tuple[int, dict | None]:
        result = request_json(
            clients.get(),
            method,
            path_for(index),
            body=bodies[index],
            token=token,
            expected=expected,
        )
        return index, result

    with ThreadPoolExecutor(max_workers=min(16, max(1, len(bodies) // 50) or 1)) as pool:
        futures = [pool.submit(task, i) for i in range(len(bodies))]
        done = 0
        for future in as_completed(futures):
            index, result = future.result()
            results[index] = result
            done += 1
            if progress_every and done % progress_every == 0:
                print(f"{verb} {done}/{len(bodies)} {label}", flush=True)
    return [result or {} for result in results]


def create_many(
    clients: ThreadClients,
    token: str,
    path: str,
    bodies: list[dict],
    *,
    label: str,
    progress_every: int = 500,
) -> list[dict]:
    return run_many(
        clients,
        token,
        "POST",
        lambda _: path,
        bodies,
        label=label,
        verb="seeded",
        expected=(200, 201),
        progress_every=progress_every,
    )


def patch_many(
    clients: ThreadClients,
    token: str,
    ids: list[str],
    bodies: list[dict],
    *,
    label: str,
) -> None:
    run_many(
        clients,
        token,
        "PATCH",
        lambda index: f"/api/posts/{ids[index]}",
        bodies,
        label=label,
        verb="patched",
        expected=(200,),
    )


def publish_many(
    clients: ThreadClients, token: str, ids: list[str], *, label: str
) -> None:
    run_many(
        clients,
        token,
        "POST",
        lambda index: f"/api/posts/{ids[index]}/publish",
        [None] * len(ids),
        label=label,
        verb="published",
        expected=(200,),
    )


def post_body(
    rng: random.Random,
    sequence: int,
    authors: list[str],
    categories: list[str],
    tags: list[str],
    *,
    prefix: str = "post",
) -> dict:
    author = rng.choice(authors)
    category = rng.choice(categories)
    tag = rng.choice(tags)
    return {
        "title": f"{prefix.title()} {sequence:06d}",
        "slug": f"soak-{prefix}-{sequence:06d}",
        "excerpt": f"Deterministic {prefix} number {sequence} for the soak workload.",
        "body": {
            "format": "markdown",
            "value": (
                f"# {prefix.title()} {sequence:06d}\n\n"
                "This body is generated deterministically for soak testing. "
                "It contains **bold**, *italic* and a [link](https://example.com)."
            ),
        },
        "author": author,
        "categories": [category],
        "tags": [tag],
        "publishedOn": f"2026-{1 + sequence % 12:02d}-{1 + sequence % 28:02d}",
        "featured": sequence % 5 == 0,
        "wordCount": 20 + sequence % 500,
    }


def seed(args: argparse.Namespace, password: str) -> dict:
    base_url = args.base_url
    print(f"setup/login at {base_url}", flush=True)
    token = setup_or_login(
        base_url, args.email, args.name, password, args.setup_token, args.timeout
    )
    clients = ThreadClients(base_url, args.timeout)
    admin = clients.get()
    try:
        existing_payload = request_json(
            admin, "GET", "/api/admin/collections", token=token, expected=(200,)
        ) or {}
        existing = {
            doc.get("schema", {}).get("slug")
            for doc in existing_payload.get("docs", [])
            if isinstance(doc, dict)
        }
        for schema in (
            author_schema(),
            category_schema(),
            tag_schema(),
            post_schema(),
            site_schema(),
        ):
            ensure_collection(admin, token, schema, existing)
        print("collections ready", flush=True)

        request_json(
            admin,
            "PATCH",
            "/api/globals/site",
            body={"title": "Soak Site", "description": "A deterministic soak global."},
            token=token,
            expected=(200,),
        )

        rng = random.Random(args.seed)
        author_bodies = [
            {"name": f"Author {i:04d}", "bio": {"format": "markdown", "value": f"Author {i}"}}
            for i in range(1, args.authors + 1)
        ]
        category_bodies = [{"name": f"Category {i:03d}"} for i in range(1, args.categories + 1)]
        tag_bodies = [{"name": f"Tag {i:04d}"} for i in range(1, args.tags + 1)]

        print("seeding authors, categories and tags", flush=True)
        authors = create_many(clients, token, "/api/authors", author_bodies, label="authors")
        categories = create_many(
            clients, token, "/api/categories", category_bodies, label="categories"
        )
        tags = create_many(clients, token, "/api/tags", tag_bodies, label="tags")
        author_ids = [item["id"] for item in authors]
        category_ids = [item["id"] for item in categories]
        tag_ids = [item["id"] for item in tags]

        post_bodies = [
            post_body(rng, i, author_ids, category_ids, tag_ids)
            for i in range(1, args.posts + 1)
        ]
        print(f"creating {len(post_bodies)} posts", flush=True)
        posts = create_many(clients, token, "/api/posts", post_bodies, label="posts")
        post_ids = [item["id"] for item in posts]

        print(f"publishing {len(post_ids)} posts", flush=True)
        publish_many(clients, token, post_ids, label="posts")

        edit_count = max(0, int(len(post_ids) * args.draft_edit_percent / 100))
        edit_ids = post_ids[:edit_count]
        if edit_count:
            print(f"creating draft-only edits on {edit_count} posts", flush=True)
            edit_bodies = [
                {
                    "title": f"Soak post {i + 1:06d}, draft edit",
                    "excerpt": "A draft-only change left unpublished for draft reads.",
                }
                for i in range(edit_count)
            ]
            patch_many(clients, token, edit_ids, edit_bodies, label="draft edits")

        # Draft reads should target documents that actually hold divergent
        # drafts, not every published post.
        draft_ids = edit_ids or post_ids[: max(1, len(post_ids) // 10)]

        scheduled_bodies = [
            post_body(rng, i, author_ids, category_ids, tag_ids, prefix="scheduled")
            for i in range(1, args.scheduled_posts + 1)
        ]
        print(f"creating {len(scheduled_bodies)} scheduled posts", flush=True)
        scheduled = create_many(
            clients, token, "/api/posts", scheduled_bodies, label="scheduled posts"
        )
        scheduled_ids = [item["id"] for item in scheduled]

        manifest = {
            "email": args.email,
            "global": "site",
            "posts": post_ids,
            "draft_posts": draft_ids,
            "scheduled_posts": scheduled_ids,
            "authors": author_ids,
            "categories": category_ids,
            "tags": tag_ids,
        }
        return manifest
    finally:
        clients.close_all()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Seed a fresh TachyonCMS for soak testing")
    parser.add_argument("--base-url", default="http://127.0.0.1:3000")
    parser.add_argument("--email", default=os.environ.get("TACHYON_SOAK_EMAIL", "soak@example.com"))
    parser.add_argument("--name", default="Soak")
    parser.add_argument(
        "--password",
        default=os.environ.get("TACHYON_SOAK_PASSWORD"),
        help="admin password; defaults to TACHYON_SOAK_PASSWORD",
    )
    parser.add_argument(
        "--setup-token",
        default=os.environ.get("TACHYON_SOAK_SETUP_TOKEN", ""),
        help="for a fresh server: the token from `tachyon setup-token`; defaults to TACHYON_SOAK_SETUP_TOKEN",
    )
    parser.add_argument("--manifest", default="bench/soak/seed.json")
    parser.add_argument("--authors", type=int, default=40)
    parser.add_argument("--categories", type=int, default=25)
    parser.add_argument("--tags", type=int, default=120)
    parser.add_argument("--posts", type=int, default=3000)
    parser.add_argument("--scheduled-posts", type=int, default=20)
    parser.add_argument("--draft-edit-percent", type=float, default=10.0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--timeout", type=float, default=10.0)
    args = parser.parse_args(argv)
    if not args.password:
        parser.error("set TACHYON_SOAK_PASSWORD or pass --password")
    if args.authors < 1 or args.categories < 1 or args.tags < 1:
        parser.error("authors, categories and tags must each be at least 1")
    if args.posts < 1:
        parser.error("posts must be at least 1")

    started = time.monotonic()
    manifest = seed(args, args.password)
    path = Path(args.manifest)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    temporary.replace(path)
    elapsed = time.monotonic() - started
    print(
        f"seed complete in {elapsed:.1f}s: {len(manifest['posts'])} posts, "
        f"{len(manifest['scheduled_posts'])} scheduled posts; manifest {path}",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
