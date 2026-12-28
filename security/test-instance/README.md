# Review test instance

A TachyonCMS server you can attack on your own laptop. It runs behind TLS, holds one account per role and one of everything else, and goes back to that seeded state in under a minute, so you can break it as often as you like. It's the instance the [review scope](../review-scope.md) says to test, and the only one.

Everything listens on 127.0.0.1 alone. Don't change that: the seeded passwords are in a public repository. On Linux, use Docker Engine 28.0 or later. Before 28.0, a machine on your network could add a route to the containers' addresses and reach the CMS directly, past Caddy, with those passwords. Docker Desktop on macOS and Windows keeps the containers inside its own VM.

## What runs

| Service | What it is | Reachable from your machine |
|---|---|---|
| `caddy` | TLS from Caddy's own local CA, in front of the CMS and the bucket | `https://localhost` and `https://s3.localhost` on port 443, and a redirect on 80 |
| `cms` | TachyonCMS, by image digest | Only through Caddy |
| `postgres` | Postgres 17 | No |
| `rustfs` | An S3-compatible bucket, the image CI's storage job tests against | Only through Caddy, as `s3.localhost` |
| `ca`, `bucket` | One-off jobs: copy the local CA's root (never its key) to the CMS, and make the bucket with its CORS rule | No |
| `tools` | Only for `reset.sh`, which saves and restores the bucket's files with it | No |

Real TLS matters here. Over plain HTTP, the session cookie couldn't carry its `__Host-` prefix and the server wouldn't send HSTS, so you'd be testing something we don't ship.

The server's own settings are in [`tachyon.toml`](tachyon.toml); [`compose.yml`](compose.yml) adds the ones that follow the port. In short:

- `trusted_proxies` is Caddy's own fixed address, `10.220.20.2`, and nothing else. Caddy replaces any `X-Forwarded-For` you send with the address it saw, as a production proxy should. Anything else that reaches the CMS, such as a process on a Linux host talking to the container's address or a container you attach to its network, is its own client, whatever header it sends. A direct connection like that is a path only this test instance has, not one a production setup should.
- Uploads go to the bucket, with `signed_downloads` and `client_uploads` on. Files come back as short-lived signed links on `https://s3.localhost`, and a client can ask `POST /api/{collection}/upload-instructions` for a signed `PUT` straight into the bucket. The bucket's CORS rule lets a browser page on `http://localhost:4321`, the `site_url` origin, send that `PUT`.
- `breach_check` is off, since the seed's passwords are throwaway and the review runs offline.
- `[live_preview] site_url` is `http://localhost:4321`, so share links and preview tokens work. That origin is in three places: `site_url` in `tachyon.toml`, the bucket's CORS rule in `compose.yml`, and `SEED_SITE_URL`'s default in `seed.sh`. Change one and you have to change all three.
- Health: the CMS container runs `tachyon health`, which asks its own `/readyz`. Caddy's health check fetches `/readyz` through TLS, so Caddy is healthy only when the whole path works.

## You need

- Docker with Compose v2; on Linux, Docker Engine 28.0 or later.
- `curl` and `jq`.
- Ports 443 and 80 free on 127.0.0.1, or [two others](#if-443-is-taken).
- Until a release is pinned, a CMS image you build yourself. See the next section.

## The CMS image

`compose.yml` runs the CMS by digest, so you test exactly the image we ship. No published release has the health checks this setup depends on yet, so for now the digest is a placeholder: sixty-four zeros, marked `PLACEHOLDER`. We pin it at the first release that has them. Until then, `reset.sh` refuses to start unless `TACHYON_IMAGE` names an image.

To build one from a checkout, from the repository root (about ten minutes the first time). The admin needs the Node version in `admin/.nvmrc`; `nvm use` picks it:

```sh
(cd admin && nvm use && npm ci && npm run build)
docker run --rm -v "$PWD:/src" -w /src -e SQLX_OFFLINE=true -e TACHYON_REQUIRE_ADMIN=1 -e CARGO_TARGET_DIR=/src/target/linux \
  rust:1-alpine sh -c 'apk add -q build-base cmake perl clang linux-headers && cargo build --release --locked -p tachyon'
arch=$(docker version --format '{{.Server.Arch}}')
ctx=$(mktemp -d) && mkdir -p "$ctx/linux/$arch"
cp target/linux/release/tachyon "$ctx/linux/$arch/"
touch "$ctx/THIRD-PARTY-NOTICES"
docker build -f release.Containerfile -t tachyon-review:local "$ctx"
export TACHYON_IMAGE=tachyon-review:local
```

That's the release's own `release.Containerfile`, around a static binary built from the same source for the same target. `TACHYON_REQUIRE_ADMIN=1` makes the build fail if the admin is missing, as the release's does. What differs from a release: the Rust toolchain image (`rust:1-alpine` here, not the release runners), an empty license notices file, and no signature to check.

## Start it and seed it

```sh
security/test-instance/reset.sh
```

The first run starts everything, waits until it's healthy, then runs [`seed.sh`](seed.sh) through `https://localhost`. It writes what the seed made to `state/credentials.json`, saves the seeded database and bucket in `state/`, and prints how long it took. Open `https://localhost/admin/` and sign in as `admin@example.com` with `fixture-admin-password-1`.

`state/credentials.json` holds the rest:

- an Admin, Editor, Author and Viewer, and an account with a custom `reviewer` role, each with a password;
- an API key for each scope, from `kitchen:read` to `admin`;
- the ids of every seeded document, including the ones in the Trash and the one scheduled to publish;
- a share link and a preview token for the same draft.

The `kitchen` collection has every field type, drafts with history, and two fields, `internal` and `budget`, that Viewers and Authors can't read or write. `contact` takes creates from signed-out visitors. `media` accepts SVG; `private_files` is for staff only.

## Put it back

Run the same command again:

```sh
security/test-instance/reset.sh
```

It stops the CMS and the bucket, drops the database, restores the seeded dump and the bucket's files, and starts everything again. It prints the time it took, which should be well under a minute. Sessions, keys, the share link and the preview token in `state/credentials.json` all work again afterwards.

To seed from scratch instead, run it with `--reseed`. It removes the containers, their volumes and `state/`, then seeds a fresh instance, as the first run did:

```sh
security/test-instance/reset.sh --reseed
```

That's also the way out when a first run stops partway, or when `state/` goes missing. A plain run then finds volumes with no saved state, refuses, and tells you to reseed.

## Trusting the local CA

`state/root.crt` is Caddy's root certificate. curl takes it as `--cacert`:

```sh
curl --cacert security/test-instance/state/root.crt https://localhost/readyz
```

For a browser, either accept the warning or import `state/root.crt` as a trusted authority. A new `caddy` volume makes a new root, and `reset.sh` copies the new one to `state/root.crt`. If you imported a root, remove it when you're done: its key sits in the `caddy` volume, so whoever can read that volume can mint certificates your browser trusts.

## If 443 is taken

Pick two other ports, and set them for every command, `docker compose` included:

```sh
export TACHYON_REVIEW_HTTPS_PORT=8443 TACHYON_REVIEW_HTTP_PORT=8080
security/test-instance/reset.sh
```

The instance is then at `https://localhost:8443`. The server's `public_url`, the bucket's address in its signed links, and the redirect all follow the port.

If `10.220.20.0/24` clashes with a network you already have, change it everywhere it appears: the `edge` network's `subnet`, `gateway` and `ip_range` and Caddy's `ipv4_address` in `compose.yml`, and `trusted_proxies` in `tachyon.toml`, which must stay Caddy's one address.

## Looking inside

```sh
docker compose -p tachyon-review -f security/test-instance/compose.yml ps
docker compose -p tachyon-review -f security/test-instance/compose.yml logs -f cms
docker compose -p tachyon-review -f security/test-instance/compose.yml exec postgres psql -U tachyon
```

Every command names the project with `-p tachyon-review`, as `reset.sh` does, so a `COMPOSE_PROJECT_NAME` left in your shell for another project can't point it somewhere else. The CMS image has no shell. Postgres and the bucket have no port on your machine, so look at them through `docker compose exec`.
