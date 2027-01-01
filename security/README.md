# Security documents

What TachyonCMS trusts, what guards each way in, and where the tests are. To report a vulnerability, see [SECURITY.md](../SECURITY.md).

| File | What it holds |
|---|---|
| [`threat-model.md`](threat-model.md) | The data-flow diagram with its eight trust boundaries, the assets and actors, and every threat with its control and test, or why it has none yet |
| [`routes.md`](routes.md) | Every route the server answers: who may call it, the rate rule it falls under, and whether it can return document data. Generated, don't edit it by hand |
| [`audit/2027-auth-and-access.md`](audit/2027-auth-and-access.md) | The internal audit of sign-in and access: each of the nine checks with its result and the test that proves it, every finding with its number, and the unique-clash decision |
| [`audit/sql-construction.md`](audit/sql-construction.md) | Every place SQL is built from strings, and why none of it can carry text a user sent |
| [`test-instance/seed.sh`](test-instance/seed.sh) | Seeds a fresh server with synthetic content through the HTTP API, for a reviewer to test against, and prints the credentials it made |
| [`audit/uploads-and-fetch.md`](audit/uploads-and-fetch.md) | Every upload and fetch test mapped to the threats it proves, every upload, file and fetch threat with its tests, and the attacks tried |

## Regenerating `routes.md`

`routes.md` is written from the route table in `crates/tachyon-api/src/routes.rs`. Change the table, then run

```sh
TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table
```

Without `TACHYON_WRITE_INVENTORY`, the same test fails when the file and the table disagree, so CI catches a route added without its row or a stale file.

## Changing these files

The `Protect main` ruleset requires a code owner's approval on every pull request, from someone other than whoever pushed last, and a new push dismisses it. `.github/CODEOWNERS` names both maintainers on `/security/`, so a change here needs a review from the maintainer who didn't write it. Update `threat-model.md` in the same pull request as any change to a trust boundary, an identity gate, a limit, or a test it names: `every_cited_test_exists` fails when a test it, or an audit under `audit/`, names is renamed or gone.

A middleware that answers a request by itself, as the live-preview CORS preflight and the in-flight cap's 503 do, is a way in that the route table can't list and `every_route_is_added_through_the_builder` can't see. A new one needs its own section in `threat-model.md`.
