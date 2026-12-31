# SQL built from strings

Every place in `crates/*/src` where SQL text is put together at run time, and why
none of it can carry text a user sent. Values a user sends are always bound
parameters (`$1`, `push_bind`), never part of the text.

Reviewed against commit `99de58c9`. `crates/tachyon-api/tests/sql_construction.rs`
fails when a new site appears that isn't listed here.

## Why the list is short

TachyonCMS uses sqlx 0.9. Its `query()`, `query_as()`, `query_scalar()` and
`raw_sql()` take only a `&'static str` or a string wrapped in
`sqlx::AssertSqlSafe`, so a `String` built at run time can't reach the database
without that wrapper. Almost every query is a `query!` macro or a string literal,
checked when the code is built. That leaves three ways to build SQL from strings:

- `sqlx::AssertSqlSafe(...)` around a `String`.
- `sqlx::QueryBuilder`: `new()` takes any string, and `push()` appends any text.
  `push_bind()` binds a parameter and is always safe.
- `format!` producing a fragment that ends up in one of the two above.

No site below takes text from a request. The kinds of input that do appear:

- **Constant**: a string literal or a `const` in the code.
- **Fixed list**: one of a closed set of literals picked by a `match` or a lookup
  in a `const` array, never the input itself.
- **Identifier**: a field name from a collection schema. Schema validation allows
  only a letter followed by letters, digits and underscores, 64 at most
  (`tachyon-core/src/schema.rs`). Query paths are resolved against the schema
  before they reach SQL, so an unknown name is refused first. `assert_identifier`
  in `query.rs` checks every segment again (ASCII letters, digits, `_`) and panics
  rather than build the query.
- **Uuid**: a `uuid::Uuid`, whose `Display` is 36 hex digits and dashes.
- **Number**: an integer counter, depth or index produced by the code.
- **Index name**: built by `index_name` as `documents_<prefix>_<16 hex digits>`,
  or a name from `TIME_INDEXES`/`JOBS_FAILED`, or one read back from `pg_class`.
- **Catalog name**: an index name read from `pg_class`. Only the database owner
  can create one; it is double-quoted with `"` doubled where it isn't one of ours.

## Sites the test finds

The test looks in `crates/*/src` for `AssertSqlSafe(`, for `QueryBuilder` followed
by `::new(` or `::with_arguments(` (with or without `::<...>` between), and for
`format!(` whose first argument is a string literal starting with `SELECT`,
`INSERT`, `UPDATE`, `DELETE`, `CREATE`, `DROP`, `ALTER` or `WITH`. Each one must
have a table row whose first two cells are its file and enclosing function. A
function named only in prose, or in another row's reason, doesn't count. The test
also fails on a row, in either table, whose function its file no longer declares.

| File | Function | What is put into the text | Why it can't carry user text |
|---|---|---|---|
| `crates/tachyon-api/src/documents.rs` | `a_scan_reads_in_bounded_batches` | `{ids}` and `{path}` in an `INSERT ... SELECT`, via `AssertSqlSafe` | Test code under `#[cfg(test)]`. Both come from a two-item literal array in the test. |
| `crates/tachyon-db/src/jobs.rs` | `claim` | `SWEEP_SELECT` in `DELETE FROM jobs WHERE id IN (...)`, via `AssertSqlSafe` | Constant. The tenant and retention days are bound (`$1`-`$3`). |
| `crates/tachyon-db/src/jobs.rs` | `list` | `QueryBuilder::new("SELECT count(*) FROM jobs")`, then `push_list_where` | Constant. See `push_list_where` below. |
| `crates/tachyon-db/src/jobs.rs` | `page_query` | `ROW_COLUMNS`, `push_list_where`, one of two `ORDER BY` literals | Constant and fixed list. Limit and offset are bound. |
| `crates/tachyon-db/src/jobs.rs` | `row` | `ROW_COLUMNS` | Constant. Tenant and id are bound. |
| `crates/tachyon-db/src/jobs.rs` | `row_locked` | `ROW_COLUMNS` | Constant. Tenant and id are bound. |
| `crates/tachyon-db/src/indexes.rs` | `ddl` | Whatever `String` its caller built, via `AssertSqlSafe` | `pub(crate)`. Its only callers are `concurrently` and `ensure_index`, whose inputs are listed on this page. |
| `crates/tachyon-db/src/indexes.rs` | `drop_orphans` | `DROP INDEX CONCURRENTLY IF EXISTS "<name>"` | Catalog name, filtered by the `documents_uq_/ix_/eq_` prefixes, quoted with `"` doubled. |
| `crates/tachyon-db/src/indexes.rs` | `ensure_index` | `DROP INDEX ... {index}`, `CREATE INDEX CONCURRENTLY {name} {definition}` | `name` and `definition` come from `TIME_INDEXES` and `JOBS_FAILED` (constants) in `ensure_time_indexes`. `index` is a catalog name equal to `name` or matching `^<name>_cc(new\|old)[0-9]*$`, so it is a constant name with a numeric suffix. |
| `crates/tachyon-db/src/indexes.rs` | `reconcile_locked` | `DROP INDEX ... "<name>"`, `CREATE [UNIQUE ]INDEX CONCURRENTLY {name} {definition}` | Drop: catalog name, quoted. Create: index name and definition from `wanted_indexes` (identifier, Uuid, constants). `UNIQUE ` is a fixed list. |
| `crates/tachyon-db/src/schema_change.rs` | `drop_all` | `DROP INDEX CONCURRENTLY IF EXISTS "<name>"` | Index names `prebuild` built, from `wanted_indexes`; quoted as well. |
| `crates/tachyon-db/src/schema_change.rs` | `prebuild` | `DROP INDEX ... {name}`, `CREATE UNIQUE INDEX CONCURRENTLY {name} {definition}` | From `wanted_indexes`: index name, identifier, Uuid, constants. |
| `crates/tachyon-db/src/query.rs` | `list_from` | `QueryBuilder::new("SELECT count(*)")`, then `push_from` | Constant. See the helpers below. |
| `crates/tachyon-db/src/query.rs` | `list_select` | `{prefix}` (`""` or `"EXPLAIN "`), `status_expr`, `updated_at`, `PUBLISHED_AT`, the copy name, the sort expression | Constants and fixed lists (`DocCopy::as_str` is `published` or `draft`). The sort expression is `expr_in` (identifier). Cursor values, limit and offset are bound. |
| `crates/tachyon-db/src/query.rs` | `push_way` | Column list with `updated_at(copy)` and `'{copy}'`, `collection_id = '{collection_id}'` | Fixed list and Uuid. The tenant is bound. |
| `crates/tachyon-db/src/query.rs` | `joined` | `status_expr`, `PUBLISHED_AT`, `ORDER BY {order}` from `order_by_in` | Constants, fixed list, identifier. Parent ids, the link pattern, limit and offset are bound. |
| `crates/tachyon-db/src/query.rs` | `references_readable` | `REFERENCE`, then `push_references` | Constant. Limit and offset are bound. |
| `crates/tachyon-db/src/query.rs` | `references_after` | `REFERENCE`, then `push_references` | Constant. Limit is bound. |
| `crates/tachyon-db/src/query.rs` | `get_many_matching` | A `SELECT` with `status_expr`, `updated_at(copy)`, `PUBLISHED_AT`, the copy name | Constants and fixed list. |
| `crates/tachyon-db/src/query.rs` | `many_matching` | `select(copy)` from its caller, `push_readable`, `push_filter_in` | Callers pass `get_many_matching`'s closure or `"SELECT id"`. Ids and collection ids are bound. |
| `crates/tachyon-db/src/query.rs` | `by_slug` | `field_expr_for(copy, [field])` | Identifier: `field` is the collection's schema slug field (`populate.rs`), checked again by `assert_identifier`. Slugs and the collection id are bound. |
| `crates/tachyon-db/src/query.rs` | `matches` | `push_copy`, `push_filter` | See the helpers below. Tenant and id are bound. |
| `crates/tachyon-db/src/query.rs` | `lock_trash_in` | `"SELECT id"`, `push_trash_where` | Constant; `push_trash_where` calls `push_from`. |
| `crates/tachyon-db/src/query.rs` | `in_trash` | `"SELECT EXISTS ("`, `push_trash_where` | Constant; as above. |

## Sites the test can't see

These build SQL text in a helper that returns a `String`, or push text into a
`QueryBuilder` it was handed, so they match none of the patterns above. They are
reached only from the listed sites, and were reviewed by hand.

| File | Function | What is put into the text | Why it can't carry user text |
|---|---|---|---|
| `crates/tachyon-db/src/indexes.rs` | `index_name` | `documents_{prefix}_{hash:016x}` | Fixed list and a `u64` in hex. |
| `crates/tachyon-db/src/indexes.rs` | `wanted_indexes` | `WHERE collection_id = '{collection_id}' ...`, `ON documents (({expr}) ...)` | Uuid; `expr` from `field_expr`/`field_expr_for` on a schema field name (identifier). |
| `crates/tachyon-db/src/indexes.rs` | `ensure_time_indexes` | `ON documents (tenant_id, collection_id, {column} DESC, id DESC) ...` | `column` from `TIME_INDEXES`, a constant. |
| `crates/tachyon-db/src/indexes.rs` | `concurrently` | The `String` its caller built, passed to `ddl` | Callers are `drop_orphans`, `reconcile_locked`, `drop_all` and `prebuild`, all listed above. |
| `crates/tachyon-db/src/query.rs` | `field_expr_on` | `({base} #>> '{path}')` and the guarded casts | `assert_identifier` on every path segment; `base` is a copy name, `t<n>.<copy>`, `r<n>.v` or `data`. |
| `crates/tachyon-db/src/query.rs` | `coordinate` | `{base}`, `{path}`, `{index}`, `{limit}` | Identifier (asserted), as `field_expr_on`; `index` is 0 or 1 and `limit` 180 or 90. |
| `crates/tachyon-db/src/query.rs` | `push_distance` | `coordinate` output | As `coordinate`. Longitude, latitude and distances are bound. |
| `crates/tachyon-db/src/query.rs` | `array_at` | `({base} #> '{path}')` | Identifier (asserted). |
| `crates/tachyon-db/src/query.rs` | `guarded_uuid` | The expression it wraps | Built by `push_exists` from identifiers. |
| `crates/tachyon-db/src/query.rs` | `status_expr` | `{columns}` prefix | `""`, `src.` or `t<n>.`, from the code. |
| `crates/tachyon-db/src/query.rs` | `push_pending_publishes` | `SELECT {select} FROM jobs` | `{select}` is a literal at each call (`push_pending_join`, `push_scheduled_status`). The tenant is bound; `kind` and `state` are constants. |
| `crates/tachyon-db/src/query.rs` | `expr_in` | Column names, `status_expr`, `field_expr_on` | Fixed list and identifier. |
| `crates/tachyon-db/src/query.rs` | `copy_base` | `{columns}{copy}` | Code-chosen prefix and fixed list. |
| `crates/tachyon-db/src/query.rs` | `push_copy` | `{columns}{copy} IS NOT NULL`, `{columns}created_by = ` | Code-chosen prefix and fixed list. The owner is bound. |
| `crates/tachyon-db/src/query.rs` | `push_readable` | `push_copy`, `push_filter_in` | Read rules compile to the same `Filter` type as a query's filter, through the same schema checks. |
| `crates/tachyon-db/src/query.rs` | `push_unreadable` | `push_readable` | As `push_readable`. |
| `crates/tachyon-db/src/query.rs` | `push_filter_in` | `TRUE`, `FALSE`, `AND`, `OR`, brackets | Constants. |
| `crates/tachyon-db/src/query.rs` | `push_filter` | Only what `push_filter_in` pushes | Constant text only: it calls `push_filter_in` with the top-level base. |
| `crates/tachyon-db/src/query.rs` | `push_nested` | `NOT ` | Constant text only; the rest comes from `push_exists`. |
| `crates/tachyon-db/src/query.rs` | `push_inner` | Nothing of its own | Constant text only: it hands over to `push_exists` or `push_cond`. |
| `crates/tachyon-db/src/query.rs` | `push_linked` | `EXISTS (SELECT 1 FROM relations r ...)` | Constant text only. The tenant and link pattern are bound. |
| `crates/tachyon-db/src/query.rs` | `push_source` | `(`, ` UNION ALL `, `) AS documents` | Constant text only; each part comes from `push_way`. |
| `crates/tachyon-db/src/query.rs` | `push_join_where` | ` WHERE TRUE`, ` AND ` | Constant text only; the rest comes from `push_filter_in` and `push_linked`. |
| `crates/tachyon-db/src/query.rs` | `push_trash_where` | ` AND id = ` | Constant text only; the rest comes from `push_from`. The id is bound. |
| `crates/tachyon-db/src/query.rs` | `bind` | `::numeric` after a bind | Constant text only. Every value is bound. |
| `crates/tachyon-db/src/query.rs` | `bind_list` | `::numeric[]` after a bind | Constant text only. Every list is bound. |
| `crates/tachyon-db/src/query.rs` | `push_exists` | Aliases `r<n>`/`t<n>`, link paths, `array_at`, `guarded_uuid` | Number (`depth`), identifier (asserted). Block types, collection slugs and the tenant are bound. |
| `crates/tachyon-db/src/query.rs` | `push_linked_copy` | `{alias}.` prefix | Alias from `push_exists` (number). |
| `crates/tachyon-db/src/query.rs` | `push_guards` | `{alias}.collection_id = ...` | Alias (number). The slug and tenant are bound. |
| `crates/tachyon-db/src/query.rs` | `push_cond` | `expr_in` output, an operator from a `match`, `IS TRUE`/`IS NOT TRUE` | Identifier and fixed list. Every compared value is bound; a `like` pattern is escaped, then bound. |
| `crates/tachyon-db/src/query.rs` | `order_by_in` | `expr_in` output, `ASC`/`DESC` | Identifier and fixed list. |
| `crates/tachyon-db/src/query.rs` | `push_from` | `collection_id = '{collection_id}'`, `IS NOT NULL`/`IS NULL` | Uuid and fixed list. |
| `crates/tachyon-db/src/query.rs` | `push` | `p{i}` names, `(SELECT count(*) FROM p{j})`, the sort expression, `null_tail` | Numbers and identifier (`Piece::push`). Cursor values and row counts are bound. |
| `crates/tachyon-db/src/query.rs` | `push_order` | `ORDER BY ...` from `order_by_in`, `ASC`/`DESC`, `push_distance` | Fixed list and identifier. |
| `crates/tachyon-db/src/query.rs` | `push_references` | `rel.copy = '{copy}'`, `SHAPE` | Fixed list and constant. Slugs, shapes, patterns, ids and paths are bound. |
| `crates/tachyon-db/src/query.rs` | `push_after` | The sort expression, `id < `/`id > ` | Identifier and fixed list. Cursor values are bound. |
| `crates/tachyon-db/src/query.rs` | `null_tail` | `{e} IS NULL` | `e` is the sort expression (identifier). |
| `crates/tachyon-db/src/jobs.rs` | `push_list_where` | `state = '{s}'`, `{at} >= `, `{at} <= ` | `s` is looked up in `STATES` and the literal from the array is used, never the input; an unknown state becomes `AND FALSE`. `at` is one of three literals. Kind, times and the cursor id are bound. |

`existing_indexes` in `indexes.rs` also calls `format!` on a `Uuid`, but the
result is a bound parameter, not SQL text.

## What the test can't see

- SQL built in a helper that returns a `String` or pushes into a `QueryBuilder`
  passed to it, unless the string starts with one of the keywords. The second
  table lists those by hand. A new helper of that kind is found only through
  the site that uses it, if that site is new, or by review.
- A `format!` whose literal starts with something other than a keyword, such as
  `"{prefix}SELECT"` or `"(SELECT"`. It is found when it reaches `AssertSqlSafe`
  or `QueryBuilder::new` in a function not yet listed.
- New text pushed into a `QueryBuilder` inside a function already listed. The
  test checks files and functions, not lines.
- A query string made `'static` with `String::leak` or `Box::leak`, which sqlx
  would take without `AssertSqlSafe`. None exists today.
- Code outside `crates/*/src`, such as integration tests and scripts.
- Lowercase keywords, and comment lines (`//`), which it skips.

When the test fails, review the new site against the kinds of input above. If
it can't carry user text, add a row. If it can, bind the value instead.
