#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_core::query::{Cursor, DocCopy, Scalar, ValueKind, parse_filter, parse_query};
use tachyon_db::documents::{self, Prepared};
use tachyon_db::indexes::{IndexKind, index_name, reconcile_indexes};
use tachyon_db::query::{self, ListQuery, Readable};
use tachyon_db::{DbError, collections};

fn schema(price: Value) -> CollectionSchema {
    serde_json::from_value(json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "slug", "type": "slug", "from": "title"},
        price
    ]}))
    .unwrap()
}

fn filterable_price() -> CollectionSchema {
    schema(json!({"name": "price", "type": "number", "filterable": true}))
}

fn doc(slug: &str) -> Prepared {
    Prepared::plain(
        json!({"title": "t", "slug": slug, "price": 1})
            .as_object()
            .unwrap()
            .clone(),
    )
}

async fn set_schema(pool: &PgPool, id: uuid::Uuid, schema: &CollectionSchema) {
    sqlx::query("UPDATE collections SET schema = $2 WHERE id = $1")
        .bind(id)
        .bind(sqlx::types::Json(schema))
        .execute(pool)
        .await
        .unwrap();
}

async fn index_state(pool: &PgPool, name: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT i.indisvalid FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid WHERE c.relname = $1")
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_fields_reject_duplicates_among_live_documents(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();

    let first = documents::insert(&pool, c.id, 1, None, &doc("hello"))
        .await
        .unwrap();
    let err = documents::insert(&pool, c.id, 1, None, &doc("hello"))
        .await
        .unwrap_err();
    let expected = index_name(c.id, "slug", IndexKind::Unique, ValueKind::Text);
    assert!(
        matches!(err, DbError::UniqueViolation(ref name) if *name == expected),
        "{err:?}"
    );

    documents::delete(&pool, c.id, first.id).await.unwrap();
    documents::insert(&pool, c.id, 1, None, &doc("hello"))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filter_queries_can_use_the_index(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    // Either direction's index serves a range filter; the planner picks.
    let names = [IndexKind::Filter, IndexKind::FilterDesc]
        .map(|kind| index_name(c.id, "price", kind, ValueKind::Number));

    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    let sql = format!(
        "EXPLAIN SELECT id FROM documents WHERE collection_id = '{}' AND deleted_at IS NULL \
         AND {} > 0",
        c.id,
        tachyon_db::query::field_expr(&["price".to_owned()], ValueKind::Number)
    );
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert!(
        plan.iter()
            .any(|line| names.iter().any(|n| line.contains(n))),
        "{plan:#?}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn reconcile_drops_stale_indexes_and_rebuilds_broken_ones(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    let number_ix = index_name(c.id, "price", IndexKind::Filter, ValueKind::Number);
    assert_eq!(index_state(&pool, &number_ix).await, Some(true));

    // Retyped: the old expression index goes, a new one takes its place.
    let as_text = schema(json!({"name": "price", "type": "text", "filterable": true}));
    set_schema(&pool, c.id, &as_text).await;
    reconcile_indexes(&pool, c.id).await.unwrap();
    let text_ix = index_name(c.id, "price", IndexKind::Filter, ValueKind::Text);
    assert_eq!(index_state(&pool, &number_ix).await, None);
    assert_eq!(index_state(&pool, &text_ix).await, Some(true));

    // No longer filterable: dropped.
    let plain = schema(json!({"name": "price", "type": "text"}));
    set_schema(&pool, c.id, &plain).await;
    reconcile_indexes(&pool, c.id).await.unwrap();
    assert_eq!(index_state(&pool, &text_ix).await, None);

    // Left invalid (as a failed CONCURRENTLY build would): rebuilt.
    set_schema(&pool, c.id, &as_text).await;
    reconcile_indexes(&pool, c.id).await.unwrap();
    sqlx::query("UPDATE pg_index SET indisvalid = false WHERE indexrelid = $1::regclass")
        .bind(&text_ix)
        .execute(&pool)
        .await
        .unwrap();
    set_schema(&pool, c.id, &as_text).await;
    reconcile_indexes(&pool, c.id).await.unwrap();
    assert_eq!(index_state(&pool, &text_ix).await, Some(true));
}

#[test]
fn index_names_are_short_and_stable() {
    let id = uuid::Uuid::nil();
    let long = "a_very_long_field_name_that_goes_on_and_on_and_on_for_a_while";
    let name = index_name(id, long, IndexKind::Unique, ValueKind::Text);
    assert!(name.len() <= 63, "{name}");
    assert_eq!(
        name,
        index_name(id, long, IndexKind::Unique, ValueKind::Text)
    );
    assert_ne!(
        name,
        index_name(id, "other", IndexKind::Unique, ValueKind::Text)
    );
    assert_ne!(
        name,
        index_name(id, long, IndexKind::Unique, ValueKind::Number)
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn reconcile_leaves_indexes_it_did_not_create_alone(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    let sql = format!(
        "CREATE INDEX custom_ix ON documents (id) WHERE collection_id = '{}'",
        c.id
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await
        .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    assert_eq!(index_state(&pool, "custom_ix").await, Some(true));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_fields_inside_layout_are_indexed(pool: PgPool) {
    let s: CollectionSchema = serde_json::from_value(json!({"slug": "pages", "fields": [
        {"type": "row", "fields": [{"name": "title", "type": "text"}, {"name": "slug", "type": "slug", "from": "title"}]}
    ]}))
    .unwrap();
    let c = collections::create(&pool, &s).await.unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    let name = index_name(c.id, "slug", IndexKind::Unique, ValueKind::Text);
    assert_eq!(index_state(&pool, &name).await, Some(true));
}

async fn plan(pool: &PgPool, sql: String) -> Vec<String> {
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {sql}")))
        .fetch_all(&mut *conn)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sorts_both_ways_can_use_an_index(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    let price = tachyon_db::query::field_expr(&["price".to_owned()], ValueKind::Number);
    for (direction, kind) in [("ASC", IndexKind::Filter), ("DESC", IndexKind::FilterDesc)] {
        let name = index_name(c.id, "price", kind, ValueKind::Number);
        let lines = plan(
            &pool,
            format!(
                "SELECT id FROM documents WHERE collection_id = '{}' AND deleted_at IS NULL \
                 ORDER BY {price} {direction} NULLS LAST, id DESC LIMIT 10",
                c.id
            ),
        )
        .await;
        assert!(
            lines.iter().any(|line| line.contains(&name))
                && !lines.iter().any(|l| l.contains("Sort")),
            "{direction}: {lines:#?}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_filterable_fields_get_sort_indexes_too(pool: PgPool) {
    let c = collections::create(
        &pool,
        &schema(json!({"name": "price", "type": "number", "unique": true, "filterable": true})),
    )
    .await
    .unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    for kind in [IndexKind::Unique, IndexKind::Filter, IndexKind::FilterDesc] {
        let name = index_name(c.id, "price", kind, ValueKind::Number);
        assert_eq!(index_state(&pool, &name).await, Some(true), "{kind:?}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancelled_reconcile_releases_its_lock(pool: PgPool) {
    let c = collections::create(&pool, &filterable_price())
        .await
        .unwrap();
    // An open writer makes CREATE INDEX CONCURRENTLY wait, so the reconcile is mid-build
    // (holding its advisory lock) when the caller gives up on it.
    let mut writer = pool.begin().await.unwrap();
    documents::insert(&pool, c.id, 1, None, &doc("x"))
        .await
        .unwrap();
    sqlx::query("UPDATE documents SET updated_at = now()")
        .execute(&mut *writer)
        .await
        .unwrap();
    // A pool that keeps idle connections, as the server's does: the test pool closes them
    // after a second, which would release a leaked lock by itself.
    let keeping = sqlx::postgres::PgPoolOptions::new()
        .idle_timeout(None)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let cancelled = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        reconcile_indexes(&keeping, c.id),
    )
    .await;
    assert!(cancelled.is_err(), "the build should still be waiting");
    writer.commit().await.unwrap();

    let key = i64::from_le_bytes(c.id.as_bytes()[..8].try_into().unwrap());
    let mut free = false;
    for _ in 0..100 {
        // From the test pool, so never the reconcile's connection, which already holds it.
        free = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&pool)
            .await
            .unwrap();
        if free {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(free, "the lock outlived the cancelled reconcile");
}

fn images(drafts: bool) -> CollectionSchema {
    let versions = if drafts {
        json!({"drafts": true})
    } else {
        Value::Null
    };
    serde_json::from_value(
        json!({"slug": "images", "upload": true, "versions": versions, "fields": []}),
    )
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_collections_get_four_hash_indexes_with_drafts_two_without(pool: PgPool) {
    for drafts in [true, false] {
        let mut schema = images(drafts);
        schema.slug = format!("images{drafts}");
        let c = collections::create(&pool, &schema).await.unwrap();
        reconcile_indexes(&pool, c.id).await.unwrap();
        for field in ["sha256", "storedSha256"] {
            let published = index_name(c.id, field, IndexKind::Equal, ValueKind::Text);
            let draft = index_name(c.id, field, IndexKind::EqualDraft, ValueKind::Text);
            assert!(published.starts_with("documents_eq_"), "{published}");
            assert_ne!(published, draft);
            assert_eq!(index_state(&pool, &published).await, Some(true), "{field}");
            let want_draft = drafts.then_some(true);
            assert_eq!(
                index_state(&pool, &draft).await,
                want_draft,
                "{field} draft"
            );
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_draft_hash_lookup_uses_its_index(pool: PgPool) {
    let schema = images(true);
    let c = collections::create(&pool, &schema).await.unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    // With rows and stats, a hash lookup is selective: the planner then picks the hash
    // index over walking the collection's id order.
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published, draft)
         SELECT gen_random_uuid(), $1, $2, 'published',
                jsonb_build_object('sha256', md5(i::text), 'storedSha256', md5(i::text)),
                jsonb_build_object('sha256', md5(i::text), 'storedSha256', md5(i::text))
         FROM generate_series(1, 2000) i",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(c.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE documents")
        .execute(&pool)
        .await
        .unwrap();
    let filter = |q: &str| parse_filter(schema.data(), &parse_query(q).unwrap()["where"]).unwrap();
    // One hash, and the `where[or]` of both that `content push` sends.
    let one = filter("where[storedSha256][equals]=abc");
    let either = filter("where[or][0][sha256][equals]=abc&where[or][1][storedSha256][equals]=abc");
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    for (copy, kind) in [
        (DocCopy::Draft, IndexKind::EqualDraft),
        (DocCopy::Published, IndexKind::Equal),
    ] {
        for (f, fields) in [
            (&one, &["storedSha256"][..]),
            (&either, &["sha256", "storedSha256"][..]),
        ] {
            let q = ListQuery {
                filter: Some(f),
                sort: None,
                limit: 10,
                offset: 0,
                after: None,
                count: false,
                read: &Readable {
                    filter: None,
                    copy,
                    owner: None,
                    otherwise: None,
                },
            };
            let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
            for field in fields {
                let name = index_name(c.id, field, kind, ValueKind::Text);
                assert!(
                    lines.iter().any(|l| l.contains(&name)),
                    "{copy:?} {field}: {lines:#?}"
                );
            }
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filterable_hash_field_gets_no_second_equality_index(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "images", "upload": true, "versions": {"drafts": true},
        "fields": [{"name": "sha256", "type": "text", "filterable": true}]
    }))
    .unwrap();
    let filterable = schema
        .data()
        .iter()
        .find(|f| f.name == "sha256")
        .unwrap()
        .filterable;
    let c = collections::create(&pool, &schema).await.unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    let has = async |kind| {
        let name = index_name(c.id, "sha256", kind, ValueKind::Text);
        index_state(&pool, &name).await == Some(true)
    };
    // Holds because a built-in overrides a site's `filterable`, so a hash field never gets both.
    assert_eq!(has(IndexKind::Filter).await, filterable);
    assert_eq!(has(IndexKind::Equal).await, !filterable);
    assert!(has(IndexKind::EqualDraft).await);
}

#[test]
fn an_existing_index_name_never_changes() {
    let id = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    assert_eq!(
        index_name(id, "slug", IndexKind::Unique, ValueKind::Text),
        "documents_uq_5d2aaae20672f4de"
    );
    assert_eq!(
        index_name(id, "slug", IndexKind::Filter, ValueKind::Text),
        "documents_ix_5d2aaae20672f4de"
    );
    assert_eq!(
        index_name(id, "slug", IndexKind::FilterDesc, ValueKind::Text),
        "documents_ix_c2755110f55638e9"
    );
}

/// `_status` asks for the pending publishes once per query, hashed, from their own index,
/// not once per row: it reads as many jobs as are scheduled, however big the collection.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_reads_pending_publishes_once_from_their_index(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "posts", "versions": {"drafts": true},
        "fields": [{"name": "title", "type": "text"}]
    }))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    for state in ["draft", "scheduled"] {
        let q = format!("where[_status][equals]={state}");
        let f = parse_filter(schema.data(), &parse_query(&q).unwrap()["where"]).unwrap();
        let q = ListQuery {
            filter: Some(&f),
            sort: None,
            limit: 10,
            offset: 0,
            after: None,
            count: false,
            read: &Readable {
                filter: None,
                copy: DocCopy::Draft,
                owner: None,
                otherwise: None,
            },
        };
        let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
        assert!(
            lines.iter().any(|l| l.contains("hashed SubPlan"))
                && lines.iter().any(|l| l.contains("jobs_pending_publish")),
            "{state}: {lines:#?}"
        );
    }
}

/// An Author's list, each document in its own copy, limits each copy before merging them:
/// newest first, both copies walk an index and stop at the page (no sort of the whole
/// collection), and a sort on a filterable field reads the published copy from its index.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_mixed_list_limits_each_copy_through_its_index(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "posts", "versions": {"drafts": true},
        "fields": [{"name": "price", "type": "number", "filterable": true}]
    }))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    let read = Readable {
        filter: None,
        copy: DocCopy::Draft,
        owner: Some(uuid::Uuid::from_u128(7)),
        otherwise: Some(Box::new(Readable::published(None))),
    };
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    let is_sort = |l: &String| l.contains("Sort  (");
    let limits = |lines: &[String]| lines.iter().filter(|l| l.contains("Limit")).count();

    let newest = ListQuery {
        filter: None,
        sort: None,
        limit: 10,
        offset: 0,
        after: None,
        count: false,
        read: &read,
    };
    let lines = query::explain_list(&mut conn, c.id, &newest).await.unwrap();
    assert!(
        !lines.iter().any(is_sort) && limits(&lines) == 3,
        "{lines:#?}"
    );

    let desc = tachyon_core::query::parse_sort(&schema.fields, "-price").unwrap();
    let by_price = ListQuery {
        sort: Some(&desc),
        ..newest
    };
    let lines = query::explain_list(&mut conn, c.id, &by_price)
        .await
        .unwrap();
    let name = index_name(c.id, "price", IndexKind::FilterDesc, ValueKind::Number);
    assert!(
        lines.iter().any(|l| l.contains(&name)) && limits(&lines) == 3,
        "{lines:#?}"
    );

    // A cursor page, resuming from a number or from the rows with none, reads the same
    // indexes as the first page, read as published, as drafts, or each in its own copy.
    let used = |lines: &[String]| -> std::collections::BTreeSet<String> {
        (lines.iter())
            .filter_map(|l| l.split("using ").nth(1))
            .filter_map(|rest| rest.split_whitespace().next())
            .map(str::to_owned)
            .collect()
    };
    let published = Readable::published(None);
    let drafts = Readable {
        copy: DocCopy::Draft,
        ..Readable::published(None)
    };
    for (read, copies) in [(&published, 1), (&drafts, 1), (&read, 3)] {
        let first = ListQuery { read, ..by_price };
        let plain = query::explain_list(&mut conn, c.id, &first).await.unwrap();
        assert!(!used(&plain).is_empty(), "{:?}: {plain:#?}", read.copy);
        if read.otherwise.is_none() && read.copy == DocCopy::Published {
            // The index hands rows over in order: no sort.
            assert!(
                plain.iter().any(|l| l.contains(&name)) && !plain.iter().any(is_sort),
                "{plain:#?}"
            );
        }
        for value in [Some(Scalar::Text("2".into())), None] {
            let after = Cursor {
                value,
                id: uuid::Uuid::from_u128(9),
                sort: Some(desc.key()),
            };
            let next = ListQuery {
                after: Some(&after),
                ..first
            };
            let lines = query::explain_list(&mut conn, c.id, &next).await.unwrap();
            assert_eq!(used(&lines), used(&plain), "{:?}: {lines:#?}", read.copy);
            assert_eq!(
                lines.iter().any(is_sort),
                plain.iter().any(is_sort),
                "{:?}: {lines:#?}",
                read.copy
            );
            assert_eq!(limits(&lines), copies, "{:?}: {lines:#?}", read.copy);
        }
    }
}
