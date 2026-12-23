#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_db::DocCopy;
use tachyon_db::documents::{FileChange, Prepared, Relation};
use tachyon_db::query::{self, ListQuery, Readable};
use tachyon_db::{DbError, auth, collections, documents};
use uuid::Uuid;

static PUBLISHED: Readable = Readable {
    filter: None,
    copy: DocCopy::Published,
    owner: None,
    otherwise: None,
};

async fn collection(pool: &PgPool, slug: &str) -> Uuid {
    let schema: CollectionSchema = serde_json::from_value(
        json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]}),
    )
    .unwrap();
    collections::create(pool, &schema).await.unwrap().id
}

fn data(title: &str) -> Map<String, Value> {
    json!({"title": title}).as_object().unwrap().clone()
}

#[sqlx::test]
async fn insert_then_get(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data("Hello")))
        .await
        .unwrap();
    assert_eq!(doc.status, "published");
    let found = documents::get(&pool, c, doc.id, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(found.data.0, data("Hello"));

    let json = serde_json::to_value(&found).unwrap();
    assert_eq!(json["title"], "Hello");
    assert_eq!(json["id"], doc.id.to_string());
    assert!(json["createdAt"].as_str().unwrap().ends_with('Z'), "{json}");
}

#[sqlx::test]
async fn documents_are_scoped_to_their_collection(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let pages = collection(&pool, "pages").await;
    let doc = documents::insert(&pool, posts, 1, None, &Prepared::plain(data("Hello")))
        .await
        .unwrap();
    assert!(matches!(
        documents::get(&pool, pages, doc.id, DocCopy::Published).await,
        Err(DbError::NotFound)
    ));
}

#[sqlx::test]
async fn list_pages_newest_first(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    for title in ["one", "two", "three"] {
        documents::insert(&pool, c, 1, None, &Prepared::plain(data(title)))
            .await
            .unwrap();
    }
    let page = query::list(
        &pool,
        c,
        &ListQuery {
            filter: None,
            sort: None,
            limit: 2,
            offset: 0,
            after: None,
            count: true,
            read: &PUBLISHED,
        },
    )
    .await
    .unwrap();
    let titles: Vec<_> = page
        .docs
        .iter()
        .map(|d| d.data.0["title"].clone())
        .collect();
    assert_eq!(titles, [json!("three"), json!("two")]);
    assert_eq!(page.total, Some(3));

    let rest = query::list(
        &pool,
        c,
        &ListQuery {
            filter: None,
            sort: None,
            limit: 2,
            offset: 2,
            after: None,
            count: false,
            read: &PUBLISHED,
        },
    )
    .await
    .unwrap();
    assert_eq!(rest.docs.len(), 1);
    assert_eq!(rest.total, None);
}

#[sqlx::test]
async fn update_applies_the_closure(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data("Old")))
        .await
        .unwrap();
    let updated = documents::update(&pool, c, 1, doc.id, |current| {
        assert_eq!(current["title"], "Old");
        Ok::<_, DbError>(Prepared::plain(data("New")))
    })
    .await
    .unwrap();
    assert_eq!(updated.data.0, data("New"));
    assert!(updated.updated_at >= doc.updated_at);
}

#[sqlx::test]
async fn update_missing_is_not_found(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let res = documents::update(&pool, c, 1, Uuid::now_v7(), |_| {
        Ok::<_, DbError>(Prepared::plain(data("x")))
    })
    .await;
    assert!(matches!(res, Err(DbError::NotFound)));
}

#[sqlx::test]
async fn delete_hides_the_document(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data("Bye")))
        .await
        .unwrap();
    documents::delete(&pool, c, doc.id).await.unwrap();
    assert!(matches!(
        documents::get(&pool, c, doc.id, DocCopy::Published).await,
        Err(DbError::NotFound)
    ));
    assert!(
        query::list(
            &pool,
            c,
            &ListQuery {
                filter: None,
                sort: None,
                limit: 10,
                offset: 0,
                after: None,
                count: false,
                read: &PUBLISHED,
            }
        )
        .await
        .unwrap()
        .docs
        .is_empty()
    );
    assert!(matches!(
        documents::delete(&pool, c, doc.id).await,
        Err(DbError::NotFound)
    ));
}

async fn link(
    pool: &PgPool,
    c: Uuid,
    title: &str,
    to: &[(Uuid, Uuid)],
) -> Result<documents::Document, DbError> {
    let relations = to
        .iter()
        .enumerate()
        .map(|(i, (collection_id, id))| Relation {
            path: format!("refs.{i}"),
            at: format!("refs.{i}"),
            field: format!("refs.{i}"),
            collection_id: *collection_id,
            id: *id,
        })
        .collect();
    documents::insert(
        pool,
        c,
        1,
        None,
        &Prepared {
            data: data(title),
            relations,
            file: FileChange::Keep,
        },
    )
    .await
}

#[sqlx::test]
async fn relations_must_point_at_live_documents_in_the_right_collection(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let ann = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Ann")))
        .await
        .unwrap();

    link(&pool, posts, "ok", &[(authors, ann.id)])
        .await
        .unwrap();

    let wrong_collection = link(&pool, posts, "bad", &[(posts, ann.id)])
        .await
        .unwrap_err();
    let random = link(&pool, posts, "bad", &[(authors, Uuid::now_v7())])
        .await
        .unwrap_err();
    for err in [wrong_collection, random] {
        let DbError::Validation(errors) = err else {
            panic!("expected validation error, got {err:?}")
        };
        assert_eq!(errors[0].path, "refs.0");
    }

    let gone = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Gone")))
        .await
        .unwrap();
    documents::delete(&pool, authors, gone.id).await.unwrap();
    assert!(matches!(
        link(&pool, posts, "bad", &[(authors, gone.id)]).await,
        Err(DbError::Validation(_))
    ));
}

#[sqlx::test]
async fn every_missing_link_is_named_for_the_caller_to_cap(pool: PgPool) {
    // Which of them the caller may see is the API's to judge, so none is left out here.
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let gone: Vec<(Uuid, Uuid)> = (0..1_500).map(|_| (authors, Uuid::now_v7())).collect();
    let err = link(&pool, posts, "bad", &gone).await.unwrap_err();
    let DbError::Validation(errors) = err else {
        panic!("expected validation error, got {err:?}")
    };
    assert_eq!(errors.len(), 1_500);
    assert_eq!(errors[1_499].path, "refs.1499");
}

#[sqlx::test]
async fn checking_many_links_takes_time_linear_in_them(pool: PgPool) {
    // Each link found once a row, and each one looked for among them: a scan of the found
    // for every link took minutes here.
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let ann = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Ann")))
        .await
        .unwrap();
    let mut to: Vec<(Uuid, Uuid)> = vec![(authors, ann.id); 60_000];
    to.extend((0..60_000).map(|_| (authors, Uuid::now_v7())));
    // The CPU time of this thread, where the links are matched: the test runtime runs
    // every task on it.
    let (start, started) = (common::cpu_time(), std::time::Instant::now());
    let err = link(&pool, posts, "bad", &to).await.unwrap_err();
    let took = common::cpu_time() - start;
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    // Postgres's own work isn't this thread's: a loose bound catches a plan that scans
    // the documents once a link, far past what a busy machine adds.
    let waited = started.elapsed();
    assert!(waited < std::time::Duration::from_secs(60), "{waited:?}");
    let DbError::Validation(errors) = err else {
        panic!("expected validation error, got {err:?}")
    };
    assert_eq!(errors.len(), 60_000);
    assert_eq!(errors[0].path, "refs.60000");
}

#[sqlx::test]
async fn linked_documents_cannot_be_deleted_until_unlinked(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let ann = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Ann")))
        .await
        .unwrap();
    let post = link(&pool, posts, "p", &[(authors, ann.id)]).await.unwrap();

    assert!(matches!(
        documents::delete(&pool, authors, ann.id).await,
        Err(DbError::Referenced(1))
    ));

    let published = std::collections::HashMap::from([(posts, Readable::published(None))]);
    let drafts = std::collections::HashMap::new();
    let read = query::LinkReads {
        published: &published,
        drafts: &drafts,
    };
    let (refs, _) = query::references_readable(&pool, ann.id, &read, &[], 10, 0)
        .await
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(
        (
            refs[0].collection.as_str(),
            refs[0].id,
            refs[0].path.as_str()
        ),
        ("posts", post.id, "refs.0")
    );

    // Dropping the link through an update frees the target.
    documents::update(&pool, posts, 1, post.id, |_| {
        Ok::<_, DbError>(Prepared::plain(data("p")))
    })
    .await
    .unwrap();
    documents::delete(&pool, authors, ann.id).await.unwrap();
}

#[sqlx::test]
async fn deleting_the_linker_frees_the_target_and_self_links_never_block(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let a = documents::insert(&pool, posts, 1, None, &Prepared::plain(data("a")))
        .await
        .unwrap();
    let b = link(&pool, posts, "b", &[(posts, a.id)]).await.unwrap();
    documents::delete(&pool, posts, b.id).await.unwrap();
    documents::delete(&pool, posts, a.id).await.unwrap();

    let me = Uuid::now_v7();
    let rel = Relation {
        path: "self".into(),
        at: "self".into(),
        field: "self".into(),
        collection_id: posts,
        id: me,
    };
    documents::insert(
        &pool,
        posts,
        1,
        Some(me),
        &Prepared {
            data: data("me"),
            relations: vec![rel],
            file: FileChange::Keep,
        },
    )
    .await
    .unwrap();
    documents::delete(&pool, posts, me).await.unwrap();
}

#[sqlx::test]
async fn get_many_returns_live_documents_with_their_collection(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let a = documents::insert(&pool, posts, 1, None, &Prepared::plain(data("a")))
        .await
        .unwrap();
    let b = documents::insert(&pool, posts, 1, None, &Prepared::plain(data("b")))
        .await
        .unwrap();
    documents::delete(&pool, posts, b.id).await.unwrap();
    let found = documents::get_many(&pool, &[a.id, b.id, Uuid::now_v7()])
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0, found[0].1.id), (posts, a.id));
}

#[sqlx::test]
async fn insert_with_a_chosen_id_conflicts_on_reuse(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let id = Uuid::now_v7();
    let first = documents::insert(&pool, posts, 1, Some(id), &Prepared::plain(data("a")))
        .await
        .unwrap();
    assert_eq!(first.id, id);
    let err = documents::insert(&pool, posts, 1, Some(id), &Prepared::plain(data("b")))
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::UniqueViolation(ref c) if c == "documents_pkey"),
        "{err:?}"
    );
}

#[sqlx::test]
async fn saving_documents_that_link_to_each_other_at_once_never_deadlocks(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let a = documents::insert(&pool, posts, 1, None, &Prepared::plain(data("a")))
        .await
        .unwrap();
    let b = link(&pool, posts, "b", &[(posts, a.id)]).await.unwrap();
    let linking = |title: &str, to: Uuid| Prepared {
        data: data(title),
        relations: vec![Relation {
            path: "refs.0".into(),
            at: "refs.0".into(),
            field: "refs.0".into(),
            collection_id: posts,
            id: to,
        }],
        file: FileChange::Keep,
    };
    for _ in 0..10 {
        let (ra, rb) = tokio::join!(
            documents::update(&pool, posts, 1, a.id, |_| Ok::<_, DbError>(linking(
                "a", b.id
            ))),
            documents::update(&pool, posts, 1, b.id, |_| Ok::<_, DbError>(linking(
                "b", a.id
            ))),
        );
        ra.unwrap();
        rb.unwrap();
    }
}

#[sqlx::test]
async fn writes_against_an_old_schema_version_are_refused(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data("a")))
        .await
        .unwrap();
    sqlx::query("UPDATE collections SET schema_version = 2 WHERE id = $1")
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();

    let stale_insert = documents::insert(&pool, c, 1, None, &Prepared::plain(data("b"))).await;
    assert!(
        matches!(stale_insert, Err(DbError::SchemaChanged(_))),
        "{stale_insert:?}"
    );
    let stale_update = documents::update(&pool, c, 1, doc.id, |_| {
        Ok::<_, DbError>(Prepared::plain(data("c")))
    })
    .await;
    assert!(
        matches!(stale_update, Err(DbError::SchemaChanged(_))),
        "{stale_update:?}"
    );
    documents::insert(&pool, c, 2, None, &Prepared::plain(data("d")))
        .await
        .unwrap();
}

#[sqlx::test]
async fn rows_cant_point_across_tenants(pool: PgPool) {
    let c = collection(&pool, "posts").await;
    let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data("Hello")))
        .await
        .unwrap();
    let other = Uuid::now_v7();
    sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, 'other')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let is_fk_violation = |r: Result<sqlx::postgres::PgQueryResult, sqlx::Error>| matches!(r, Err(sqlx::Error::Database(ref e)) if e.is_foreign_key_violation());

    let doc_in_other_tenant = sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, published) VALUES ($1, $2, $3, '{}')",
    )
    .bind(Uuid::now_v7())
    .bind(other)
    .bind(c)
    .execute(&pool)
    .await;
    assert!(
        is_fk_violation(doc_in_other_tenant),
        "a document can't sit in another tenant's collection"
    );

    let link_in_other_tenant = sqlx::query(
        "INSERT INTO relations (tenant_id, from_doc, field_path, to_doc) VALUES ($1, $2, 'x', $2)",
    )
    .bind(other)
    .bind(doc.id)
    .execute(&pool)
    .await;
    assert!(
        is_fk_violation(link_in_other_tenant),
        "a link can't join documents from another tenant"
    );
}

fn filter(qs: &str) -> tachyon_core::query::Filter {
    let schema: CollectionSchema = serde_json::from_value(json!({"slug": "any", "fields": [
        {"name": "title", "type": "text"},
        {"name": "author", "type": "text"}
    ]}))
    .unwrap();
    let params = tachyon_core::query::parse_query(qs).unwrap();
    tachyon_core::query::parse_filter(&schema.fields, &params["where"]).unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn read_filters_apply_to_get_many_by_collection(pool: PgPool) {
    use std::collections::HashMap;
    use tachyon_core::query::Filter;
    let posts = collection(&pool, "posts").await;
    let pages = collection(&pool, "pages").await;
    let notes = collection(&pool, "notes").await;
    let mut ids = Vec::new();
    for (c, title) in [
        (posts, "open"),
        (posts, "hidden"),
        (pages, "page"),
        (notes, "note"),
    ] {
        let doc = documents::insert(&pool, c, 1, None, &Prepared::plain(data(title)))
            .await
            .unwrap();
        ids.push(doc.id);
    }
    let titles = |found: Vec<(Uuid, documents::Document)>| {
        let mut t: Vec<String> = found
            .iter()
            .map(|(_, d)| d.data.0["title"].as_str().unwrap().to_owned())
            .collect();
        t.sort();
        t
    };

    // posts by filter, pages whole, notes not at all (missing from the map).
    let read = HashMap::from([
        (
            posts,
            Readable::published(Some(filter("where[title][equals]=open"))),
        ),
        (pages, Readable::published(None)),
    ]);
    let found = query::get_many_readable(&pool, &ids, &read).await.unwrap();
    assert!(found.iter().all(|(c, _)| *c == posts || *c == pages));
    // The ids alone, without the bodies: the same documents.
    let mut want: Vec<Uuid> = found.iter().map(|(_, d)| d.id).collect();
    let mut only = query::readable_ids(&pool, &ids, &read).await.unwrap();
    want.sort_unstable();
    only.sort_unstable();
    assert_eq!(only, want);
    assert_eq!(titles(found), ["open", "page"]);

    // A filter that matches nothing hides the whole collection; no map hides everything.
    let read = HashMap::from([
        (posts, Readable::published(Some(Filter::Any(Vec::new())))),
        (pages, Readable::published(None)),
    ]);
    let found = query::get_many_readable(&pool, &ids, &read).await.unwrap();
    assert_eq!(titles(found), ["page"]);
    let found = query::get_many_readable(&pool, &ids, &HashMap::new())
        .await
        .unwrap();
    assert!(found.is_empty());
    let none = query::readable_ids(&pool, &ids, &HashMap::new()).await;
    assert!(none.unwrap().is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn write_guards_are_checked_in_the_transaction(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let insert = |title: &str| {
        let doc = json!({"title": title, "author": "me"});
        let pool = pool.clone();
        async move {
            documents::insert(
                &pool,
                posts,
                1,
                None,
                &Prepared::plain(doc.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
            .id
        }
    };
    let mine = filter("where[author][equals]=me");
    let rename = |current: &Map<String, Value>| -> Result<Prepared, DbError> {
        let mut next = current.clone();
        next.insert("title".into(), json!("renamed"));
        Ok(Prepared::plain(next))
    };

    // A matching guard lets the write through.
    let a = insert("a").await;
    documents::update_as(&pool, posts, 1, a, None, Some(&mine), rename)
        .await
        .unwrap();
    // A guard that doesn't match refuses it and leaves the document alone.
    let other = filter("where[author][equals]=someone-else");
    let refused = documents::update_as(&pool, posts, 1, a, None, Some(&other), rename).await;
    assert!(matches!(refused, Err(DbError::Forbidden)), "{refused:?}");
    let refused =
        documents::delete_as(&pool, posts, a, None, Some(&other), DocCopy::Published).await;
    assert!(matches!(refused, Err(DbError::Forbidden)), "{refused:?}");
    assert_eq!(
        documents::get(&pool, posts, a, DocCopy::Published)
            .await
            .unwrap()
            .data
            .0["title"],
        "renamed"
    );

    // Another transaction hands the document to someone else while the guarded write waits
    // on its lock: the write must judge the row it locked, not the one it saw first.
    for delete in [false, true] {
        let id = insert("b").await;
        let mut other_tx = pool.begin().await.unwrap();
        sqlx::query(
            "UPDATE documents SET published = jsonb_set(published, '{author}', '\"thief\"') WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *other_tx)
        .await
        .unwrap();
        let write = {
            let (pool, mine) = (pool.clone(), mine.clone());
            tokio::spawn(async move {
                if delete {
                    documents::delete_as(&pool, posts, id, None, Some(&mine), DocCopy::Published)
                        .await
                } else {
                    documents::update_as(&pool, posts, 1, id, None, Some(&mine), rename)
                        .await
                        .map(|_| ())
                }
            })
        };
        // Wait until the guarded write is blocked on the row lock.
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            assert!(
                !write.is_finished(),
                "the guarded write never waited for the lock"
            );
            tokio::task::yield_now().await;
        }
        other_tx.commit().await.unwrap();
        let result = write.await.unwrap();
        assert!(matches!(result, Err(DbError::Forbidden)), "{result:?}");
        let stored = documents::get(&pool, posts, id, DocCopy::Published)
            .await
            .unwrap();
        assert_eq!(stored.data.0["title"], "b");
        assert_eq!(stored.data.0["author"], "thief");
    }
}

/// A page of references reads about a page of links, however many the caller can't see:
/// the read rules are in the query, so the database stops at the page.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn references_page_without_reading_every_link(pool: PgPool) {
    use std::collections::HashMap;
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let ann = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Ann")))
        .await
        .unwrap();
    // Thousands of links from posts the caller can't read, all older than the ones they can.
    let hidden = link(&pool, posts, "secret", &[(authors, ann.id)])
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents SELECT (jsonb_populate_record(d, jsonb_build_object('id',
           ('00000000-0000-7000-8000-' || lpad(n::text, 12, '0'))::uuid))).*
         FROM documents d, generate_series(1, 5000) n WHERE d.id = $1",
    )
    .bind(hidden.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relations (tenant_id, from_doc, field_path, to_doc, copy)
         SELECT tenant_id, id, 'refs.0', $1, 'published' FROM documents
         WHERE id < '00000001-0000-0000-0000-000000000000'",
    )
    .bind(ann.id)
    .execute(&pool)
    .await
    .unwrap();
    let mut seen = Vec::new();
    for _ in 0..5 {
        seen.push(
            link(&pool, posts, "open", &[(authors, ann.id)])
                .await
                .unwrap()
                .id,
        );
    }
    seen.reverse();
    sqlx::query("ANALYZE relations, documents")
        .execute(&pool)
        .await
        .unwrap();

    let published = HashMap::from([(
        posts,
        Readable::published(Some(filter("where[title][equals]=open"))),
    )]);
    let drafts = HashMap::new();
    let read = query::LinkReads {
        published: &published,
        drafts: &drafts,
    };
    let mut tx = pool.begin().await.unwrap();
    // A scan's batches go from where the last one ended.
    let first = query::references_after(&mut *tx, ann.id, &read, &[], None, 2)
        .await
        .unwrap();
    let next = query::references_after(&mut *tx, ann.id, &read, &[], first.last(), 2)
        .await
        .unwrap();
    let batches: Vec<_> = first.iter().chain(&next).map(|r| r.id).collect();
    assert_eq!(batches, seen[..4]);
    let (page, more) = query::references_readable(&mut *tx, ann.id, &read, &[], 3, 0)
        .await
        .unwrap();
    assert_eq!(page.iter().map(|r| r.id).collect::<Vec<_>>(), seen[..3]);
    assert!(more);
    // What this transaction has read of `relations` so far.
    let (scanned, fetched): (i64, i64) = sqlx::query_as(
        "SELECT seq_tup_read, idx_tup_fetch FROM pg_stat_xact_user_tables
         WHERE relname = 'relations'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(
        fetched > 0 && scanned + fetched < 100,
        "read {scanned} + {fetched} links"
    );
    drop(tx);

    // The last page, past the links it can't see, is exact.
    let (page, more) = query::references_readable(&pool, ann.id, &read, &[], 3, 3)
        .await
        .unwrap();
    assert_eq!(page.iter().map(|r| r.id).collect::<Vec<_>>(), seen[3..]);
    assert!(!more);
}

/// The database's path shapes are `path_shape`'s, so what one hides the other does.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn path_shapes_agree_in_sql_and_rust(pool: PgPool) {
    use std::collections::HashMap;
    let posts = collection(&pool, "posts").await;
    let authors = collection(&pool, "authors").await;
    let ann = documents::insert(&pool, authors, 1, None, &Prepared::plain(data("Ann")))
        .await
        .unwrap();
    let paths = [
        "author",
        "links.3.author",
        "a.12.0",
        "a.12b.3",
        "x.007",
        "a..1",
        "b1.2c",
        "r.10",
        "body.content.0.content.11.attrs.doc.value",
    ];
    let relations = paths
        .iter()
        .map(|p| Relation {
            path: (*p).into(),
            at: (*p).into(),
            field: (*p).into(),
            collection_id: authors,
            id: ann.id,
        })
        .collect();
    let post = Prepared {
        relations,
        ..Prepared::plain(data("p"))
    };
    documents::insert(&pool, posts, 1, None, &post)
        .await
        .unwrap();
    let published = HashMap::from([(posts, Readable::published(None))]);
    let drafts = HashMap::new();
    let read = query::LinkReads {
        published: &published,
        drafts: &drafts,
    };
    assert_eq!(query::path_shape("links.3.author"), "links.0.author");
    // Hiding each path's shape in SQL leaves out exactly the paths Rust gives that shape.
    for path in paths {
        let shape = query::path_shape(path);
        let hidden = [("posts".to_owned(), shape.clone())];
        let (refs, _) = query::references_readable(&pool, ann.id, &read, &hidden, 100, 0)
            .await
            .unwrap();
        let mut left: Vec<&str> = refs.iter().map(|r| r.path.as_str()).collect();
        left.sort_unstable();
        let mut kept: Vec<&str> = paths
            .iter()
            .copied()
            .filter(|p| {
                let s = query::path_shape(p);
                s != shape && !s.starts_with(&format!("{shape}."))
            })
            .collect();
        kept.sort_unstable();
        assert_eq!(left, kept, "hiding {shape}");
    }
}

/// A `read`, a `populate` and a `share` token of `doc` of `collection`, prefixed `{tag}r`,
/// `{tag}p` and `{tag}s`, the first two in session `s` of `user`.
async fn preview_rows(pool: &PgPool, s: Uuid, user: Uuid, collection: Uuid, doc: Uuid, tag: &str) {
    for (scope, session) in [("read", Some(s)), ("populate", Some(s)), ("share", None)] {
        sqlx::query(
            "INSERT INTO preview_tokens
               (id, tenant_id, session_id, user_id, scope, collection_id, document_id, prefix,
                token_hash, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'h', now() + interval '1 hour')",
        )
        .bind(Uuid::now_v7())
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(session)
        .bind(user)
        .bind(scope)
        .bind(collection)
        .bind(doc)
        .bind(format!("{tag}{}", &scope[..1]))
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn preview_prefixes(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT prefix FROM preview_tokens ORDER BY prefix")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A signed-in editor, and their session.
async fn editor_session(pool: &PgPool) -> (Uuid, Uuid) {
    let ada = common::account(pool, "ada@example.com", "editor").await;
    let s = auth::create_session(
        pool,
        ada,
        common::changed_at(pool, ada).await,
        b"token",
        &common::limits(),
        None,
        None,
    )
    .await
    .unwrap();
    (ada, s)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn trash_purge_and_restore_delete_every_preview_token_of_the_document(pool: PgPool) {
    let (ada, s) = editor_session(&pool).await;
    let schema: CollectionSchema = serde_json::from_value(
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let mut docs = Vec::new();
    for title in ["A", "B"] {
        let doc = documents::insert(&pool, c.id, 1, None, &Prepared::plain(data(title)))
            .await
            .unwrap();
        docs.push(doc.id);
    }
    let (a, b) = (docs[0], docs[1]);
    // B's tokens, which nothing done to A touches.
    preview_rows(&pool, s, ada, c.id, b, "b").await;
    let b_only = ["bp", "br", "bs"];
    preview_rows(&pool, s, ada, c.id, a, "a").await;

    documents::delete(&pool, c.id, a).await.unwrap();
    assert_eq!(preview_prefixes(&pool).await, b_only, "trash");

    preview_rows(&pool, s, ada, c.id, a, "a").await;
    let mut tx = pool.begin().await.unwrap();
    let copies = [(DocCopy::Published, Prepared::plain(data("A")))];
    documents::restore_in(&mut tx, &c, a, &copies, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(preview_prefixes(&pool).await, b_only, "restore");

    documents::delete(&pool, c.id, a).await.unwrap();
    preview_rows(&pool, s, ada, c.id, a, "a").await;
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(documents::purge_in(&mut tx, c.id, &[a]).await.unwrap(), 1);
    tx.commit().await.unwrap();
    assert_eq!(preview_prefixes(&pool).await, b_only, "purge");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unpublishing_deletes_only_share_preview_tokens(pool: PgPool) {
    let (ada, s) = editor_session(&pool).await;
    let schema: CollectionSchema = serde_json::from_value(json!({"slug": "posts",
        "versions": {"drafts": true}, "fields": [{"name": "title", "type": "text"}]}))
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap();
    let a = documents::insert(&pool, c.id, 1, None, &Prepared::plain(data("A")))
        .await
        .unwrap()
        .id;
    // Published, with a draft beside it.
    sqlx::query("UPDATE documents SET draft = published WHERE id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    preview_rows(&pool, s, ada, c.id, a, "a").await;

    let mut tx = pool.begin().await.unwrap();
    documents::lock_in(
        &mut tx,
        c.id,
        c.schema_version,
        a,
        DocCopy::Draft,
        None,
        None,
    )
    .await
    .unwrap();
    documents::unpublish_in(&mut tx, &c, a, None).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(preview_prefixes(&pool).await, ["ap", "ar"]);
}

async fn retired(pool: &PgPool) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM retired_ids ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn purge_delete_and_collection_cascade_all_retire_ids(pool: PgPool) {
    let posts = collection(&pool, "posts").await;
    let pages = collection(&pool, "pages").await;
    let mut ids = vec![];
    for c in [posts, posts, pages] {
        let doc = Prepared::plain(data("t"));
        ids.push(documents::insert(&pool, c, 1, None, &doc).await.unwrap().id);
    }
    let [a, b, page] = ids[..] else {
        unreachable!()
    };

    // The trash keeps the row, and its id stays taken there.
    documents::delete(&pool, posts, a).await.unwrap();
    assert!(retired(&pool).await.is_empty());

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(documents::purge_in(&mut tx, posts, &[a]).await.unwrap(), 1);
    tx.commit().await.unwrap();
    assert_eq!(retired(&pool).await, [a]);

    // A collection's documents go by its foreign key's cascade.
    sqlx::query("DELETE FROM collections WHERE id = $1")
        .bind(posts)
        .execute(&pool)
        .await
        .unwrap();
    let mut both = vec![a, b];
    both.sort();
    assert_eq!(retired(&pool).await, both);

    // Deleting a row whose id is already retired is no error, and keeps the one row.
    sqlx::query("INSERT INTO retired_ids (id) VALUES ($1)")
        .bind(page)
        .execute(&pool)
        .await
        .unwrap();
    let gone = sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(page)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(gone.rows_affected(), 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM retired_ids WHERE id = $1")
        .bind(page)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}
