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
    let options = Options {
        import,
        ..Options::default()
    };
    site_opts(pool, options).await
}

/// `site` on `options`, its files and spools put in a directory of its own.
async fn site_opts(pool: &PgPool, options: Options) -> Site {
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
        ..options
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

/// What `uri` answers, as raw bytes with its headers.
async fn raw(app: &Router, uri: &str) -> (u16, axum::http::HeaderMap, Vec<u8>) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = Request::get(uri).body(Body::empty()).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status().as_u16(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}

async fn uploaded(app: &Router) -> String {
    let res = upload(app, "collection=posts", "p.csv", CSV).await;
    assert_eq!(res.status, 201, "{}", res.json);
    res.json["id"].as_str().unwrap().to_owned()
}

/// Every route of one transfer.
fn routes_of(id: &str) -> Vec<(&'static str, String)> {
    let at = format!("/api/admin/transfers/{id}");
    vec![
        ("GET", at.clone()),
        ("GET", format!("{at}/rows")),
        ("GET", format!("{at}/report.csv")),
        ("GET", format!("{at}/file")),
        ("DELETE", at),
    ]
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn another_editors_transfer_is_404(pool: PgPool) {
    let site = site(&pool).await;
    let ed = site.as_role("ed@example.com", "editor").await;
    let other = site.as_role("other@example.com", "editor").await;
    let id = uploaded(&ed).await;
    for (method, uri) in routes_of(&id) {
        assert_problem(&call(&other, method, &uri, None).await, 404);
    }
    let list = ok(&other, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 0);
    let mine = ok(&ed, "GET", &format!("/api/admin/transfers/{id}"), None).await;
    assert_eq!(mine["state"], "uploaded");
    assert_eq!(mine["collection"], "posts");
    assert_eq!(mine["progress"]["size"], CSV.len());
    assert_problem(
        &call(&ed, "GET", "/api/admin/transfers/not-an-id", None).await,
        404,
    );
    let (status, headers, bytes) = raw(&ed, &format!("/api/admin/transfers/{id}/file")).await;
    assert_eq!(status, 200);
    assert_eq!(bytes, CSV);
    let disposition = headers["content-disposition"].to_str().unwrap();
    assert!(
        disposition.starts_with("attachment; filename=\"p.csv\""),
        "{disposition}"
    );
    assert_eq!(headers["cache-control"], "private, no-store");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_lists_everyones_with_names(pool: PgPool) {
    let site = site(&pool).await;
    let ed = site.as_role("ed@example.com", "editor").await;
    let theirs = uploaded(&ed).await;
    let mine = uploaded(&site.admin).await;
    let list = ok(&site.admin, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 2);
    let docs = list["docs"].as_array().unwrap();
    assert_eq!(docs[0]["id"], mine.as_str(), "newest first");
    assert_eq!(docs[1]["id"], theirs.as_str());
    assert_eq!(docs[1]["createdByName"], "editor");
    assert_eq!(docs[0]["createdByName"], "Ada");
    let page = ok(
        &site.admin,
        "GET",
        "/api/admin/transfers?limit=1&page=2",
        None,
    )
    .await;
    assert_eq!(page["docs"][0]["id"], theirs.as_str());
    assert_eq!(page["hasNextPage"], false);
    let list = ok(&ed, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 1);
    let none = ok(&site.admin, "GET", "/api/admin/transfers?state=done", None).await;
    assert_eq!(none["totalDocs"], 0);
    let none = ok(
        &site.admin,
        "GET",
        "/api/admin/transfers?collection=nowhere",
        None,
    )
    .await;
    assert_eq!(none["totalDocs"], 0);
    assert_problem(
        &call(&site.admin, "GET", "/api/admin/transfers?limit=101", None).await,
        400,
    );
    assert_problem(
        &call(&site.raw, "GET", "/api/admin/transfers", None).await,
        401,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_without_the_collection_scope_cannot_read_a_transfer(pool: PgPool) {
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    let key = async |scopes: Value| {
        let body = json!({"name": "k", "scopes": scopes});
        let res = ok(&site.admin, "POST", "/api/auth/keys", Some(body)).await;
        common::with_key(site.raw.clone(), res["key"].as_str().unwrap())
    };
    let reader = key(json!(["posts:read"])).await;
    for (method, uri) in routes_of(&id) {
        assert_problem(&call(&reader, method, &uri, None).await, 404);
    }
    let list = ok(&reader, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 0);
    let writer = key(json!(["posts:write"])).await;
    ok(&writer, "GET", &format!("/api/admin/transfers/{id}"), None).await;
    let list = ok(&writer, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 1);
    // And it may upload there, but not a WordPress export: that takes `admin`.
    assert_eq!(
        upload(&writer, "collection=posts", "p.csv", CSV)
            .await
            .status,
        201
    );
    assert_problem(
        &upload(&reader, "collection=posts", "p.csv", CSV).await,
        403,
    );
    assert_problem(&upload(&writer, "", "site.xml", b"<rss>").await, 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn report_csv_escapes_formula_cells(pool: PgPool) {
    use tachyon_db::transfers::{LedgerRow, insert_rows_in};
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    let uuid: Uuid = id.parse().unwrap();
    let long = "x".repeat(300);
    let rows = [
        LedgerRow {
            phase: "write".into(),
            seq: 0,
            line: Some(2),
            source_key: Some("=HYPERLINK(1)".into()),
            outcome: "failed".into(),
            collection_id: None,
            document_id: None,
            notes: Some(json!([
                {"path": "title", "message": "=cmd", "code": "x"},
                {"path": "price", "message": long, "code": "y"},
            ])),
        },
        LedgerRow {
            phase: "write".into(),
            seq: 1,
            line: Some(3),
            source_key: Some("b".into()),
            outcome: "created".into(),
            collection_id: None,
            document_id: Some(uuid),
            notes: None,
        },
    ];
    let mut conn = pool.acquire().await.unwrap();
    insert_rows_in(&mut conn, uuid, "dry", &rows).await.unwrap();
    let (status, headers, bytes) = raw(
        &site.admin,
        &format!("/api/admin/transfers/{id}/report.csv"),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "text/csv; charset=utf-8");
    let text = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "line,key,outcome,document,field,message");
    assert_eq!(lines[1], "2,'=HYPERLINK(1),failed,,title,'=cmd");
    assert_eq!(
        lines[2],
        format!("2,'=HYPERLINK(1),failed,,price,{}", "x".repeat(200))
    );
    assert_eq!(lines[3], format!("3,b,created,{id},,"));
    let failed = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}/rows?outcome=failed"),
        None,
    )
    .await;
    assert_eq!(failed["totalDocs"], 1);
    assert_eq!(failed["docs"][0]["notes"][1]["message"], "x".repeat(200));
    let real = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}/rows?pass=real"),
        None,
    )
    .await;
    assert_eq!(real["totalDocs"], 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_removes_record_rows_and_file(pool: PgPool) {
    use tachyon_db::transfers::{LedgerRow, insert_rows_in};
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    let uuid: Uuid = id.parse().unwrap();
    let row = LedgerRow {
        phase: "write".into(),
        seq: 0,
        line: Some(2),
        source_key: None,
        outcome: "created".into(),
        collection_id: None,
        document_id: None,
        notes: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    insert_rows_in(&mut conn, uuid, "real", &[row])
        .await
        .unwrap();
    drop(conn);
    assert!(site.stored(&id).exists());
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert!(!site.stored(&id).exists());
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM transfers) + (SELECT count(*) FROM transfer_rows)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    assert_problem(
        &call(
            &site.admin,
            "GET",
            &format!("/api/admin/transfers/{id}"),
            None,
        )
        .await,
        404,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_running_transfer_cannot_be_deleted(pool: PgPool) {
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    for state in ["running", "dry_running"] {
        sqlx::query("UPDATE transfers SET state = $2 WHERE id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        let res = call(
            &site.admin,
            "DELETE",
            &format!("/api/admin/transfers/{id}"),
            None,
        )
        .await;
        assert_problem(&res, 409);
        assert_eq!(res.json["code"], "running");
        assert!(site.stored(&id).exists());
    }
}

/// A site with one job worker, and what its worker notes it's running.
async fn swept_site(pool: &PgPool) -> (Site, tachyon_api::RunningJobs) {
    let running = tachyon_api::RunningJobs::default();
    let options = Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            running: running.clone(),
            ..Default::default()
        },
        ..Options::default()
    };
    (site_opts(pool, options).await, running)
}

/// Runs the hourly cleanup sweep now, to its end.
async fn sweep_now(pool: &PgPool, running: &tachyon_api::RunningJobs) {
    let sweep: Uuid = sqlx::query_scalar(
        "UPDATE jobs SET run_at = now() WHERE kind = 'file_cleanup_sweep' AND state = 'queued'
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    for _ in 0..600 {
        let (state, ..) = common::job_row(pool, sweep).await;
        if state == "done" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    common::until_runs_end(running).await;
}

async fn expire(pool: &PgPool, id: &str, state: &str) {
    sqlx::query(
        "UPDATE transfers SET expires_at = now() - interval '1 minute', state = $2 WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .bind(state)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_removes_expired_transfers_and_files(pool: PgPool) {
    let (site, running) = swept_site(&pool).await;
    let old = uploaded(&site.admin).await;
    let young = uploaded(&site.admin).await;
    let busy = uploaded(&site.admin).await;
    expire(&pool, &old, "uploaded").await;
    expire(&pool, &busy, "running").await;
    sweep_now(&pool, &running).await;
    let get = async |id: &str| {
        call(
            &site.admin,
            "GET",
            &format!("/api/admin/transfers/{id}"),
            None,
        )
        .await
    };
    assert_problem(&get(&old).await, 404);
    assert!(!site.stored(&old).exists(), "its file went with it");
    assert_eq!(get(&young).await.status, 200, "within keep_days, it's kept");
    assert!(site.stored(&young).exists());
    assert_eq!(
        get(&busy).await.status,
        200,
        "a running one waits until it finishes"
    );
    assert!(site.stored(&busy).exists());
}

#[cfg(unix)]
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_that_cant_be_stored_leaves_no_transfer(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;
    let site = site(&pool).await;
    let store = site.dir.path().join("store");
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
    let res = upload(&site.admin, "collection=posts", "p.csv", CSV).await;
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_problem(&res, 503);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM transfers")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(spooled(&site), 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_takes_a_hundred_a_run(pool: PgPool) {
    let (site, running) = swept_site(&pool).await;
    let id = uploaded(&site.admin).await;
    expire(&pool, &id, "uploaded").await;
    // 100 more, copies of its record without files of their own.
    sqlx::query(
        "INSERT INTO transfers (id, tenant_id, kind, format, state, storage, key, filename, size,
                                sha256, created_by, expires_at)
         SELECT gen_random_uuid(), tenant_id, kind, format, state, storage,
                '_transfers/none/' || n, filename, size, sha256, created_by, expires_at
         FROM transfers, generate_series(1, 100) AS n WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let left = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM transfers")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    sweep_now(&pool, &running).await;
    assert_eq!(left().await, 1, "a hundred a run");
    sweep_now(&pool, &running).await;
    assert_eq!(left().await, 0, "the rest on the next");
}

#[cfg(unix)]
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_storage_failure_rolls_the_delete_back(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;
    use tachyon_db::transfers::{LedgerRow, insert_rows_in};
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    let row = LedgerRow {
        phase: "write".into(),
        seq: 0,
        line: Some(2),
        source_key: None,
        outcome: "created".into(),
        collection_id: None,
        document_id: None,
        notes: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    insert_rows_in(&mut conn, id.parse().unwrap(), "real", &[row])
        .await
        .unwrap();
    drop(conn);
    let dir = site.stored(&id).parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_problem(&res, 503);
    assert!(site.stored(&id).exists());
    let kept: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM transfers), (SELECT count(*) FROM transfer_rows)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, (1, 1), "the record and its ledger are still there");
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "and go once storage works: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_needs_admin_once_the_collection_is_gone(pool: PgPool) {
    let site = site(&pool).await;
    let id = uploaded(&site.admin).await;
    let body = json!({"name": "k", "scopes": ["posts:write"]});
    let res = ok(&site.admin, "POST", "/api/auth/keys", Some(body)).await;
    let writer = common::with_key(site.raw.clone(), res["key"].as_str().unwrap());
    ok(&writer, "GET", &format!("/api/admin/transfers/{id}"), None).await;
    let res = call(&site.admin, "DELETE", "/api/admin/collections/posts", None).await;
    assert!(res.status.is_success(), "{}", res.json);
    for (method, uri) in routes_of(&id) {
        assert_problem(&call(&writer, method, &uri, None).await, 404);
    }
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(
        t["collection"],
        Value::Null,
        "an Admin's session still sees it"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_creator_who_lost_the_role_loses_the_transfer(pool: PgPool) {
    let site = site(&pool).await;
    let user = add_user(&pool, "ed@example.com", "editor").await;
    let ed = signed_in(site.raw.clone(), "ed@example.com").await;
    let id = uploaded(&ed).await;
    let demote = json!({"role": "viewer"});
    ok(
        &site.admin,
        "PATCH",
        &format!("/api/users/{user}"),
        Some(demote),
    )
    .await;
    let ed = signed_in(site.raw.clone(), "ed@example.com").await;
    for (method, uri) in routes_of(&id) {
        assert_problem(&call(&ed, method, &uri, None).await, 404);
    }
    let list = ok(&ed, "GET", "/api/admin/transfers", None).await;
    assert_eq!(list["totalDocs"], 0, "left out of their list");
    // An Admin still sees it, and once its creator is deleted, still deletes it.
    ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    let res = call(&site.admin, "DELETE", &format!("/api/users/{user}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}
