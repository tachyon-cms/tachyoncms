mod common;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use common::{ADMIN, PASSWORD, Res, add_user, assert_problem, send, send_body, signed_in};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{ImportConfig, Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
use uuid::Uuid;

/// A server whose files and spools sit in a directory of its own, set up with its Admin.
struct Site {
    /// No session: sign in to it as someone.
    raw: Router,
    admin: Router,
    pool: PgPool,
    dir: tempfile::TempDir,
}

impl Site {
    fn spool(&self) -> PathBuf {
        self.dir.path().join("spool")
    }

    fn stored(&self, id: &str) -> PathBuf {
        let tenant = tachyon_db::DEFAULT_TENANT;
        self.dir
            .path()
            .join(format!("store/_transfers/{tenant}/{id}"))
    }

    async fn as_role(&self, email: &str, role: &str) -> Router {
        add_user(&self.pool, email, role).await;
        signed_in(self.raw.clone(), email).await
    }
}

async fn site_with(pool: &PgPool, import: ImportConfig) -> Site {
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    let configs = BTreeMap::from([(
        "default".to_owned(),
        StorageConfig::local(dir.path().join("store")),
    )]);
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: spool,
            storages: Arc::new(Storages::open(&configs).unwrap()),
            ..UploadsConfig::default()
        },
        import,
        ..Options::default()
    };
    let raw = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    common::until_time_indexes(pool).await;
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&raw, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let admin = signed_in(raw.clone(), ADMIN).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "posts", "fields": [{"name": "title", "type": "text"},
                                           {"name": "price", "type": "number"}]}),
        ),
    )
    .await;
    Site {
        raw,
        admin,
        pool: pool.clone(),
        dir,
    }
}

async fn site(pool: &PgPool) -> Site {
    site_with(pool, ImportConfig::default()).await
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// Uploads `bytes` as `name` to `POST /api/admin/transfers?{query}`.
async fn upload(app: &Router, query: &str, name: &str, bytes: &[u8]) -> Res {
    let (kind, body) = common::multipart(Some(bytes), name, None);
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/admin/transfers?{query}"))
        .header("content-type", kind);
    send_body(app, req, Body::from(body)).await
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

const CSV: &[u8] = b"title,price\nA,1\nB,2\nC,3\nD,4\nE,5\nF,6\nG,7\n";

fn spooled(site: &Site) -> usize {
    std::fs::read_dir(site.spool()).unwrap().count()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn uploading_a_csv_answers_its_columns_and_five_rows(pool: PgPool) {
    let site = site(&pool).await;
    let res = upload(&site.admin, "collection=posts&kind=import", "p.csv", CSV).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["format"], "csv");
    assert_eq!(res.json["size"], CSV.len());
    assert_eq!(res.json["preview"]["columns"], json!(["title", "price"]));
    let rows = res.json["preview"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0], json!(["A", "1"]));
    let id = res.json["id"].as_str().unwrap();
    assert_eq!(std::fs::read(site.stored(id)).unwrap(), CSV);
    let (state, filename, expires): (String, String, bool) = sqlx::query_as(
        "SELECT state, filename, expires_at > now() + interval '6 days' FROM transfers WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), filename.as_str(), expires),
        ("uploaded", "p.csv", true)
    );
    assert_eq!(spooled(&site), 0, "the spool is gone");
    // JSON and NDJSON answer their keys.
    let res = upload(
        &site.admin,
        "collection=posts",
        "p.json",
        br#"[{"title":"A"},{"price":2}]"#,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["format"], "json");
    assert_eq!(res.json["preview"]["columns"], json!(["title", "price"]));
    let res = upload(
        &site.admin,
        "collection=posts",
        "p.ndjson",
        b"{\"title\":\"A\"}\n",
    )
    .await;
    assert_eq!(res.json["format"], "ndjson");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_gzipped_csv_is_detected_by_its_bytes_not_its_name(pool: PgPool) {
    let site = site(&pool).await;
    let res = upload(&site.admin, "collection=posts", "data.txt", &gz(CSV)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["format"], "csv");
    assert_eq!(res.json["preview"]["columns"], json!(["title", "price"]));
    // A name ending .gz doesn't make plain bytes gzip.
    let res = upload(&site.admin, "collection=posts", "data.csv.gz", CSV).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["preview"]["rows"].as_array().unwrap().len(), 5);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_zip_is_refused(pool: PgPool) {
    let site = site(&pool).await;
    let res = upload(
        &site.admin,
        "collection=posts",
        "p.csv",
        b"PK\x03\x04\x14\x00rest",
    )
    .await;
    assert_problem(&res, 415);
    assert_eq!(
        res.json["detail"],
        "Archives can't be imported; upload the file itself."
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM transfers")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_gzip_bomb_stops_at_the_decompressed_cap(pool: PgPool) {
    let import = ImportConfig {
        max_file_size: 1_000_000,
        ..ImportConfig::default()
    };
    let site = site_with(&pool, import).await;
    let bomb = gz(&vec![b'a'; 10_000_000]);
    assert!(bomb.len() < 1_000_000);
    let res = upload(&site.admin, "collection=posts", "p.csv.gz", &bomb).await;
    assert_problem(&res, 413);
    assert_eq!(
        res.json["detail"],
        "This file is larger than 1000000 bytes once uncompressed."
    );
    // A plain file past the cap is refused as it streams in.
    let res = upload(
        &site.admin,
        "collection=posts",
        "p.csv",
        &vec![b'a'; 1_000_001],
    )
    .await;
    assert_problem(&res, 413);
    assert_eq!(
        res.json["detail"],
        "This file is larger than 1000000 bytes."
    );
    assert_eq!(spooled(&site), 0);
    assert!(!site.dir.path().join("store/_transfers").exists());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_viewer_is_refused_before_spooling(pool: PgPool) {
    let site = site(&pool).await;
    let viewer = site.as_role("viewer@example.com", "viewer").await;
    // A body that never ends: a spool would wait on it, the refusal doesn't.
    let (kind, head) = common::multipart(Some(CSV), "p.csv", None);
    let head = head[..head.len() / 2].to_vec();
    for (app, status) in [(&viewer, 403), (&site.raw, 401)] {
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(head.clone())])
            .chain(futures_util::stream::pending());
        let req = Request::builder()
            .method("POST")
            .uri("/api/admin/transfers?collection=posts")
            .header("content-type", kind.clone());
        let body = Body::from_stream(stream);
        let res = send_body(app, req, body).await;
        assert_problem(&res, status);
    }
    assert_eq!(spooled(&site), 0);
    // Without a collection, only an Admin: a WordPress export.
    let editor = site.as_role("editor@example.com", "editor").await;
    let res = upload(&editor, "", "site.xml", b"<rss>").await;
    assert_problem(&res, 403);
    let res = upload(&editor, "collection=nowhere", "p.csv", CSV).await;
    assert_problem(&res, 404);
    let res = upload(&editor, "collection=users", "p.csv", CSV).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_body_over_json_limit_is_accepted_under_the_import_limit(pool: PgPool) {
    let site = site(&pool).await;
    let mut big = b"title,price\n".to_vec();
    while big.len() < 11 << 20 {
        big.extend_from_slice(b"a long enough title for a row,12345\n");
    }
    let res = upload(&site.admin, "collection=posts", "big.csv", &big).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["size"], big.len());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_csv_without_a_collection_is_422(pool: PgPool) {
    let site = site(&pool).await;
    let res = upload(&site.admin, "", "p.csv", CSV).await;
    assert_problem(&res, 422);
    let text = res.json.to_string();
    assert!(
        text.contains("Choose a collection to import a CSV or JSON file into."),
        "{text}"
    );
    let wxr = br#"<?xml version="1.0"?><rss xmlns:wp="http://wordpress.org/export/1.2/">"#;
    let res = upload(&site.admin, "", "site.xml", wxr).await;
    assert_problem(&res, 422);
    let text = res.json.to_string();
    assert!(
        text.contains("WordPress import isn't available yet."),
        "{text}"
    );
    let res = upload(&site.admin, "collection=posts&kind=export", "p.csv", CSV).await;
    assert_problem(&res, 400);
    // A JSON body isn't a file.
    let res = call(
        &site.admin,
        "POST",
        "/api/admin/transfers?collection=posts",
        Some(json!({})),
    )
    .await;
    assert_problem(&res, 400);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_source_file_is_not_served_by_the_file_route(pool: PgPool) {
    let site = site(&pool).await;
    ok(
        &site.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]})),
    )
    .await;
    let res = upload(&site.admin, "collection=posts", "p.csv", CSV).await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    assert!(site.stored(&id).exists());
    let tenant = tachyon_db::DEFAULT_TENANT;
    for uri in [
        format!("/api/media/file/{id}"),
        format!("/api/posts/file/{id}"),
        format!("/api/media/file/_transfers%2F{tenant}%2F{id}"),
        format!("/api/media/file/..%2F_transfers%2F{tenant}%2F{id}"),
    ] {
        let res = call(&site.admin, "GET", &uri, None).await;
        assert_problem(&res, 404);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_public_storage_keeps_no_transfers(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let mut public = StorageConfig::local(dir.path().join("store"));
    public.public_url = Some("https://cdn.example.com/".parse().unwrap());
    let configs = BTreeMap::from([("default".to_owned(), public)]);
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: dir.path().to_path_buf(),
            storages: Arc::new(Storages::open(&configs).unwrap()),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let raw = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    assert_eq!(
        send(&raw, "POST", "/api/setup", Some(&body.to_string()))
            .await
            .status,
        201
    );
    let admin = signed_in(raw, ADMIN).await;
    let schema = json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let res = upload(&admin, "collection=posts", "p.csv", CSV).await;
    assert_problem(&res, 503);
    assert!(!dir.path().join("store/_transfers").exists());
    // A storage that isn't configured stops the server from starting.
    let options = Options {
        import: ImportConfig {
            storage: Some("nowhere".into()),
            ..ImportConfig::default()
        },
        ..Options::default()
    };
    let err = tachyon_api::router_with(pool.clone(), options)
        .await
        .err()
        .unwrap();
    assert_eq!(
        err.to_string(),
        "import.storage is `nowhere`, which isn't a configured storage"
    );
}
