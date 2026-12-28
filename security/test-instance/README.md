# Review test instance

A TachyonCMS server you can attack on your own laptop. It runs behind TLS, holds one account per role and one of everything else, and goes back to that seeded state in under a minute, so you can break it as often as you like. It's the instance the [review scope](../review-scope.md) says to test, and the only one.

Everything listens on 127.0.0.1 alone. Don't change that: the seeded passwords are in a public repository.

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

- `trusted_proxies` is Caddy's network, `10.220.20.0/24`, and nothing else. Caddy replaces any `X-Forwarded-For` you send with the address it saw, as a production proxy should. So spoofing your client address means getting past Caddy, or reaching the CMS some other way.
- Uploads go to the bucket, with `signed_downloads` and `client_uploads` on. Files come back as short-lived signed links on `https://s3.localhost`, and a client can ask `POST /api/{collection}/upload-instructions` for a signed `PUT` straight into the bucket. The bucket's CORS rule lets a browser page on `http://localhost:4321`, the `site_url` origin, send that `PUT`.
- `breach_check` is off, since the seed's passwords are throwaway and the review runs offline.
- `[live_preview] site_url` is `http://localhost:4321`, so share links and preview tokens work.
- Health: the CMS container runs `tachyon health`, which asks its own `/readyz`. Caddy's health check fetches `/readyz` through TLS, so Caddy is healthy only when the whole path works.

## You need

- Docker with Compose v2.
- `curl` and `jq`.
- Ports 443 and 80 free on 127.0.0.1, or [two others](#if-443-is-taken).
- Until a release is pinned, a CMS image you build yourself. See the next section.

## The CMS image

`compose.yml` runs the CMS by digest, so you test exactly the image we ship. No published release has the health checks this setup depends on yet, so for now the digest is a placeholder: sixty-four zeros, marked `PLACEHOLDER`. We pin it at the first release that has them. Until then, `reset.sh` refuses to start unless `TACHYON_IMAGE` names an image.

To build one from a checkout, from the repository root (about ten minutes the first time):

```sh
npm --prefix admin ci && npm --prefix admin run build
docker run --rm -v "$PWD:/src" -w /src -e SQLX_OFFLINE=true -e CARGO_TARGET_DIR=/src/target/linux \
  rust:1-alpine sh -c 'apk add -q build-base cmake perl clang linux-headers && cargo build --release --locked -p tachyon'
arch=$(docker version --format '{{.Server.Arch}}')
ctx=$(mktemp -d) && mkdir -p "$ctx/linux/$arch"
cp target/linux/release/tachyon "$ctx/linux/$arch/"
touch "$ctx/THIRD-PARTY-NOTICES"
docker build -f release.Containerfile -t tachyon-review:local "$ctx"
export TACHYON_IMAGE=tachyon-review:local
```

That's the release's own `release.Containerfile`, with the same static binary inside. Two things differ from a release: the license notices file is empty, and there's no signature to check.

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

To seed from scratch instead, delete everything, then run it once more:

```sh
docker compose -f security/test-instance/compose.yml down -v
rm -rf security/test-instance/state
security/test-instance/reset.sh
```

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

If `10.220.20.0/24` clashes with a network you already have, change it in both `compose.yml` and `tachyon.toml`.

## Looking inside

```sh
docker compose -f security/test-instance/compose.yml ps
docker compose -f security/test-instance/compose.yml logs -f cms
docker compose -f security/test-instance/compose.yml exec postgres psql -U tachyon
```

The CMS image has no shell. Postgres and the bucket have no port on your machine, so look at them through `docker compose exec`.
