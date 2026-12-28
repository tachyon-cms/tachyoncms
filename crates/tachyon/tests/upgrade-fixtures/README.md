# Upgrade fixtures

Each folder here is a database a released version really wrote, so an upgrade test can start from what users have rather than from what today's code would make. `scripts/upgrade-fixture.sh <tag>` builds one: it pulls that release's image, checks its cosign signature as the Docker docs tell users to, runs it by digest on Postgres 16 (the oldest we support, so the dump restores into 16 and later), seeds it with `security/test-instance/seed.sh`, and saves what it ends up with.

CI's upgrade drill restores every folder here on Postgres 16 and 19, migrates it with the current build and smoke-tests it (`scripts/upgrade-drill.sh upgrade <folder>`, which runs the same by hand). A fixture added here is drilled with no change to the workflow.

## What's in a folder

- `dump.sql.gz`: `pg_dump --format=plain --no-owner --no-unlogged-table-data` of the whole database, gzipped without a timestamp. Restore it with `gzip -dc dump.sql.gz | psql -v ON_ERROR_STOP=1 <database>`.
- `uploads.tar.gz`: the image's local storage root, `/home/nonroot/uploads`, as `uploads/<collection>/<file id>/<name>`. Sorted, dated 1970 and owned by 0:0, so only its contents tell two archives apart.
- `expect.json`: what the old server answered, for the new one to match:
  - `tag` and `image`, the digest that was run.
  - `publicUrl` and `siteUrl`: the server's `public_url` and `[live_preview] site_url`.
  - `admin`: the seeded Admin's email and password, to sign in with after the upgrade.
  - `readAs`: who the hashes were read as. That's always the Admin, by a session from `POST /api/auth/login` with `"bearer": true`. The answers depend on the reader: the Admin sees fields that Viewers and Authors don't.
  - `scheduledJob`: the pending publish's job `id`, its document and `runAt`. The seed schedules it five years after the fixture was made, inside the server's 10-year cap; v0.6.0's is 2035-01-01. Once that time passes, the restored server publishes it, and the drill checks that instead.
  - `collections`: for each collection, `count`, `ids`, `trash` (the trashed ids) and two hashes per id. Both are the SHA-256 of `GET /api/{collection}/{id}` (with `?draft=true` where `drafts` is true) after `jq -cS .` sorts its keys:
    - `sha256` hashes the answer as given. It matches only a server that runs with the same `publicUrl`, because upload documents and the documents that populate them carry file URLs built from it.
    - `sha256WithoutPublicUrl` hashes it after the URL the server ran with was cut out of every string. Here that's `publicUrl`. It matches a server on any URL, so long as you cut that server's own URL.

To reproduce a hash after the upgrade, sign in as `readAs` says and read the same way. If the new server runs with `publicUrl`, compare `sha256` directly. If it runs on another URL, cut the new server's own `public_url` out of each answer, not the `publicUrl` in this file, then compare with `sha256WithoutPublicUrl`. For a server started with `TACHYON_PUBLIC_URL=http://127.0.0.1:41234`:

```sh
curl -s -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:41234/api/media/$ID" |
  jq -cS --arg u http://127.0.0.1:41234 'walk(if type == "string" then split($u) | join("") else . end)' |
  sha256sum
```

A `url` of `http://127.0.0.1:41234/api/media/file/dot.svg` hashes as `/api/media/file/dot.svg`. The old server's `http://localhost:3000/api/media/file/dot.svg` was recorded the same way, so the hashes match.

Nothing else is kept. The other credentials `seed.sh` printed live only in the dump, as hashes: the keys, the share link, the preview token, and the random passwords of the accounts other than the Admin.

## Synthetic data only

Everything in these files was made by `seed.sh`: `@example.com` accounts with throwaway passwords, made-up documents (one sent by a signed-out visitor, so its `created_by` is null), an orange SVG square, a one-pixel PNG and a short text file. No real person's data, and no secret that guards anything. The dump holds no `rate_counts` rows (`--no-unlogged-table-data`, and versions before the table have none). Keep it that way: a fixture is reviewed like code, and anything that isn't obviously fake doesn't go in.

Each file must stay under 1 MB; the script refuses to write a bigger one.

## Making one

After a release is published, from the repo root:

```sh
scripts/upgrade-fixture.sh v0.7.0
```

It needs Docker, cosign, curl, jq and `sha256sum` or `shasum`, and takes about a minute. Each run names its containers and network uniquely, and removes them and their volumes when it's done. Then open a normal pull request with the new folder. A seed step a release can't run is gated by `SEED_VERSION` in `seed.sh`; add the gate there, not here.

| Folder | State |
| --- | --- |
| `v0.6.0` | Made 2026-12-28. |
| `v0.7.0` | Made 2026-12-29. Its setup took a token from `tachyon setup-token` in the container. |

To rebuild one, delete its folder and run the script again. The ids and hashes change every run, so do that only when an old fixture is wrong.
