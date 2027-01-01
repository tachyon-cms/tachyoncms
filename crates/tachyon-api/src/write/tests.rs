use std::collections::BTreeMap;

use serde_json::json;
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_core::auth::builtin_roles;
use tachyon_db::auth::{Identity, NewAccount, create_account, ensure_users_collection};
use tachyon_db::{End, collections, in_tx};
use tachyon_media::fetch::{HEAD, Spool};
use tachyon_media::storage::{StorageConfig, Storages};

use super::*;
use crate::UploadsConfig;
use crate::access::Reach;
use crate::auth::principal::Principal;
use crate::schemas::Schemas;
use crate::uploads::taken_or_abandoned;

/// A server over `pool` whose uploads spool and store under `dir`, with `schemas` made.
async fn state(pool: &PgPool, dir: &std::path::Path, schemas: &[Value]) -> AppState {
    for s in schemas {
        let schema: CollectionSchema = serde_json::from_value(s.clone()).unwrap();
        collections::create(pool, &schema).await.unwrap();
    }
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(dir.join("store")),
    )]))
    .unwrap();
    std::fs::create_dir_all(dir.join("store")).unwrap();
    AppState {
        limits: Default::default(),
        pool: pool.clone(),
        schemas: Arc::new(Schemas::load(pool).await.unwrap()),
        auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
        inline_rows: crate::collections::INLINE_ROWS,
        media: Arc::new(UploadsConfig {
            temp_dir: dir.to_path_buf(),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        }),
        live_preview: Default::default(),
        fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
        allow_id_on_create: false,
        trash_empty_after_days: 0,
        admin: crate::admin::AdminState::unbuilt(),
    }
}

/// An Admin signed in, as the write core sees them.
async fn admin(state: &AppState) -> Access {
    user(state, "ada@example.com", "admin").await
}

/// A new account with a built-in `role`, signed in, as the write core sees them.
async fn user(state: &AppState, email: &str, role: &str) -> Access {
    let users = ensure_users_collection(&state.pool).await.unwrap();
    let new = NewAccount {
        email,
        name: "Someone",
        password_hash: "x",
        role,
    };
    let me = create_account(&state.pool, &users, &new, None)
        .await
        .unwrap();
    let abilities = builtin_roles().into_iter().find(|r| r.0 == role).unwrap().2;
    let principal = Principal::User {
        identity: Identity {
            user_id: me,
            role: role.into(),
            abilities,
        },
        session: Uuid::now_v7(),
        cookie: false,
    };
    Access::new(state, principal, Reach::Everything)
        .await
        .unwrap()
}

/// A 3×2 PNG spooled under `dir`, as a file part arrives.
fn spooled(dir: &std::path::Path) -> Incoming {
    let bytes = tachyon_media::fixtures::encoded(
        &tachyon_media::fixtures::gradient(3, 2),
        image::ImageFormat::Png,
    );
    let mut file = tachyon_media::spool_in(dir).unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    Incoming::Spooled(Spool {
        file,
        len: bytes.len() as u64,
        head: bytes[..bytes.len().min(HEAD)].to_vec(),
        name: "a.png".into(),
        sha256: Some(tachyon_media::sha256_hex(&bytes)),
    })
}

fn collection(state: &AppState, slug: &str) -> Arc<Collection> {
    state.schemas.get(slug).unwrap()
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id \
         WHERE c.slug IN ('authors', 'posts')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_in_sees_a_row_written_earlier_in_the_same_transaction(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[
            json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
            json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "author", "type": "relationship", "relationTo": "authors"}
            ]}),
        ],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let (authors, posts) = (collection(&state, "authors"), collection(&state, "posts"));
    let opts = WriteOpts::new(DocCopy::Published);
    let post = in_tx::<_, ApiError>(&pool, async |tx| {
        let a = create_in(tx, &ctx, &authors, Input::Json(json!({"name": "A"})), &opts).await?;
        let body = json!({"title": "t", "author": a.doc.id});
        let p = create_in(tx, &ctx, &posts, Input::Json(body), &opts).await?;
        Ok(End::Rollback((a.doc.id, p.doc.data.0["author"].clone())))
    })
    .await
    .unwrap();
    assert_eq!(
        post.1,
        json!(post.0),
        "the link holds the uncommitted author"
    );
    assert_eq!(count(&pool).await, 0, "rolled back, neither exists");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_in_resolves_markdown_links_against_uncommitted_rows(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[
            json!({"slug": "authors", "fields": [
                {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}
            ]}),
            json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "body", "type": "richText", "relationTo": ["authors"]}
            ]}),
        ],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let (authors, posts) = (collection(&state, "authors"), collection(&state, "posts"));
    let opts = WriteOpts::new(DocCopy::Published);
    let (ann, body) = in_tx::<_, ApiError>(&pool, async |tx| {
        let a = json!({"name": "Ann", "slug": "ann"});
        let a = create_in(tx, &ctx, &authors, Input::Json(a), &opts).await?;
        let text = "[by slug](doc:authors/ann)";
        let body = json!({"title": "t", "body": {"format": "markdown", "value": text}});
        let p = create_in(tx, &ctx, &posts, Input::Json(body), &opts).await?;
        Ok(End::Rollback((a.doc.id, p.doc.data.0["body"].to_string())))
    })
    .await
    .unwrap();
    assert!(body.contains(&ann.to_string()), "{body}");
    assert!(
        !body.contains("\"slug\""),
        "the slug link became an ID: {body}"
    );
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_create_stores_no_file(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let media = collection(&state, "media");
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: spooled(dir.path()),
    };
    let opts = WriteOpts {
        dry: true,
        ..WriteOpts::new(DocCopy::Published)
    };
    let mut conn = pool.acquire().await.unwrap();
    let ready = prepare_create(&mut conn, &ctx, &media, input, &opts)
        .await
        .unwrap();
    drop(conn);
    assert!(ready.claimed().is_none(), "a spooled file isn't claimed");
    let stored = ready.persist(&ctx).await.unwrap();
    assert!(stored.is_none(), "a dry run stores nothing");
    taken_or_abandoned(
        &state,
        stored.as_ref(),
        in_tx::<_, ApiError>(&pool, async |tx| {
            commit_create(tx, &ctx, ready, stored.as_ref()).await?;
            Ok(End::Rollback(()))
        }),
    )
    .await
    .unwrap();
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(files, 0, "no file row");
    let stored = std::fs::read_dir(dir.path().join("store")).unwrap().count();
    assert_eq!(stored, 0, "nothing in storage");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_create_claims_no_client_file(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let media = collection(&state, "media");
    // A file issued to Ada and put by her client, waiting to be claimed.
    let new = tachyon_db::files::NewFile {
        collection_id: media.id,
        storage: "default",
        filename: "a.png",
        scope: "",
        mime_type: "image/png",
        filesize: 10,
        width: None,
        height: None,
        focal: (50.0, 50.0),
        blurhash: None,
        sha256: None,
        stored_sha256: None,
        issued_to: Some((access.user_id().unwrap(), None)),
        document: None,
    };
    let staging = tachyon_media::storage::staging_key();
    let issued = tachyon_db::files::issue(&pool, &new, &staging, |id, name| {
        tachyon_media::storage::object_key(None, "media", id, name).map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let tachyon_db::files::Issued::Reserved(file) = issued else {
        panic!("not issued");
    };
    let put = dir.path().join("put.png");
    std::fs::write(&put, b"0123456789").unwrap();
    let storage = state.media.storages.get("default").unwrap();
    storage.put_file(&staging, &put, "image/png").await.unwrap();
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: Incoming::Client(
            crate::uploads::ClientFile {
                filename: file.filename.clone(),
            },
            None,
        ),
    };
    let opts = WriteOpts {
        dry: true,
        ..WriteOpts::new(DocCopy::Published)
    };
    let mut conn = pool.acquire().await.unwrap();
    let ready = prepare_create(&mut conn, &ctx, &media, input, &opts).await;
    assert!(ready.is_ok(), "judged without its file");
    let after = tachyon_db::files::get(&pool, file.id).await.unwrap();
    assert_eq!(after.state, file.state, "still waiting to be claimed");
    assert!(
        storage.head(&staging).await.is_ok(),
        "what the client put is still there"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_create_fetches_no_pasted_url(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let media = collection(&state, "media");
    // A loopback address: a fetch is refused, so passing shows none was tried.
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: Incoming::Url("http://127.0.0.1:1/a.png".into(), None),
    };
    let dry = WriteOpts {
        dry: true,
        ..WriteOpts::new(DocCopy::Published)
    };
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        prepare_create(&mut conn, &ctx, &media, input, &dry)
            .await
            .is_ok()
    );
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: Incoming::Url("http://127.0.0.1:1/a.png".into(), None),
    };
    let real = WriteOpts::new(DocCopy::Published);
    let fetched = prepare_create(&mut conn, &ctx, &media, input, &real).await;
    assert!(fetched.is_err(), "a real run fetches it, and is refused");
}

/// The `id`, `name` and `slug` of an author `create_in` wrote in `tx`.
async fn author(
    tx: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    authors: &Arc<Collection>,
    name: &str,
) -> Result<Written, ApiError> {
    let body = json!({"name": name, "slug": name.to_lowercase()});
    let opts = WriteOpts::new(DocCopy::Published);
    create_in(tx, ctx, authors, Input::Json(body), &opts).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_patches_a_row_created_earlier_in_the_transaction(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "authors", "fields": [
            {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}
        ]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let authors = collection(&state, "authors");
    let opts = WriteOpts::new(DocCopy::Published);
    let name = in_tx::<_, ApiError>(&pool, async |tx| {
        let a = author(tx, &ctx, &authors, "Ann").await?;
        let patch = Input::Json(json!({"name": "Bea"}));
        let Updated::Changed(w) = update_in(tx, &ctx, &authors, a.doc.id, patch, &opts).await?
        else {
            panic!("a change was written");
        };
        Ok(End::Rollback(w.doc.data.0["name"].clone()))
    })
    .await
    .unwrap();
    assert_eq!(name, json!("Bea"));
    assert_eq!(count(&pool).await, 0, "rolled back, nothing exists");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_links_to_rows_written_earlier_in_the_transaction(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[
            json!({"slug": "authors", "fields": [
                {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}
            ]}),
            json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "author", "type": "relationship", "relationTo": "authors"},
                {"name": "body", "type": "richText", "relationTo": ["authors"]}
            ]}),
        ],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let (authors, posts) = (collection(&state, "authors"), collection(&state, "posts"));
    let opts = WriteOpts::new(DocCopy::Published);
    let (ann, doc) = in_tx::<_, ApiError>(&pool, async |tx| {
        let p = json!({"title": "t"});
        let p = create_in(tx, &ctx, &posts, Input::Json(p), &opts).await?;
        let a = author(tx, &ctx, &authors, "Ann").await?;
        let text = "[by slug](doc:authors/ann)";
        let patch = json!({
            "author": a.doc.id,
            "body": {"format": "markdown", "value": text}
        });
        let patch = Input::Json(patch);
        let Updated::Changed(w) = update_in(tx, &ctx, &posts, p.doc.id, patch, &opts).await? else {
            panic!("a change was written");
        };
        Ok(End::Rollback((a.doc.id, w.doc.data.0)))
    })
    .await
    .unwrap();
    assert_eq!(
        doc["author"],
        json!(ann),
        "the link holds the uncommitted author"
    );
    let body = doc["body"].to_string();
    assert!(body.contains(&ann.to_string()), "{body}");
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_with_skip_unchanged_reports_unchanged(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "posts", "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let posts = collection(&state, "posts");
    // As the handlers ask it, before any read.
    let copy = access.write_copy(&posts).unwrap();
    assert_eq!(copy, DocCopy::Draft);
    let draft = WriteOpts::new(copy);
    let mut conn = pool.acquire().await.unwrap();
    let p = create_in(
        &mut conn,
        &ctx,
        &posts,
        Input::Json(json!({"title": "t"})),
        &draft,
    )
    .await
    .unwrap();
    let versions = async |conn: &mut PgConnection| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1")
            .bind(p.doc.id)
            .fetch_one(conn)
            .await
            .unwrap()
    };
    let before = versions(&mut conn).await;
    let skip = WriteOpts {
        skip_unchanged: true,
        ..WriteOpts::new(copy)
    };
    let same = Input::Json(json!({"title": "t"}));
    let got = update_in(&mut conn, &ctx, &posts, p.doc.id, same, &skip)
        .await
        .unwrap();
    let Updated::Unchanged(doc) = got else {
        panic!("nothing changed");
    };
    assert_eq!(doc.id, p.doc.id);
    assert_eq!(doc.data.0["title"], json!("t"));
    assert_eq!(versions(&mut conn).await, before, "no version");
    // A change is written, and records one.
    let changed = Input::Json(json!({"title": "u"}));
    let got = update_in(&mut conn, &ctx, &posts, p.doc.id, changed, &skip)
        .await
        .unwrap();
    assert!(matches!(got, Updated::Changed(_)));
    assert_eq!(versions(&mut conn).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_update_fetches_no_pasted_url(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let media = collection(&state, "media");
    // A document with a file, written as the handler writes one.
    let opts = WriteOpts::new(DocCopy::Published);
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: spooled(dir.path()),
    };
    let mut conn = pool.acquire().await.unwrap();
    let ready = prepare_create(&mut conn, &ctx, &media, input, &opts)
        .await
        .unwrap();
    let stored = ready.persist(&ctx).await.unwrap();
    let id = in_tx::<_, ApiError>(&pool, async |tx| {
        let w = commit_create(tx, &ctx, ready, stored.as_ref()).await?;
        Ok(End::Commit(w.doc.id))
    })
    .await
    .unwrap();
    let pasted = || Input::Upload {
        payload: json!({"alt": "b"}),
        file: Incoming::Url("http://127.0.0.1:1/a.png".into(), None),
    };
    let dry = WriteOpts {
        dry: true,
        ..WriteOpts::new(DocCopy::Published)
    };
    let ready = prepare_update(&mut conn, &ctx, &media, id, pasted(), &dry).await;
    let ready = ready.expect("judged without its file");
    assert!(ready.claimed().is_none(), "nothing claimed");
    assert!(
        ready.persist(&ctx).await.unwrap().is_none(),
        "nothing to store"
    );
    let fetched = prepare_update(&mut conn, &ctx, &media, id, pasted(), &opts).await;
    assert!(fetched.is_err(), "a real run fetches it, and is refused");
}

/// The message of a 403, or a panic naming what came instead.
fn forbidden<T>(r: Result<T, ApiError>) -> String {
    match r {
        Err(ApiError::Forbidden(why)) => why,
        Err(e) => panic!("expected a 403, got {e:?}"),
        Ok(_) => panic!("expected a 403, got a write"),
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_refuses_an_image_edit_dry_or_not_before_making_its_file(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "media",
            "upload": {"imageSizes": [{"name": "small", "width": 2}]},
            "fields": [{"name": "alt", "type": "text"}]})],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let media = collection(&state, "media");
    let opts = WriteOpts::new(DocCopy::Published);
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: spooled(dir.path()),
    };
    let mut conn = pool.acquire().await.unwrap();
    let ready = prepare_create(&mut conn, &ctx, &media, input, &opts)
        .await
        .unwrap();
    let stored = ready.persist(&ctx).await.unwrap();
    let id = in_tx::<_, ApiError>(&pool, async |tx| {
        let w = commit_create(tx, &ctx, ready, stored.as_ref()).await?;
        Ok(End::Commit(w.doc.id))
    })
    .await
    .unwrap();
    let files = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM files")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = files().await;
    let dry = WriteOpts {
        dry: true,
        ..WriteOpts::new(DocCopy::Published)
    };
    for opts in [&dry, &opts] {
        // A new focal point remakes the file: an edit, though no `uploadEdits` was sent.
        let patch = Input::Json(json!({"focalX": 20}));
        let got = update_in(&mut conn, &ctx, &media, id, patch, opts).await;
        assert!(
            matches!(&got, Err(ApiError::Internal(why)) if why.contains("edits its file")),
            "dry {}: {:?}",
            opts.dry,
            got.err()
        );
    }
    assert_eq!(files().await, before, "no file made");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_refuses_another_authors_uncommitted_row(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let (ada, ann) = (
        admin(&state).await,
        user(&state, "ann@example.com", "author").await,
    );
    let as_ada = WriteCtx {
        state: &state,
        access: &ada,
    };
    let as_ann = WriteCtx {
        state: &state,
        access: &ann,
    };
    let posts = collection(&state, "posts");
    let opts = WriteOpts::new(DocCopy::Published);
    let (why, mine, theirs) = in_tx::<_, ApiError>(&pool, async |tx| {
        let body = || Input::Json(json!({"title": "t"}));
        let theirs = create_in(tx, &as_ada, &posts, body(), &opts).await?;
        let mine = create_in(tx, &as_ann, &posts, body(), &opts).await?;
        let patch = || Input::Json(json!({"title": "u"}));
        let why = forbidden(update_in(tx, &as_ann, &posts, theirs.doc.id, patch(), &opts).await);
        let Updated::Changed(mine) =
            update_in(tx, &as_ann, &posts, mine.doc.id, patch(), &opts).await?
        else {
            panic!("a change was written");
        };
        let theirs = documents::get(&mut *tx, posts.id, theirs.doc.id, DocCopy::Published).await?;
        Ok(End::Rollback((why, mine.doc.data.0, theirs.data.0)))
    })
    .await
    .unwrap();
    assert_eq!(why, "You can only change documents you created.");
    assert_eq!(mine["title"], json!("u"));
    assert_eq!(theirs["title"], json!("t"), "the admin's row is unchanged");
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_judges_read_and_update_rules_on_uncommitted_rows(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "posts",
            "access": {
                "read": {"title": {"not_equals": "hidden"}},
                "update": {"title": {"not_equals": "locked"}}
            },
            "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let (ada, eve) = (
        admin(&state).await,
        user(&state, "eve@example.com", "editor").await,
    );
    let as_ada = WriteCtx {
        state: &state,
        access: &ada,
    };
    let as_eve = WriteCtx {
        state: &state,
        access: &eve,
    };
    let posts = collection(&state, "posts");
    let opts = WriteOpts::new(DocCopy::Published);
    in_tx::<_, ApiError>(&pool, async |tx| {
        let mut ids = Vec::new();
        for title in ["hidden", "locked", "open"] {
            let body = Input::Json(json!({"title": title}));
            ids.push(create_in(tx, &as_ada, &posts, body, &opts).await?.doc.id);
        }
        let patch = || Input::Json(json!({"title": "changed"}));
        let hidden = update_in(tx, &as_eve, &posts, ids[0], patch(), &opts).await;
        assert!(
            matches!(hidden, Err(ApiError::NotFound)),
            "{:?}",
            hidden.err()
        );
        let locked = update_in(tx, &as_eve, &posts, ids[1], patch(), &opts).await;
        assert_eq!(
            forbidden(locked),
            "An access rule doesn't let you change this document."
        );
        let open = update_in(tx, &as_eve, &posts, ids[2], patch(), &opts).await?;
        assert!(matches!(open, Updated::Changed(_)));
        Ok(End::Rollback(()))
    })
    .await
    .unwrap();
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_tells_a_hidden_draft_of_a_visible_published_copy_403(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[json!({"slug": "posts", "versions": {"drafts": true},
            "access": {"read": {"title": {"not_equals": "hidden"}}},
            "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let publisher = admin(&state).await;
    let eve = user(&state, "eve@example.com", "editor").await;
    let posts = collection(&state, "posts");
    let ctx = |access| WriteCtx {
        state: &state,
        access,
    };
    let published = WriteOpts::new(DocCopy::Published);
    in_tx::<_, ApiError>(&pool, async |tx| {
        let body = Input::Json(json!({"title": "shown"}));
        let doc = create_in(tx, &ctx(&publisher), &posts, body, &published).await?;
        let id = doc.doc.id;
        // A draft over it that the read rule hides.
        sqlx::query(
            "UPDATE documents SET draft = jsonb_set(published, '{title}', '\"hidden\"') \
             WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
        let patch = || Input::Json(json!({"title": "changed"}));
        let opts = WriteOpts::new(DocCopy::Draft);
        let got = update_in(tx, &ctx(&eve), &posts, id, patch(), &opts).await;
        forbidden(got);
        let unknown = Uuid::now_v7();
        let got = update_in(tx, &ctx(&eve), &posts, unknown, patch(), &opts).await;
        assert!(matches!(got, Err(ApiError::NotFound)), "{:?}", got.err());
        Ok(End::Rollback(()))
    })
    .await
    .unwrap();
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_in_replaces_markdown_over_a_link_written_earlier_in_the_transaction(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let state = state(
        &pool,
        dir.path(),
        &[
            json!({"slug": "authors", "fields": [
                {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}
            ]}),
            json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "body", "type": "richText", "relationTo": ["authors"]}
            ]}),
        ],
    )
    .await;
    let access = admin(&state).await;
    let ctx = WriteCtx {
        state: &state,
        access: &access,
    };
    let (authors, posts) = (collection(&state, "authors"), collection(&state, "posts"));
    let opts = WriteOpts::new(DocCopy::Published);
    let (ann, linked, body) = in_tx::<_, ApiError>(&pool, async |tx| {
        let a = author(tx, &ctx, &authors, "Ann").await?;
        // A relationship node: what a Markdown write keeps when its writer can't read it.
        let node = json!({"type": "relationship",
            "attrs": {"relationTo": "authors", "value": a.doc.id}});
        let body = json!({"type": "doc", "content": [node]});
        let p = json!({"title": "t", "body": body});
        let p = create_in(tx, &ctx, &posts, Input::Json(p), &opts).await?;
        let md = |text: &str| json!({"format": "markdown", "value": text});
        let linked = p.doc.data.0["body"].to_string();
        let patch = Input::Json(json!({"body": md("no link now")}));
        let Updated::Changed(w) = update_in(tx, &ctx, &posts, p.doc.id, patch, &opts).await? else {
            panic!("a change was written");
        };
        Ok(End::Rollback((
            a.doc.id,
            linked,
            w.doc.data.0["body"].to_string(),
        )))
    })
    .await
    .unwrap();
    assert!(linked.contains(&ann.to_string()), "{linked}");
    // Read as a node the caller sees, so it's replaced, not kept as one they can't.
    assert!(!body.contains(&ann.to_string()), "{body}");
    assert!(body.contains("no link now"), "{body}");
    assert_eq!(count(&pool).await, 0);
}
