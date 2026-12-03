mod common;

use argon2::password_hash::PasswordHasher;
use argon2::{Algorithm, Argon2, Params, Version};
use axum::Router;
use common::{ADMIN, PASSWORD, Res, send, signed_in};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::{DEFAULT_TENANT, MIGRATOR};
use uuid::Uuid;

/// The last migration v0.2.0 shipped; everything after it runs on a filled database.
const V0_2_0: i64 = 20261020000000;

/// Every table v0.2.0 holds content in.
const TABLES: [&str; 6] = [
    "tenants",
    "roles",
    "collections",
    "documents",
    "relations",
    "accounts",
];

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// Every row of every table, minus columns the upgrade adds, in a stable order.
async fn snapshot(pool: &PgPool) -> Value {
    let mut all = serde_json::Map::new();
    for table in TABLES {
        let rows: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT coalesce(jsonb_agg(to_jsonb(t) - 'copy' - 'published_updated_at' - 'published_file' - 'draft_file'
                 - 'failed_logins' - 'first_failure_at' - 'locked_until' - 'builtin' ORDER BY to_jsonb(t)::text), '[]')
             FROM {table} t"
        )))
        .fetch_one(pool)
        .await
        .unwrap();
        all.insert(table.to_owned(), rows);
    }
    Value::Object(all)
}

async fn insert_collection(pool: &PgPool, schema: Value) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO collections (id, tenant_id, slug, kind, schema) VALUES ($1, $2, $3, 'collection', $4)")
        .bind(id)
        .bind(DEFAULT_TENANT)
        .bind(schema["slug"].as_str().unwrap())
        .bind(&schema)
        .execute(pool)
        .await
        .unwrap();
    id
}

/// A published document, as v0.2.0 wrote one: no draft copy, ever.
async fn insert_doc(pool: &PgPool, collection: Uuid, data: Value, trashed: bool) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published, published_at, deleted_at)
         VALUES ($1, $2, $3, 'published', $4, now(), CASE WHEN $5 THEN now() END)",
    )
    .bind(id)
    .bind(DEFAULT_TENANT)
    .bind(collection)
    .bind(data)
    .bind(trashed)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn link(pool: &PgPool, from: Uuid, path: &str, to: Uuid) {
    sqlx::query(
        "INSERT INTO relations (tenant_id, from_doc, field_path, to_doc) VALUES ($1, $2, $3, $4)",
    )
    .bind(DEFAULT_TENANT)
    .bind(from)
    .bind(path)
    .bind(to)
    .execute(pool)
    .await
    .unwrap();
}

struct Seed {
    authors: Uuid,
    ann: Uuid,
    hello: Uuid,
    gone: Uuid,
}

/// What a v0.2.0 site holds: an Admin, authors, and posts linking to them, one in trash.
async fn seed(pool: &PgPool) -> Seed {
    let users = insert_collection(
        pool,
        json!({"slug": "users", "fields": [{"name": "name", "type": "text", "required": true}]}),
    )
    .await;
    let ada = insert_doc(pool, users, json!({"name": "Ada"}), false).await;
    let params = Params::new(19_456, 2, 1, None).unwrap();
    let hash = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(PASSWORD.as_bytes())
        .unwrap()
        .to_string();
    sqlx::query("INSERT INTO accounts (user_id, tenant_id, email, password_hash, role) VALUES ($1, $2, $3, $4, 'admin')")
        .bind(ada)
        .bind(DEFAULT_TENANT)
        .bind(ADMIN)
        .bind(hash)
        .execute(pool)
        .await
        .unwrap();

    let authors = insert_collection(
        pool,
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    let posts = insert_collection(
        pool,
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"}
        ]}),
    )
    .await;
    let ann = insert_doc(pool, authors, json!({"name": "Ann"}), false).await;
    let post = |title: &str| json!({"title": title, "author": ann.to_string()});
    let hello = insert_doc(pool, posts, post("Hello"), false).await;
    let gone = insert_doc(pool, posts, post("Gone"), true).await;
    // Trash kept its links in v0.2.0.
    link(pool, hello, "author", ann).await;
    link(pool, gone, "author", ann).await;
    Seed {
        authors,
        ann,
        hello,
        gone,
    }
}

/// The code of the error an insert fails with.
async fn refused(pool: &PgPool, sql: &'static str, s: &Seed) -> String {
    let err = sqlx::query(sql)
        .bind(Uuid::now_v7())
        .bind(DEFAULT_TENANT)
        .bind(s.authors)
        .bind(s.hello)
        .execute(pool)
        .await
        .unwrap_err();
    err.as_database_error()
        .unwrap()
        .code()
        .unwrap()
        .into_owned()
}

#[sqlx::test(migrations = false)]
async fn drafts_migration_upgrades_a_filled_database(pool: PgPool) {
    MIGRATOR.run_to(V0_2_0, &pool).await.unwrap();
    let s = seed(&pool).await;
    let before = snapshot(&pool).await;
    MIGRATOR.run(&pool).await.unwrap();

    assert_eq!(snapshot(&pool).await, before);
    let moved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE published_updated_at IS DISTINCT FROM updated_at",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        moved, 0,
        "the published copy last changed when the document did"
    );
    let copies: Vec<(String, i64)> =
        sqlx::query_as("SELECT copy, count(*) FROM relations GROUP BY copy")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(copies, vec![("published".to_owned(), 2)]);
    let drafts: i64 = sqlx::query_scalar("SELECT count(*) FROM documents WHERE draft IS NOT NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(drafts, 0);
    let with_files: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE published_file IS NOT NULL OR draft_file IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(with_files, 0, "nothing held a file before uploads");

    // A version or job naming the post under another collection is refused (23503 is a
    // foreign key violation).
    for sql in [
        "INSERT INTO versions (id, tenant_id, collection_id, document_id, kind, data)
         VALUES ($1, $2, $3, $4, 'published', '{}')",
        "INSERT INTO jobs (id, tenant_id, collection_id, document_id, kind, run_at, state)
         VALUES ($1, $2, $3, $4, 'publish', now(), 'queued')",
    ] {
        assert_eq!(refused(&pool, sql, &s).await, "23503", "{sql}");
    }

    // The v0.2.0 Admin still signs in and reads what was there.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let admin = signed_in(app, ADMIN).await;
    let one = format!("/api/posts/{}", s.hello);
    let doc = ok(&admin, "GET", &one, None).await;
    assert_eq!(doc["title"], "Hello");
    assert_eq!(doc["author"]["id"], s.ann.to_string());
    let trash = ok(&admin, "GET", "/api/posts/trash", None).await;
    assert_eq!(trash["docs"][0]["id"], s.gone.to_string(), "{trash}");

    ok(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(
            json!({"schema": {"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "author", "type": "relationship", "relationTo": "authors"}
            ]}}),
        ),
    )
    .await;
    assert_eq!(ok(&admin, "GET", &one, None).await["title"], "Hello");
    let list = ok(&admin, "GET", "/api/posts", None).await;
    assert_eq!(list["docs"].as_array().unwrap().len(), 1, "{list}");

    // A draft saves beside the live copy, then publishing makes it the live one.
    ok(&admin, "PATCH", &one, Some(json!({"title": "Hello again"}))).await;
    assert_eq!(ok(&admin, "GET", &one, None).await["title"], "Hello");
    let draft = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(draft["title"], "Hello again");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let live = ok(&admin, "GET", &one, None).await;
    assert_eq!(live["title"], "Hello again");
    assert_eq!(live["author"]["id"], s.ann.to_string());
    let versions = ok(&admin, "GET", &format!("{one}/versions"), None).await;
    assert!(
        !versions["docs"].as_array().unwrap().is_empty(),
        "{versions}"
    );
}

#[sqlx::test(migrations = false)]
async fn session_addresses_become_inet_and_bad_ones_go(pool: PgPool) {
    MIGRATOR.run_to(V0_2_0, &pool).await.unwrap();
    seed(&pool).await;
    let ips = [
        Some("198.51.100.1"),
        Some("2001:db8::1"),
        Some("not an address"),
        None,
    ];
    for (i, ip) in ips.into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO sessions (id, tenant_id, user_id, token_hash, expires_at, ip)
             SELECT $1, tenant_id, user_id, $2, now() + interval '1 day', $3 FROM accounts",
        )
        .bind(Uuid::now_v7())
        .bind(vec![i as u8])
        .bind(ip)
        .execute(&pool)
        .await
        .unwrap();
    }
    MIGRATOR.run(&pool).await.unwrap();
    let after: Vec<Option<String>> =
        sqlx::query_scalar("SELECT host(ip::inet) FROM sessions ORDER BY token_hash")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        after,
        [
            Some("198.51.100.1".to_owned()),
            Some("2001:db8::1".to_owned()),
            None,
            None
        ]
    );
    let kind: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns
         WHERE table_name = 'sessions' AND column_name = 'ip'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "inet");
}

/// A collection's stored row: its schema, its version and whether the system made it.
async fn row(pool: &PgPool, slug: &str) -> (Value, i32, bool) {
    sqlx::query_as("SELECT schema, schema_version, builtin FROM collections WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn an_upgrade_leaves_a_users_own_folders_collection_alone(pool: PgPool) {
    MIGRATOR.run_to(V0_2_0, &pool).await.unwrap();
    seed(&pool).await;
    // v0.2.0 let anyone make a collection called folders, nesting through its own `folder`.
    let folders = insert_collection(
        &pool,
        json!({"slug": "folders", "access": {"read": {"colour": "red"}}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "colour", "type": "text"},
            {"name": "folder", "type": "relationship", "relationTo": "folders"}
        ]}),
    )
    .await;
    insert_collection(
        &pool,
        json!({"slug": "secrets", "access": {"read": {"role": "editor"}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let top = insert_doc(
        &pool,
        folders,
        json!({"title": "Top", "colour": "red"}),
        false,
    )
    .await;
    let inner = json!({"title": "Inner", "colour": "blue", "folder": top.to_string()});
    let inner = insert_doc(&pool, folders, inner, false).await;
    link(&pool, inner, "folder", top).await;
    // Made a while before the upgrade: the migration allows a minute's clock slack.
    sqlx::query("UPDATE collections SET created_at = now() - interval '1 day' WHERE id = $1")
        .bind(folders)
        .execute(&pool)
        .await
        .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    let before = row(&pool, "folders").await;
    assert!(
        !before.2,
        "a folders collection made in v0.2.0 is its owner's"
    );

    // Starting up doesn't take it over.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    assert_eq!(row(&pool, "folders").await, before);
    let admin = signed_in(app, ADMIN).await;

    // Its read rule applies as it always has, with nothing of folders' added.
    common::add_user(&pool, "viewer@example.com", "viewer").await;
    let viewer = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "viewer@example.com",
    )
    .await;
    let seen = ok(&viewer, "GET", "/api/folders", None).await;
    let seen: Vec<&Value> = seen["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["id"])
        .collect();
    assert_eq!(seen, [&json!(top.to_string())]);

    // Its schema is its owner's to change.
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/folders",
        Some(
            json!({"schema": {"slug": "folders", "access": {"read": {"colour": "red"}}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "colour", "type": "text"},
                {"name": "folder", "type": "relationship", "relationTo": "folders"},
                {"name": "size", "type": "number"}
            ]}}),
        ),
    )
    .await;
    assert!(!row(&pool, "folders").await.2);
    // And it's checked as any other collection is: a select needs options, whatever the
    // slug or the field's name.
    let empty = |slug: &str| {
        json!({"schema": {"slug": slug, "access": {"read": {"colour": "red"}}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "colour", "type": "text"},
            {"name": "folder", "type": "relationship", "relationTo": "folders"},
            {"name": "size", "type": "number"},
            {"name": "collections", "type": "select", "multiple": true, "options": []}
        ]}})
    };
    let theirs = call(
        &admin,
        "PUT",
        "/api/admin/collections/folders",
        Some(empty("folders")),
    )
    .await;
    common::assert_problem(&theirs, 422);
    let mut other = empty("posts");
    other["schema"].as_object_mut().unwrap().remove("access");
    other["schema"]["fields"][2]["relationTo"] = json!("posts");
    let res = call(&admin, "PUT", "/api/admin/collections/posts", Some(other)).await;
    common::assert_problem(&res, 422);
    assert_eq!(theirs.json["errors"], res.json["errors"]);

    // Deleting one is refused while another links to it, as for any document: nothing
    // inside is moved out to make way, however it's asked.
    let res = call(
        &admin,
        "DELETE",
        &format!("/api/folders/{top}?moveContentsTo=root"),
        None,
    )
    .await;
    common::assert_problem(&res, 400);
    let res = call(&admin, "DELETE", &format!("/api/folders/{top}"), None).await;
    common::assert_problem(&res, 409);
    assert!(
        res.json["detail"]
            .as_str()
            .unwrap()
            .contains("links to this one"),
        "{}",
        res.json
    );
    let kept: Option<String> =
        sqlx::query_scalar("SELECT published ->> 'folder' FROM documents WHERE id = $1")
            .bind(inner)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept, Some(top.to_string()));

    // Folders can't be turned on while the slug is taken, and saying so names it.
    let posts = json!({"slug": "posts", "folders": true, "fields": [
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]});
    let res = call(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(json!({"schema": posts})),
    )
    .await;
    common::assert_problem(&res, 409);
    let said = res.json.to_string();
    assert!(said.contains("`folders` collection already uses"), "{said}");
    assert!(said.contains("Leave folders off"), "{said}");
    let notes =
        json!({"slug": "notes", "folders": true, "fields": [{"name": "title", "type": "text"}]});
    let res = call(&admin, "POST", "/api/admin/collections", Some(notes)).await;
    common::assert_problem(&res, 409);
    assert_eq!(res.json["detail"], tachyon_db::folders::TAKEN);
    // On itself too.
    let fields = json!([
        {"name": "title", "type": "text"},
        {"name": "colour", "type": "text"},
        {"name": "folder", "type": "relationship", "relationTo": "folders"},
        {"name": "size", "type": "number"},
        {"name": "collections", "type": "select", "multiple": true, "options": ["a", "b"]}
    ]);
    let filed = json!({"schema": {"slug": "folders", "folders": true, "fields": fields}});
    let res = call(&admin, "PUT", "/api/admin/collections/folders", Some(filed)).await;
    common::assert_problem(&res, 409);
    assert_eq!(res.json["detail"], tachyon_db::folders::TAKEN);
    // Making it again is a duplicate, as for any slug.
    let again = json!({"slug": "folders", "fields": [{"name": "title", "type": "text"}]});
    let res = call(&admin, "POST", "/api/admin/collections", Some(again)).await;
    common::assert_problem(&res, 409);
    assert_eq!(res.json["detail"], "collection `folders` already exists");

    // An empty `collections` is stored as sent, not as none.
    let schema = json!({"schema": {"slug": "folders", "access": {"read": {"colour": "red"}},
                                   "fields": fields}});
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/folders",
        Some(schema),
    )
    .await;
    let body = json!({"title": "Loop", "colour": "red", "collections": []});
    let looped = ok(&admin, "POST", "/api/folders", Some(body)).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let stored: Value =
        sqlx::query_scalar("SELECT published -> 'collections' FROM documents WHERE id = $1")
            .bind(Uuid::parse_str(&looped).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, json!([]));
    // A document may link to itself, with no folder tree to keep, and goes to the trash
    // and back like any other.
    let one = format!("/api/folders/{looped}");
    ok(&admin, "PATCH", &one, Some(json!({"folder": looped}))).await;
    ok(
        &admin,
        "PATCH",
        &one,
        Some(json!({"folder": top.to_string()})),
    )
    .await;
    ok(&admin, "DELETE", &one, None).await;
    ok(
        &admin,
        "POST",
        &format!("/api/folders/trash/{looped}/restore"),
        None,
    )
    .await;
    let back = ok(&admin, "GET", &format!("{one}?depth=0"), None).await;
    assert_eq!(back["folder"], json!(top.to_string()), "{back}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_called_folders_keeps_the_slug(pool: PgPool) {
    // v0.2.0 let a global take the slug as well.
    sqlx::query(
        "INSERT INTO collections (id, tenant_id, slug, kind, schema)
         VALUES ($1, $2, 'folders', 'global', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(
        json!({"slug": "folders", "kind": "global", "fields": [{"name": "title", "type": "text"}]}),
    )
    .execute(&pool)
    .await
    .unwrap();
    let admin = common::admin_app(pool.clone()).await;
    let notes =
        json!({"slug": "notes", "folders": true, "fields": [{"name": "title", "type": "text"}]});
    let res = call(&admin, "POST", "/api/admin/collections", Some(notes)).await;
    common::assert_problem(&res, 409);
    assert_eq!(res.json["detail"], tachyon_db::folders::TAKEN);
}

#[sqlx::test(migrations = false)]
async fn an_upgrade_keeps_the_built_in_folders(pool: PgPool) {
    MIGRATOR.run_to(20261128000500, &pool).await.unwrap();
    // As a server since the files migration made it.
    insert_collection(
        &pool,
        serde_json::to_value(tachyon_db::folders::system_schema(Vec::new())).unwrap(),
    )
    .await;
    // Even with the clock stepped back a little between the migration and the server.
    sqlx::query(
        "UPDATE collections SET created_at =
           (SELECT installed_on FROM _sqlx_migrations WHERE version = 20261110000000)
           - interval '30 seconds'",
    )
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert!(row(&pool, "folders").await.2);
    let found = tachyon_db::folders::ensure_folders_collection(&pool)
        .await
        .unwrap();
    assert!(found.is_some_and(|c| c.is_folders()));
}

#[sqlx::test(migrations = false)]
async fn a_folders_made_just_before_the_upgrade_stays_yours(pool: PgPool) {
    MIGRATOR.run_to(V0_2_0, &pool).await.unwrap();
    // A scripted deploy: v0.2.0 makes it, and the upgrade follows within the minute.
    insert_collection(
        &pool,
        json!({"slug": "folders", "fields": [
            {"name": "title", "type": "text"},
            {"name": "folder", "type": "relationship", "relationTo": "folders"}
        ]}),
    )
    .await;
    MIGRATOR.run_to(20261128000500, &pool).await.unwrap();
    sqlx::query(
        "UPDATE collections SET created_at =
           (SELECT installed_on FROM _sqlx_migrations WHERE version = 20261110000000)
           - interval '30 seconds'",
    )
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert!(!row(&pool, "folders").await.2);
}

/// The last migration before the file hashes.
const BEFORE_HASHES: i64 = 20261202235959;

/// The `hash_files` jobs queued, as (state, payload, max attempts).
async fn hash_walks(pool: &PgPool) -> Vec<(String, Value, i32)> {
    sqlx::query_as(
        "SELECT state, payload, max_attempts FROM jobs
         WHERE kind = 'hash_files' AND dedupe_key = 'hash_files'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A live file of a new upload collection, as a server before the hashes stored one.
async fn insert_live_file(pool: &PgPool) {
    let media = insert_collection(
        pool,
        json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
    )
    .await;
    sqlx::query(
        "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                            filesize, names, state)
         VALUES ($1, $2, $3, 'local', 'k/a.png', 'a.png', 'image/png', 3, ARRAY['a.png'],
                 'live')",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(media)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
async fn hash_migration_queues_one_walk_only_with_live_files(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_HASHES, &pool).await.unwrap();
    insert_live_file(&pool).await;
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(
        hash_walks(&pool).await,
        [("queued".into(), json!({"after": null}), 20)]
    );
}

#[sqlx::test(migrations = false)]
async fn hash_migration_queues_nothing_on_an_empty_database(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_HASHES, &pool).await.unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(hash_walks(&pool).await, []);
}

#[sqlx::test(migrations = false)]
async fn a_second_hash_files_insert_violates_jobs_one_pending(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_HASHES, &pool).await.unwrap();
    insert_live_file(&pool).await;
    MIGRATOR.run(&pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let again = tachyon_db::jobs::add(
        &mut conn,
        &tachyon_db::jobs::NewJob {
            kind: "hash_files",
            document_id: None,
            collection_id: None,
            payload: json!({"after": null}),
            run_at: time::OffsetDateTime::now_utc(),
            dedupe_key: Some("hash_files".into()),
            created_by: None,
            key_id: None,
            max_attempts: Some(20),
        },
    )
    .await;
    assert!(
        matches!(&again, Err(tachyon_db::DbError::UniqueViolation(c)) if c == "jobs_one_pending"),
        "{again:?}"
    );
    assert_eq!(hash_walks(&pool).await.len(), 1);
}

/// The last migration before `retired_ids` and its trigger.
const BEFORE_RETIRED: i64 = 20261203000000;
/// The trigger's migration, the last before the seed.
const BEFORE_SEED: i64 = 20261203000100;

async fn retired(pool: &PgPool) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM retired_ids ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

fn sorted<const N: usize>(mut ids: [Uuid; N]) -> [Uuid; N] {
    ids.sort();
    ids
}

#[sqlx::test(migrations = false)]
async fn the_seed_retires_a_user_removed_before_the_trigger(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_RETIRED, &pool).await.unwrap();
    let users = insert_collection(
        &pool,
        json!({"slug": "users", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    let posts = insert_collection(
        &pool,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let ada = insert_doc(&pool, users, json!({"name": "Ada"}), false).await;
    let bob = insert_doc(&pool, users, json!({"name": "Bob"}), false).await;
    let cy = insert_doc(&pool, users, json!({"name": "Cy"}), false).await;
    // Ada wrote the first post and Cy last edited the second; Bob is in both.
    for (by, edited_by) in [(ada, bob), (bob, cy)] {
        let post = insert_doc(&pool, posts, json!({"title": "Hi"}), false).await;
        sqlx::query("UPDATE documents SET created_by = $1, updated_by = $2 WHERE id = $3")
            .bind(by)
            .bind(edited_by)
            .bind(post)
            .execute(&pool)
            .await
            .unwrap();
    }
    // Removed before the trigger existed, so only the seed can know them.
    sqlx::query("DELETE FROM documents WHERE id = ANY($1)")
        .bind([ada, cy])
        .execute(&pool)
        .await
        .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    // Bob is still here: his id is taken by his row, not retired.
    assert_eq!(retired(&pool).await, sorted([ada, cy]));
}

#[sqlx::test(migrations = false)]
async fn ids_only_in_files_issued_to_and_jobs_created_by_are_seeded(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_SEED, &pool).await.unwrap();
    let media = insert_collection(
        &pool,
        json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
    )
    .await;
    let [issued, replaced, job_by] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
    sqlx::query(
        "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                            filesize, names, state, issued_to, document_id)
         VALUES ($1, $2, $3, 'local', 'k/a.png', 'a.png', 'image/png', 3, ARRAY['a.png'],
                 'pending', $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(media)
    .bind(issued)
    .bind(replaced)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, kind, run_at, state, created_by)
         VALUES ($1, $2, 'staging_sweep', now(), 'queued', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(job_by)
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(retired(&pool).await, sorted([issued, replaced, job_by]));
}

#[sqlx::test(migrations = false)]
async fn the_seed_reads_versions_login_failures_and_share_links(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_SEED, &pool).await.unwrap();
    let posts = insert_collection(
        &pool,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let post = insert_doc(&pool, posts, json!({"title": "Hi"}), false).await;
    let [editor, locked, minter, shared] = [(); 4].map(|_| Uuid::now_v7());
    sqlx::query(
        "INSERT INTO versions (id, tenant_id, collection_id, document_id, kind, data, created_by)
         VALUES ($1, $2, $3, $4, 'published', '{}', $5)",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(posts)
    .bind(post)
    .bind(editor)
    .execute(&pool)
    .await
    .unwrap();
    // A client's failures on every account are kept under nil, which names nobody.
    sqlx::query("INSERT INTO login_failures (user_id, client) VALUES ($1, ''), ($2, '10.0.0.1')")
        .bind(locked)
        .bind(Uuid::nil())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO preview_tokens (id, tenant_id, user_id, scope, collection_id, document_id,
                                     prefix, token_hash, expires_at)
         VALUES ($1, $2, $3, 'share', $4, $5, 'p', '\\x00', now())",
    )
    .bind(Uuid::now_v7())
    .bind(DEFAULT_TENANT)
    .bind(minter)
    .bind(posts)
    .bind(shared)
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(
        retired(&pool).await,
        sorted([editor, locked, minter, shared])
    );
}

/// A user deleted after the trigger exists and before the seed runs, whose id a post still
/// names: the trigger retires it, and the seed, finding it too, skips it.
#[sqlx::test(migrations = false)]
async fn a_delete_between_the_trigger_and_the_seed_is_retired_once(pool: PgPool) {
    MIGRATOR.run_to(BEFORE_SEED, &pool).await.unwrap();
    let users = insert_collection(
        &pool,
        json!({"slug": "users", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    let ada = insert_doc(&pool, users, json!({"name": "Ada"}), false).await;
    let post = insert_doc(&pool, users, json!({"name": "Bob"}), false).await;
    sqlx::query("UPDATE documents SET created_by = $1 WHERE id = $2")
        .bind(ada)
        .bind(post)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(ada)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(retired(&pool).await, [ada]);
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(retired(&pool).await, [ada]);
}
