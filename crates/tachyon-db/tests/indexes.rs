#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_core::query::{
    Cursor, DocCopy, Scalar, Sort, Target, ValueKind, parse_filter, parse_query,
};
use tachyon_db::documents::{self, Prepared};
use tachyon_db::indexes::{
    IndexKind, JOBS_FAILED, TIME_INDEXES, ensure_time_indexes, index_name, reconcile_indexes,
};
use tachyon_db::jobs::{ListFilter, list_sql};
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

/// A filterable field's draft copy gets both sort indexes while drafts are on, and loses
/// them when drafts go off, leaving the published copy's alone. No kind shares a name.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn draft_sort_indexes_follow_drafts(pool: PgPool) {
    let mut schema = filterable_price();
    schema.versions = serde_json::from_value(json!({"drafts": true})).unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let name = |kind| index_name(c.id, "price", kind, ValueKind::Number);
    let kinds = [
        IndexKind::Unique,
        IndexKind::Filter,
        IndexKind::FilterDesc,
        IndexKind::Equal,
        IndexKind::EqualDraft,
        IndexKind::FilterDraft,
        IndexKind::FilterDraftDesc,
    ];
    let names: std::collections::HashSet<_> = kinds.map(name).into_iter().collect();
    assert_eq!(names.len(), kinds.len());
    let (draft, draft_desc) = (
        name(IndexKind::FilterDraft),
        name(IndexKind::FilterDraftDesc),
    );
    for drafts in [true, false, true] {
        schema.versions = serde_json::from_value(json!({"drafts": drafts})).unwrap();
        set_schema(&pool, c.id, &schema).await;
        reconcile_indexes(&pool, c.id).await.unwrap();
        let want = drafts.then_some(true);
        assert_eq!(index_state(&pool, &draft).await, want, "{drafts}");
        assert_eq!(index_state(&pool, &draft_desc).await, want, "{drafts}");
        for kind in [IndexKind::Filter, IndexKind::FilterDesc] {
            assert_eq!(
                index_state(&pool, &name(kind)).await,
                Some(true),
                "{drafts}"
            );
        }
    }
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
        // `scheduled` joins the pending publishes instead (see the Scheduled list's test).
        assert!(
            (state == "scheduled" || lines.iter().any(|l| l.contains("hashed SubPlan")))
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
    // From a number, the rows with none are a second, limited scan of each copy, run only
    // if the first doesn't fill the page; what's sorted then is those few rows.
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
                value: value.clone(),
                id: uuid::Uuid::from_u128(9),
                sort: Some(desc.key()),
            };
            let next = ListQuery {
                after: Some(&after),
                ..first
            };
            let tail = value.is_some();
            let lines = query::explain_list(&mut conn, c.id, &next).await.unwrap();
            assert_eq!(used(&lines), used(&plain), "{:?}: {lines:#?}", read.copy);
            if !tail {
                assert_eq!(
                    lines.iter().any(is_sort),
                    plain.iter().any(is_sort),
                    "{:?}: {lines:#?}",
                    read.copy
                );
            }
            let expected = if tail { copies + 2 } else { copies };
            assert_eq!(limits(&lines), expected, "{:?}: {lines:#?}", read.copy);
            assert_eq!(
                lines.iter().any(|l| l.contains("One-Time Filter")),
                tail,
                "{:?}: {lines:#?}",
                read.copy
            );
        }
    }
}

/// A late cursor page starts its scan at the cursor: the sort value is an index condition,
/// not a filter that throws away every row before it (#567). Both ways, on a number, text
/// and checkbox field, from a value or from the rows with none, read as published, as
/// drafts or by an Author (each copy), and the default order by id.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_late_cursor_page_seeks_to_the_cursor(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "items", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text", "filterable": true},
            {"name": "price", "type": "number", "filterable": true},
            {"name": "live", "type": "checkbox", "filterable": true}
        ]
    }))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    reconcile_indexes(&pool, c.id).await.unwrap();
    // Every 50th without a price, so there's a tail of rows with none. The draft copy
    // holds the same, so its pages have the same ties and tail.
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published, draft)
         SELECT gen_random_uuid(), $1, $2, 'published', d, d
         FROM generate_series(1, 20000) i, LATERAL (SELECT jsonb_strip_nulls(jsonb_build_object(
             'title', 't' || lpad(i::text, 5, '0'),
             'price', CASE WHEN i % 50 <> 0 THEN i % 1000 END,
             'live', i % 2 = 0)) AS d) AS doc",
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

    let published = Readable::published(None);
    let drafts = Readable {
        copy: DocCopy::Draft,
        ..Readable::published(None)
    };
    let authors = Readable {
        filter: None,
        copy: DocCopy::Draft,
        owner: Some(uuid::Uuid::from_u128(7)),
        otherwise: Some(Box::new(Readable::published(None))),
    };
    let id = uuid::Uuid::from_u128(u128::MAX / 3);
    let mut conn = pool.acquire().await.unwrap();
    // Ascending, the cursor's tie run (`= … AND id <`) and the values after it (`>`) are
    // each their own seek, so even a checkbox's long run of one value isn't filtered. The
    // comparison follows the sort value itself: a guarded cast's `END`, or a text path.
    let cast: &[&str] = &["END = ", "id <", "END > "];
    let text: &[&str] = &["::text[]) = ", "id <", "::text[]) > "];
    for (sort, value, needles) in [
        ("-price", Some(Scalar::Text("3".into())), &["ROW("][..]),
        ("price", Some(Scalar::Text("990".into())), cast),
        ("-price", None, &["IS NULL"][..]),
        ("price", None, &["IS NULL"][..]),
        ("-title", Some(Scalar::Text("t00100".into())), &["ROW("][..]),
        ("title", Some(Scalar::Text("t19900".into())), text),
        ("-live", Some(Scalar::Bool(false)), &["ROW("][..]),
        ("live", Some(Scalar::Bool(true)), cast),
        ("live", Some(Scalar::Bool(false)), cast),
    ] {
        let s = tachyon_core::query::parse_sort(&schema.fields, sort).unwrap();
        let after = Cursor {
            value,
            id,
            sort: Some(s.key()),
        };
        let reads: [(&Readable, &[&str]); 3] = [
            (&published, &["published"]),
            (&drafts, &["draft"]),
            (&authors, &["published", "draft"]),
        ];
        for (read, copies) in reads {
            let q = ListQuery {
                filter: None,
                sort: Some(&s),
                limit: 20,
                offset: 0,
                after: Some(&after),
                count: false,
                read,
            };
            let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
            let field = s.key();
            let field = format!("'{{{}}}'", field.trim_start_matches('-'));
            for copy in copies {
                let on = |l: &String| l.contains(&format!("{copy} #>")) && l.contains(&field);
                // Each copy's scans start at the cursor, on the sort value…
                for needle in needles {
                    assert!(
                        (lines.iter())
                            .any(|l| l.contains("Index Cond:") && on(l) && l.contains(needle)),
                        "{sort} {needle} {copy} {:?}: {lines:#?}",
                        read.copy
                    );
                }
                // …and never filter on it.
                assert!(
                    !(lines.iter())
                        .any(|l| l.contains("Filter:") && !l.contains("One-Time") && on(l)),
                    "{sort} {copy} {:?}: {lines:#?}",
                    read.copy
                );
            }
        }
    }

    // The default order, newest first, resumes on the id.
    let after = Cursor {
        value: None,
        id,
        sort: Some(String::new()),
    };
    let q = ListQuery {
        filter: None,
        sort: None,
        limit: 20,
        offset: 0,
        after: Some(&after),
        count: false,
        read: &published,
    };
    let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
    assert!(
        (lines.iter()).any(|l| l.contains("Index Cond:") && l.contains("id <")),
        "{lines:#?}"
    );
}

/// The admin's default list, newest-edited first, and the other built-in time sorts read
/// their index (`TIME_INDEXES`), page 1 and a mid-collection cursor page alike: no sort of the
/// collection, and the cursor is where the scan starts, not a filter. Published, the time
/// is the published copy's own; as drafts, the document's; an Author's list reads each.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_built_in_time_sorts_read_their_index(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "items", "versions": {"drafts": true},
        "fields": [{"name": "title", "type": "text"}]
    }))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let other = collections::create(
        &pool,
        &serde_json::from_value(json!({"slug": "other", "fields": []})).unwrap(),
    )
    .await
    .unwrap();
    // Times unrelated to the ID's order, and the other collection's in among them. A
    // tenth are the Author's.
    for (collection, rows) in [(c.id, 20000), (other.id, 20000)] {
        sqlx::query(
            "INSERT INTO documents (id, tenant_id, collection_id, status, published, draft,
                 created_by, created_at, updated_at, published_updated_at)
             SELECT gen_random_uuid(), $1, $2, 'published', '{}', '{}',
                 CASE WHEN i % 10 = 0 THEN $3 ELSE $5 END,
                 t - interval '1 day', t, t - random() * interval '1 day'
             FROM generate_series(1, $4) i,
                 LATERAL (SELECT now() - random() * interval '1 year' + i * interval '0 s') AS t(t)",
        )
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(collection)
        .bind(uuid::Uuid::from_u128(7))
        .bind(rows)
        .bind(uuid::Uuid::from_u128(8))
        .execute(&pool)
        .await
        .unwrap();
    }
    ensure_time_indexes(&pool).await.unwrap();
    sqlx::query("ANALYZE documents")
        .execute(&pool)
        .await
        .unwrap();

    let published = Readable::published(None);
    let drafts = Readable {
        copy: DocCopy::Draft,
        ..Readable::published(None)
    };
    let authors = Readable {
        filter: None,
        copy: DocCopy::Draft,
        owner: Some(uuid::Uuid::from_u128(7)),
        otherwise: Some(Box::new(Readable::published(None))),
    };
    let mut conn = pool.acquire().await.unwrap();
    let mid: String = sqlx::query_scalar(
        "SELECT to_char((now() - interval '180 days') AT TIME ZONE 'UTC',
             'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let mid = Scalar::Text(mid);
    let id = uuid::Uuid::from_u128(u128::MAX / 3);
    for sort in ["-updatedAt", "updatedAt", "-createdAt", "createdAt"] {
        let s = tachyon_core::query::parse_sort(&schema.fields, sort).unwrap();
        assert!(s.indexed, "{sort}");
        let reads: [(&Readable, &[(&str, &str)]); 3] = [
            (
                &published,
                &[("published_updated_at", "documents_published_updated")],
            ),
            (&drafts, &[("updated_at", "documents_updated")]),
            (
                &authors,
                &[
                    ("published_updated_at", "documents_published_updated"),
                    ("updated_at", "documents_updated"),
                ],
            ),
        ];
        for (read, copies) in reads {
            // Mid-collection: half the documents come before it, and a page follows.
            let late = Cursor {
                value: Some(mid.clone()),
                id,
                sort: Some(s.key()),
            };
            for after in [None, Some(&late)] {
                let q = ListQuery {
                    filter: None,
                    sort: Some(&s),
                    limit: 20,
                    offset: 0,
                    after,
                    count: false,
                    read,
                };
                let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
                let what = format!("{sort} {:?} {}: {lines:#?}", read.copy, after.is_some());
                // Ascending, Postgres walks the index backwards and sorts each run of
                // equal times by ID: an incremental sort, not one of the collection. A sort
                // may only merge limited scans (an Author's copies, a split cursor page),
                // never take rows from a scan.
                for (i, l) in lines.iter().enumerate() {
                    if l.contains("Sort  (") && !l.contains("Incremental") {
                        let input = lines[i + 1..].iter().find(|l| l.contains("->  "));
                        assert!(
                            input.is_some_and(|l| !(l.contains(" Scan") && l.contains(" using "))),
                            "{what}"
                        );
                    }
                }
                assert!(
                    !(lines.iter())
                        .any(|l| l.contains("Seq Scan")
                            || l.contains("Bitmap Heap Scan on documents")),
                    "{what}"
                );
                // The scan starts at the collection (and, from a cursor, at the cursor).
                assert!(
                    (lines.iter())
                        .any(|l| l.contains("Index Cond:") && l.contains("collection_id = ")),
                    "{what}"
                );
                for (column, index) in copies {
                    let (column, index) = match sort.trim_start_matches('-') {
                        "createdAt" => ("created_at", "documents_created"),
                        _ => (*column, *index),
                    };
                    assert!(lines.iter().any(|l| l.contains(index)), "{index} {what}");
                    if after.is_some() {
                        // `(updated_at >`, or `ROW(updated_at, id) <` descending.
                        let cond = format!("({column}");
                        assert!(
                            (lines.iter()).any(|l| l.contains("Index Cond:") && l.contains(&cond)),
                            "{column} {what}"
                        );
                        assert!(
                            !(lines.iter()).any(|l| l.contains("Filter:") && l.contains(&cond)),
                            "{column} {what}"
                        );
                    }
                }
            }
        }
    }
}

/// Startup's `ensure_time_indexes` builds a time index that's missing, rebuilds one a
/// failed build left invalid, and drops what a cut-short `REINDEX CONCURRENTLY` leaves.
/// Two servers starting together each run it: neither deadlocks, and both finish.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ensure_builds_the_time_indexes_once_and_repairs_them(pool: PgPool) {
    for (name, _) in TIME_INDEXES {
        assert_eq!(index_state(&pool, name).await, None, "{name}");
    }
    let both = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(ensure_time_indexes(&pool), ensure_time_indexes(&pool))
    })
    .await
    .expect("two at once finish");
    both.0.unwrap();
    both.1.unwrap();
    for (name, _) in TIME_INDEXES {
        assert_eq!(index_state(&pool, name).await, Some(true), "{name}");
    }

    let exec = |sql: &'static str| {
        let pool = pool.clone();
        async move { sqlx::query(sql).execute(&pool).await.unwrap() }
    };
    let oids = || async {
        let names: Vec<&str> = TIME_INDEXES.iter().map(|(name, _)| *name).collect();
        sqlx::query_scalar::<_, String>(
            "SELECT c.relname || ':' || c.oid FROM pg_class c WHERE c.relname = ANY($1) \
             ORDER BY c.relname",
        )
        .bind(names)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    // Valid ones are left alone: the same indexes, not rebuilt.
    let before = oids().await;
    ensure_time_indexes(&pool).await.unwrap();
    assert_eq!(oids().await, before);

    exec("UPDATE pg_index SET indisvalid = false WHERE indexrelid = 'documents_updated'::regclass")
        .await;
    exec("DROP INDEX documents_created").await;
    // What a cut-short `REINDEX CONCURRENTLY` leaves: the new copy, invalid, or the old one,
    // and numbered where the name was taken.
    exec("CREATE INDEX documents_published_updated_ccnew ON documents (id)").await;
    exec(
        "UPDATE pg_index SET indisvalid = false \
         WHERE indexrelid = 'documents_published_updated_ccnew'::regclass",
    )
    .await;
    exec("CREATE INDEX documents_updated_ccold ON documents (id)").await;
    exec("CREATE INDEX documents_created_ccnew1 ON documents (id)").await;
    ensure_time_indexes(&pool).await.unwrap();
    for (name, _) in TIME_INDEXES {
        assert_eq!(index_state(&pool, name).await, Some(true), "{name}");
    }
    for leftover in [
        "documents_published_updated_ccnew",
        "documents_updated_ccold",
        "documents_created_ccnew1",
    ] {
        assert_eq!(index_state(&pool, leftover).await, None, "{leftover}");
    }
}

/// A schema change waiting on the build lock while the time indexes are built gets its turn
/// between two of them, not after all three.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_waiter_gets_the_build_lock_between_time_indexes(pool: PgPool) {
    use tachyon_db::indexes::BUILDING;
    let mut waiter = pool.acquire().await.unwrap();
    let try_lock = "SELECT pg_try_advisory_lock($1)";
    let taken: bool = sqlx::query_scalar(try_lock)
        .bind(BUILDING)
        .fetch_one(&mut *waiter)
        .await
        .unwrap();
    assert!(taken);
    // Held here, so the builds can't start until the waiter lets go.
    let ensure = tokio::spawn({
        let pool = pool.clone();
        async move { ensure_time_indexes(&pool).await }
    });
    let built = "SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
                 WHERE i.indisvalid AND c.relname IN \
                 ('documents_updated', 'documents_published_updated', 'documents_created')";
    let unlock = "SELECT pg_advisory_unlock($1)";
    let mut seen = 0_i64;
    // Polling far faster than `take` does, and never waiting in a statement, so a build
    // never waits on this session.
    while seen == 0 {
        sqlx::query(unlock)
            .bind(BUILDING)
            .execute(&mut *waiter)
            .await
            .unwrap();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let taken: bool = sqlx::query_scalar(try_lock)
                .bind(BUILDING)
                .fetch_one(&mut *waiter)
                .await
                .unwrap();
            if taken {
                break;
            }
        }
        seen = sqlx::query_scalar(built)
            .fetch_one(&mut *waiter)
            .await
            .unwrap();
    }
    assert!(seen < 3, "the waiter waited out all {seen} builds");
    sqlx::query(unlock)
        .bind(BUILDING)
        .execute(&mut *waiter)
        .await
        .unwrap();
    ensure.await.unwrap().unwrap();
    for (name, _) in TIME_INDEXES {
        assert_eq!(index_state(&pool, name).await, Some(true), "{name}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn startup_heal_builds_jobs_failed(pool: PgPool) {
    assert_eq!(index_state(&pool, JOBS_FAILED.0).await, None);
    ensure_time_indexes(&pool).await.unwrap();
    assert_eq!(index_state(&pool, JOBS_FAILED.0).await, Some(true));
    let definition: String = sqlx::query_scalar("SELECT pg_get_indexdef('jobs_failed'::regclass)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        definition.ends_with("ON public.jobs USING btree (tenant_id, finished_at DESC) WHERE (state = 'failed'::text)"),
        "{definition}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_invalid_jobs_failed_is_rebuilt(pool: PgPool) {
    ensure_time_indexes(&pool).await.unwrap();
    let oid = || async {
        sqlx::query_scalar::<_, i64>("SELECT 'jobs_failed'::regclass::oid::bigint")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = oid().await;
    sqlx::query(
        "UPDATE pg_index SET indisvalid = false WHERE indexrelid = 'jobs_failed'::regclass",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE INDEX jobs_failed_ccnew ON jobs (id)")
        .execute(&pool)
        .await
        .unwrap();
    ensure_time_indexes(&pool).await.unwrap();
    assert_eq!(index_state(&pool, JOBS_FAILED.0).await, Some(true));
    assert_ne!(oid().await, before, "rebuilt");
    assert_eq!(index_state(&pool, "jobs_failed_ccnew").await, None);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_failed_list_uses_jobs_failed(pool: PgPool) {
    ensure_time_indexes(&pool).await.unwrap();
    let failed = ListFilter {
        state: Some("failed".into()),
        page: 1,
        limit: 20,
        ..ListFilter::default()
    };
    // The generic plan, the one a prepared statement settles on after a few runs: it can't
    // see bound values, so the state must be in the SQL for the partial index to match.
    let mut conn = pool.acquire().await.unwrap();
    let sql = format!(
        "BEGIN; SET LOCAL enable_seqscan = off; EXPLAIN (GENERIC_PLAN) {}; ROLLBACK",
        list_sql(&failed)
    );
    // The simple protocol, as the `$n` are left unbound.
    let explained: Vec<String> = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *conn)
        .await
        .unwrap()
        .iter()
        .map(|row| sqlx::Row::get(row, 0))
        .collect();
    assert!(
        explained.iter().any(|l| l.contains("jobs_failed")),
        "{explained:#?}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_job_sweep_uses_jobs_finished(pool: PgPool) {
    // The selection `jobs::claim` deletes by, as a generic plan.
    let sql = format!(
        "BEGIN; SET LOCAL enable_seqscan = off; EXPLAIN (GENERIC_PLAN) {} LIMIT 100; ROLLBACK",
        tachyon_db::jobs::SWEEP_SELECT
    );
    let mut conn = pool.acquire().await.unwrap();
    let explained: Vec<String> = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *conn)
        .await
        .unwrap()
        .iter()
        .map(|row| sqlx::Row::get(row, 0))
        .collect();
    assert!(
        explained.iter().any(|l| l.contains("jobs_finished")),
        "{explained:#?}"
    );
}

/// The admin's Scheduled tab (`_status` scheduled, sorted by `_publishAt`) starts from the
/// pending publishes' index and fetches only their documents: it never reads the whole
/// collection, an Author's mixed list included, and never probes jobs once per row.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_scheduled_list_starts_from_the_pending_publishes(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": "posts", "versions": {"drafts": true},
        "fields": [{"name": "title", "type": "text"}]
    }))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let author = uuid::Uuid::from_u128(7);
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, draft, created_by)
         SELECT gen_random_uuid(), $1, $2, 'draft', '{}',
             CASE WHEN i % 10 = 0 THEN $3 ELSE $4 END
         FROM generate_series(1, 20000) i",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(c.id)
    .bind(author)
    .bind(uuid::Uuid::from_u128(8))
    .execute(&pool)
    .await
    .unwrap();
    // Twenty scheduled. Publishes that ran are swept, so few stay to skew the estimate.
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, kind, document_id, collection_id, run_at, state)
         SELECT gen_random_uuid(), tenant_id, 'publish', id, collection_id,
             now() + random() * interval '1 day', 'queued'
         FROM documents WHERE collection_id = $1 LIMIT 20",
    )
    .bind(c.id)
    .execute(&pool)
    .await
    .unwrap();
    // And other kinds of pending job, about no document, as a busy queue holds.
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, kind, run_at, state, dedupe_key)
         SELECT gen_random_uuid(), $1, 'file_cleanup', now(), 'queued', 'cleanup:' || i
         FROM generate_series(1, 2000) i",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE documents, jobs")
        .execute(&pool)
        .await
        .unwrap();

    let f = parse_filter(
        schema.data(),
        &parse_query("where[_status][equals]=scheduled").unwrap()["where"],
    )
    .unwrap();
    let drafts = Readable {
        copy: DocCopy::Draft,
        ..Readable::published(None)
    };
    let own = Readable {
        owner: Some(author),
        ..drafts.clone()
    };
    let authors = Readable {
        otherwise: Some(Box::new(Readable::published(None))),
        ..own.clone()
    };
    let mut conn = pool.acquire().await.unwrap();
    for (read, draft) in [(&drafts, None), (&authors, Some(Box::new(own.clone())))] {
        for descending in [false, true] {
            let sort = Sort {
                target: Target::PublishAt {
                    draft: draft.clone(),
                },
                descending,
                indexed: false,
            };
            let q = ListQuery {
                filter: Some(&f),
                sort: Some(&sort),
                limit: 20,
                offset: 0,
                after: None,
                count: false,
                read,
            };
            let lines = query::explain_list(&mut conn, c.id, &q).await.unwrap();
            let what = format!("{:?} {descending}: {lines:#?}", read.owner);
            assert!(
                lines.iter().any(|l| l.contains("jobs_pending_publish")),
                "{what}"
            );
            assert!(
                !(lines.iter())
                    .any(|l| l.contains("Seq Scan") || l.contains("Bitmap Heap Scan on documents")),
                "{what}"
            );
            // Each document fetched by the ID of its job, never every row's jobs looked up.
            assert!(
                (lines.iter()).any(|l| l.contains("Index Cond:") && l.contains("id = jobs")),
                "{what}"
            );
            assert!(
                !(lines.iter()).any(|l| l.contains("jobs_document")),
                "{what}"
            );
        }
    }
}
