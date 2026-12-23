# TachyonCMS admin

The admin is a SvelteKit single-page app. `npm run build` writes it to
`build/`, and the `tachyon` binary embeds that folder and serves it at
`/admin`. It's its own npm project, not one of the published `packages/`,
because it ships inside the binary rather than on npm.

You need Node 22.23.4 (see `.nvmrc`).

## Build it into the binary

```sh
npm --prefix admin ci
npm --prefix admin run build
cargo run -p tachyon -- serve
```

Then open <http://localhost:3000/admin/>. A debug binary reads `admin/build/`
from disk on each request, so after another `npm run build` a reload is
enough; a release binary embeds the files when it's compiled.

## Work on it with live reload

Run the server on port 3000 as usual, then start Vite beside it:

```sh
npm --prefix admin run dev
```

Vite serves the admin at <http://localhost:5173/admin/> and passes `/api`
through to `http://localhost:3000`. The server refuses cookie-signed
changes from an origin it doesn't know, so allow Vite's in your
`tachyon.toml`:

```toml
[auth]
allowed_origins = ["http://localhost:5173"]
```

Chrome and Firefox keep the `Secure` session cookie on `http://localhost`,
so you can sign in there without https.

## Checks

```sh
npm --prefix admin run lint
npm --prefix admin run check
npm --prefix admin test
```

## End-to-end tests

Playwright runs the admin in real browsers against a real server: the debug
binary on a fresh database, behind an https proxy on
`https://localhost:3443`. It needs Postgres (`DATABASE_URL`, where it makes
a database per server and drops it afterwards), `psql` and `openssl`.

```sh
npm --prefix admin run build:e2e
cargo build -p tachyon
npx --prefix admin playwright install chromium firefox
DATABASE_URL=postgres://tachyon:tachyon@localhost:5432/tachyon \
  npm --prefix admin run e2e -- --project=chromium --project=firefox
```

The shared server listens on port 3100 and the proxy on 3443. To run the
suite from two checkouts at once, give one of them other ports:

```sh
TACHYON_E2E_API_PORT=3101 TACHYON_E2E_HTTPS_PORT=3444 npm --prefix admin run e2e
```

Tests that need an install of their own already pick free ports.

`build:e2e` is the same app with a handle on its API client left on
`window`, for saves no screen makes yet; `npm run build` leaves it out.
`build:e2e` also leaves `build/.e2e-build`, and a release build of the
binary (or one with `TACHYON_REQUIRE_ADMIN=1`) refuses to embed a build
that has it, so run `npm run build` again before one. CI
runs every test on Chromium and WebKit and those tagged `@cross` on
Firefox; the `firefox-full` project, run weekly, takes the whole suite.

## Text

Every string the admin shows comes from `src/lib/i18n/en.json` through
`t("some.key")`. A test fails when a key is used but missing, or present but
unused. Plurals are `key_one` and `key_other`, picked by `values.count`.
