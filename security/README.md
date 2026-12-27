# Security documents

What TachyonCMS trusts, what guards each way in, and where the tests are. To report a vulnerability, see [SECURITY.md](../SECURITY.md).

| File | What it holds |
|---|---|
| [`threat-model.md`](threat-model.md) | The data-flow diagram with its eight trust boundaries, the assets and actors, and every threat with its control and test, or why it has none yet |
| [`routes.md`](routes.md) | Every route the server answers: who may call it, the rate rule it falls under, and whether it can return document data. Generated, don't edit it by hand |
| [`audit/sql-construction.md`](audit/sql-construction.md) | Every place SQL is built from strings, and why none of it can carry text a user sent |

## Regenerating `routes.md`

`routes.md` is written from the route table in `crates/tachyon-api/src/routes.rs`. Change the table, then run

```sh
TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table
```

Without `TACHYON_WRITE_INVENTORY`, the same test fails when the file and the table disagree, so CI catches a route added without its row or a stale file.

## Changing these files

`/security/` has code owners, so a change here needs a review from a maintainer who didn't write it. Update `threat-model.md` in the same pull request as any change to a trust boundary, an identity gate, a limit, or a test it names.
