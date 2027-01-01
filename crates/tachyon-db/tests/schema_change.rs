#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_core::diff::Renames;
use tachyon_db::DocCopy;
use tachyon_db::collections;
use tachyon_db::documents::{self, FileChange, Prepared, Relation};
use tachyon_db::schema_change::{ChangeError, apply, preview};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

fn schema(v: Value) -> CollectionSchema {
    serde_json::from_value(v).unwrap()
}

fn posts(fields: Value) -> CollectionSchema {
    schema(json!({"slug": "posts", "fields": fields}))
}

/// The paths of the links to document `id` from live documents, newest first.
async fn link_paths(pool: &PgPool, id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT r.field_path FROM relations r JOIN documents d ON d.id = r.from_doc
         WHERE r.to_doc = $1 AND d.deleted_at IS NULL ORDER BY r.from_doc DESC, r.field_path",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
}

struct Seed {
    posts: Uuid,
    post: Uuid,
    ann: Uuid,
}

async fn seed(pool: &PgPool) -> Seed {
    let authors = collections::create(
        pool,
        &schema(json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]})),
    )
    .await
    .unwrap()
    .id;
    let posts_id = collections::create(
        pool,
        &posts(json!([
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "summary", "type": "textarea"}
        ])),
    )
    .await
    .unwrap()
    .id;
    let ann = documents::insert(
        pool,
        authors,
        1,
        None,
        &Prepared::plain(json!({"name": "Ann"}).as_object().unwrap().clone()),
    )
    .await
    .unwrap()
    .id;
    let data = json!({"title": "Hello", "author": ann.to_string(), "summary": "S"})
        .as_object()
        .unwrap()
        .clone();
    let relations = vec![Relation {
        path: "author".into(),
        at: "author".into(),
        field: "author".into(),
        collection_id: authors,
        id: ann,
    }];
    let post = documents::insert(
        pool,
        posts_id,
        1,
        None,
        &Prepared {
            data,
            relations,
            file: FileChange::Keep,
        },
    )
    .await
    .unwrap()
    .id;
    Seed {
        posts: posts_id,
        post,
        ann,
    }
}

fn renamed() -> Renames {
    [
        ("title".to_owned(), "headline".to_owned()),
        ("author".to_owned(), "writer".to_owned()),
    ]
    .into_iter()
    .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn preview_reports_without_touching_anything(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "headline", "type": "text"},
        {"name": "writer", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"},
        {"name": "rating", "type": "number", "required": true}
    ]));
    let p = preview(&pool, "posts", &new, &renamed(), None)
        .await
        .unwrap();
    assert_eq!((p.documents, p.invalid), (1, 1));
    assert_eq!(p.examples[0].id, s.post);
    assert_eq!(p.examples[0].errors[0].path, "rating");
    assert!(p.needs_confirmation);
    assert_eq!(p.diff.changes.len(), 3);

    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(doc.data.0["title"], "Hello");
    assert_eq!(
        collections::get_by_slug(&pool, "posts")
            .await
            .unwrap()
            .schema_version,
        1
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn apply_carries_data_and_links_across(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "headline", "type": "text"},
        {"name": "writer", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    let (c, p) = apply(&pool, "posts", &new, &renamed(), false, None)
        .await
        .unwrap();
    assert!(!p.needs_confirmation);
    assert_eq!(c.schema_version, 2);
    assert_eq!(c.schema.0, new);

    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(
        Value::Object(doc.data.0),
        json!({"headline": "Hello", "writer": s.ann.to_string(), "summary": "S"})
    );
    let refs = link_paths(&pool, s.ann).await;
    assert_eq!(refs[0], "writer");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn destructive_changes_wait_for_confirmation(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]));
    let Err(ChangeError::NeedsConfirmation(p)) =
        apply(&pool, "posts", &new, &Renames::new(), false, None).await
    else {
        panic!("removing a field should need confirmation")
    };
    assert!(p.diff.is_destructive());
    assert_eq!(
        documents::get(&pool, s.posts, s.post, DocCopy::Published)
            .await
            .unwrap()
            .data
            .0["summary"],
        "S"
    );

    apply(&pool, "posts", &new, &Renames::new(), true, None)
        .await
        .unwrap();
    assert!(
        documents::get(&pool, s.posts, s.post, DocCopy::Published)
            .await
            .unwrap()
            .data
            .0
            .get("summary")
            .is_none()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_over_duplicates_is_refused_even_when_confirmed(pool: PgPool) {
    let s = seed(&pool).await;
    let again = json!({"title": "Hello"}).as_object().unwrap().clone();
    documents::insert(&pool, s.posts, 1, None, &Prepared::plain(again))
        .await
        .unwrap();
    let new = posts(json!([
        {"name": "title", "type": "text", "unique": true},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    let Err(ChangeError::Duplicates(p)) =
        apply(&pool, "posts", &new, &Renames::new(), true, None).await
    else {
        panic!("duplicates should block a unique field")
    };
    assert_eq!(p.duplicates, ["title"]);
    assert_eq!(
        collections::get_by_slug(&pool, "posts")
            .await
            .unwrap()
            .schema_version,
        1
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn swapped_renames_keep_both_values(pool: PgPool) {
    let s = seed(&pool).await;
    let same = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    let swap: Renames = [
        ("title".to_owned(), "summary".to_owned()),
        ("summary".to_owned(), "title".to_owned()),
    ]
    .into_iter()
    .collect();
    apply(&pool, "posts", &same, &swap, true, None)
        .await
        .unwrap();
    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(
        (doc.data.0["title"].as_str(), doc.data.0["summary"].as_str()),
        (Some("S"), Some("Hello"))
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn equal_numbers_count_as_duplicates(pool: PgPool) {
    let items = collections::create(
        &pool,
        &schema(json!({"slug": "items", "fields": [{"name": "n", "type": "number"}]})),
    )
    .await
    .unwrap()
    .id;
    for n in [json!(1), json!(1.0)] {
        let data = json!({"n": n}).as_object().unwrap().clone();
        documents::insert(&pool, items, 1, None, &Prepared::plain(data))
            .await
            .unwrap();
    }
    let unique = schema(
        json!({"slug": "items", "fields": [{"name": "n", "type": "number", "unique": true}]}),
    );
    let Err(ChangeError::Duplicates(p)) =
        apply(&pool, "items", &unique, &Renames::new(), true, None).await
    else {
        panic!("1 and 1.0 are the same number")
    };
    assert_eq!(p.duplicates, ["n"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retargeting_a_link_clears_it_after_confirmation(pool: PgPool) {
    let s = seed(&pool).await;
    collections::create(
        &pool,
        &schema(json!({"slug": "tags", "fields": [{"name": "name", "type": "text"}]})),
    )
    .await
    .unwrap();
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "tags"},
        {"name": "summary", "type": "textarea"}
    ]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.cleared, 1, "the preview must say which links go");
    assert!(p.needs_confirmation);
    apply(&pool, "posts", &new, &Renames::new(), true, None)
        .await
        .unwrap();
    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert!(doc.data.0.get("author").is_none());
    assert!(link_paths(&pool, s.ann).await.is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn previews_never_wait_for_writers(pool: PgPool) {
    let s = seed(&pool).await;
    // A save in progress holds the collection row the way check_schema does.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM collections WHERE id = $1 FOR KEY SHARE")
        .bind(s.posts)
        .execute(&mut *writer)
        .await
        .unwrap();
    let same = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    tokio::time::timeout(
        Duration::from_secs(3),
        preview(&pool, "posts", &same, &Renames::new(), None),
    )
    .await
    .expect("preview waited for a lock")
    .unwrap();
    writer.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_target_to_several_wraps_existing_links(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": ["authors", "posts"]},
        {"name": "summary", "type": "textarea"}
    ]));
    let (_, p) = apply(&pool, "posts", &new, &Renames::new(), false, None)
        .await
        .unwrap();
    assert!(!p.needs_confirmation, "wrapping loses nothing");
    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(
        doc.data.0["author"],
        json!({"relationTo": "authors", "value": s.ann.to_string()})
    );
    assert_eq!(
        link_paths(&pool, s.ann).await[0],
        "author",
        "the link stays protected"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn turning_a_link_into_a_list_keeps_it_protected(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors", "hasMany": true},
        {"name": "summary", "type": "textarea"}
    ]));
    let (_, p) = apply(&pool, "posts", &new, &Renames::new(), false, None)
        .await
        .unwrap();
    assert!(!p.needs_confirmation && p.invalid == 0, "{p:?}");
    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(doc.data.0["author"], json!([s.ann.to_string()]));
    assert_eq!(link_paths(&pool, s.ann).await[0], "author.0");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn renaming_onto_a_removed_field_moves_the_data(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "summary", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]));
    let r: Renames = [("title".to_owned(), "summary".to_owned())]
        .into_iter()
        .collect();
    let p = preview(&pool, "posts", &new, &r, None).await.unwrap();
    assert!(p.needs_confirmation, "the old summary's data goes");
    apply(&pool, "posts", &new, &r, true, None).await.unwrap();
    let doc = documents::get(&pool, s.posts, s.post, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(doc.data.0["summary"], "Hello");
    assert!(!doc.data.0.contains_key("title"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn previews_list_index_changes(pool: PgPool) {
    seed(&pool).await;
    let indexed = posts(json!([
        {"name": "title", "type": "text", "unique": true, "filterable": true},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    let p = preview(&pool, "posts", &indexed, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(
        p.indexes.create,
        ["title (unique)", "title (filter)", "title (filter desc)"]
    );
    assert!(p.indexes.drop.is_empty());

    let (c, _) = apply(&pool, "posts", &indexed, &Renames::new(), false, None)
        .await
        .unwrap();
    tachyon_db::indexes::reconcile_indexes(&pool, c.id)
        .await
        .unwrap();
    let plain = posts(json!([
        {"name": "title", "type": "text", "filterable": true},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "summary", "type": "textarea"}
    ]));
    let p = preview(&pool, "posts", &plain, &Renames::new(), None)
        .await
        .unwrap();
    assert!(p.indexes.create.is_empty());
    assert_eq!(p.indexes.drop, ["title (unique)"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn changing_default_populate_is_applied(pool: PgPool) {
    seed(&pool).await;
    let mut authors = schema(json!({"slug": "authors", "defaultPopulate": {"name": true},
                                     "fields": [{"name": "name", "type": "text"}]}));
    let (c, p) = apply(&pool, "authors", &authors, &Renames::new(), false, None)
        .await
        .unwrap();
    assert!(!p.diff.is_empty());
    assert_eq!(c.schema.0.default_populate, authors.default_populate.take());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn removing_a_link_field_drops_its_links(pool: PgPool) {
    let s = seed(&pool).await;
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "summary", "type": "textarea"}
    ]));
    apply(&pool, "posts", &new, &Renames::new(), true, None)
        .await
        .unwrap();
    assert!(link_paths(&pool, s.ann).await.is_empty());
    // Nothing is left to block deleting what it linked to.
    let authors = collections::get_by_slug(&pool, "authors").await.unwrap();
    documents::delete(&pool, authors.id, s.ann).await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_rechecks_every_schema_under_the_lock(pool: PgPool) {
    // As if every check before the save read a stale cache: `apply` must still refuse a
    // shared block change that leaves a join pointing at a field that's gone.
    let schema = |v: serde_json::Value| -> CollectionSchema { serde_json::from_value(v).unwrap() };
    let byline = |fields: serde_json::Value| {
        schema(json!({"slug": "byline", "kind": "block", "fields": fields}))
    };
    collections::create(&pool, &schema(json!({"slug": "authors", "fields": []})))
        .await
        .unwrap();
    collections::create(
        &pool,
        &byline(json!([{"name": "who", "type": "relationship", "relationTo": "authors"}])),
    )
    .await
    .unwrap();
    collections::create(
        &pool,
        &schema(json!({"slug": "stories", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "byline"}]}
        ]})),
    )
    .await
    .unwrap();
    let authors = schema(json!({"slug": "authors", "fields": [
        {"name": "stories", "type": "join", "collection": "stories", "on": "layout.who"}
    ]}));
    apply(&pool, "authors", &authors, &Renames::new(), false, None)
        .await
        .unwrap();

    let gone = byline(json!([{"name": "name", "type": "text"}]));
    let Err(ChangeError::Invalid(e)) =
        apply(&pool, "byline", &gone, &Renames::new(), true, None).await
    else {
        panic!("the change went in");
    };
    assert_eq!(
        e.to_string(),
        "this change would break authors: field `stories`: stories has no field `layout.who`"
    );
}

fn block(slug: &str, next: Option<&str>) -> CollectionSchema {
    let fields = match next {
        Some(n) => json!([{"name": "l", "type": "blocks", "blocks": [{"blockRef": n}]}]),
        None => json!([{"name": "t", "type": "text"}]),
    };
    serde_json::from_value(json!({"slug": slug, "kind": "block", "fields": fields})).unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn creates_get_every_check_under_the_lock(pool: PgPool) {
    use tachyon_db::schema_change::create;
    // b7 … b0, each through a save: b0's chain is eight deep, as deep as one goes.
    for i in (0..8).rev() {
        let next = (i < 7).then(|| format!("b{}", i + 1));
        create(&pool, &block(&format!("b{i}"), next.as_deref()))
            .await
            .unwrap();
    }
    // A ninth on top is refused, though every name it uses exists: whatever a cache said.
    let Err(ChangeError::Invalid(e)) = create(&pool, &block("x", Some("b0"))).await else {
        panic!("x went in");
    };
    assert!(
        e.to_string()
            .contains("shared blocks can nest at most 8 deep: x → b0"),
        "{e}"
    );
    // Nothing was stored, so other saves still work.
    let mut b7 = block("b7", None);
    b7.fields
        .extend(block("b7", None).fields.into_iter().map(|mut f| {
            f.name = "u".into();
            f
        }));
    apply(&pool, "b7", &b7, &Renames::new(), false, None)
        .await
        .unwrap();

    // A rule reading a block field that a save just dropped: refused on create too.
    let schema = |v: Value| -> CollectionSchema { serde_json::from_value(v).unwrap() };
    let byline =
        |fields: Value| schema(json!({"slug": "byline", "kind": "block", "fields": fields}));
    create(&pool, &byline(json!([{"name": "heading", "type": "text"}])))
        .await
        .unwrap();
    let stories = schema(json!({"slug": "stories", "fields": [
        {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "byline"}]}
    ]}));
    create(&pool, &stories).await.unwrap();
    let notes = schema(json!({"slug": "notes",
        "access": {"read": {"story.layout.heading": {"equals": "x"}}},
        "fields": [{"name": "story", "type": "relationship", "relationTo": "stories"}]}));
    // Checked against the block as it was, as a stale cache would: its rule passes.
    let fits = |s: &CollectionSchema| {
        let all = [byline(json!([{"name": "heading", "type": "text"}]))];
        let raw = |slug: &str| all.iter().find(|b| b.slug == slug);
        let stories = stories.expand(raw).unwrap();
        let lookup = |slug: &str| (slug == "stories").then(|| stories.clone());
        let s = s.expand(raw).unwrap();
        tachyon_core::access::check_rules(&s, &[], &[], &lookup).is_ok()
    };
    assert!(fits(&notes));
    apply(
        &pool,
        "byline",
        &byline(json!([{"name": "t", "type": "text"}])),
        &Renames::new(),
        true,
        None,
    )
    .await
    .unwrap();
    let Err(ChangeError::Invalid(e)) = create(&pool, &notes).await else {
        panic!("notes went in");
    };
    assert!(e.to_string().starts_with("access.read: "), "{e}");
    assert!(collections::get_by_slug(&pool, "notes").await.is_err());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_reached_by_two_saved_blocks_is_listed_under_both(pool: PgPool) {
    use tachyon_db::schema_change::{Save, create, preview_all};
    let cta = block("cta", None);
    let section = block("section", Some("cta"));
    create(&pool, &cta).await.unwrap();
    create(&pool, &section).await.unwrap();
    let landing: CollectionSchema = serde_json::from_value(json!({"slug": "landing", "fields": [
        {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "section"}]}
    ]}))
    .unwrap();
    create(&pool, &landing).await.unwrap();

    let mut cta2 = block("cta", None);
    cta2.fields[0].name = "u".into();
    let mut section2 = block("section", Some("cta"));
    section2.fields.push(block("x", None).fields.remove(0));
    let none = Renames::new();
    let saves = [
        Save {
            slug: "section",
            schema: &section2,
            renames: &none,
            new: false,
            version: None,
            allow_skip_safe_fetch: true,
        },
        Save {
            slug: "cta",
            schema: &cta2,
            renames: &none,
            new: false,
            version: None,
            allow_skip_safe_fetch: true,
        },
    ];
    let out = preview_all(&pool, &saves).await.unwrap();
    for o in &out {
        let landing = &o.preview.collections["landing"];
        assert_eq!(landing.diff.changes.len(), 3, "{:?}", landing.diff);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_stays_on_while_upload_fields_point_here(pool: PgPool) {
    let media = schema(json!({"slug": "media", "upload": true, "fields": []}));
    collections::create(&pool, &media).await.unwrap();
    collections::create(
        &pool,
        &posts(json!([{"name": "cover", "type": "upload", "relationTo": "media"}])),
    )
    .await
    .unwrap();
    let off = schema(json!({"slug": "media", "fields": []}));
    // Confirmed or not, it's the referrer that's named.
    for confirm in [false, true] {
        match apply(&pool, "media", &off, &Renames::new(), confirm, None).await {
            Err(ChangeError::Invalid(tachyon_core::SchemaError::Referenced(m))) => {
                assert!(m.contains("posts.cover"), "{m}")
            }
            other => panic!("{other:?}"),
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn changes_reach_into_upload_node_fields(pool: PgPool) {
    use tachyon_db::schema_change::create;
    let media = create(
        &pool,
        &schema(json!({"slug": "media", "upload": true, "fields": []})),
    )
    .await
    .unwrap()
    .id;
    let file = documents::insert(&pool, media, 1, None, &Prepared::plain(Default::default()))
        .await
        .unwrap()
        .id;
    create(&pool, &block("cta", None)).await.unwrap();
    let pages = |caption: &str| {
        schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media"], "upload": {"collections": {"media": {"fields": [
                {"name": caption, "type": "text"},
                {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
            ]}}}}]}),
        )
    };
    let pages_id = create(&pool, &pages("caption")).await.unwrap().id;
    let node = |fields: Value| {
        json!({"body": {"type": "doc", "content": [{"type": "upload", "attrs": {
            "relationTo": "media", "value": file.to_string(), "fields": fields
        }}]}})
    };
    let row = "0199d5c4-0000-7000-8000-0000000000d1";
    let data = node(json!({"caption": "c", "layout": [{"id": row, "blockType": "cta", "t": "x"}]}));
    let page = documents::insert(
        &pool,
        pages_id,
        1,
        None,
        &Prepared::plain(data.as_object().unwrap().clone()),
    )
    .await
    .unwrap()
    .id;

    // The page's own rename, by the node's collection.
    let renames: Renames = [("body.@media.caption".to_owned(), "alt".to_owned())].into();
    apply(&pool, "pages", &pages("alt"), &renames, false, None)
        .await
        .unwrap();
    // A shared block's rename cascades into the node's fields that place it.
    let mut cta = block("cta", None);
    cta.fields[0].name = "u".into();
    let renames: Renames = [("t".to_owned(), "u".to_owned())].into();
    let (_, p) = apply(&pool, "cta", &cta, &renames, false, None)
        .await
        .unwrap();
    assert_eq!(p.collections["pages"].documents, 1);

    let doc = documents::get(&pool, pages_id, page, DocCopy::Published)
        .await
        .unwrap();
    assert_eq!(
        Value::Object(doc.data.0),
        node(json!({"alt": "c", "layout": [{"id": row, "blockType": "cta", "u": "x"}]}))
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn serving_cuts_off_long_statements_but_not_schema_changes(pool: PgPool) {
    let serving = tachyon_db::serving_pool(Duration::from_millis(20))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let Err(sqlx::Error::Database(e)) = sqlx::query("SELECT pg_sleep(1)").execute(&serving).await
    else {
        panic!("the statement ran to the end");
    };
    assert_eq!(e.code().as_deref(), Some("57014"), "{e}");

    // Enough documents that a unique index, the scan and the filter indexes each take
    // longer than the limit.
    let c = collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, $2, 'published',
                jsonb_build_object('title', repeat(md5(n::text), 8) || n)
         FROM generate_series(1, 40000) AS n",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(c.id)
    .execute(&pool)
    .await
    .unwrap();
    let unique =
        posts(json!([{"name": "title", "type": "text", "unique": true, "filterable": true}]));
    apply(&serving, "posts", &unique, &Renames::new(), true, None)
        .await
        .unwrap();
    tachyon_db::indexes::reconcile_indexes(&serving, c.id)
        .await
        .unwrap();
    let built: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE indexdef LIKE '%' || $1 || '%'")
            .bind(c.id.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(built, 3, "the unique index and both filter indexes");
}

/// Inserts a document into `collection` on a connection of its own that gives up after
/// half a second waiting for a lock.
async fn insert_quickly(pool: &PgPool, collection: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '500ms'")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         VALUES (gen_random_uuid(), $1, $2, 'published', '{}')",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(collection)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn building_unique_indexes_never_holds_up_other_collections(pool: PgPool) {
    let other = collections::create(&pool, &schema(json!({"slug": "other", "fields": []})))
        .await
        .unwrap()
        .id;
    let posts_id = collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap()
        .id;
    // A writer mid-transaction keeps any index build on `documents` waiting.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         VALUES (gen_random_uuid(), $1, $2, 'published', '{}')",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(other)
    .execute(&mut *writer)
    .await
    .unwrap();

    // A new collection's unique index, then an existing one's.
    let unique = || posts(json!([{"name": "title", "type": "text", "unique": true}]));
    let new = {
        let (pool, mut s) = (pool.clone(), unique());
        s.slug = "pages".into();
        tokio::spawn(async move { tachyon_db::schema_change::create(&pool, &s).await })
    };
    let changed = {
        let (pool, s) = (pool.clone(), unique());
        tokio::spawn(async move { apply(&pool, "posts", &s, &Renames::new(), true, None).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !new.is_finished() && !changed.is_finished(),
        "the builds are waiting"
    );
    insert_quickly(&pool, other).await.unwrap();
    insert_quickly(&pool, posts_id).await.unwrap();

    writer.commit().await.unwrap();
    new.await.unwrap().unwrap();
    changed.await.unwrap().unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_cut_short_leaves_no_index_behind(pool: PgPool) {
    collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    let count = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE indexname LIKE 'documents_uq_%'")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = count().await;
    // Refused after its index was built: duplicates need sorting out first.
    for title in ["a", "a"] {
        let doc = Prepared::plain(json!({"title": title}).as_object().unwrap().clone());
        let id = collections::get_by_slug(&pool, "posts").await.unwrap().id;
        documents::insert(&pool, id, 1, None, &doc).await.unwrap();
    }
    let unique = posts(json!([{"name": "title", "type": "text", "unique": true}]));
    let err = apply(&pool, "posts", &unique, &Renames::new(), true, None)
        .await
        .unwrap_err();
    assert!(matches!(err, ChangeError::Duplicates(_)), "{err:?}");
    assert_eq!(count().await, before, "the refused change's index is gone");

    // A new collection's, built for a create that never committed, goes at the next sweep.
    let ghost = Uuid::now_v7();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE UNIQUE INDEX documents_uq_ghost ON documents ((published->>'x')) \
         WHERE collection_id = '{ghost}'::uuid AND deleted_at IS NULL"
    )))
    .execute(&pool)
    .await
    .unwrap();
    tachyon_db::indexes::drop_orphans(&pool).await.unwrap();
    assert_eq!(count().await, before, "the orphan is gone");
}

/// Waits until no advisory lock is held in the test database, then answers whether the
/// stored `posts` schema and its indexes agree: a unique `title` exactly when the index is
/// there, valid.
async fn settled(pool: &PgPool) -> bool {
    for _ in 0..200 {
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory'
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if held == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let stored = collections::get_by_slug(pool, "posts").await.unwrap();
    let unique = stored.schema.data().iter().any(|f| f.unique);
    let indexes: Vec<bool> = sqlx::query_scalar(
        "SELECT i.indisvalid FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
         WHERE c.relname LIKE 'documents_uq_%'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    indexes == if unique { vec![true] } else { vec![] }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_whose_caller_gives_up_still_ends_cleanly(pool: PgPool) {
    collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    let other = collections::create(&pool, &schema(json!({"slug": "other", "fields": []})))
        .await
        .unwrap()
        .id;
    // Holds the index build up, so the caller gives up while it's under way.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         VALUES (gen_random_uuid(), $1, $2, 'published', '{}')",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(other)
    .execute(&mut *writer)
    .await
    .unwrap();
    let unique = posts(json!([{"name": "title", "type": "text", "unique": true}]));
    // Given up once its build waits on the writer, not after a set time: a change given
    // up before it takes its locks looks to `settled` like one already over.
    let building = async {
        for _ in 0..600 {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                   AND wait_event_type = 'Lock' AND query LIKE 'CREATE UNIQUE INDEX CONCURRENTLY%')",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the change's build never waited on the writer");
    };
    let none = Renames::new();
    tokio::select! {
        _ = apply(&pool, "posts", &unique, &none, true, None) => {
            panic!("the change should still be building")
        }
        () = building => {}
    }
    writer.commit().await.unwrap();
    assert!(
        settled(&pool).await,
        "an index the schema doesn't have, or the reverse"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn prebuilt_indexes_go_when_dropped_unkept(pool: PgPool) {
    collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    let unique = posts(json!([{"name": "title", "type": "text", "unique": true}]));
    let save = tachyon_db::schema_change::Save {
        slug: "posts",
        schema: &unique,
        renames: &Renames::new(),
        new: false,
        version: None,
        allow_skip_safe_fetch: true,
    };
    let built = tachyon_db::schema_change::prebuild(&pool, &[save])
        .await
        .unwrap();
    drop(built);
    assert!(settled(&pool).await, "the index outlived its change");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_reaching_more_collections_than_connections_completes(pool: PgPool) {
    let small = sqlx::postgres::PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let slugs = ["a", "b", "c", "d", "e"];
    for slug in slugs {
        collections::create(
            &small,
            &schema(json!({"slug": slug, "fields": [{"name": "t", "type": "text"}]})),
        )
        .await
        .unwrap();
    }
    let unique: Vec<CollectionSchema> = slugs
        .iter()
        .map(|slug| {
            schema(json!({"slug": slug, "fields": [{"name": "t", "type": "text", "unique": true}]}))
        })
        .collect();
    let renames = Renames::new();
    let saves: Vec<tachyon_db::schema_change::Save> = unique
        .iter()
        .map(|s| tachyon_db::schema_change::Save {
            slug: &s.slug,
            schema: s,
            renames: &renames,
            new: false,
            version: None,
            allow_skip_safe_fetch: true,
        })
        .collect();
    tachyon_db::schema_change::apply_all(&small, &saves, true)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_collection_is_unique_from_its_first_write(pool: PgPool) {
    let c = tachyon_db::schema_change::create(
        &pool,
        &posts(json!([{"name": "slug", "type": "text", "unique": true}])),
    )
    .await
    .unwrap();
    // No reconcile has run: another server may take writes before this one's does.
    let doc = Prepared::plain(json!({"slug": "a"}).as_object().unwrap().clone());
    documents::insert(&pool, c.id, 1, None, &doc).await.unwrap();
    let err = documents::insert(&pool, c.id, 1, None, &doc)
        .await
        .unwrap_err();
    assert!(
        matches!(err, tachyon_db::DbError::UniqueViolation(_)),
        "{err:?}"
    );
}

/// `pool`'s database through a proxy that, once `cut` is set, passes the next `COMMIT` on
/// but never its answer, and hangs up: the change commits, and its caller sees it fail.
async fn cutting_pool(pool: &PgPool, cut: Arc<AtomicBool>) -> PgPool {
    let upstream = pool.connect_options();
    let upstream = format!("{}:{}", upstream.get_host(), upstream.get_port());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let Ok(mut server) = tokio::net::TcpStream::connect(&upstream).await else {
                continue;
            };
            let cut = cut.clone();
            tokio::spawn(async move {
                let (mut up, mut down) = ([0u8; 8192], [0u8; 8192]);
                loop {
                    tokio::select! {
                        n = client.read(&mut up) => {
                            let Ok(n @ 1..) = n else { return };
                            if server.write_all(&up[..n]).await.is_err() {
                                return;
                            }
                            let commit = up[..n].windows(7).any(|w| w == b"COMMIT\0");
                            if commit && cut.swap(false, Ordering::SeqCst) {
                                // Postgres has committed once it answers; the answer is lost.
                                let _ = server.read(&mut down).await;
                                return;
                            }
                        }
                        n = server.read(&mut down) => {
                            let Ok(n @ 1..) = n else { return };
                            if client.write_all(&down[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(
            pool.connect_options()
                .as_ref()
                .clone()
                .host("127.0.0.1")
                .port(port),
        )
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_whose_commit_answer_is_lost_keeps_its_indexes_if_it_committed(pool: PgPool) {
    collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    let cut = Arc::new(AtomicBool::new(false));
    let cutting = cutting_pool(&pool, cut.clone()).await;
    let unique = posts(json!([{"name": "title", "type": "text", "unique": true}]));
    cut.store(true, Ordering::SeqCst);
    let result = apply(&cutting, "posts", &unique, &Renames::new(), true, None).await;
    assert!(result.is_err(), "the commit's answer never came");
    assert!(!cut.load(Ordering::SeqCst), "the commit went through");
    let stored = collections::get_by_slug(&pool, "posts").await.unwrap();
    assert!(stored.schema.data()[0].unique, "it committed all the same");
    assert!(
        settled(&pool).await,
        "an index the schema doesn't have, or the reverse"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_whose_index_is_dropped_before_it_commits_is_refused(pool: PgPool) {
    let field = |unique: bool| json!([{"name": "t", "type": "text", "unique": unique}]);
    let make = |slug: &str, fields: Value| schema(json!({"slug": slug, "fields": fields}));
    let a = collections::create(&pool, &make("a", field(false)))
        .await
        .unwrap()
        .id;
    let b = collections::create(&pool, &make("b", field(false)))
        .await
        .unwrap()
        .id;
    let doc = Prepared::plain(json!({"t": "x"}).as_object().unwrap().clone());
    let held = documents::insert(&pool, b, 1, None, &doc).await.unwrap().id;
    // Holds `b`'s rewrite up once `a`'s part is done: a row lock, which no index build waits
    // for.
    let mut locker = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM documents WHERE id = $1 FOR UPDATE")
        .bind(held)
        .execute(&mut *locker)
        .await
        .unwrap();
    let (unique_a, renamed_b) = (
        make("a", field(true)),
        make("b", json!([{"name": "u", "type": "text"}])),
    );
    let change = {
        let pool = pool.clone();
        tokio::spawn(async move {
            let renames: Renames = [("t".to_owned(), "u".to_owned())].into_iter().collect();
            let none = Renames::new();
            let saves = [
                tachyon_db::schema_change::Save {
                    slug: "a",
                    schema: &unique_a,
                    renames: &none,
                    new: false,
                    version: None,
                    allow_skip_safe_fetch: true,
                },
                tachyon_db::schema_change::Save {
                    slug: "b",
                    schema: &renamed_b,
                    renames: &renames,
                    new: false,
                    version: None,
                    allow_skip_safe_fetch: true,
                },
            ];
            tachyon_db::schema_change::apply_all(&pool, &saves, true).await
        })
    };
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
               AND wait_event_type = 'Lock' AND query LIKE 'UPDATE documents%')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // As another server's reconcile would once the change's session, and its locks, died.
    let index: String = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE indexname LIKE 'documents_uq_%'
           AND indexdef LIKE '%' || $1 || '%'",
    )
    .bind(a.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    let dropping = {
        let pool = pool.clone();
        let sql = format!("DROP INDEX CONCURRENTLY \"{index}\"");
        tokio::spawn(async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await })
    };
    for _ in 0..200 {
        let valid: Option<bool> = sqlx::query_scalar(
            "SELECT i.indisvalid FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
             WHERE c.relname = $1",
        )
        .bind(&index)
        .fetch_optional(&pool)
        .await
        .unwrap();
        if valid != Some(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    locker.commit().await.unwrap();
    let result = change.await.unwrap();
    dropping.await.unwrap().unwrap();
    let err = result.expect_err("committed with its unique index gone");
    assert!(
        matches!(&err, ChangeError::Db(tachyon_db::DbError::Refused(m)) if m.contains("`a`")),
        "{err:?}"
    );
    let stored = collections::get_by_slug(&pool, "a").await.unwrap();
    assert!(!stored.schema.data()[0].unique, "the change rolled back");
}

/// Each part of the count `schema_change::inline` makes reads an index, so it stops at its
/// limit however big the tables are.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn deciding_where_a_change_runs_counts_by_index(pool: PgPool) {
    // As a server has them once it's started.
    tachyon_db::indexes::ensure_time_indexes(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(
        r#"EXPLAIN SELECT (SELECT count(*) FROM (SELECT 1 FROM documents
                   WHERE tenant_id = $1 AND collection_id = ANY($2) AND deleted_at IS NULL
                   LIMIT $3) d)
                + (SELECT count(*) FROM (SELECT 1 FROM documents
                   WHERE tenant_id = $1 AND collection_id = ANY($2) AND deleted_at IS NOT NULL
                   LIMIT $3) t)
                + (SELECT count(*) FROM (SELECT 1 FROM versions
                   WHERE tenant_id = $1 AND collection_id = ANY($2) LIMIT $3) v)"#,
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(vec![Uuid::now_v7()])
    .bind(2_001_i64)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let plan = plan.join("\n");
    for index in ["documents_trash", "versions_collection"] {
        assert!(plan.contains(index), "{plan}");
    }
    // Live documents: any index led by the tenant and collection will do.
    let mut live = ["documents_live"]
        .into_iter()
        .chain(tachyon_db::indexes::TIME_INDEXES.map(|(name, _)| name));
    assert!(live.any(|i| plan.contains(i)), "{plan}");
}

/// Renaming a target's field and the filter naming it, in one change of two schemas: the
/// stored targets still hold the old name, and the filter is run as they name it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filter_follows_its_targets_renames_in_the_same_change(pool: PgPool) {
    use tachyon_db::schema_change::{Save, apply_all, preview_all};
    let tags =
        |name: &str| schema(json!({"slug": "tags", "fields": [{"name": name, "type": "text"}]}));
    let posts_with = |name: &str| {
        posts(
            json!([{"name": "tag", "type": "relationship", "relationTo": "tags",
                      "filterOptions": {name: {"equals": "live"}}}]),
        )
    };
    let tags_id = collections::create(&pool, &tags("state")).await.unwrap().id;
    let posts_id = collections::create(&pool, &posts_with("state"))
        .await
        .unwrap()
        .id;
    for state in ["live", "off"] {
        let data = json!({"state": state}).as_object().unwrap().clone();
        let tag = documents::insert(&pool, tags_id, 1, None, &Prepared::plain(data))
            .await
            .unwrap()
            .id;
        let data = json!({"tag": tag.to_string()}).as_object().unwrap().clone();
        let relations = vec![Relation {
            path: "tag".into(),
            at: "tag".into(),
            field: "tag".into(),
            collection_id: tags_id,
            id: tag,
        }];
        let prepared = Prepared {
            data,
            relations,
            file: FileChange::Keep,
        };
        documents::insert(&pool, posts_id, 1, None, &prepared)
            .await
            .unwrap();
    }
    let (new_tags, new_posts) = (tags("phase"), posts_with("phase"));
    let renames: Renames = [("state".to_owned(), "phase".to_owned())].into();
    let none = Renames::new();
    let saves = [
        Save {
            slug: "tags",
            schema: &new_tags,
            renames: &renames,
            new: false,
            version: None,
            allow_skip_safe_fetch: true,
        },
        Save {
            slug: "posts",
            schema: &new_posts,
            renames: &none,
            new: false,
            version: None,
            allow_skip_safe_fetch: true,
        },
    ];
    let out = preview_all(&pool, &saves).await.unwrap();
    let posts = &out[1].preview;
    // Only the post linking the `off` tag; the `live` one fits under its new name.
    assert_eq!((posts.documents, posts.invalid), (2, 1), "{posts:?}");
    assert_eq!(posts.examples[0].errors[0].path, "tag");
    assert!(matches!(
        apply_all(&pool, &saves, false).await,
        Err(ChangeError::NeedsConfirmation(_))
    ));
    apply_all(&pool, &saves, true).await.unwrap();
}

/// A collection `slug` with `fields`, holding one published document per value of `docs`.
async fn holding(pool: &PgPool, slug: &str, fields: Value, docs: &[Value]) {
    let id = collections::create(pool, &schema(json!({"slug": slug, "fields": fields})))
        .await
        .unwrap()
        .id;
    for d in docs {
        documents::insert(
            pool,
            id,
            1,
            None,
            &Prepared::plain(d.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_documents_with_a_value_at_a_removed_field(pool: PgPool) {
    let docs = [
        json!({"title": "a", "subtitle": "s"}),
        json!({"title": "b", "subtitle": "t"}),
        json!({"title": "c", "subtitle": "u"}),
        json!({"title": "d", "subtitle": ""}),
        json!({"title": "e"}),
    ];
    let fields = json!([{"name": "title", "type": "text"}, {"name": "subtitle", "type": "text"}]);
    holding(&pool, "posts", fields, &docs).await;
    let new = posts(json!([{"name": "title", "type": "text"}]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["subtitle"], 3);
    assert_eq!(serde_json::to_value(&p).unwrap()["holding"]["subtitle"], 3);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_nested_path(pool: PgPool) {
    let seo = |fields: Value| json!([{"name": "seo", "type": "group", "fields": fields}]);
    let docs = [
        json!({"seo": {"title": "a", "note": "n"}}),
        json!({"seo": {"title": "b"}}),
        json!({"seo": {"note": "n"}}),
    ];
    let both = seo(json!([{"name": "title", "type": "text"}, {"name": "note", "type": "text"}]));
    holding(&pool, "posts", both, &docs).await;
    let new = posts(seo(json!([{"name": "note", "type": "text"}])));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["seo.title"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_an_array_childs_documents_once(pool: PgPool) {
    let items = |fields: Value| json!([{"name": "items", "type": "array", "fields": fields}]);
    let docs = [
        json!({"items": [{"label": "a", "n": 1}, {"label": "b"}]}),
        json!({"items": [{"label": "c"}]}),
        json!({"items": [{"n": 2}]}),
    ];
    let both = items(json!([{"name": "label", "type": "text"}, {"name": "n", "type": "number"}]));
    holding(&pool, "posts", both, &docs).await;
    let new = posts(items(json!([{"name": "n", "type": "number"}])));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["items.label"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_removed_block_type(pool: PgPool) {
    let hero = json!({"slug": "hero", "fields": [{"name": "heading", "type": "text"}]});
    let text = json!({"slug": "text", "fields": [{"name": "body", "type": "text"}]});
    let layout = |blocks: Value| json!([{"name": "layout", "type": "blocks", "blocks": blocks}]);
    let docs = [
        json!({"layout": [{"blockType": "hero", "heading": "h"}, {"blockType": "text", "body": "b"}]}),
        json!({"layout": [{"blockType": "text", "body": "b"}]}),
        json!({"layout": [{"blockType": "hero"}, {"blockType": "hero", "heading": "h"}]}),
    ];
    holding(&pool, "posts", layout(json!([hero, text.clone()])), &docs).await;
    let new = posts(layout(json!([text])));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["layout.hero"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_only_values_that_dont_fit_a_new_type(pool: PgPool) {
    // Two of five values fit a number field, three don't. A text field validates its
    // values, so stored numbers come from data written around it (an import, an older
    // schema); `documents::insert` stores them as given. A numeric string like "42" isn't
    // a number to validation, so it would count as lost.
    let docs = [
        json!({"rating": 3}),
        json!({"rating": 7}),
        json!({"rating": "three"}),
        json!({"rating": "x"}),
        json!({"rating": "high"}),
        json!({}),
    ];
    holding(
        &pool,
        "posts",
        json!([{"name": "rating", "type": "text"}]),
        &docs,
    )
    .await;
    let new = posts(json!([{"name": "rating", "type": "number"}]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["rating"], 3);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_has_many_switch(pool: PgPool) {
    let docs = [
        json!({"tags": "a"}),
        json!({"tags": "b"}),
        json!({"tags": ""}),
        json!({}),
    ];
    holding(
        &pool,
        "posts",
        json!([{"name": "tags", "type": "text"}]),
        &docs,
    )
    .await;
    // Renamed as well: the change names the new path, the documents the old one.
    let new = posts(json!([{"name": "labels", "type": "text", "hasMany": true}]));
    let renames: Renames = [("tags".to_owned(), "labels".to_owned())].into();
    let p = preview(&pool, "posts", &new, &renames, None).await.unwrap();
    assert_eq!(p.holding["labels"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_links_a_retarget_clears(pool: PgPool) {
    let s = seed(&pool).await;
    collections::create(
        &pool,
        &schema(json!({"slug": "tags", "fields": [{"name": "name", "type": "text"}]})),
    )
    .await
    .unwrap();
    let editor = json!({"name": "editor", "type": "relationship", "relationTo": "authors"});
    let mut old = collections::get_by_slug(&pool, "posts")
        .await
        .unwrap()
        .schema
        .0;
    old.fields
        .push(serde_json::from_value(editor.clone()).unwrap());
    apply(&pool, "posts", &old, &Renames::new(), false, None)
        .await
        .unwrap();
    let ann = s.ann.to_string();
    for d in [
        json!({"editor": ann}),
        json!({"author": ann, "editor": ann}),
    ] {
        documents::insert(
            &pool,
            s.posts,
            2,
            None,
            &Prepared::plain(d.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    }
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "tags"},
        {"name": "summary", "type": "textarea"},
        {"name": "editor", "type": "relationship", "relationTo": ["tags", "posts"]}
    ]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!((p.holding["author"], p.holding["editor"]), (2, 2));
    assert_eq!(p.cleared, 3);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_is_per_reaching_schema_for_a_shared_block(pool: PgPool) {
    let cta = |fields: Value| schema(json!({"slug": "cta", "kind": "block", "fields": fields}));
    let text = json!([{"name": "text", "type": "text"}, {"name": "u", "type": "text"}]);
    tachyon_db::schema_change::create(&pool, &cta(text))
        .await
        .unwrap();
    let layout = json!([{"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}]);
    let row = |text: &str| json!({"layout": [{"blockType": "cta", "text": text}]});
    holding(
        &pool,
        "pages",
        layout.clone(),
        &[row("a"), row("b"), row("")],
    )
    .await;
    holding(&pool, "landing", layout, &[row("c")]).await;
    let p = preview(
        &pool,
        "cta",
        &cta(json!([{"name": "u", "type": "text"}])),
        &Renames::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(p.collections["pages"].holding["layout.cta.text"], 2);
    assert_eq!(p.collections["landing"].holding["layout.cta.text"], 1);
    assert!(p.holding.is_empty(), "{:?}", p.holding);
}

/// The version check reads the stored row under the change's lock, so a save that commits
/// while this one waits for the lock still makes it stale. Checked before the lock, both
/// would go through and the second would silently overwrite the first.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_save_committed_while_one_waits_for_the_lock_makes_it_stale(pool: PgPool) {
    collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
        .await
        .unwrap();
    // Stands in for another save: it holds the lock every schema save takes.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(7311002)")
        .execute(&mut *other)
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let pool = pool.clone();
        async move {
            let new =
                posts(json!([{"name": "title", "type": "text"}, {"name": "body", "type": "text"}]));
            apply(&pool, "posts", &new, &Renames::new(), false, Some(1)).await
        }
    });
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
               AND objid = 7311002
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the save never waited for the lock");
    assert!(!waiting.is_finished(), "the save didn't wait for the lock");
    sqlx::query("UPDATE collections SET schema_version = schema_version + 1 WHERE slug = 'posts'")
        .execute(&mut *other)
        .await
        .unwrap();
    other.commit().await.unwrap();
    let err = waiting.await.unwrap().unwrap_err();
    assert!(
        matches!(&err, ChangeError::Stale { label } if label == "Posts"),
        "{err:?}"
    );
    let stored = collections::get_by_slug(&pool, "posts").await.unwrap();
    assert_eq!((stored.schema_version, stored.schema.fields.len()), (2, 1));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_field_turned_into_a_join(pool: PgPool) {
    let docs = [json!({"x": "a"}), json!({"x": "b"}), json!({})];
    let fields = json!([{"name": "name", "type": "text"}, {"name": "x", "type": "text"}]);
    holding(&pool, "authors", fields, &docs).await;
    holding(
        &pool,
        "posts",
        json!([{"name": "author", "type": "relationship", "relationTo": "authors"}]),
        &[],
    )
    .await;
    let new = schema(json!({"slug": "authors", "fields": [
        {"name": "name", "type": "text"},
        {"name": "x", "type": "join", "collection": "posts", "on": "author"}
    ]}));
    let p = preview(&pool, "authors", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["x"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_field_turned_virtual(pool: PgPool) {
    holding(
        &pool,
        "authors",
        json!([{"name": "name", "type": "text"}]),
        &[],
    )
    .await;
    let fields = json!([
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "x", "type": "text"}
    ]);
    holding(&pool, "posts", fields, &[json!({"x": "a"}), json!({})]).await;
    let new = posts(json!([
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "x", "type": "text", "virtual": "author.name"}
    ]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!(p.holding["x"], 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_drafts(pool: PgPool) {
    let docs = [
        json!({"title": "draft only", "subtitle": "s", "rating": "high"}),
        json!({"title": "draft differs", "rating": 1}),
        json!({"title": "same", "subtitle": "s", "rating": 2}),
    ];
    let fields = json!([
        {"name": "title", "type": "text"},
        {"name": "subtitle", "type": "text"},
        {"name": "rating", "type": "text"}
    ]);
    holding(&pool, "posts", fields, &docs).await;
    sqlx::query(
        "UPDATE documents SET draft = published, published = NULL
         WHERE published->>'title' = 'draft only'",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Only the draft holds a subtitle, and a rating a number field refuses.
    sqlx::query(
        r#"UPDATE documents SET draft = '{"title": "draft differs", "subtitle": "d", "rating": "low"}'
         WHERE published->>'title' = 'draft differs'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE documents SET draft = published WHERE published->>'title' = 'same'")
        .execute(&pool)
        .await
        .unwrap();
    let new = posts(json!([
        {"name": "title", "type": "text"},
        {"name": "rating", "type": "number"}
    ]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!((p.holding["subtitle"], p.holding["rating"]), (3, 2));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_retyped_field_past_the_error_cap(pool: PgPool) {
    let rows: Vec<Value> = (0..1001).map(|_| json!({"n": "x"})).collect();
    let items = |kind: &str| json!({"name": "items", "type": "array", "fields": [{"name": "n", "type": kind}]});
    let fields = json!([items("text"), {"name": "rating", "type": "text"}]);
    holding(
        &pool,
        "posts",
        fields,
        &[json!({"items": rows, "rating": "high"})],
    )
    .await;
    let new = posts(json!([items("number"), {"name": "rating", "type": "number"}]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!((p.holding["items.n"], p.holding["rating"]), (1, 1));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_ignores_empty_groups_and_rich_text(pool: PgPool) {
    let docs = [
        json!({"seo": {}}),
        json!({"seo": {"title": null}}),
        json!({"body": {"type": "doc", "content": [{"type": "paragraph"}]}}),
    ];
    let fields = json!([
        {"name": "title", "type": "text"},
        {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]},
        {"name": "body", "type": "richText"}
    ]);
    holding(&pool, "posts", fields, &docs).await;
    let new = posts(json!([{"name": "title", "type": "text"}]));
    let p = preview(&pool, "posts", &new, &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!((p.holding["seo"], p.holding["body"]), (0, 0));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_adds_up_changes_that_name_one_path(pool: PgPool) {
    let docs = [
        json!({"x": "a"}),
        json!({"y": "b"}),
        json!({"x": "a", "y": "c"}),
    ];
    let fields = json!([{"name": "x", "type": "text"}, {"name": "y", "type": "text"}]);
    holding(&pool, "posts", fields, &docs).await;
    // `x` is removed, and `y` takes its name as a number.
    let new = posts(json!([{"name": "x", "type": "number"}]));
    let renames: Renames = [("y".to_owned(), "x".to_owned())].into();
    let p = preview(&pool, "posts", &new, &renames, None).await.unwrap();
    assert_eq!(p.holding["x"], 4);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_retyped_block_field(pool: PgPool) {
    let layout = |kind: &str| {
        json!([{"name": "layout", "type": "blocks", "blocks": [
            {"slug": "hero", "fields": [{"name": "heading", "type": kind}]},
            {"slug": "text", "fields": [{"name": "heading", "type": "text"}]}
        ]}])
    };
    let docs = [
        json!({"layout": [{"blockType": "hero", "heading": "a"}]}),
        json!({"layout": [{"blockType": "hero", "heading": 5}]}),
        json!({"layout": [{"blockType": "text", "heading": "b"}]}),
    ];
    holding(&pool, "posts", layout("text"), &docs).await;
    let p = preview(
        &pool,
        "posts",
        &posts(layout("number")),
        &Renames::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(p.holding["layout.hero.heading"], 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn holding_counts_a_nested_retarget(pool: PgPool) {
    for slug in ["authors", "tags"] {
        holding(&pool, slug, json!([{"name": "name", "type": "text"}]), &[]).await;
    }
    let items = |to: &str| {
        json!([{"name": "items", "type": "array", "fields": [
            {"name": "author", "type": "relationship", "relationTo": to}
        ]}])
    };
    let id = Uuid::now_v7().to_string();
    let docs = [
        json!({"items": [{"author": id}, {"author": id}]}),
        json!({"items": [{"author": id}]}),
        json!({"items": [{}]}),
    ];
    holding(&pool, "posts", items("authors"), &docs).await;
    let p = preview(&pool, "posts", &posts(items("tags")), &Renames::new(), None)
        .await
        .unwrap();
    assert_eq!((p.holding["items.author"], p.cleared), (2, 2));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_losing_a_link_counts_as_cleared(pool: PgPool) {
    for slug in ["authors", "tags"] {
        holding(&pool, slug, json!([{"name": "name", "type": "text"}]), &[]).await;
    }
    let author = |to: &str| json!([{"name": "author", "type": "relationship", "relationTo": to}]);
    let id = Uuid::now_v7().to_string();
    holding(&pool, "posts", author("authors"), &[json!({"author": id})]).await;
    sqlx::query("UPDATE documents SET draft = published, published = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let p = preview(
        &pool,
        "posts",
        &posts(author("tags")),
        &Renames::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!((p.holding["author"], p.cleared), (1, 1));
}

/// Runs `save` while another transaction holds the schema lock, waits until `save` waits
/// for it, then runs `sql` in that transaction and commits, and returns what `save` did.
async fn behind_the_lock<T: Send + 'static>(
    pool: &PgPool,
    sql: &'static str,
    save: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(7311002)")
        .execute(&mut *other)
        .await
        .unwrap();
    let waiting = tokio::spawn(save);
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
               AND objid = 7311002
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the save never waited for the lock");
    assert!(!waiting.is_finished(), "the save didn't wait for the lock");
    sqlx::query(sql).execute(&mut *other).await.unwrap();
    other.commit().await.unwrap();
    waiting.await.unwrap()
}

/// Stands in for a delete committing while a save naming the collection waits for the lock.
const DROP_AUTHORS: &str = "DELETE FROM collections WHERE slug = 'authors'";

fn authors() -> CollectionSchema {
    schema(json!({"slug": "authors", "fields": [
        {"name": "name", "type": "text"},
        {"name": "post", "type": "relationship", "relationTo": "posts"}
    ]}))
}

/// A save checks its links from a cache, before the lock; a delete committed meanwhile
/// must still refuse it, or it'd be stored naming a collection that's gone.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_naming_a_collection_deleted_meanwhile_is_refused(pool: PgPool) {
    collections::create(&pool, &posts(json!([]))).await.unwrap();
    collections::create(&pool, &authors()).await.unwrap();
    for fields in [
        json!([{"name": "author", "type": "relationship", "relationTo": "authors"}]),
        json!([{"name": "authors", "type": "join", "collection": "authors", "on": "post"}]),
    ] {
        // Both ways in: the system's own creates, and the API's schema change.
        for through_change in [false, true] {
            let p = pool.clone();
            let new = schema(json!({"slug": "pages", "fields": fields}));
            let err = behind_the_lock(&pool, DROP_AUTHORS, async move {
                match through_change {
                    false => collections::create(&p, &new)
                        .await
                        .map(drop)
                        .map_err(|e| format!("{e:?}")),
                    true => tachyon_db::schema_change::create(&p, &new)
                        .await
                        .map(drop)
                        .map_err(|e| format!("{e:?}")),
                }
            })
            .await
            .unwrap_err();
            assert!(err.contains("authors"), "{fields} {through_change}: {err}");
            assert!(collections::get_by_slug(&pool, "pages").await.is_err());
            collections::create(&pool, &authors()).await.unwrap();
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_naming_a_collection_deleted_meanwhile_is_refused(pool: PgPool) {
    collections::create(&pool, &posts(json!([]))).await.unwrap();
    collections::create(&pool, &authors()).await.unwrap();
    for fields in [
        json!([{"name": "author", "type": "relationship", "relationTo": "authors"}]),
        json!([{"name": "authors", "type": "join", "collection": "authors", "on": "post"}]),
    ] {
        let p = pool.clone();
        let new = posts(fields.clone());
        let err = behind_the_lock(&pool, DROP_AUTHORS, async move {
            apply(&p, "posts", &new, &Renames::new(), false, None).await
        })
        .await
        .unwrap_err();
        assert!(matches!(err, ChangeError::Invalid(_)), "{fields}: {err:?}");
        let stored = collections::get_by_slug(&pool, "posts").await.unwrap();
        assert!(stored.schema.fields.is_empty(), "{fields}");
        collections::create(&pool, &authors()).await.unwrap();
    }
}

/// The delete reads every schema under the lock, so one naming it saved while the delete
/// waited still refuses it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_waiting_behind_a_save_naming_it_is_refused(pool: PgPool) {
    collections::create(&pool, &posts(json!([]))).await.unwrap();
    collections::create(&pool, &authors()).await.unwrap();
    let p = pool.clone();
    let err = behind_the_lock(
        &pool,
        r#"UPDATE collections SET schema = jsonb_set(schema, '{fields}',
               '[{"name": "author", "type": "relationship", "relationTo": "authors"}]')
           WHERE slug = 'posts'"#,
        async move { collections::delete_collection(&p, "authors", None, true).await },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, collections::DeleteError::Referenced(r) if r.len() == 1 && r[0].slug == "posts"),
        "{err:?}"
    );
    assert!(collections::get_by_slug(&pool, "authors").await.is_ok());
}

/// A file stored for a collection while its delete waits for the row goes with it, not
/// leaving the delete to fail on the file's foreign key.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_stored_while_a_delete_waits_goes_with_it(pool: PgPool) {
    let c = collections::create(&pool, &posts(json!([]))).await.unwrap();
    let mut other = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                            filesize, names, state)
         VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000001', $1, 'default',
                 'posts/x/a.png', 'a.png', 'image/png', 1, '{a.png}', 'pending')",
    )
    .bind(c.id)
    .execute(&mut *other)
    .await
    .unwrap();
    let p = pool.clone();
    let deleting =
        tokio::spawn(async move { collections::delete_collection(&p, "posts", None, true).await });
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE NOT l.granted AND l.locktype IN ('transactionid', 'tuple')
               AND a.datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the delete never waited for the file's write");
    other.commit().await.unwrap();
    deleting.await.unwrap().unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM files WHERE collection_id = $1")
        .bind(c.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND payload -> 'keys' ? 'posts/x/a.png'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(queued, 1);
}

/// A folder's save takes the folders collection's row (`FOR KEY SHARE`), then its document.
/// A delete takes the row first too, before rewriting any folder, so the two can't deadlock.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_locks_the_folders_row_before_any_folder(pool: PgPool) {
    let folders = tachyon_db::folders::ensure_folders_collection(&pool)
        .await
        .unwrap()
        .unwrap();
    collections::create(&pool, &posts(json!([]))).await.unwrap();
    let folder = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO documents (id, tenant_id, collection_id, status, published)
           VALUES ($1, '00000000-0000-0000-0000-000000000001', $2, 'published',
                   '{"name": "F", "collections": ["posts"]}')"#,
    )
    .bind(folder)
    .bind(folders.id)
    .execute(&pool)
    .await
    .unwrap();
    // Stands in for a folder's save, part way: it holds the collection row's key, and
    // locks its document next.
    let mut save = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM collections WHERE id = $1 FOR KEY SHARE")
        .bind(folders.id)
        .execute(&mut *save)
        .await
        .unwrap();
    let p = pool.clone();
    let deleting =
        tokio::spawn(async move { collections::delete_collection(&p, "posts", None, true).await });
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE NOT l.granted AND l.locktype IN ('transactionid', 'tuple')
               AND a.datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the delete never waited for the folders row");
    // The save goes on to lock its folder: the delete holds none of them while it waits.
    sqlx::query("SELECT 1 FROM documents WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(folder)
        .execute(&mut *save)
        .await
        .expect("the delete holds a folder while it waits for the folders row");
    save.commit().await.unwrap();
    deleting.await.unwrap().unwrap();
    let listed: Option<Value> =
        sqlx::query_scalar("SELECT published -> 'collections' FROM documents WHERE id = $1")
            .bind(folder)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(listed, None);
}

/// A folder's delete moving its contents takes the folders tree lock, then each item's
/// collection row. A collection's delete takes the tree lock before its own row, so the two
/// can't each hold what the other waits for.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_takes_the_folders_tree_before_its_row(pool: PgPool) {
    let folders = tachyon_db::folders::ensure_folders_collection(&pool)
        .await
        .unwrap()
        .unwrap();
    let posts = collections::create(&pool, &posts(json!([]))).await.unwrap();
    // Stands in for a folder's delete, part way: the tree, and the folders row's key.
    let mut moving = pool.begin().await.unwrap();
    tachyon_db::folders::lock_tree_in(&mut moving)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM collections WHERE id = $1 FOR KEY SHARE")
        .bind(folders.id)
        .execute(&mut *moving)
        .await
        .unwrap();
    let p = pool.clone();
    let deleting =
        tokio::spawn(async move { collections::delete_collection(&p, "posts", None, true).await });
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE NOT l.granted AND a.datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the delete never waited");
    // The move goes on to an item of posts: the delete holds its row nowhere yet.
    sqlx::query("SELECT 1 FROM collections WHERE id = $1 FOR KEY SHARE NOWAIT")
        .bind(posts.id)
        .execute(&mut *moving)
        .await
        .expect("the delete holds its row while it waits for the folders");
    moving.commit().await.unwrap();
    deleting.await.unwrap().unwrap();
    assert!(collections::get_by_slug(&pool, "posts").await.is_err());
}

/// Without the host's consent, a change may keep the `skipSafeFetch` its locked stored row
/// holds, but not set a new one or change it, and a create's is always new. Compared with
/// the row, not a cache: a value cleared meanwhile can't come back as "unchanged".
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_skip_safe_fetch_is_refused_against_the_stored_row(pool: PgPool) {
    use tachyon_core::SchemaError;
    use tachyon_db::schema_change::{Save, apply_all};
    let media = |skip: Value| {
        schema(json!({"slug": "media", "upload": {"skipSafeFetch": skip}, "fields": []}))
    };
    let none = Renames::new();
    let change = async |s: &CollectionSchema, new: bool| {
        let save = Save {
            slug: "media",
            schema: s,
            renames: &none,
            new,
            version: None,
            allow_skip_safe_fetch: false,
        };
        apply_all(&pool, &[save], true).await
    };
    let refused = |r: Result<_, ChangeError>| match r {
        Err(ChangeError::Invalid(SchemaError::At { path, message })) => {
            assert_eq!(path, "upload.skipSafeFetch");
            assert_eq!(message, tachyon_core::uploads::SKIP_REFUSED);
        }
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("applied"),
    };
    refused(change(&media(json!(true)), true).await);
    change(&media(json!(false)), true).await.unwrap();
    let list = json!([{"hostname": "localhost"}]);
    refused(change(&media(json!(true)), false).await);
    refused(change(&media(list.clone()), false).await);
    // Stored by a server that allows it: unchanged passes, changed doesn't.
    let on = media(json!(true));
    let allowed = Save {
        slug: "media",
        schema: &on,
        renames: &none,
        new: false,
        version: None,
        allow_skip_safe_fetch: true,
    };
    apply_all(&pool, &[allowed], true).await.unwrap();
    change(&media(json!(true)), false).await.unwrap();
    refused(change(&media(list), false).await);
    // Cleared, the old value is new again.
    change(&media(json!([])), false).await.unwrap();
    refused(change(&media(json!(true)), false).await);
}
