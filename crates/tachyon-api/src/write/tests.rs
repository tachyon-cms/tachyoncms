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
    let users = ensure_users_collection(&state.pool).await.unwrap();
    let new = NewAccount {
        email: "ada@example.com",
        name: "Ada",
        password_hash: "x",
        role: "admin",
    };
    let me = create_account(&state.pool, &users, &new, None)
        .await
        .unwrap();
    let abilities = builtin_roles()
        .into_iter()
        .find(|r| r.0 == "admin")
        .unwrap()
        .2;
    let principal = Principal::User {
        identity: Identity {
            user_id: me,
            role: "admin".into(),
            abilities,
        },
        session: Uuid::now_v7(),
        cookie: false,
    };
    Access::new(state, principal, Reach::Everything)
        .await
        .unwrap()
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
    let bytes = tachyon_media::fixtures::encoded(
        &tachyon_media::fixtures::gradient(3, 2),
        image::ImageFormat::Png,
    );
    let mut file = tachyon_media::spool_in(dir.path()).unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    let spool = Spool {
        file,
        len: bytes.len() as u64,
        head: bytes[..bytes.len().min(HEAD)].to_vec(),
        name: "a.png".into(),
        sha256: Some(tachyon_media::sha256_hex(&bytes)),
    };
    let input = Input::Upload {
        payload: json!({"alt": "a"}),
        file: Incoming::Spooled(spool),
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
