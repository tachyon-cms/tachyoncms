//! Creating and replacing files with `multipart/form-data`.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use common::{
    ADMIN, BOUNDARY, PASSWORD, Res, add_user, assert_problem, multipart, png, send, send_body,
    signed_in, upload,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{JobsConfig, Options, UploadsConfig};
use tachyon_db::files::{self, CLEANUP, NewFile};
use tachyon_media::fixtures;
use tachyon_media::sha256_hex as sha;
use tachyon_media::storage::{StorageConfig, Storages, object_key};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

/// A spool directory and a storage root of a test's own.
struct Dirs {
    temp: PathBuf,
    root: PathBuf,
    /// Removed, with everything in it, when the test is done.
    _base: tempfile::TempDir,
}

fn dirs() -> Dirs {
    let base = tempfile::Builder::new()
        .prefix("tachyon-uploads-")
        .tempdir()
        .unwrap();
    let d = Dirs {
        temp: base.path().join("spool"),
        root: base.path().join("store"),
        _base: base,
    };
    std::fs::create_dir_all(&d.temp).unwrap();
    std::fs::create_dir_all(&d.root).unwrap();
    d
}

fn options(d: &Dirs, workers: usize) -> Options {
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&d.root),
    )]))
    .unwrap();
    Options {
        jobs: JobsConfig {
            workers,
            ..JobsConfig::default()
        },
        uploads: UploadsConfig {
            temp_dir: d.temp.clone(),
            storages: Arc::new(storages),
            // Pastes reach fixture servers on 127.0.0.1 through skipSafeFetch.
            allow_skip_safe_fetch: true,
            ..UploadsConfig::default()
        },
        ..Options::default()
    }
}

async fn router(pool: &PgPool, d: &Dirs) -> Router {
    tachyon_api::router_with(pool.clone(), options(d, 0))
        .await
        .unwrap()
}

/// The API over `d`, set up and signed in as its first Admin.
async fn admin(pool: &PgPool, d: &Dirs) -> Router {
    let app = router(pool, d).await;
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

/// The API over `d`, signed in as a new user with `role`.
async fn as_role(pool: &PgPool, d: &Dirs, email: &str, role: &str) -> Router {
    add_user(pool, email, role).await;
    signed_in(router(pool, d).await, email).await
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// Creates `slug`, an upload collection with an `alt` text field, `extra` merged in.
async fn collection(app: &Router, slug: &str, extra: Value) {
    let mut schema = json!({
        "slug": slug, "upload": true,
        "fields": [{"name": "alt", "type": "text"}]
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    ok(app, "POST", "/api/admin/collections", Some(schema)).await;
}

/// A multipart body to `uri` with a 200 kB file that's cut off halfway: a handler that reads
/// it answers 400, so a 403 shows it was never read.
async fn cut_off(app: &Router, method: &str, uri: &str) -> Res {
    let (kind, body) = multipart(Some(&[b'a'; 200_000]), "a.txt", None);
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = vec![
        Ok(body[..body.len() / 2].to_vec()),
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "gone",
        )),
    ];
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", kind);
    send_body(
        app,
        req,
        Body::from_stream(futures_util::stream::iter(chunks)),
    )
    .await
}

/// Everything under `dir`, recursively.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_in(&path));
        } else {
            out.push(path);
        }
    }
    out
}

/// The file the copy of document `id` holds.
async fn held(pool: &PgPool, id: &str, column: &str) -> Option<Uuid> {
    let sql = match column {
        "published_file" => "SELECT published_file FROM documents WHERE id = $1",
        _ => "SELECT draft_file FROM documents WHERE id = $1",
    };
    sqlx::query_scalar(sql)
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn state_of(pool: &PgPool, file: Uuid) -> String {
    files::get(pool, file).await.unwrap().state
}

async fn file_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM files")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Polls `check` until it holds, for up to 20 s.
async fn until<F: AsyncFn() -> bool>(what: &str, check: F) {
    for _ in 0..400 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting until {what}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_creates_a_document(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"imageSizes": [{"name": "thumbnail", "width": 100}]}}),
    )
    .await;
    let image = png(3, 2);
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&image),
        "cat.png",
        Some(&json!({"alt": "x"})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let doc = &res.json;
    assert_eq!(doc["filename"], "cat.png");
    assert_eq!(doc["mimeType"], "image/png");
    assert_eq!(doc["filesize"], image.len());
    assert_eq!(doc["width"], 3, "{doc}");
    assert_eq!(doc["height"], 2, "{doc}");
    assert!(doc["blurhash"].is_string(), "{doc}");
    assert_eq!(doc["focalX"], 50);
    assert_eq!(doc["focalY"], 50);
    assert_eq!(doc["alt"], "x");
    assert_eq!(doc["sizes"], json!({"thumbnail": null}));
    assert_eq!(doc["url"], "http://localhost:3000/api/images/file/cat.png");
    assert_eq!(
        doc["thumbnailURL"], doc["url"],
        "an image is its own thumbnail"
    );
    let id = doc["id"].as_str().unwrap();
    let file = held(&pool, id, "published_file").await.expect("a file");
    let row = files::get(&pool, file).await.unwrap();
    assert_eq!(row.state, "live");
    assert_eq!(row.filename, "cat.png");
    assert_eq!(std::fs::read(d.root.join(&row.key)).unwrap(), image);
    assert!(files_in(&d.temp).is_empty(), "the spool file is gone");
    // A second file under the same name is numbered.
    let res = upload(&app, "POST", "/api/images", Some(&image), "cat.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["filename"], "cat-1.png");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sniffing_ignores_the_name_and_type(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"mimeTypes": ["image/*"]}}),
    )
    .await;
    let html = b"<!DOCTYPE html><html><script>alert(1)</script></html>";
    let res = upload(&app, "POST", "/api/images", Some(html), "a.png", None).await;
    assert_problem(&res, 415);
    let detail = res.json["detail"].as_str().unwrap();
    assert!(detail.contains("text/html"), "{detail}");
    assert!(detail.contains("image/*"), "{detail}");
    assert_eq!(file_rows(&pool).await, 0);
    assert!(files_in(&d.root).is_empty());
    assert!(files_in(&d.temp).is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn restricted_types_are_refused(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    collection(
        &app,
        "anything",
        json!({"upload": {"allowRestrictedFileTypes": true}}),
    )
    .await;
    let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
    elf.extend_from_slice(&[0; 64]);
    let script = b"#!/bin/sh\necho hi\n".to_vec();
    let mut pe = b"MZ\x90\0\x03\0\0\0".to_vec();
    pe.resize(64, 0);
    let mut macho = b"\xCF\xFA\xED\xFE".to_vec();
    macho.resize(64, 0);
    for (bytes, name) in [
        (&elf, "tool.bin"),
        (&script, "notes.txt"),
        (&pe, "a.bin"),
        (&macho, "b.bin"),
    ] {
        let res = upload(&app, "POST", "/api/files", Some(bytes), name, None).await;
        assert_problem(&res, 415);
        let res = upload(&app, "POST", "/api/anything", Some(bytes), name, None).await;
        assert_eq!(res.status, 201, "{name}: {}", res.json);
    }
    // A plain text file named like a script is refused by its name.
    let res = upload(&app, "POST", "/api/files", Some(b"hello"), "run.sh", None).await;
    assert_problem(&res, 415);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn over_the_limit_is_413(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({"upload": {"filesizeLimit": 1000}})).await;
    let res = upload(
        &app,
        "POST",
        "/api/files",
        Some(&[b'a'; 1001]),
        "a.txt",
        None,
    )
    .await;
    assert_problem(&res, 413);
    let detail = res.json["detail"].as_str().unwrap();
    assert!(detail.contains("1000"), "{detail}");
    assert!(files_in(&d.temp).is_empty());
    assert_eq!(file_rows(&pool).await, 0);
    let res = upload(
        &app,
        "POST",
        "/api/files",
        Some(&[b'a'; 1000]),
        "a.txt",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
}

/// A file streamed without a length, as a chunked request sends it, is held to the limit as
/// it arrives: a 413 once past it, the body left unread after that, nothing spooled and no
/// row. A missing `Content-Length` is no way round the limit.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_streamed_upload_without_a_length_stops_at_the_limit(pool: PgPool) {
    use futures_util::StreamExt;
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({"upload": {"filesizeLimit": 1000}})).await;
    let head = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\n"
    );
    // 64 MiB on offer, 64 KiB at a time.
    let pulled = Arc::new(AtomicUsize::new(0));
    let counted = pulled.clone();
    let chunks = futures_util::stream::iter(
        std::iter::once(head.into_bytes()).chain(std::iter::repeat_n(vec![b'a'; 1 << 16], 1 << 10)),
    )
    .map(move |c| {
        counted.fetch_add(c.len(), Ordering::SeqCst);
        Ok::<_, std::io::Error>(c)
    });
    let req = Request::builder().method("POST").uri("/api/files").header(
        "content-type",
        format!("multipart/form-data; boundary={BOUNDARY}"),
    );
    let res = send_body(&app, req, Body::from_stream(chunks)).await;
    assert_problem(&res, 413);
    let read = pulled.load(Ordering::SeqCst);
    assert!(read < 1 << 20, "read {read} bytes past a 1000-byte limit");
    assert!(files_in(&d.temp).is_empty(), "{:?}", files_in(&d.temp));
    assert_eq!(file_rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_aborted_upload_leaves_no_spool_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let (kind, body) = multipart(Some(&[b'a'; 200_000]), "a.txt", None);
    let half = body[..body.len() / 2].to_vec();
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = vec![
        Ok(half),
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "gone",
        )),
    ];
    let req = Request::builder()
        .method("POST")
        .uri("/api/files")
        .header("content-type", kind);
    let res = send_body(
        &app,
        req,
        Body::from_stream(futures_util::stream::iter(chunks)),
    )
    .await;
    assert_problem(&res, 400);
    assert!(files_in(&d.temp).is_empty(), "{:?}", files_in(&d.temp));
    assert_eq!(file_rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_crash_s_spools_are_swept_at_startup(pool: PgPool) {
    let d = dirs();
    let left = d
        .temp
        .join(format!("{}crashed", tachyon_media::SPOOL_PREFIX));
    let live = d.temp.join(format!("{}live", tachyon_media::SPOOL_PREFIX));
    for (p, ago) in [(&left, 4_201), (&live, 3_000)] {
        std::fs::File::create(p)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(ago))
            .unwrap();
    }
    // Older than the upload timeout (10 min) and an hour more: no request could hold it.
    let _app = router(&pool, &d).await;
    assert!(!left.exists());
    assert!(live.exists());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn stray_parts_are_refused(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let b = common::BOUNDARY;
    let part = |name: &str| {
        format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"a.txt\"\r\n\r\nhello\r\n"
        )
    };
    for (body, named) in [
        (
            format!("{}{}--{b}--\r\n", part("file"), part("file")),
            "file",
        ),
        (
            format!("{}{}--{b}--\r\n", part("file"), part("extra")),
            "extra",
        ),
        (
            format!("--{b}\r\nContent-Disposition: form-data\r\n\r\nhello\r\n--{b}--\r\n"),
            "has no name",
        ),
    ]
    .into_iter()
    // Two JSON parts, under either name or both: the old part name is the same part.
    .chain(
        [
            ("_data", "_data"),
            ("_payload", "_payload"),
            ("_data", "_payload"),
            ("_payload", "_data"),
        ]
        .map(|(first, second)| {
            let json = |name: &str| {
                format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{{}}\r\n")
            };
            (
                format!("{}{}--{b}--\r\n", json(first), json(second)),
                "one `_data`",
            )
        }),
    ) {
        let req = Request::builder()
            .method("POST")
            .uri("/api/files")
            .header("content-type", format!("multipart/form-data; boundary={b}"));
        let res = send_body(&app, req, Body::from(body)).await;
        assert_problem(&res, 400);
        let detail = res.json["detail"].as_str().unwrap();
        assert!(detail.contains(named), "{detail}");
    }
    assert!(files_in(&d.temp).is_empty());
    assert_eq!(file_rows(&pool).await, 0);
    // A `_data` that isn't JSON, under either name.
    let (kind, _) = multipart(None, "", None);
    for name in ["_data", "_payload"] {
        let body = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{{nope\r\n--{b}--\r\n"
        );
        let req = Request::builder()
            .method("POST")
            .uri("/api/files")
            .header("content-type", &kind);
        let res = send_body(&app, req, Body::from(body)).await;
        assert_problem(&res, 400);
        let detail = res.json["detail"].as_str().unwrap();
        assert!(detail.contains("`_data` isn't JSON"), "{detail}");
    }
}

/// The old part name still carries a document's fields beside a file, with the same cap as
/// `_data`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_old_part_name_still_works(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let (kind, body) = multipart(Some(b"hello"), "a.txt", Some(&json!({"alt": "old"})));
    let body = String::from_utf8(body)
        .unwrap()
        .replace("name=\"_data\"", "name=\"_payload\"");
    let req = Request::builder()
        .method("POST")
        .uri("/api/files")
        .header("content-type", &kind);
    let res = send_body(&app, req, Body::from(body)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["alt"], "old", "{}", res.json);
    // An update under the old name, with a new file.
    let uri = format!("/api/files/{}", res.json["id"].as_str().unwrap());
    let (_, body) = multipart(Some(b"again"), "b.txt", Some(&json!({"alt": "new"})));
    let body = String::from_utf8(body)
        .unwrap()
        .replace("name=\"_data\"", "name=\"_payload\"");
    let req = Request::builder()
        .method("PATCH")
        .uri(&uri)
        .header("content-type", &kind);
    let res = send_body(&app, req, Body::from(body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["alt"], "new", "{}", res.json);
    assert_eq!(res.json["filename"], "b.txt", "{}", res.json);
    // Over the cap, under either name, is a 413 naming `_data`.
    let b = common::BOUNDARY;
    let big = format!("{{\"alt\": \"{}\"}}", "a".repeat(10 * 1024 * 1024));
    for name in ["_data", "_payload"] {
        let body = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{big}\r\n--{b}--\r\n"
        );
        let req = Request::builder()
            .method("POST")
            .uri("/api/files")
            .header("content-type", &kind);
        let res = send_body(&app, req, Body::from(body)).await;
        assert_problem(&res, 413);
        let detail = res.json["detail"].as_str().unwrap();
        assert!(detail.contains("`_data` is over"), "{detail}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn files_required_on_create(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    collection(
        &app,
        "optional",
        json!({"upload": {"filesRequiredOnCreate": false}}),
    )
    .await;
    let alt = json!({"alt": "x"});
    for res in [
        call(&app, "POST", "/api/files", Some(alt.clone())).await,
        upload(&app, "POST", "/api/files", None, "", Some(&alt)).await,
    ] {
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], "file", "{}", res.json);
    }
    let doc = ok(&app, "POST", "/api/optional", Some(alt)).await;
    assert_eq!(doc["alt"], "x");
    assert_eq!(
        held(&pool, doc["id"].as_str().unwrap(), "published_file").await,
        None
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_insert_leaves_nothing_stored(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"fields": [
            {"name": "alt", "type": "text", "maxLength": 3},
            {"name": "code", "type": "text", "unique": true}
        ]}),
    )
    .await;
    let image = png(1, 1);
    // Refused by validation before anything is stored.
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&image),
        "a.png",
        Some(&json!({"alt": "too long"})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "alt");
    assert_eq!(file_rows(&pool).await, 0);
    assert!(files_in(&d.root).is_empty());
    assert!(files_in(&d.temp).is_empty());

    // Refused inside the document's transaction, once the object is stored: the value is
    // taken, which only the insert finds out.
    let code = json!({"code": "x"});
    let first = upload(
        &app,
        "POST",
        "/api/images",
        Some(&image),
        "a.png",
        Some(&code),
    )
    .await;
    assert_eq!(first.status, 201, "{}", first.json);
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&image),
        "b.png",
        Some(&code),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "code");
    // Its object and its row are deleted before the answer, with no cleanup left to run.
    assert_eq!(file_rows(&pool).await, 1, "only the first file's row");
    assert_eq!(files_in(&d.root).len(), 1, "only the first file's object");
    assert!(files_in(&d.temp).is_empty());
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = $1 AND state = 'queued' AND run_at <= now()",
    )
    .bind(CLEANUP)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(queued, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn pending_uploads_expire(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let c = tachyon_db::collections::get_by_slug(&pool, "files")
        .await
        .unwrap();
    // A reserve and its object, as an upload leaves them when it dies before its commit.
    let f = NewFile {
        collection_id: c.id,
        storage: "default",
        filename: "lost.txt",
        scope: "",
        mime_type: "text/plain",
        filesize: 5,
        width: None,
        height: None,
        focal: (50.0, 50.0),
        blurhash: None,
        sha256: None,
        stored_sha256: None,
        issued_to: None,
        document: None,
    };
    let file = files::reserve(&pool, &f, |id, name| {
        object_key(None, "files", id, name).map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let source = d.temp.join("source");
    std::fs::write(&source, b"hello").unwrap();
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&d.root),
    )]))
    .unwrap();
    storages
        .get("default")
        .unwrap()
        .put_file(&file.key, &source, "text/plain")
        .await
        .unwrap();
    std::fs::remove_file(&source).unwrap();
    // Within the grace, its cleanup isn't due yet.
    let run_at: OffsetDateTime =
        sqlx::query_scalar("SELECT run_at FROM jobs WHERE kind = $1 AND payload->>'file' = $2")
            .bind(CLEANUP)
            .bind(file.id.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(run_at > OffsetDateTime::now_utc() + time::Duration::minutes(59));
    // The grace runs out: the reserve and its cleanup both move two hours back.
    sqlx::query("UPDATE files SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(file.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET run_at = now() - interval '1 hour' WHERE kind = $1 AND payload->>'file' = $2",
    )
    .bind(CLEANUP)
    .bind(file.id.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1))
        .await
        .unwrap();
    until("the reserve is deleted", async || {
        files::get(&pool, file.id).await.is_err()
    })
    .await;
    assert!(!d.root.join(&file.key).exists());
    drop(app);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn replace_keeps_the_old_file_for_versions(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"versions": {"maxVersions": 10}})).await;
    let doc = upload(&app, "POST", "/api/images", Some(&png(1, 1)), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap().to_owned();
    let url = doc.json["url"].clone();
    assert_eq!(url, "http://localhost:3000/api/images/file/a.png");
    let old = held(&pool, &id, "published_file").await.unwrap();
    // As an image's placeholder will be, once there are some.
    sqlx::query(
        "UPDATE documents SET published = published || '{\"blurhash\": \"LKO2\"}' WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let bigger = png(4, 4);
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&bigger),
        "a.png",
        Some(&json!({"alt": "new"})),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["filename"], "a.png", "the same name");
    assert_eq!(res.json["url"], url, "the same url");
    assert_eq!(res.json["filesize"], bigger.len());
    assert_eq!(res.json["alt"], "new");
    assert!(res.json["blurhash"].is_string(), "{}", res.json);
    assert_ne!(res.json["blurhash"], "LKO2", "not the old file's");
    let new = held(&pool, &id, "published_file").await.unwrap();
    assert_ne!(new, old);
    assert_eq!(state_of(&pool, new).await, "live");
    assert_eq!(state_of(&pool, old).await, "live", "a version holds it");
    let old_key = files::get(&pool, old).await.unwrap().key;
    assert!(d.root.join(old_key).exists());
    // A `url` sent back is dropped: it's worked out on read, never stored.
    let res = call(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(json!({"url": "https://elsewhere.test/x.png", "thumbnailURL": "/y"})),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["url"], url);
    assert_eq!(res.json["thumbnailURL"], url);
}

/// `doc` without the document's own metadata, which no PATCH writes back.
fn writable(doc: &Value) -> Value {
    let mut back = doc.clone();
    for k in ["id", "createdAt", "updatedAt", "status"] {
        back.as_object_mut().unwrap().remove(k);
    }
    back
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn server_set_fields_are_refused(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"imageSizes": [{"name": "thumbnail", "width": 100}]}}),
    )
    .await;
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&png(1, 1)),
        "a.png",
        Some(&json!({"filesize": 1})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "filesize");
    assert_eq!(res.json["errors"][0]["message"], "set by the server");
    // Nor can a create send either hash.
    for k in ["sha256", "storedSha256"] {
        let res = upload(
            &app,
            "POST",
            "/api/images",
            Some(&png(1, 1)),
            "a.png",
            Some(&json!({k: "0".repeat(64)})),
        )
        .await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], k);
        assert_eq!(res.json["errors"][0]["message"], "set by the server");
    }
    assert_eq!(file_rows(&pool).await, 0);
    let doc = upload(&app, "POST", "/api/images", Some(&png(1, 1)), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap().to_owned();
    let one = format!("/api/images/{id}");
    let file = held(&pool, &id, "published_file").await;
    // A JSON write can't set them either.
    let res = call(&app, "PATCH", &one, Some(json!({"mimeType": "text/html"}))).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "mimeType");
    for k in ["sha256", "storedSha256"] {
        let res = call(&app, "PATCH", &one, Some(json!({k: "0".repeat(64)}))).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], k);
    }
    // What a read gave back, unchanged, focal point included, writes fine; so do the values
    // filled on read, which are never stored. A focal point sent unchanged keeps the file
    // (a changed one remakes it: `upload_edits.rs`).
    let got = ok(&app, "GET", &one, None).await;
    let mut back = writable(&got);
    back["alt"] = "edited".into();
    back["url"] = "/somewhere".into();
    back["sizes"]["thumbnail"] = json!({"url": "/somewhere-small"});
    let res = ok(&app, "PATCH", &one, Some(back)).await;
    assert_eq!(res["alt"], "edited");
    assert_eq!(res["filename"], got["filename"]);
    assert_eq!(res["focalX"], 50);
    assert_eq!(res["width"], 1, "{res}");
    assert_eq!(res["height"], 1, "{res}");
    assert_eq!(res["sizes"], json!({"thumbnail": null}));
    assert_eq!(res["filesize"], got["filesize"]);
    let again = ok(&app, "GET", &one, None).await;
    assert_eq!(again["width"], 1);
    assert_eq!(again["sizes"], json!({"thumbnail": null}));
    assert_eq!(
        held(&pool, &id, "published_file").await,
        file,
        "the same file"
    );
    // A body read before another write replaced the file describes a file the document no
    // longer holds: refused against the document as it is now.
    let stale = writable(&again);
    let res = upload(&app, "PATCH", &one, Some(&png(2, 2)), "b.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = call(&app, "PATCH", &one, Some(stale)).await;
    assert_problem(&res, 422);
    let paths: Vec<&str> = res.json["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"filename"), "{paths:?}");
    assert_eq!(ok(&app, "GET", &one, None).await["filename"], "b.png");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn uploads_obey_access(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"fields": [
            {"name": "alt", "type": "text"},
            {"name": "secret", "type": "text",
             "access": {"create": {"role": "admin"}, "update": {"role": "admin"}}}
        ]}),
    )
    .await;
    collection(
        &app,
        "locked",
        json!({"access": {"update": {"alt": "open"}}}),
    )
    .await;
    let stored = || files_in(&d.root);
    // Each refusal comes before the body is read: reading it would be a 400.
    let viewer = as_role(&pool, &d, "viewer@example.com", "viewer").await;
    assert_problem(&cut_off(&viewer, "POST", "/api/images").await, 403);
    assert_eq!(file_rows(&pool).await, 0);
    let author = as_role(&pool, &d, "author@example.com", "author").await;
    let other = as_role(&pool, &d, "other@example.com", "author").await;
    let theirs = upload(
        &other,
        "POST",
        "/api/images",
        Some(&png(1, 1)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(theirs.status, 201, "{}", theirs.json);
    let id = theirs.json["id"].as_str().unwrap();
    // Authors read every document here, so it's a 403 rather than a 404, as a JSON PATCH.
    assert_problem(
        &cut_off(&author, "PATCH", &format!("/api/images/{id}")).await,
        403,
    );
    let closed = upload(
        &app,
        "POST",
        "/api/locked",
        Some(&png(1, 1)),
        "c.png",
        Some(&json!({"alt": "closed"})),
    )
    .await;
    assert_eq!(closed.status, 201, "{}", closed.json);
    let editor = as_role(&pool, &d, "editor@example.com", "editor").await;
    let at = format!("/api/locked/{}", closed.json["id"].as_str().unwrap());
    assert_problem(&cut_off(&editor, "PATCH", &at).await, 403);
    assert_eq!(file_rows(&pool).await, 2);
    let before = stored();
    // A refusal that depends on what's sent: after the body is read, before anything is
    // reserved or stored.
    let secret = json!({"secret": "x"});
    let res = upload(
        &editor,
        "POST",
        "/api/images",
        Some(&png(1, 1)),
        "s.png",
        Some(&secret),
    )
    .await;
    assert_problem(&res, 403);
    let res = upload(
        &editor,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&png(1, 1)),
        "s.png",
        Some(&secret),
    )
    .await;
    assert_problem(&res, 403);
    assert_eq!(file_rows(&pool).await, 2, "nothing reserved");
    assert_eq!(stored(), before, "nothing stored");
    assert!(files_in(&d.temp).is_empty(), "the spool is gone");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn restoring_a_version_brings_its_file_back(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"versions": {"maxVersions": 10},
               "upload": {"imageSizes": [{"name": "thumbnail", "width": 100}]}}),
    )
    .await;
    let image = png(1, 1);
    let doc = upload(&app, "POST", "/api/images", Some(&image), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap().to_owned();
    let one = format!("/api/images/{id}");
    let old = held(&pool, &id, "published_file").await.unwrap();
    let first = ok(&app, "GET", &format!("{one}/versions"), None).await["docs"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = upload(&app, "PATCH", &one, Some(&png(2, 2)), "b.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_ne!(held(&pool, &id, "published_file").await, Some(old));
    let restored = ok(
        &app,
        "POST",
        &format!("{one}/versions/{first}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a.png");
    assert_eq!(restored["filesize"], image.len());
    assert_eq!(restored["width"], 1, "{restored}");
    assert_eq!(restored["height"], 1, "{restored}");
    assert_eq!(restored["sizes"], json!({"thumbnail": null}));
    assert_eq!(held(&pool, &id, "published_file").await, Some(old));
    assert_eq!(state_of(&pool, old).await, "live");
    assert_eq!(restored["sha256"], sha(&image), "{restored}");
    assert_eq!(restored["storedSha256"], sha(&image), "{restored}");
}

/// A version written before the hash walk reached its file, read by a restore just before
/// the walk commits, still brings the file back with the hashes the walk gave it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restore_racing_the_hash_walk_keeps_the_files_hashes(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"versions": {"maxVersions": 10}})).await;
    let image = png(1, 1);
    let doc = upload(&app, "POST", "/api/images", Some(&image), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap().to_owned();
    let one = format!("/api/images/{id}");
    let old = held(&pool, &id, "published_file").await.unwrap();
    let res = upload(&app, "PATCH", &one, Some(&png(2, 2)), "b.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // The version as the restore read it: from before the walk, no hashes. The file row
    // has them, as the walk committed them.
    sqlx::query("UPDATE versions SET data = data - 'sha256' - 'storedSha256' WHERE file_id = $1")
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
    let first = ok(&app, "GET", &format!("{one}/versions"), None).await["docs"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let restored = ok(
        &app,
        "POST",
        &format!("{one}/versions/{first}/restore"),
        None,
    )
    .await;
    assert_eq!(held(&pool, &id, "published_file").await, Some(old));
    assert_eq!(restored["sha256"], sha(&image), "{restored}");
    assert_eq!(restored["storedSha256"], sha(&image), "{restored}");
    hashes(&pool, &app, &restored).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_publish_carries_the_drafts_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"versions": {"drafts": true}})).await;
    let doc = upload(&app, "POST", "/api/images", Some(&png(1, 1)), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap().to_owned();
    let draft = held(&pool, &id, "draft_file")
        .await
        .expect("the draft holds it");
    assert_eq!(held(&pool, &id, "published_file").await, None);
    let when = (OffsetDateTime::now_utc() + time::Duration::hours(1))
        .replace_nanosecond(0)
        .unwrap()
        .format(&Rfc3339)
        .unwrap();
    ok(
        &app,
        "PUT",
        &format!("/api/images/{id}/schedule"),
        Some(json!({"publishAt": when})),
    )
    .await;
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'publish'")
        .execute(&pool)
        .await
        .unwrap();
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1))
        .await
        .unwrap();
    until("it's published", async || {
        held(&pool, &id, "published_file").await.is_some()
    })
    .await;
    assert_eq!(held(&pool, &id, "published_file").await, Some(draft));
    assert_eq!(state_of(&pool, draft).await, "live");
    let anon = router(&pool, &d).await;
    let live = ok(&anon, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(live["filename"], "a.png");
    assert_eq!(live["width"], 1, "{live}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn endless_part_headers_are_refused(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({"upload": {"filesizeLimit": 1000}})).await;
    let b = common::BOUNDARY;
    let body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nX-Long: {}\r\n\r\nhello\r\n--{b}--\r\n",
        "a".repeat(1_000_000)
    );
    // An empty header block that never ends, and a preamble with no boundary: the parser
    // would buffer either until the whole-stream cap.
    let empty = format!("--{b}\r\n\r\n{}", "a".repeat(1_000_000));
    let preamble = "a".repeat(1_000_000);
    for body in [body, empty, preamble] {
        let req = Request::builder()
            .method("POST")
            .uri("/api/files")
            .header("content-type", format!("multipart/form-data; boundary={b}"));
        let res = send_body(&app, req, Body::from(body)).await;
        assert_problem(&res, 400);
        assert!(
            res.json["detail"].as_str().unwrap().contains("16384"),
            "{}",
            res.json
        );
    }
    assert!(files_in(&d.temp).is_empty());
    assert_eq!(file_rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_may_be_bigger_than_a_json_body(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "files",
        json!({"upload": {"filesizeLimit": 12_000_000}}),
    )
    .await;
    let big = vec![b'a'; 11_000_000];
    let res = upload(&app, "POST", "/api/files", Some(&big), "big.txt", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["filesize"], 11_000_000);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_server_limit_applies_without_a_collection_one(pool: PgPool) {
    let d = dirs();
    let mut o = options(&d, 0);
    o.uploads.max_file_size = 1000;
    let app = tachyon_api::router_with(pool.clone(), o).await.unwrap();
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    assert_eq!(
        send(&app, "POST", "/api/setup", Some(&body.to_string()))
            .await
            .status,
        201
    );
    let app = signed_in(app, ADMIN).await;
    collection(&app, "files", json!({})).await;
    let res = upload(
        &app,
        "POST",
        "/api/files",
        Some(&[b'a'; 1001]),
        "a.txt",
        None,
    )
    .await;
    assert_problem(&res, 413);
    assert!(
        res.json["detail"].as_str().unwrap().contains("1000"),
        "{}",
        res.json
    );
    let res = upload(
        &app,
        "POST",
        "/api/files",
        Some(&[b'a'; 1000]),
        "a.txt",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
}

#[cfg(unix)]
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_store_gives_the_file_up(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let mode = |m| std::fs::set_permissions(&d.root, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let res = upload(&app, "POST", "/api/files", Some(b"hello"), "a.txt", None).await;
    mode(0o755);
    assert_problem(&res, 500);
    // Nothing was stored, and the row it reserved is deleted before the answer.
    assert_eq!(file_rows(&pool).await, 0);
    assert!(files_in(&d.root).is_empty());
    assert!(files_in(&d.temp).is_empty());
}

/// The bytes of the one object stored under `d`.
fn stored(d: &Dirs) -> Vec<u8> {
    let found = files_in(&d.root);
    assert_eq!(found.len(), 1, "{found:?}");
    std::fs::read(&found[0]).unwrap()
}

fn exif_in(bytes: &[u8]) -> Option<img_parts::Bytes> {
    use img_parts::ImageEXIF;
    img_parts::DynImage::from_bytes(bytes.to_vec().into())
        .unwrap()
        .and_then(|i| i.exif())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn decompression_bomb_is_refused_before_decoding(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    // Its pixel data is junk: a decode would fail on that, not on the size.
    let bomb = fixtures::png_header(100_000, 100_000);
    assert!(bomb.len() < 5_000);
    let res = upload(&app, "POST", "/api/images", Some(&bomb), "bomb.png", None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "file");
    let message = res.json["errors"][0]["message"].as_str().unwrap();
    // The headers' refusal, not a decoder's: only the probe words it this way.
    assert_eq!(
        message,
        "this image is 10000000000 pixels, all its frames counted; the limit is 50000000"
    );
    assert_eq!(file_rows(&pool).await, 0);
    assert!(files_in(&d.temp).is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn frames_count_toward_the_cap(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&fixtures::gif(1000, 1000, 50)),
        "fifty.gif",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(1000), &json!(1000))
    );
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&fixtures::gif(1000, 1000, 51)),
        "more.gif",
        None,
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "file");
    let message = res.json["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("51000000"), "{message}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn gps_is_stripped(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    collection(&app, "originals", json!({"upload": {"withMetadata": true}})).await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(16, 8), image::ImageFormat::Jpeg),
        fixtures::exif(None, true),
    );
    let res = upload(&app, "POST", "/api/images", Some(&jpeg), "gps.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let kept = stored(&d);
    assert_eq!(exif_in(&kept), None);
    assert_eq!(res.json["filesize"], kept.len());
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(16), &json!(8))
    );
    for f in files_in(&d.root) {
        std::fs::remove_file(f).unwrap();
    }
    let res = upload(&app, "POST", "/api/originals", Some(&jpeg), "gps.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(stored(&d), jpeg, "as uploaded");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn orientation_survives_stripping(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(400, 200), image::ImageFormat::Jpeg),
        fixtures::exif(Some(6), false),
    );
    let res = upload(&app, "POST", "/api/images", Some(&jpeg), "turned.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(200), &json!(400))
    );
    let kept = stored(&d);
    assert_eq!(exif_in(&kept), None);
    let upright = image::load_from_memory(&kept).unwrap();
    assert_eq!((upright.width(), upright.height()), (200, 400));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cmyk_jpeg_decodes(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let cmyk = fixtures::cmyk_jpeg(24, 16);
    let res = upload(&app, "POST", "/api/images", Some(&cmyk), "print.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(24), &json!(16))
    );
    assert!(res.json["blurhash"].is_string(), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn transforms_apply_to_the_original(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"resizeOptions": {"width": 100}, "formatOptions": {"format": "webp"}}}),
    )
    .await;
    let png = fixtures::encoded(&fixtures::gradient(300, 200), image::ImageFormat::Png);
    let res = upload(&app, "POST", "/api/images", Some(&png), "cat.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["mimeType"], "image/webp");
    assert_eq!(res.json["filename"], "cat.webp");
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(100), &json!(67))
    );
    let kept = stored(&d);
    assert_eq!(res.json["filesize"], kept.len());
    assert_eq!(
        image::guess_format(&kept).unwrap(),
        image::ImageFormat::WebP
    );
    let made = image::load_from_memory(&kept).unwrap();
    assert_eq!((made.width(), made.height()), (100, 67));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sharp_only_options_are_422(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    let schema = json!({"slug": "images", "fields": [],
        "upload": {"imageSizes": [{"name": "t", "width": 10, "position": "attention"}]}});
    let res = call(&app, "POST", "/api/admin/collections", Some(schema)).await;
    assert_problem(&res, 422);
    // Option-type errors name their path in the message, as every schema check does.
    let message = res.json["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.starts_with("upload.imageSizes.0.position: `attention`"),
        "{message}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn svg_is_sanitised(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let dirty = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" onload="alert(1)"><script>alert(2)</script><foreignObject><div/></foreignObject><a href="javascript:alert(3)"/><use href="https://x/y#a"/><rect width="1"/></svg>"#;
    let res = upload(&app, "POST", "/api/images", Some(dirty), "logo.svg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["mimeType"], "image/svg+xml");
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&json!(120), &json!(80))
    );
    assert_eq!(res.json["blurhash"], Value::Null);
    let kept = stored(&d);
    assert_eq!(res.json["filesize"], kept.len());
    let text = String::from_utf8(kept.clone()).unwrap();
    for gone in [
        "onload",
        "script",
        "alert",
        "foreignObject",
        "javascript",
        "https://x",
    ] {
        assert!(!text.contains(gone), "{gone} survived: {text}");
    }
    assert_eq!(tachyon_media::svg::sanitize_svg(&kept).unwrap(), kept);
    let sized = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10em" height="50%"/>"#;
    let res = upload(&app, "POST", "/api/images", Some(sized), "em.svg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(
        (&res.json["width"], &res.json["height"]),
        (&Value::Null, &Value::Null)
    );
    let other = br#"<?xml version="1.0"?><feed><svg/></feed>"#;
    let res = upload(&app, "POST", "/api/images", Some(other), "feed.svg", None).await;
    assert_problem(&res, 415);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn decodes_queue_for_a_permit(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let big = image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
        8000,
        6000,
        image::Luma([90]),
    ));
    let png = fixtures::encoded(&big, image::ImageFormat::Png);
    drop(big);
    let watching = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let watcher = {
        let (watching, temp) = (watching.clone(), d.temp.clone());
        tokio::spawn(async move {
            let mut most = 0;
            while watching.load(std::sync::atomic::Ordering::Relaxed) {
                most = most.max(files_in(&temp).len());
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            most
        })
    };
    let uploads = (0..8).map(|i| {
        let (app, png) = (app.clone(), &png);
        async move {
            upload(
                &app,
                "POST",
                "/api/images",
                Some(png),
                &format!("{i}.png"),
                None,
            )
            .await
        }
    });
    let results = futures_util::future::join_all(uploads).await;
    watching.store(false, std::sync::atomic::Ordering::Relaxed);
    let most = watcher.await.unwrap();
    for res in &results {
        assert_eq!(res.status, 201, "{}", res.json);
        assert_eq!(
            (&res.json["width"], &res.json["height"]),
            (&json!(8000), &json!(6000))
        );
    }
    assert_eq!(tachyon_api::decodes_peak(), 2);
    assert!(most <= 8 + 2, "{most} files in the spool directory at once");
    assert!(files_in(&d.temp).is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancelled_upload_keeps_its_permit_until_the_work_ends(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"resizeOptions": {"width": 100}, "formatOptions": {"format": "jpeg"}}}),
    )
    .await;
    let big = image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
        8000,
        6000,
        image::Luma([90]),
    ));
    let png = Arc::new(fixtures::encoded(&big, image::ImageFormat::Png));
    drop(big);
    let tasks: Vec<_> = (0..6)
        .map(|i| {
            let (app, png) = (app.clone(), png.clone());
            tokio::spawn(async move {
                upload(
                    &app,
                    "POST",
                    "/api/images",
                    Some(&png),
                    &format!("{i}.png"),
                    None,
                )
                .await
            })
        })
        .collect();
    // Two decodes are under way, the rest wait for a permit: then the clients go, and two
    // more uploads come in while the abandoned work still runs.
    until("two decodes run", async || {
        tachyon_media::image::working_now() >= 2
    })
    .await;
    for t in &tasks {
        t.abort();
    }
    let late = (0..2).map(|i| {
        let (app, png) = (app.clone(), png.clone());
        async move {
            let name = format!("late{i}.png");
            upload(&app, "POST", "/api/images", Some(&png), &name, None).await
        }
    });
    for res in futures_util::future::join_all(late).await {
        assert_eq!(res.status, 201, "{}", res.json);
    }
    until("the abandoned work has cleaned up", async || {
        files_in(&d.temp).is_empty()
    })
    .await;
    // Counted inside the work itself, apart from the permit: what really ran at once.
    let ran = tachyon_media::image::working_peak();
    assert!(ran <= 2, "{ran} decodes ran at once");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_that_panics_a_decoder_is_a_422(pool: PgPool) {
    let Some(avif) = fixtures::avif_that_panics() else {
        return; // a release build: the parser's assertion is compiled out
    };
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let res = upload(&app, "POST", "/api/images", Some(&avif), "x.avif", None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "file");
    assert!(files_in(&d.temp).is_empty());
}

/// A server on 127.0.0.1 answering `/{name}` with `body`, `/to/{port}` with a redirect to
/// that port on 127.0.0.1, and anything else with a 404 that says too much.
async fn file_server(name: &'static str, body: Vec<u8>) -> std::net::SocketAddr {
    fixtures::serve(move |path| {
        let piece = if path == format!("/{name}") {
            fixtures::response(
                "200 OK",
                &[&format!("Content-Length: {}", body.len())],
                &body,
            )
        } else if let Some(port) = path.strip_prefix("/to/") {
            let to = format!("Location: http://127.0.0.1:{port}/{name}");
            fixtures::response("302 Found", &[&to, "Content-Length: 0"], b"")
        } else {
            fixtures::response("404 Not Found", &["Content-Length: 11"], b"secret body")
        };
        vec![piece]
    })
    .await
}

fn pasted(url: &str, alt: &str) -> Value {
    json!({"alt": alt, "file": {"url": url}})
}

/// A 422 at `file.url`, its message returned.
fn at_url(res: &Res) -> String {
    assert_problem(res, 422);
    assert_eq!(res.json["errors"][0]["path"], "file.url", "{}", res.json);
    res.json["errors"][0]["message"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn paste_url_fetches_and_stores(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"upload": {"skipSafeFetch": true}})).await;
    let image = png(3, 2);
    let addr = file_server("cat.png", image.clone()).await;
    let url = format!("http://{addr}/cat.png");
    let res = call(&app, "POST", "/api/images", Some(pasted(&url, "x"))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let doc = &res.json;
    assert_eq!(doc["filename"], "cat.png");
    assert_eq!(doc["mimeType"], "image/png");
    assert_eq!(
        (doc["width"].clone(), doc["height"].clone()),
        (json!(3), json!(2))
    );
    assert_eq!(doc["alt"], "x");
    assert!(doc.get("file").is_none(), "{doc}");
    let id = doc["id"].as_str().unwrap();
    let row = files::get(&pool, held(&pool, id, "published_file").await.unwrap())
        .await
        .unwrap();
    assert_eq!(std::fs::read(d.root.join(&row.key)).unwrap(), image);
    assert!(files_in(&d.temp).is_empty(), "the spool file is gone");
    // An update takes a URL too, and so does a multipart body without a file part.
    let res = call(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(pasted(&url, "y")),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["alt"], "y");
    let replaced = held(&pool, id, "published_file").await.unwrap();
    assert_ne!(replaced, row.id, "a new file");
    let res = upload(
        &app,
        "POST",
        "/api/images",
        None,
        "",
        Some(&pasted(&url, "z")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["alt"], "z");
    assert!(files_in(&d.temp).is_empty());
}

/// A pasted JPEG is stripped as an uploaded one is: its GPS isn't stored.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pasted_jpeg_keeps_no_gps(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"upload": {"skipSafeFetch": true}})).await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(16, 8), image::ImageFormat::Jpeg),
        fixtures::exif(None, true),
    );
    assert!(exif_in(&jpeg).is_some());
    let addr = file_server("gps.jpg", jpeg).await;
    let url = format!("http://{addr}/gps.jpg");
    let res = call(&app, "POST", "/api/images", Some(pasted(&url, "x"))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(exif_in(&stored(&d)), None);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn paste_url_refuses_private_targets(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "files", json!({})).await;
    let inside = file_server("a.txt", b"internal".to_vec()).await;
    for url in [
        format!("http://{inside}/a.txt"),
        "http://[::1]/".into(),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://localhost/".into(),
    ] {
        let res = call(&app, "POST", "/api/files", Some(pasted(&url, "x"))).await;
        let message = at_url(&res);
        assert_eq!(message, "this URL points at a private address", "{url}");
        assert!(!res.json.to_string().contains("127.0.0.1"), "{}", res.json);
    }
    // Skipping the guard for one server doesn't let it redirect to another.
    let outside = file_server("a.txt", b"public".to_vec()).await;
    collection(
        &app,
        "skips",
        json!({"upload": {"skipSafeFetch": [
            {"protocol": "http", "hostname": "127.0.0.1", "port": outside.port().to_string()}
        ]}}),
    )
    .await;
    let res = call(
        &app,
        "POST",
        "/api/skips",
        Some(pasted(&format!("http://{outside}/a.txt"), "x")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hop = format!("http://{outside}/to/{}", inside.port());
    let res = call(&app, "POST", "/api/skips", Some(pasted(&hop, "x"))).await;
    assert_eq!(at_url(&res), "this URL points at a private address");
    // Other schemes, credentials, an upstream error, and what isn't a URL.
    let collection_files = |url: String| call(&app, "POST", "/api/files", Some(pasted(&url, "x")));
    assert!(
        at_url(&collection_files("file:///etc/passwd".into()).await).contains("http and https")
    );
    assert!(
        at_url(&collection_files("http://u:p@example.com/".into()).await).contains("user name")
    );
    assert_eq!(
        at_url(&collection_files("not a url".into()).await),
        "this isn't a URL"
    );
    let res = call(
        &app,
        "POST",
        "/api/skips",
        Some(pasted(&format!("http://{outside}/nope"), "x")),
    )
    .await;
    assert_eq!(at_url(&res), "the server answered 404");
    assert!(!res.json.to_string().contains("secret"), "{}", res.json);
    assert_eq!(file_rows(&pool).await, 1);
    assert!(files_in(&d.temp).is_empty());
}

/// The answer `res` gives, without what differs between any two requests.
fn answer(res: &Res) -> (u16, Value) {
    let mut json = res.json.clone();
    if let Some(o) = json.as_object_mut() {
        o.remove("requestId");
    }
    (res.status.as_u16(), json)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_doomed_paste_never_fetches(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"skipSafeFetch": true}, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "title", "type": "text", "required": true},
            {"name": "count", "type": "number"},
            {"name": "ref", "type": "relationship", "relationTo": "images"},
            {"name": "secret", "type": "text",
             "access": {"create": {"role": "admin"}, "update": {"role": "admin"}}},
            {"name": "mimeType", "type": "text",
             "access": {"create": {"role": "admin"}, "update": {"role": "admin"}}}
        ]}),
    )
    .await;
    collection(
        &app,
        "nourls",
        json!({"upload": {"pasteURL": false}, "fields": [
            {"name": "alt", "type": "text"}, {"name": "count", "type": "number"}
        ]}),
    )
    .await;
    let image = png(1, 1);
    let hits = Arc::new(AtomicUsize::new(0));
    let (counted, served) = (hits.clone(), image.clone());
    let addr = fixtures::serve(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        let length = format!("Content-Length: {}", served.len());
        vec![fixtures::response("200 OK", &[&length], &served)]
    })
    .await;
    let url = format!("http://{addr}/cat.png");
    let fetches = || hits.load(Ordering::SeqCst);
    let editor = as_role(&pool, &d, "editor@example.com", "editor").await;
    let viewer = as_role(&pool, &d, "viewer@example.com", "viewer").await;
    let title = json!({"title": "t"});
    let doc = upload(
        &app,
        "POST",
        "/api/images",
        Some(&image),
        "cat.png",
        Some(&title),
    )
    .await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let at = format!("/api/images/{}", doc.json["id"].as_str().unwrap());
    let missing = Uuid::new_v4().to_string();
    let titled = |extra: Value| {
        let mut v = title.clone();
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        v
    };
    for (who, method, uri, payload) in [
        (&app, "POST", "/api/images", titled(json!({"nope": 1}))),
        (
            &editor,
            "POST",
            "/api/images",
            titled(json!({"secret": "x"})),
        ),
        // Every file sets its type, which only an admin may write here.
        (&editor, "POST", "/api/images", titled(json!({}))),
        (&app, "POST", "/api/images", titled(json!({"ref": missing}))),
        (&app, "POST", "/api/images", json!({"alt": "x"})),
        (&viewer, "POST", "/api/images", titled(json!({}))),
        (
            &app,
            "POST",
            "/api/images",
            titled(json!({"count": "many"})),
        ),
        (&app, "PATCH", at.as_str(), json!({"nope": 1})),
        (&editor, "PATCH", at.as_str(), json!({"secret": "x"})),
        (&app, "PATCH", at.as_str(), json!({"ref": missing})),
        (&app, "PATCH", at.as_str(), json!({"title": null})),
        (&app, "PATCH", at.as_str(), json!({"count": "many"})),
    ] {
        // What a file sent in the body is told: checked as it always was.
        let sent = upload(who, method, uri, Some(&image), "cat.png", Some(&payload)).await;
        assert!(sent.status.is_client_error(), "{payload}: {}", sent.json);
        let mut with_url = payload.clone();
        with_url["file"] = json!({"url": url});
        let res = call(who, method, uri, Some(with_url.clone())).await;
        assert_eq!(answer(&res), answer(&sent), "{method} {payload}");
        let res = upload(who, method, uri, None, "", Some(&with_url)).await;
        assert_eq!(answer(&res), answer(&sent), "{method} {payload} in `_data`");
        assert_eq!(fetches(), 0, "{method} {payload} fetched its file");
    }
    // What's wrong with the URL itself is still told before anything else.
    let invalid = json!({"count": "many"});
    let res = call(&app, "POST", "/api/nourls", Some(pasted(&url, "x"))).await;
    let mut both = pasted(&url, "x");
    both["count"] = "many".into();
    let off = call(&app, "POST", "/api/nourls", Some(both)).await;
    assert_problem(&off, 400);
    assert_eq!(answer(&off), answer(&res));
    for (raw, message) in [
        (
            format!("http://{addr}/{}", "a".repeat(8 * 1024)),
            "this URL is too long",
        ),
        ("not a url".into(), "this isn't a URL"),
    ] {
        let mut both = titled(invalid.clone());
        both["file"] = json!({"url": raw});
        let res = call(&app, "POST", "/api/images", Some(both.clone())).await;
        assert_eq!(at_url(&res), message);
        let res = call(&app, "PATCH", &at, Some(both)).await;
        assert_eq!(at_url(&res), message);
    }
    assert_eq!(fetches(), 0);
    // A paste that passes every check fetches its file once.
    let res = call(&app, "POST", "/api/images", Some(titled(pasted(&url, "x")))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(fetches(), 1);
    let res = call(&app, "PATCH", &at, Some(pasted(&url, "y"))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(fetches(), 2);
    assert!(files_in(&d.temp).is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn paste_url_allow_list_and_cap(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    let listed = file_server("a.txt", vec![b'a'; 101]).await;
    let other = file_server("a.txt", b"hi".to_vec()).await;
    collection(
        &app,
        "files",
        json!({"upload": {
            "filesizeLimit": 100,
            "skipSafeFetch": true,
            "pasteURL": {"allowList": [
                {"protocol": "http", "hostname": "127.0.0.1", "port": listed.port().to_string()}
            ]}
        }}),
    )
    .await;
    let res = call(
        &app,
        "POST",
        "/api/files",
        Some(pasted(&format!("http://{other}/a.txt"), "x")),
    )
    .await;
    assert!(at_url(&res).contains("allowList"), "{}", res.json);
    // A listed server can't redirect off the list.
    let hop = format!("http://{listed}/to/{}", other.port());
    let res = call(&app, "POST", "/api/files", Some(pasted(&hop, "x"))).await;
    assert!(at_url(&res).contains("allowList"), "{}", res.json);
    let res = call(
        &app,
        "POST",
        "/api/files",
        Some(pasted(&format!("http://{listed}/a.txt"), "x")),
    )
    .await;
    assert_problem(&res, 413);
    assert!(
        res.json["detail"].as_str().unwrap().contains("100"),
        "{}",
        res.json
    );
    assert!(files_in(&d.temp).is_empty(), "no spool left");
    assert_eq!(file_rows(&pool).await, 0);
    // `file` takes `url` alone, as a string.
    let res = call(
        &app,
        "POST",
        "/api/files",
        Some(json!({"file": {"url": "http://x.io/a", "name": "b"}})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "file.name", "{}", res.json);
    assert_eq!(
        at_url(
            &call(
                &app,
                "POST",
                "/api/files",
                Some(json!({"file": {"url": 3}}))
            )
            .await
        ),
        "expected a URL"
    );
    // A URL past 8 KiB is refused before it's read.
    let long = format!("http://{listed}/{}", "a".repeat(8 * 1024));
    let res = call(&app, "POST", "/api/files", Some(pasted(&long, "x"))).await;
    assert_eq!(at_url(&res), "this URL is too long");
    // A collection that takes no URLs says so.
    collection(&app, "nourls", json!({"upload": {"pasteURL": false}})).await;
    let res = call(
        &app,
        "POST",
        "/api/nourls",
        Some(pasted(&format!("http://{listed}/a.txt"), "x")),
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "this collection doesn't take URLs");
}

/// The bytes `doc`'s file is served with.
async fn served(app: &Router, doc: &Value) -> Vec<u8> {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let url = url::Url::parse(doc["url"].as_str().unwrap()).unwrap();
    let req = Request::get(url.path()).body(Body::empty()).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200, "{}", doc["url"]);
    res.into_body().collect().await.unwrap().to_bytes().to_vec()
}

/// `doc`'s two hashes, checked against its file row's and against what's served:
/// `storedSha256` is the hash of the bytes served. Returns (`sha256`, `storedSha256`).
async fn hashes(pool: &PgPool, app: &Router, doc: &Value) -> (String, String) {
    let (sent, kept) = (doc["sha256"].clone(), doc["storedSha256"].clone());
    for h in [&sent, &kept] {
        let h = h.as_str().unwrap_or_else(|| panic!("no hash: {doc}"));
        assert_eq!(h.len(), 64, "{h}");
        assert!(
            h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
    let row = files::get(
        pool,
        held(pool, doc["id"].as_str().unwrap(), "published_file")
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(row.sha256.as_deref(), sent.as_str(), "the row's sha256");
    assert_eq!(
        row.stored_sha256.as_deref(),
        kept.as_str(),
        "the row's storedSha256"
    );
    assert_eq!(
        kept,
        sha(&served(app, doc).await),
        "storedSha256 is what's served"
    );
    (sent.as_str().unwrap().into(), kept.as_str().unwrap().into())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_untouched_png_has_equal_hashes(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let image = png(3, 2);
    let res = upload(&app, "POST", "/api/images", Some(&image), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(sent, sha(&image));
    assert_eq!(kept, sent, "stored as sent");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_jpeg_with_exif_stores_a_different_hash(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(16, 8), image::ImageFormat::Jpeg),
        fixtures::exif(None, true),
    );
    let res = upload(&app, "POST", "/api/images", Some(&jpeg), "gps.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(sent, sha(&jpeg), "the bytes as sent");
    assert_ne!(kept, sent, "the EXIF was stripped");
    // A sanitised SVG too is hashed as stored.
    let dirty = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><script>alert(2)</script></svg>"#;
    let res = upload(&app, "POST", "/api/images", Some(dirty), "a.svg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(sent, sha(dirty));
    assert_ne!(kept, sent, "the script was taken out");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_replaced_file_brings_both_hashes(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let doc = upload(&app, "POST", "/api/images", Some(&png(1, 1)), "a.png", None).await;
    assert_eq!(doc.status, 201, "{}", doc.json);
    let id = doc.json["id"].as_str().unwrap();
    let bigger = png(4, 4);
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&bigger),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(
        (sent.as_str(), kept.as_str()),
        (&*sha(&bigger), &*sha(&bigger))
    );
    assert_ne!(res.json["sha256"], doc.json["sha256"], "not the old file's");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pasted_url_is_hashed(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"upload": {"skipSafeFetch": true}})).await;
    let image = png(3, 2);
    let addr = file_server("cat.png", image.clone()).await;
    let url = format!("http://{addr}/cat.png");
    let res = call(&app, "POST", "/api/images", Some(pasted(&url, "x"))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(
        (sent.as_str(), kept.as_str()),
        (&*sha(&image), &*sha(&image))
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_resized_original_is_hashed_as_stored(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"upload": {"resizeOptions": {"width": 100}}}),
    )
    .await;
    let png = fixtures::encoded(&fixtures::gradient(300, 200), image::ImageFormat::Png);
    let res = upload(&app, "POST", "/api/images", Some(&png), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["width"], 100, "{}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(sent, sha(&png));
    assert_eq!(kept, sha(&stored(&d)));
    assert_ne!(kept, sent, "resized");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_exif_rotated_image_is_hashed_as_stored(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(40, 20), image::ImageFormat::Jpeg),
        fixtures::exif(Some(6), false),
    );
    let res = upload(&app, "POST", "/api/images", Some(&jpeg), "turned.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["width"], 20, "turned upright: {}", res.json);
    let (sent, kept) = hashes(&pool, &app, &res.json).await;
    assert_eq!(sent, sha(&jpeg));
    assert_eq!(kept, sha(&stored(&d)));
    assert_ne!(kept, sent, "re-encoded upright");
}

/// Two local storages, `default` and `archive`, one more than `options` has.
fn two_storages(d: &Dirs) -> Options {
    let archive = d.root.join("archive");
    std::fs::create_dir_all(&archive).unwrap();
    let mut o = options(d, 0);
    let storages = Storages::open(&BTreeMap::from([
        ("default".into(), StorageConfig::local(&d.root)),
        ("archive".into(), StorageConfig::local(&archive)),
    ]))
    .unwrap();
    o.uploads.storages = Arc::new(storages);
    o
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_limits_list_storages_and_limits(pool: PgPool) {
    let d = dirs();
    let app = tachyon_api::router_with(pool.clone(), two_storages(&d))
        .await
        .unwrap();
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    let app = signed_in(app, ADMIN).await;
    let got = ok(&app, "GET", "/api/admin/uploads", None).await;
    assert_eq!(
        got,
        json!({
            "storages": [
                {"name": "archive", "local": true},
                {"name": "default", "local": true}
            ],
            "maxFileSize": 25000000,
            "maxPixels": 50000000
        })
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_limits_are_for_schema_holders_only(pool: PgPool) {
    let d = dirs();
    let admin = admin(&pool, &d).await;
    let editor = as_role(&pool, &d, "ed@example.com", "editor").await;
    let res = call(&editor, "GET", "/api/admin/uploads", None).await;
    assert_eq!(res.status, 403, "{}", res.json);
    let res = call(&router(&pool, &d).await, "GET", "/api/admin/uploads", None).await;
    assert_eq!(res.status, 401, "{}", res.json);
    assert_eq!(
        call(&admin, "GET", "/api/admin/uploads", None).await.status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_limits_hold_no_storage_internals(pool: PgPool) {
    let d = dirs();
    let admin = admin(&pool, &d).await;
    let got = ok(&admin, "GET", "/api/admin/uploads", None).await;
    let keys = |v: &Value| {
        let mut k: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(keys(&got), ["maxFileSize", "maxPixels", "storages"]);
    for s in got["storages"].as_array().unwrap() {
        assert_eq!(keys(s), ["local", "name"]);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_limits_name_a_remote_storage_without_leaking_it(pool: PgPool) {
    use tachyon_media::storage::{Adapter, Storage};
    let d = dirs();
    let root = d.root.join("recognisable-root-dir");
    std::fs::create_dir_all(&root).unwrap();
    let s3 = StorageConfig {
        adapter: Adapter::S3 {
            bucket: "secret-bucket".into(),
            endpoint: Some("http://leak.example".parse().unwrap()),
            region: Some("eu-west-2".into()),
        },
        ..StorageConfig::local("unused")
    };
    // Throwaway keys: nothing here reaches the network.
    let keys = |var: &str| {
        let var = var.to_ascii_lowercase();
        Ok(
            (var.ends_with("access_key_id") || var.ends_with("secret_access_key"))
                .then(|| "dummy-key-value".to_owned()),
        )
    };
    let storages = Storages(std::collections::HashMap::from([
        (
            "default".to_owned(),
            Arc::new(Storage::open("default", &StorageConfig::local(&root)).unwrap()),
        ),
        (
            "s3".to_owned(),
            Arc::new(Storage::open_with("s3", &s3, keys).unwrap()),
        ),
    ]));
    let mut o = options(&d, 0);
    o.uploads.storages = Arc::new(storages);
    let app = tachyon_api::router_with(pool.clone(), o).await.unwrap();
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    let app = signed_in(app, ADMIN).await;
    let got = ok(&app, "GET", "/api/admin/uploads", None).await;
    assert_eq!(
        got["storages"],
        json!([
            {"name": "default", "local": true},
            {"name": "s3", "local": false}
        ])
    );
    let text = got.to_string();
    for secret in [
        "secret-bucket",
        "leak.example",
        "recognisable-root-dir",
        "dummy-key-value",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}

/// A PATCH refused for someone's lock keeps no trace of the file it sent: no file row and
/// no stored object, as after any other refusal.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_patch_refused_for_a_lock_keeps_no_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({})).await;
    let made = upload(&app, "POST", "/api/images", Some(&png(1, 1)), "a.png", None).await;
    assert_eq!(made.status, 201, "{}", made.json);
    let id = made.json["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/images/{id}");
    ok(&app, "POST", &format!("{uri}/lock"), None).await;
    let (rows, objects) = (file_rows(&pool).await, files_in(&d.root).len());
    // Without the take's token, the caller's own lock is someone else's.
    let (kind, body) = multipart(Some(&png(4, 4)), "b.png", Some(&json!({"alt": "new"})));
    let req = Request::builder()
        .method("PATCH")
        .uri(&uri)
        .header("content-type", kind)
        .header("tachyon-if-not-locked", "true");
    let res = send_body(&app, req, Body::from(body)).await;
    assert_problem(&res, 423);
    assert_eq!(file_rows(&pool).await, rows);
    assert_eq!(files_in(&d.root).len(), objects);
    assert_eq!(ok(&app, "GET", &uri, None).await["filename"], "a.png");
}

/// `options` with `[uploads] allow_skip_safe_fetch` off, as a server has by default.
fn strict(d: &Dirs) -> Options {
    let mut o = options(d, 0);
    o.uploads.allow_skip_safe_fetch = false;
    o
}

/// The 422 a schema write gets for `skipSafeFetch` while the host doesn't allow it.
fn assert_skip_refused(res: &Res) {
    assert_problem(res, 422);
    assert_eq!(
        res.json["errors"][0]["path"], "upload.skipSafeFetch",
        "{}",
        res.json
    );
    assert_eq!(
        res.json["errors"][0]["message"],
        "The server doesn't allow skipSafeFetch. Set [uploads] allow_skip_safe_fetch on the host to use it."
    );
}

/// A schema stored with `skipSafeFetch` (by a server that allowed it) on a server that
/// doesn't: the paste to a private address is refused, as if the schema didn't say it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_safe_fetch_is_ignored_without_the_host_setting(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(
        &allowed,
        "images",
        json!({"upload": {"skipSafeFetch": true}}),
    )
    .await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    let addr = file_server("cat.png", png(3, 2)).await;
    let url = format!("http://{addr}/cat.png");
    for _ in 0..2 {
        let res = call(&app, "POST", "/api/images", Some(pasted(&url, "x"))).await;
        assert_eq!(at_url(&res), "this URL points at a private address");
    }
    assert_eq!(file_rows(&pool).await, 0);
}

/// The list form is ignored the same way: a paste to the very host it lists is refused.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_listed_skip_safe_fetch_is_ignored_without_the_host_setting(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    let addr = file_server("cat.png", png(3, 2)).await;
    let listed =
        json!([{"protocol": "http", "hostname": "127.0.0.1", "port": addr.port().to_string()}]);
    collection(
        &allowed,
        "images",
        json!({"upload": {"skipSafeFetch": listed}}),
    )
    .await;
    let url = format!("http://{addr}/cat.png");
    // Allowed, the listed host is reached.
    let res = call(&allowed, "POST", "/api/images", Some(pasted(&url, "x"))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    let res = call(&app, "POST", "/api/images", Some(pasted(&url, "y"))).await;
    assert_eq!(at_url(&res), "this URL points at a private address");
    assert_eq!(file_rows(&pool).await, 1);
}

/// A create has nothing stored to compare with, so any value is new, even one a collection
/// of that slug held before it was deleted.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_treats_any_skip_safe_fetch_as_new(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(&allowed, "kept", json!({"upload": {"skipSafeFetch": true}})).await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    let res = call(&allowed, "DELETE", "/api/admin/collections/kept", None).await;
    assert!(res.status.is_success(), "{}", res.json);
    let schema = json!({"slug": "kept", "upload": {"skipSafeFetch": true},
                        "fields": [{"name": "alt", "type": "text"}]});
    let res = call(&app, "POST", "/api/admin/collections", Some(schema)).await;
    assert_skip_refused(&res);
}

/// The stored value is looked up by the route's slug: a body naming a collection that
/// holds it doesn't make it "unchanged" for another.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_unchanged_value_is_the_routes_collections(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(&allowed, "kept", json!({"upload": {"skipSafeFetch": true}})).await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    collection(&app, "mine", json!({})).await;
    let body = json!({"schema": {"slug": "kept", "upload": {"skipSafeFetch": true},
                                 "fields": [{"name": "alt", "type": "text"}]}});
    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/mine",
        Some(body.clone()),
    )
    .await;
    assert_skip_refused(&res);
    let res = call(
        &app,
        "POST",
        "/api/admin/collections/mine/preview",
        Some(body),
    )
    .await;
    assert_skip_refused(&res);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_safe_fetch_works_with_the_host_setting(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    collection(&app, "images", json!({"upload": {"skipSafeFetch": true}})).await;
    let addr = file_server("cat.png", png(3, 2)).await;
    let res = call(
        &app,
        "POST",
        "/api/images",
        Some(pasted(&format!("http://{addr}/cat.png"), "x")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    // A new value is taken on every write route, the change's own check included.
    collection(&app, "plain", json!({})).await;
    let list = json!([{"protocol": "http", "hostname": "127.0.0.1"}]);
    let body = json!({"schema": {"slug": "plain", "upload": {"skipSafeFetch": list},
                                 "fields": [{"name": "alt", "type": "text"}]}});
    ok(
        &app,
        "POST",
        "/api/admin/collections/plain/preview",
        Some(body.clone()),
    )
    .await;
    ok(&app, "PUT", "/api/admin/collections/plain", Some(body)).await;
}

/// Two servers on one database. A strict server whose cache still shows a stored `true`
/// gets a write sending `true` back after the value was cleared elsewhere: its early check
/// passes it as unchanged, but the change compares with the locked row and refuses it.
/// The clear is made in SQL, without the notice another server's save sends, which stands
/// in for a server that hasn't heard yet; a clear through a second API would race it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_cache_cant_pass_an_old_value_as_unchanged(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    collection(&allowed, "kept", json!({"upload": {"skipSafeFetch": true}})).await;
    // The strict server's cache has it once its collection route answers.
    let mut seen = false;
    for _ in 0..100 {
        if call(&app, "GET", "/api/kept", None).await.status == 200 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(seen, "the strict server never heard of `kept`");
    let stored = ok(&app, "GET", "/api/admin/collections/kept", None).await;
    let mut kept = stored["schema"].clone();
    sqlx::query(
        "UPDATE collections SET schema = jsonb_set(schema, '{upload,skipSafeFetch}', 'false'),
         schema_version = schema_version + 1 WHERE slug = 'kept'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(kept["upload"]["skipSafeFetch"], true, "{stored}");
    kept["fields"][0]["label"] = json!("Alt text");
    let body = json!({"schema": kept});
    let res = call(&app, "PUT", "/api/admin/collections/kept", Some(body)).await;
    assert_skip_refused(&res);
    let row = ok(&app, "GET", "/api/admin/collections/kept", None).await;
    // Still cleared (an upload with every default is stored as `true`), the label unsaved.
    assert_eq!(row["schema"]["upload"], true, "{row}");
    assert!(row["schema"]["fields"][0]["label"].is_null(), "{row}");
}

/// A create, an update and a preview that set a new `skipSafeFetch`, or change a stored one,
/// are refused while the host doesn't allow it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_write_setting_skip_safe_fetch_is_refused_without_it(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(&allowed, "kept", json!({"upload": {"skipSafeFetch": true}})).await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    let schema = |slug: &str, skip: Value| {
        json!({"slug": slug, "upload": {"skipSafeFetch": skip},
               "fields": [{"name": "alt", "type": "text"}]})
    };
    let list = json!([{"protocol": "http", "hostname": "127.0.0.1"}]);
    for skip in [json!(true), list.clone()] {
        let res = call(
            &app,
            "POST",
            "/api/admin/collections",
            Some(schema("new", skip)),
        )
        .await;
        assert_skip_refused(&res);
    }
    collection(&app, "plain", json!({})).await;
    for skip in [json!(true), list.clone()] {
        let body = json!({"schema": schema("plain", skip)});
        let res = call(
            &app,
            "PUT",
            "/api/admin/collections/plain",
            Some(body.clone()),
        )
        .await;
        assert_skip_refused(&res);
        let res = call(
            &app,
            "POST",
            "/api/admin/collections/plain/preview",
            Some(body),
        )
        .await;
        assert_skip_refused(&res);
    }
    // A stored `true` changed to a list is a new value too.
    let body = json!({"schema": schema("kept", list)});
    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/kept",
        Some(body.clone()),
    )
    .await;
    assert_skip_refused(&res);
    let res = call(
        &app,
        "POST",
        "/api/admin/collections/kept/preview",
        Some(body),
    )
    .await;
    assert_skip_refused(&res);
}

/// The stored value sent back unchanged with another change, as an admin save does, passes
/// without the setting, and stays inert: a paste to a private address is still refused.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unchanged_skip_safe_fetch_passes_and_stays_inert(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(&allowed, "kept", json!({"upload": {"skipSafeFetch": true}})).await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    let stored = ok(&app, "GET", "/api/admin/collections/kept", None).await;
    let mut kept = stored["schema"].clone();
    assert_eq!(kept["upload"]["skipSafeFetch"], true, "{stored}");
    kept["fields"][0]["label"] = json!("Alt text");
    let body = json!({"schema": kept});
    ok(
        &app,
        "POST",
        "/api/admin/collections/kept/preview",
        Some(body.clone()),
    )
    .await;
    ok(&app, "PUT", "/api/admin/collections/kept", Some(body)).await;
    let saved = ok(&app, "GET", "/api/admin/collections/kept", None).await;
    assert_eq!(saved["schema"]["fields"][0]["label"], "Alt text", "{saved}");
    assert_eq!(saved["schema"]["upload"]["skipSafeFetch"], true, "{saved}");
    let addr = file_server("cat.png", png(3, 2)).await;
    let url = format!("http://{addr}/cat.png");
    let res = call(&app, "POST", "/api/kept", Some(pasted(&url, "x"))).await;
    assert_eq!(at_url(&res), "this URL points at a private address");
    assert_eq!(file_rows(&pool).await, 0);
}

/// Clearing it, as `false`, an empty list or leaving it out, is allowed without the setting.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn clearing_skip_safe_fetch_is_allowed(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    for slug in ["a", "b", "c"] {
        collection(&allowed, slug, json!({"upload": {"skipSafeFetch": true}})).await;
    }
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .unwrap();
    let app = signed_in(app, ADMIN).await;
    for (slug, upload) in [
        ("a", json!({"skipSafeFetch": false})),
        ("b", json!({"skipSafeFetch": []})),
        ("c", json!({})),
    ] {
        let schema = json!({"slug": slug, "upload": upload,
                            "fields": [{"name": "alt", "type": "text"}]});
        let uri = format!("/api/admin/collections/{slug}");
        ok(&app, "PUT", &uri, Some(json!({"schema": schema}))).await;
        let stored = ok(&app, "GET", &uri, None).await;
        let skip = &stored["schema"]["upload"]["skipSafeFetch"];
        assert!(
            skip.is_null() || *skip == json!(false) || *skip == json!([]),
            "{slug}: {stored}"
        );
    }
    let new = json!({"slug": "d", "upload": {"skipSafeFetch": []}, "fields": []});
    ok(&app, "POST", "/api/admin/collections", Some(new)).await;
}

/// A server without the setting starts over stored schemas that have it, and serves them.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stored_schema_with_it_still_loads(pool: PgPool) {
    let d = dirs();
    let allowed = admin(&pool, &d).await;
    collection(
        &allowed,
        "images",
        json!({"upload": {"skipSafeFetch": true}}),
    )
    .await;
    let app = tachyon_api::router_with(pool.clone(), strict(&d))
        .await
        .expect("startup never fails over a stored skipSafeFetch");
    let app = signed_in(app, ADMIN).await;
    let stored = ok(&app, "GET", "/api/admin/collections/images", None).await;
    assert_eq!(
        stored["schema"]["upload"]["skipSafeFetch"], true,
        "{stored}"
    );
    let res = upload(
        &app,
        "POST",
        "/api/images",
        Some(&png(3, 2)),
        "cat.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
}
