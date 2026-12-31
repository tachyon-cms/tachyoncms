//! An upload's `imageSizes`, made on the jobs worker and written wherever the file is
//! described: its row, both copies of the document and its versions.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::stream::BoxStream;
use object_store::local::LocalFileSystem;
use object_store::path::Path as Key;
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};
use tachyon_media::storage::Storage;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{ADMIN, PASSWORD, Res, send, setup_json, signed_in, upload};
use http_body_util::BodyExt;
use image::{DynamicImage, Rgb, RgbImage};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{JobsConfig, Options, UploadsConfig};
use tachyon_db::files;
use tachyon_media::fixtures;
use tachyon_media::storage::{StorageConfig, Storages};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

struct Dirs {
    temp: PathBuf,
    root: PathBuf,
    /// Removed, with everything in it, when the test is done.
    _base: tempfile::TempDir,
}

fn dirs() -> Dirs {
    let base = tempfile::Builder::new()
        .prefix("tachyon-sizes-")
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

fn options(d: &Dirs, workers: usize, timeout: Duration) -> Options {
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
            timeout,
            ..UploadsConfig::default()
        },
        ..Options::default()
    }
}

/// The API over `d` with `workers`, set up and signed in as its first Admin.
async fn admin(pool: &PgPool, d: &Dirs, workers: usize) -> Router {
    admin_with(pool, d, workers, Duration::from_secs(600)).await
}

async fn admin_with(pool: &PgPool, d: &Dirs, workers: usize, timeout: Duration) -> Router {
    let app = tachyon_api::router_with(pool.clone(), options(d, workers, timeout))
        .await
        .unwrap();
    let setup = setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&setup.to_string())).await;
    if res.status != 201 {
        // Already set up by an earlier router over the same database.
        assert_eq!(res.status, 403, "setup: {}", res.json);
    }
    signed_in(app, ADMIN).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// Creates `slug`, an upload collection with `upload`, `extra` merged in.
async fn collection(app: &Router, slug: &str, upload: Value, extra: Value) {
    let mut schema = json!({
        "slug": slug, "upload": upload,
        "fields": [{"name": "alt", "type": "text"}]
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    ok(app, "POST", "/api/admin/collections", Some(schema)).await;
}

fn png(img: DynamicImage) -> Vec<u8> {
    fixtures::encoded(&img, image::ImageFormat::Png)
}

async fn post(app: &Router, uri: &str, bytes: &[u8], name: &str, payload: Option<Value>) -> Res {
    upload(app, "POST", uri, Some(bytes), name, payload.as_ref()).await
}

/// The bytes and status `url` (a full URL) is served with.
async fn fetch(app: &Router, url: &Value) -> (StatusCode, String, Vec<u8>) {
    let url = Url::parse(url.as_str().unwrap_or_else(|| panic!("no url: {url}"))).unwrap();
    let uri = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let res = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let kind = res
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, kind, body)
}

/// Polls `check` until it holds, for up to 60 s.
async fn until<F: AsyncFn() -> bool>(what: &str, check: F) {
    for _ in 0..600 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting until {what}");
}

async fn jobs_in(pool: &PgPool, state: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'image_sizes' AND state = $1")
        .bind(state)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn held(pool: &PgPool, id: &str) -> Uuid {
    sqlx::query_scalar("SELECT coalesce(published_file, draft_file) FROM documents WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Each url in `entry` and its `formats`, served with its `mimeType`.
async fn serves(app: &Router, entry: &Value) {
    let mut all = vec![entry];
    all.extend(entry["formats"].as_object().unwrap().values());
    for e in all {
        let (status, kind, body) = fetch(app, &e["url"]).await;
        assert_eq!(status, StatusCode::OK, "{e}");
        assert_eq!(kind, e["mimeType"].as_str().unwrap(), "{e}");
        assert_eq!(body.len() as u64, e["filesize"].as_u64().unwrap(), "{e}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sizes_fill_in_from_the_job(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumbnail", "width": 400, "height": 300},
                              {"name": "card", "width": 768}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(1000, 800));
    let res = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let sizes = &res.json["sizes"];
    let thumb = &sizes["thumbnail"];
    assert_eq!(
        (
            &thumb["width"],
            &thumb["height"],
            &thumb["mimeType"],
            &thumb["filename"]
        ),
        (
            &json!(400),
            &json!(300),
            &json!("image/png"),
            &json!("a-400x300.png")
        ),
        "{sizes}"
    );
    assert_eq!(
        thumb["formats"]["avif"]["mimeType"], "image/avif",
        "{sizes}"
    );
    assert_eq!(thumb["formats"]["avif"]["filename"], "a-400x300.avif");
    assert_eq!(
        thumb["formats"]["webp"]["mimeType"], "image/webp",
        "{sizes}"
    );
    let card = &sizes["card"];
    assert_eq!(
        (&card["width"], &card["height"]),
        (&json!(768), &json!(614))
    );
    assert_eq!(card["filename"], "a-768x614.png");
    serves(&app, thumb).await;
    serves(&app, card).await;
    assert_eq!(jobs_in(&pool, "done").await, 1);
    // `url`s are worked out on read; the row holds the rest.
    let id = res.json["id"].as_str().unwrap();
    let file = files::get(&pool, held(&pool, id).await).await.unwrap();
    assert!(file.sizes["thumbnail"].get("url").is_none());
    assert!(file.names.contains(&"a-768x614.webp".to_owned()));
    // Read back unchanged, the sizes don't count as a change.
    let read = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    let back = json!({"alt": "x", "sizes": read["sizes"]});
    let patched = ok(&app, "PATCH", &format!("/api/images/{id}"), Some(back)).await;
    assert_eq!(patched["sizes"], read["sizes"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sizes_center_on_the_focal_point(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "square", "width": 200, "height": 200}]}),
        json!({}),
    )
    .await;
    let halves = RgbImage::from_fn(1000, 500, |x, _| {
        if x < 500 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    });
    let image = png(DynamicImage::ImageRgb8(halves));
    let res = post(
        &app,
        "/api/images?wait=true",
        &image,
        "a.png",
        Some(json!({"focalX": 10})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let square = &res.json["sizes"]["square"];
    assert_eq!(square["width"], 200, "{square}");
    let (status, _, body) = fetch(&app, &square["url"]).await;
    assert_eq!(status, StatusCode::OK);
    let made = image::load_from_memory(&body).unwrap().to_rgb8();
    let [r, _, b] = made.get_pixel(100, 100).0;
    assert!(r > 200 && b < 50, "the centre is red: {r} {b}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn small_images_skip_sizes(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "big", "width": 400, "height": 400}]}),
        json!({}),
    )
    .await;
    collection(
        &app,
        "grown",
        json!({"imageSizes": [{"name": "big", "width": 400, "height": 400,
                               "withoutEnlargement": false}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(100, 100));
    let res = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(jobs_in(&pool, "done").await, 1, "{}", res.json);
    let big = &res.json["sizes"]["big"];
    assert_eq!(
        big,
        &json!({"url": null, "width": null, "height": null, "mimeType": null,
                "filesize": null, "filename": null}),
    );
    let file = files::get(&pool, held(&pool, res.json["id"].as_str().unwrap()).await)
        .await
        .unwrap();
    assert!(file.sizes["big"].is_object(), "skipped, not pending");
    let res = post(&app, "/api/grown?wait=true", &image, "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let big = &res.json["sizes"]["big"];
    assert_eq!(
        (&big["width"], &big["height"]),
        (&json!(400), &json!(400)),
        "{big}"
    );
    serves(&app, big).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slow_job_cannot_overwrite_a_newer_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 10}}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let a = held(&pool, &id).await;
    // A's job is queued, not yet done, when B replaces the file.
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&png(fixtures::gradient(300, 300))),
        "b.png",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let b = held(&pool, &id).await;
    assert_ne!(a, b);
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("both jobs are done", async || {
        jobs_in(&pool, "done").await == 2
    })
    .await;
    let doc = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(doc["sizes"]["thumb"]["height"], 50, "B's: {doc}");
    assert_eq!(doc["sizes"]["thumb"]["filename"], "b-50x50.png");
    let versions: Vec<(Option<Uuid>, Value)> =
        sqlx::query_as("SELECT file_id, data FROM versions WHERE document_id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(versions.iter().any(|(f, _)| *f == Some(a)));
    for (file, data) in &versions {
        let want = if *file == Some(a) { 25 } else { 50 };
        assert_eq!(data["sizes"]["thumb"]["height"], want, "{data}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sizes_reach_drafts_published_and_versions(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"drafts": true, "maxVersions": 10}}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    ok(&app, "POST", &format!("/api/images/{id}/publish"), None).await;
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("the job is done", async || {
        jobs_in(&pool, "done").await == 1
    })
    .await;
    let doc: Uuid = id.parse().unwrap();
    let (file, published, draft): (Option<Uuid>, Value, Value) = sqlx::query_as(
        "SELECT published_file, published, draft FROM documents WHERE id = $1 AND draft_file = published_file",
    )
    .bind(doc)
    .fetch_one(&pool)
    .await
    .unwrap();
    let row = files::get(&pool, file.unwrap()).await.unwrap();
    let sizes = Value::Object(row.sizes.0.clone());
    assert_eq!(sizes["thumb"]["height"], 25, "{sizes}");
    assert_eq!(published["sizes"], sizes);
    assert_eq!(draft["sizes"], sizes);
    let versions: Vec<Value> = sqlx::query_scalar("SELECT data FROM versions WHERE file_id = $1")
        .bind(file)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(versions.len() >= 2, "{versions:?}");
    for v in &versions {
        assert_eq!(v["sizes"], sizes);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wait_without_workers_answers_anyway(pool: PgPool) {
    let d = dirs();
    let app = admin_with(&pool, &d, 0, Duration::from_secs(2)).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let started = Instant::now();
    let res = post(
        &app,
        "/api/images?wait=true",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(res.json["sizes"], json!({"thumb": null}));
    assert_eq!(jobs_in(&pool, "queued").await, 1);
    // Nothing to wait for, a JSON write answers at once.
    let id = res.json["id"].as_str().unwrap();
    let started = Instant::now();
    ok(
        &app,
        "PATCH",
        &format!("/api/images/{id}?wait=true"),
        Some(json!({"alt": "x"})),
    )
    .await;
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_released_file_fails_its_job(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    ok(&app, "DELETE", &format!("/api/images/trash/{id}"), None).await;
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("the job fails", async || {
        jobs_in(&pool, "failed").await == 1
    })
    .await;
    let error: String =
        sqlx::query_scalar("SELECT last_error FROM jobs WHERE kind = 'image_sizes'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(error, "file released");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restored_files_sizes_keep_serving(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 10}}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(first.status, 201, "{}", first.json);
    let id = first.json["id"].as_str().unwrap().to_owned();
    let old = first.json["sizes"]["thumb"].clone();
    assert_eq!(old["filename"], "a-50x25.png");
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    // Another document takes the name while the first is in the trash.
    let other = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(other.status, 201, "{}", other.json);
    let restored = ok(
        &app,
        "POST",
        &format!("/api/images/trash/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a-1.png");
    let thumb = &restored["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "a-1-50x25.png", "{restored}");
    assert_eq!(thumb["formats"]["webp"]["filename"], "a-1-50x25.webp");
    serves(&app, thumb).await;
    // The other document's sizes are its own.
    serves(&app, &other.json["sizes"]["thumb"]).await;
    let file = files::get(&pool, held(&pool, &id).await).await.unwrap();
    assert!(
        file.names.contains(&"a-1-50x25.avif".to_owned()),
        "{:?}",
        file.names
    );
    assert!(!file.names.contains(&"a-50x25.avif".to_owned()));
    let versions: Vec<Value> = sqlx::query_scalar("SELECT data FROM versions WHERE file_id = $1")
        .bind(file.id)
        .fetch_all(&pool)
        .await
        .unwrap();
    for v in &versions {
        assert_eq!(v["filename"], "a-1.png");
        assert_eq!(v["sizes"]["thumb"]["filename"], "a-1-50x25.png", "{v}");
    }
    // Read through the API, a version saved before the rename links what's stored now.
    let listed = ok(&app, "GET", &format!("/api/images/{id}/versions"), None).await;
    let saved = listed["docs"].as_array().unwrap();
    assert!(!saved.is_empty(), "{listed}");
    for v in saved {
        let vid = v["id"].as_str().unwrap();
        let read = ok(
            &app,
            "GET",
            &format!("/api/images/{id}/versions/{vid}"),
            None,
        )
        .await;
        serves(&app, &read["data"]["sizes"]["thumb"]).await;
    }
    // The old names' objects are cleaned up once nothing serves them.
    let dir = d.root.join(file.key.rsplit_once('/').unwrap().0);
    until("the old objects are gone", async || {
        !dir.join("a-50x25.png").exists() && !dir.join("a-50x25.webp").exists()
    })
    .await;
    assert!(dir.join("a-1-50x25.png").exists());
}

/// Local storage whose puts of sizes (names ending `-<w>x<h>.<ext>`), and of the key in
/// `hold`, wait until `open`; puts of the key in `fail` fail. What each put asked to be
/// served with (`Content-Disposition`) is noted, by key, and not passed on: a local store
/// keeps no attributes. A get answers with the noted one, as a bucket would; a key whose
/// note is cleared reads as stored before there were any.
#[derive(Debug)]
struct Gated {
    inner: LocalFileSystem,
    open: tokio::sync::watch::Sender<bool>,
    waiting: AtomicUsize,
    disposition: std::sync::Mutex<HashMap<String, Option<String>>>,
    /// Every put, counted.
    puts: AtomicUsize,
    hold: std::sync::Mutex<Option<String>>,
    fail: std::sync::Mutex<Option<String>>,
    /// The runs of the API's workers.
    running: tachyon_api::RunningJobs,
}

impl fmt::Display for Gated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Gated({})", self.inner)
    }
}

impl Gated {
    fn note(&self, key: &Key, attributes: &object_store::Attributes) {
        let d = attributes
            .get(&object_store::Attribute::ContentDisposition)
            .map(|v| v.as_ref().to_owned());
        self.puts.fetch_add(1, Ordering::SeqCst);
        self.disposition
            .lock()
            .unwrap()
            .insert(key.as_ref().to_owned(), d);
    }

    fn refused(&self, key: &Key) -> object_store::Result<()> {
        match self.fail.lock().unwrap().as_deref() == Some(key.as_ref()) {
            true => Err(object_store::Error::Generic {
                store: "gated",
                source: "refused".into(),
            }),
            false => Ok(()),
        }
    }

    async fn pass(&self, key: &Key) {
        let name = key.filename().unwrap_or_default();
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        let sized = stem.rsplit_once('-').is_some_and(|(_, d)| {
            d.split_once('x').is_some_and(|(w, h)| {
                !w.is_empty() && w.bytes().chain(h.bytes()).all(|b| b.is_ascii_digit())
            })
        });
        let held = self.hold.lock().unwrap().as_deref() == Some(key.as_ref());
        if (sized || held) && !*self.open.borrow() {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            let mut open = self.open.subscribe();
            let _ = open.wait_for(|o| *o).await;
        }
    }
}

#[async_trait::async_trait]
impl ObjectStore for Gated {
    async fn put_opts(
        &self,
        location: &Key,
        payload: PutPayload,
        mut opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        self.pass(location).await;
        self.refused(location)?;
        self.note(location, &opts.attributes);
        opts.attributes = Default::default();
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &Key,
        mut opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.pass(location).await;
        self.refused(location)?;
        self.note(location, &opts.attributes);
        opts.attributes = Default::default();
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &Key,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        let mut got = self.inner.get_opts(location, options).await?;
        if let Some(Some(d)) = self.disposition.lock().unwrap().get(location.as_ref()) {
            got.attributes.insert(
                object_store::Attribute::ContentDisposition,
                d.clone().into(),
            );
        }
        Ok(got)
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Key>>,
    ) -> BoxStream<'static, object_store::Result<Key>> {
        self.inner.delete_stream(locations)
    }

    fn list(&self, prefix: Option<&Key>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Key>) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Key,
        to: &Key,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

/// The API over `d` with one worker, its `default` storage gated: the gate and the API,
/// signed in as its Admin.
async fn gated(pool: &PgPool, d: &Dirs) -> (Arc<Gated>, Router) {
    gated_as(pool, d, StorageConfig::local(&d.root), 1).await
}

/// `gated`, its storage configured as `config` says, with `workers`.
async fn gated_as(
    pool: &PgPool,
    d: &Dirs,
    config: StorageConfig,
    workers: usize,
) -> (Arc<Gated>, Router) {
    let gate = Arc::new(Gated {
        inner: LocalFileSystem::new_with_prefix(&d.root)
            .unwrap()
            .with_automatic_cleanup(true),
        open: tokio::sync::watch::Sender::new(false),
        waiting: AtomicUsize::new(0),
        disposition: Default::default(),
        puts: AtomicUsize::new(0),
        hold: Default::default(),
        fail: Default::default(),
        running: Default::default(),
    });
    let storage = Storage::with_store("default", gate.clone(), None, config);
    let mut o = options(d, workers, Duration::from_secs(600));
    o.jobs.running = gate.running.clone();
    o.uploads.storages = Arc::new(Storages(HashMap::from([(
        "default".to_owned(),
        Arc::new(storage),
    )])));
    let app = tachyon_api::router_with(pool.clone(), o).await.unwrap();
    let setup = setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&setup.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    (gate, signed_in(app, ADMIN).await)
}

async fn until_waiting(gate: &Gated, n: usize) {
    until("a size's put waits at the gate", async || {
        gate.waiting.load(Ordering::SeqCst) >= n
    })
    .await;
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
async fn a_slow_job_really_racing_a_replace_keeps_to_its_file(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 10}}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let a = held(&pool, &id).await;
    // A's job is running, its first object being stored.
    until_waiting(&gate, 1).await;
    // The cleanup of what it stores is already committed, due after the grace.
    let pending: Vec<(Value, bool)> = sqlx::query_as(
        "SELECT payload, run_at > now() + interval '50 minutes' FROM jobs
         WHERE kind = 'file_cleanup' AND payload ? 'keys' AND state = 'queued'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let key = format!("images/{a}/a-50x25.png");
    assert!(
        pending
            .iter()
            .any(|(p, later)| *later && p["keys"].as_array().unwrap().contains(&json!(key))),
        "{pending:?}"
    );
    // Storing holds no lock a user's write waits on.
    let started = Instant::now();
    ok(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(json!({"alt": "x"})),
    )
    .await;
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&png(fixtures::gradient(300, 300))),
        "b.png",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(started.elapsed() < Duration::from_secs(5));
    let b = held(&pool, &id).await;
    assert_ne!(a, b);
    gate.open.send_replace(true);
    until("both jobs are done", async || {
        jobs_in(&pool, "done").await == 2
    })
    .await;
    let doc = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(doc["sizes"]["thumb"]["filename"], "b-50x50.png", "{doc}");
    serves(&app, &doc["sizes"]["thumb"]).await;
    let versions: Vec<(Option<Uuid>, Value)> =
        sqlx::query_as("SELECT file_id, data FROM versions WHERE document_id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(versions.iter().any(|(f, _)| *f == Some(a)));
    for (file, data) in &versions {
        let want = if *file == Some(a) {
            "a-50x25.png"
        } else {
            "b-50x50.png"
        };
        assert_eq!(data["sizes"]["thumb"]["filename"], want, "{data}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restore_during_a_job_renames_what_it_stores(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images", &image, "a.png", None).await;
    let id = first.json["id"].as_str().unwrap().to_owned();
    until_waiting(&gate, 1).await;
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    let other = post(&app, "/api/images", &image, "a.png", None).await;
    assert_eq!(other.status, 201, "{}", other.json);
    let restored = ok(
        &app,
        "POST",
        &format!("/api/images/trash/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a-1.png");
    gate.open.send_replace(true);
    until("both jobs are done", async || {
        jobs_in(&pool, "done").await == 2
    })
    .await;
    let doc = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    let thumb = &doc["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "a-1-50x25.png", "{doc}");
    assert_eq!(thumb["formats"]["avif"]["filename"], "a-1-50x25.avif");
    serves(&app, thumb).await;
    let other = ok(
        &app,
        "GET",
        &format!("/api/images/{}", other.json["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(other["sizes"]["thumb"]["filename"], "a-50x25.png");
    serves(&app, &other["sizes"]["thumb"]).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restore_that_fails_to_commit_leaves_the_old_names(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    let id = first.json["id"].as_str().unwrap().to_owned();
    let file = held(&pool, &id).await;
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    for sql in [
        "CREATE FUNCTION refuse_restore() RETURNS trigger AS $$
         BEGIN RAISE EXCEPTION 'the restore is refused'; END $$ LANGUAGE plpgsql",
        "CREATE CONSTRAINT TRIGGER refuse_restore AFTER UPDATE ON documents
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
         WHEN (OLD.deleted_at IS NOT NULL AND NEW.deleted_at IS NULL)
         EXECUTE FUNCTION refuse_restore()",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let res = send(
        &app,
        "POST",
        &format!("/api/images/trash/{id}/restore"),
        None,
    )
    .await;
    assert!(!res.status.is_success(), "{}", res.json);
    let row = files::get(&pool, file).await.unwrap();
    assert_eq!(row.filename, "a.png", "nothing renamed");
    assert!(row.names.contains(&"a-50x25.png".to_owned()));
    let dir = d.root.join(row.key.rsplit_once('/').unwrap().0);
    assert!(dir.join("a-50x25.png").exists(), "the old objects stay");
    assert!(
        dir.join("a-1-50x25.png").exists(),
        "copied before the commit"
    );
    // The copies' cleanup was committed before they were made; once due, it takes them.
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'file_cleanup' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    until("the copies are cleaned up", async || {
        !dir.join("a-1-50x25.png").exists() && !dir.join("a-1-50x25.webp").exists()
    })
    .await;
    assert!(dir.join("a-50x25.png").exists(), "still served, so kept");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_form_read_while_sizes_were_pending_still_saves(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    let read = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(read["sizes"], json!({"thumb": null}));
    let _worker = tachyon_api::router_with(pool.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("the job is done", async || {
        jobs_in(&pool, "done").await == 1
    })
    .await;
    let mut back = writable(&read);
    back["alt"] = json!("edited");
    let saved = ok(&app, "PATCH", &format!("/api/images/{id}"), Some(back)).await;
    assert_eq!(saved["alt"], "edited");
    assert_eq!(
        saved["sizes"]["thumb"]["width"], 50,
        "the job's sizes stay: {saved}"
    );
    // Sizes sent are never written.
    let made_up = json!({"sizes": {"thumb": {"width": 1, "filename": "x.png"}}});
    let saved = ok(&app, "PATCH", &format!("/api/images/{id}"), Some(made_up)).await;
    assert_eq!(saved["sizes"]["thumb"]["width"], 50);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_that_cant_be_made_leaves_the_rest(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [
            {"name": "wide", "width": 1920, "withoutEnlargement": false},
            {"name": "thumb", "width": 10}
        ]}),
        json!({}),
    )
    .await;
    let strip = png(fixtures::gradient(100, 5000));
    let res = post(&app, "/api/images?wait=true", &strip, "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(jobs_in(&pool, "done").await, 1, "{}", res.json);
    let sizes = &res.json["sizes"];
    assert_eq!(sizes["wide"]["width"], Value::Null, "over the cap: {sizes}");
    assert!(sizes["wide"].is_object(), "written as skipped");
    assert_eq!(sizes["thumb"]["height"], 500, "{sizes}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_same_image_shares_an_object(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [
            {"name": "left", "width": 100, "height": 100, "position": "left"},
            {"name": "right", "width": 100, "height": 100, "position": "right"},
            {"name": "again", "width": 100, "height": 100, "position": "left"}
        ]}),
        json!({}),
    )
    .await;
    let halves = RgbImage::from_fn(400, 100, |x, _| {
        if x < 200 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    });
    let res = post(
        &app,
        "/api/images?wait=true",
        &png(DynamicImage::ImageRgb8(halves)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let sizes = &res.json["sizes"];
    assert_eq!(sizes["left"]["filename"], "a-100x100.png", "{sizes}");
    assert_eq!(sizes["again"], sizes["left"], "the same image, one object");
    assert_eq!(sizes["right"]["filename"], "a-100x100-right.png", "{sizes}");
    assert_eq!(
        sizes["right"]["formats"]["webp"]["filename"],
        "a-100x100-right.webp"
    );
    for (size, red) in [("left", true), ("right", false)] {
        serves(&app, &sizes[size]).await;
        let (_, _, body) = fetch(&app, &sizes[size]["url"]).await;
        let [r, _, b] = image::load_from_memory(&body)
            .unwrap()
            .to_rgb8()
            .get_pixel(50, 50)
            .0;
        assert_eq!(r > 200 && b < 50, red, "{size}: {r} {b}");
    }
    let file = files::get(&pool, held(&pool, res.json["id"].as_str().unwrap()).await)
        .await
        .unwrap();
    let mut names = file.names.clone();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), file.names.len(), "{:?}", file.names);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_verify_run_makes_a_lost_size_again(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images?wait=true",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let thumb = res.json["sizes"]["thumb"].clone();
    let file = files::get(&pool, held(&pool, res.json["id"].as_str().unwrap()).await)
        .await
        .unwrap();
    let dir = d.root.join(file.key.rsplit_once('/').unwrap().0);
    let lost = dir.join("a-50x25.webp");
    // As a cleanup's late delete would, after the size was recorded.
    std::fs::remove_file(&lost).unwrap();
    let due: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'image_sizes' AND state = 'queued'
           AND payload->>'verify' = 'true' AND run_at > now() + interval '30 seconds'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(due, 1, "a verify run is queued, after the delete timeout");
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'image_sizes' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    until("the size is stored again", async || lost.exists()).await;
    until("the verify run is done", async || {
        jobs_in(&pool, "done").await == 2
    })
    .await;
    serves(&app, &thumb).await;
}

/// Queues a size job for `file`, as an upload does.
async fn size_job(pool: &PgPool, file: Uuid) {
    let c: Uuid = sqlx::query_scalar("SELECT collection_id FROM files WHERE id = $1")
        .bind(file)
        .fetch_one(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    tachyon_db::jobs::enqueue(
        &mut conn,
        &tachyon_db::jobs::NewJob {
            kind: "image_sizes",
            document_id: None,
            collection_id: Some(c),
            payload: json!({ "file": file }),
            run_at: common::db_now(pool).await,
            dedupe_key: Some(format!("image_sizes:{file}")),
            created_by: None,
            key_id: None,
            max_attempts: None,
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_job_queued_after_a_verify_run_leaves_it(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images?wait=true",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let file = held(&pool, res.json["id"].as_str().unwrap()).await;
    // The verify run is waiting; a size job for the file comes in, as an upload's does.
    size_job(&pool, file).await;
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'image_sizes' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    until("both jobs are done", async || {
        jobs_in(&pool, "done").await == 3
    })
    .await;
    let verified: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'image_sizes' AND state = 'done'
           AND payload->>'verify' = 'true'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(verified, 1, "the verify run ran too");
    assert_eq!(jobs_in(&pool, "cancelled").await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_verify_run_and_a_size_job_at_once_fill_every_size(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 2).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}, {"name": "card", "width": 100}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images?wait=true",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let file = held(&pool, res.json["id"].as_str().unwrap()).await;
    let key = files::get(&pool, file).await.unwrap().key;
    let dir = d.root.join(key.rsplit_once('/').unwrap().0);
    // Work for each: the verify run finds `thumb` gone, the size job finds `card` unmade.
    std::fs::remove_file(dir.join("a-50x25.webp")).unwrap();
    sqlx::query("UPDATE files SET sizes = jsonb_set(sizes, '{card}', 'null') WHERE id = $1")
        .bind(file)
        .execute(&pool)
        .await
        .unwrap();
    size_job(&pool, file).await;
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'image_sizes' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    until("both jobs are done", async || {
        // What stored a size queues a later verify run of its own; that one isn't due.
        let due: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'image_sizes'
               AND state IN ('queued', 'running') AND run_at <= now() + interval '30 seconds'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        jobs_in(&pool, "done").await >= 3 && due == 0
    })
    .await;
    // A queued verify run a later one replaced is cancelled before it starts; no run is.
    let ended: Vec<(String, Value, Option<String>)> = sqlx::query_as(
        "SELECT state, payload, last_error FROM jobs WHERE kind = 'image_sizes'
           AND (state = 'failed' OR state = 'cancelled' AND attempts > 0)",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(ended.is_empty(), "{ended:?}");
    let sizes = files::get(&pool, file).await.unwrap().sizes;
    for name in ["thumb", "card"] {
        assert!(!sizes[name].is_null(), "{name}: {sizes:?}");
        assert!(
            dir.join(sizes[name]["filename"].as_str().unwrap()).exists(),
            "{name}"
        );
    }
    let doc = ok(
        &app,
        "GET",
        &format!("/api/images/{}", res.json["id"].as_str().unwrap()),
        None,
    )
    .await;
    serves(&app, &doc["sizes"]["thumb"]).await;
    serves(&app, &doc["sizes"]["card"]).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_version_restore_racing_a_job_succeeds(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 2}}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    let a = held(&pool, &id).await;
    until_waiting(&gate, 1).await;
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/images/{id}"),
        Some(&png(fixtures::gradient(300, 300))),
        "b.png",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let versions = ok(&app, "GET", &format!("/api/images/{id}/versions"), None).await;
    let first = versions["docs"].as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The job locks as the restore takes A back and prunes the version holding it.
    gate.open.send_replace(true);
    let restored = ok(
        &app,
        "POST",
        &format!("/api/images/{id}/versions/{first}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a.png");
    assert_eq!(held(&pool, &id).await, a);
    until("A's job is done", async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM jobs WHERE kind = 'image_sizes' AND state = 'done'
               AND payload->>'file' = $1",
        )
        .bind(a.to_string())
        .fetch_one(&pool)
        .await
        .unwrap()
            >= 1
    })
    .await;
    let doc = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(doc["sizes"]["thumb"]["filename"], "a-50x25.png", "{doc}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_upload_cant_take_another_files_size_name(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 40, "height": 30}]}),
        json!({}),
    )
    .await;
    let hero = post(
        &app,
        "/api/images?wait=true",
        &png(fixtures::gradient(200, 150)),
        "hero.png",
        None,
    )
    .await;
    assert_eq!(hero.status, 201, "{}", hero.json);
    let thumb = &hero.json["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "hero-40x30.png", "{thumb}");
    // Uploaded under the size's name, the new original is numbered instead.
    let other = png(fixtures::gradient(90, 70));
    let res = post(&app, "/api/images", &other, "hero-40x30.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["filename"], "hero-40x30-1.png", "{}", res.json);
    let (status, _, body) = fetch(&app, &thumb["url"]).await;
    assert_eq!(status, StatusCode::OK);
    let served = image::load_from_memory(&body).unwrap();
    assert_eq!((served.width(), served.height()), (40, 30), "hero's size");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_originals_never_share_a_size_name(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 40, "height": 30}]}),
        json!({}),
    )
    .await;
    let red = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 150, Rgb([255, 0, 0])));
    let blue = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 150, Rgb([0, 0, 255])));
    let first = post(&app, "/api/images?wait=true", &png(red), "logo.png", None).await;
    assert_eq!(first.status, 201, "{}", first.json);
    let bmp = fixtures::encoded(&blue, image::ImageFormat::Bmp);
    let second = post(&app, "/api/images?wait=true", &bmp, "logo.bmp", None).await;
    assert_eq!(second.status, 201, "{}", second.json);
    let (a, b) = (
        &first.json["sizes"]["thumb"],
        &second.json["sizes"]["thumb"],
    );
    assert_eq!(a["filename"], "logo-40x30.png", "{a}");
    assert_eq!(b["filename"], "logo-40x30-1.png", "{b}");
    assert_eq!(b["formats"]["webp"]["filename"], "logo-40x30-1.webp", "{b}");
    for (entry, red) in [(a, true), (b, false)] {
        serves(&app, entry).await;
        let (_, _, body) = fetch(&app, &entry["url"]).await;
        let [r, _, _] = image::load_from_memory(&body)
            .unwrap()
            .to_rgb8()
            .get_pixel(5, 5)
            .0;
        assert_eq!(r > 200, red, "{entry}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restored_files_sizes_keep_clear_of_other_files(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(first.status, 201, "{}", first.json);
    let id = first.json["id"].as_str().unwrap().to_owned();
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    let other = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(other.status, 201, "{}", other.json);
    // An original under the name the restored file's size would be renamed to.
    let small = png(fixtures::gradient(30, 20));
    let squatter = post(&app, "/api/images", &small, "a-1-50x25.png", None).await;
    assert_eq!(
        squatter.json["filename"], "a-1-50x25.png",
        "{}",
        squatter.json
    );
    let restored = ok(
        &app,
        "POST",
        &format!("/api/images/trash/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a-1.png");
    let thumb = &restored["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "a-1-50x25-1.png", "{restored}");
    assert_eq!(thumb["formats"]["webp"]["filename"], "a-1-50x25-1.webp");
    serves(&app, thumb).await;
    let (status, _, body) = fetch(&app, &squatter.json["url"]).await;
    assert_eq!((status, body), (StatusCode::OK, small));
}

/// A size write that finds its file taken by another document as it locked it defers with
/// what it locked let go at once: the collection, the holder documents and the file, which
/// writes to them would otherwise wait on until the connection's trip back to the pool.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deferred_size_write_lets_its_locks_go_at_once(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let id = post(&app, "/api/images", &image, "a.png", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = post(&app, "/api/images", &image, "b.png", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = held(&pool, &id).await;
    // Only the first upload's job runs.
    sqlx::query(
        "UPDATE jobs SET state = 'cancelled' WHERE kind = 'image_sizes' AND payload->>'file' <> $1",
    )
    .bind(file.to_string())
    .execute(&pool)
    .await
    .unwrap();
    // The job is held on the holder it read, and the other document takes the file meanwhile.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let slow = common::slow::slow_pool(&pool).await;
    let _worker = tachyon_api::router_with(slow.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("the job waits", async || {
        common::holder_lock_waiters(&pool).await >= 1
    })
    .await;
    sqlx::query("UPDATE documents SET published_file = $2 WHERE id = $1::uuid")
        .bind(&other)
        .bind(file)
        .execute(&pool)
        .await
        .unwrap();
    hold.commit().await.unwrap();
    until("the job defers", async || {
        let why: Option<String> = sqlx::query_scalar(
            "SELECT last_error FROM jobs WHERE kind = 'image_sizes' AND state <> 'cancelled'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        why.is_some_and(|w| w.contains("took the file"))
    })
    .await;
    let code: Option<String> = sqlx::query_scalar(
        "SELECT error_code FROM jobs WHERE kind = 'image_sizes' AND state <> 'cancelled'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        code.as_deref(),
        Some("busy"),
        "a deferral is busy, not a fault"
    );
    let lock = sqlx::query("SELECT 1 FROM documents WHERE id = $1::uuid FOR UPDATE NOWAIT")
        .bind(&id)
        .execute(&pool)
        .await;
    slow.close().await;
    assert!(lock.is_ok(), "the document is still locked: {lock:?}");
}

/// Sessions of this test's database waiting on a lock.
async fn lock_waiters(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restore_racing_a_size_job_never_deadlocks(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images", &image, "a.png", None).await;
    let id = first.json["id"].as_str().unwrap().to_owned();
    until_waiting(&gate, 1).await;
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    // The document held, the restore queues on it first, then the job's write behind it.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1 FOR UPDATE")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&mut *hold)
        .await
        .unwrap();
    let restore = {
        let (app, uri) = (app.clone(), format!("/api/images/trash/{id}/restore"));
        tokio::spawn(async move { send(&app, "POST", &uri, None).await })
    };
    until("the restore waits", async || lock_waiters(&pool).await >= 1).await;
    gate.open.send_replace(true);
    until("the job waits too", async || lock_waiters(&pool).await >= 2).await;
    hold.commit().await.unwrap();
    let res = restore.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    until("the job is done", async || {
        jobs_in(&pool, "done").await == 1
    })
    .await;
    let errors: Vec<Option<String>> =
        sqlx::query_scalar("SELECT last_error FROM jobs WHERE kind = 'image_sizes'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        errors.iter().flatten().all(|e| !e.contains("deadlock")),
        "{errors:?}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_write_never_waits_on_a_held_numbering_lock(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let res = post(&app, "/api/images", &image, "a.png", None).await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    let file = held(&pool, &id).await;
    until_waiting(&gate, 1).await;
    // As a restore holds it while its version's prune locks files: the job, holding the
    // file, must not wait on it.
    let mut restore = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('files:' || collection_id || ':' || scope, 0))
         FROM files WHERE id = $1",
    )
    .bind(file)
    .execute(&mut *restore)
    .await
    .unwrap();
    gate.open.send_replace(true);
    // Never queued behind it, even briefly: a wait could be where Postgres's deadlock
    // check picks the restore to abort.
    let started = Instant::now();
    loop {
        assert_eq!(lock_waiters(&pool).await, 0, "the job waits on the lock");
        let deferred: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'image_sizes'
               AND (payload->>'deferred')::int >= 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if deferred >= 1 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the job never defers"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    restore.commit().await.unwrap();
    until("the job is done", async || {
        jobs_in(&pool, "done").await == 1
    })
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restored_versions_file_keeps_clear_of_other_files(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 10}}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images?wait=true", &image, "a.png", None).await;
    assert_eq!(first.json["sizes"]["thumb"]["filename"], "a-50x25.png");
    let id = first.json["id"].as_str().unwrap().to_owned();
    let one = format!("/api/images/{id}");
    let versions = ok(&app, "GET", &format!("{one}/versions"), None).await;
    let first_version = versions["docs"][0]["id"].as_str().unwrap().to_owned();
    let res = upload(
        &app,
        "PATCH",
        &format!("{one}?wait=true"),
        Some(&image),
        "b.png",
        None,
    )
    .await;
    assert_eq!(res.json["filename"], "b.png", "{}", res.json);
    // While the first file is held only by a version, its names are free to others.
    let small = png(fixtures::gradient(30, 20));
    let squatter = post(&app, "/api/images", &small, "a-50x25.png", None).await;
    assert_eq!(
        squatter.json["filename"], "a-50x25.png",
        "{}",
        squatter.json
    );
    let restored = ok(
        &app,
        "POST",
        &format!("{one}/versions/{first_version}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "a.png", "{restored}");
    let thumb = &restored["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "a-50x25-1.png", "{restored}");
    assert_eq!(thumb["formats"]["webp"]["filename"], "a-50x25-1.webp");
    serves(&app, thumb).await;
    let (status, _, body) = fetch(&app, &squatter.json["url"]).await;
    assert_eq!((status, body), (StatusCode::OK, small));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_numbered_size_keeps_its_number_when_made_again(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 40, "height": 30}]}),
        json!({}),
    )
    .await;
    let red = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 150, Rgb([255, 0, 0])));
    let first = post(
        &app,
        "/api/images?wait=true",
        &png(red.clone()),
        "logo.png",
        None,
    )
    .await;
    let bmp = fixtures::encoded(&red, image::ImageFormat::Bmp);
    let second = post(&app, "/api/images?wait=true", &bmp, "logo.bmp", None).await;
    let thumb = second.json["sizes"]["thumb"].clone();
    assert_eq!(thumb["filename"], "logo-40x30-1.png", "{thumb}");
    // The name it kept apart from is free again, and one of its objects is lost.
    let a = first.json["id"].as_str().unwrap();
    ok(&app, "DELETE", &format!("/api/images/{a}"), None).await;
    let id = second.json["id"].as_str().unwrap();
    let file = files::get(&pool, held(&pool, id).await).await.unwrap();
    let dir = d.root.join(file.key.rsplit_once('/').unwrap().0);
    let lost = dir.join("logo-40x30-1.webp");
    std::fs::remove_file(&lost).unwrap();
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'image_sizes' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    until("the verify runs are done", async || {
        jobs_in(&pool, "done").await == 4
    })
    .await;
    assert!(lost.exists(), "made again under its own name");
    let doc = ok(&app, "GET", &format!("/api/images/{id}"), None).await;
    assert_eq!(
        doc["sizes"]["thumb"]["filename"], "logo-40x30-1.png",
        "{doc}"
    );
    assert_eq!(
        doc["sizes"]["thumb"]["formats"]["webp"]["filename"],
        "logo-40x30-1.webp"
    );
    serves(&app, &doc["sizes"]["thumb"]).await;
}

/// A storage configured as an S3 bucket, over `d.root`.
fn bucket(d: &Dirs) -> StorageConfig {
    StorageConfig {
        adapter: tachyon_media::storage::Adapter::S3 {
            bucket: "b".into(),
            endpoint: None,
            region: Some("us-east-1".into()),
        },
        ..StorageConfig::local(&d.root)
    }
}

/// The storage key of the file document `res` (an upload's answer) holds.
async fn key_of(pool: &PgPool, res: &Res) -> String {
    let id = res.json["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let file: Uuid = sqlx::query_scalar("SELECT published_file FROM documents WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    files::get(pool, file).await.unwrap().key
}

/// Queues the walk that stores active files again, as the migration does.
async fn walk_attributes(pool: &PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    tachyon_db::jobs::add(
        &mut conn,
        &tachyon_db::jobs::NewJob {
            kind: "file_attributes",
            document_id: None,
            collection_id: None,
            payload: json!({ "after": null }),
            run_at: common::db_now(pool).await,
            dedupe_key: Some("file_attributes".into()),
            created_by: None,
            key_id: None,
            max_attempts: None,
        },
    )
    .await
    .unwrap();
}

async fn walked(pool: &PgPool) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM jobs WHERE kind = 'file_attributes' AND state = 'done'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
        == 1
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn files_stored_before_downloads_are_stored_again_as_downloads(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    gate.open.send_replace(true);
    collection(&app, "media", json!({}), json!({})).await;
    let page = post(&app, "/api/media", b"<x:html>hi</x:html>", "a.xml", None).await;
    assert_eq!(page.status, 201, "{}", page.json);
    let image = post(
        &app,
        "/api/media",
        &png(fixtures::gradient(4, 4)),
        "a.png",
        None,
    )
    .await;
    let (page_key, image_key) = (key_of(&pool, &page).await, key_of(&pool, &image).await);
    // As they were stored before: no attributes beyond the type.
    gate.disposition.lock().unwrap().clear();
    walk_attributes(&pool).await;
    until("the walk is done", async || walked(&pool).await).await;
    let seen = gate.disposition.lock().unwrap().clone();
    assert_eq!(
        seen.get(&page_key),
        Some(&Some(
            "attachment; filename=\"a.xml\"; filename*=UTF-8''a.xml".to_owned()
        )),
        "{seen:?}"
    );
    assert!(!seen.contains_key(&image_key), "an image is left: {seen:?}");
}

/// An SVG stored inline before SVGs were downloads on a bucket is stored again as one by
/// the walk the migration queues; a second walk finds it so and stores nothing.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_svg_stored_inline_is_stored_again_and_a_second_walk_stores_nothing(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    gate.open.send_replace(true);
    collection(&app, "media", json!({}), json!({})).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
    let icon = post(&app, "/api/media", svg, "a.svg", None).await;
    assert_eq!(icon.status, 201, "{}", icon.json);
    let key = key_of(&pool, &icon).await;
    assert_eq!(
        gate.disposition.lock().unwrap().get(&key),
        Some(&Some(
            "attachment; filename=\"a.svg\"; filename*=UTF-8''a.svg".to_owned()
        )),
        "a new SVG is stored as a download"
    );
    // As it was stored before: inline.
    gate.disposition.lock().unwrap().insert(key.clone(), None);
    let migration = include_str!("../../tachyon-db/migrations/20270107000000_svg_downloads.sql");
    sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    until("the walk is done", async || walked(&pool).await).await;
    assert_eq!(
        gate.disposition.lock().unwrap().get(&key),
        Some(&Some(
            "attachment; filename=\"a.svg\"; filename*=UTF-8''a.svg".to_owned()
        )),
    );
    let puts = gate.puts.load(Ordering::SeqCst);
    sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    until("the second walk is done", async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM jobs WHERE kind = 'file_attributes' AND state = 'done'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
            == 2
    })
    .await;
    assert_eq!(
        gate.puts.load(Ordering::SeqCst),
        puts,
        "nothing stored again"
    );
}

/// A walk still pending when the migration runs starts again from the first file, so the
/// SVGs it had passed over aren't missed; the migration doesn't fail on it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pending_walk_starts_again_from_the_first_file(pool: PgPool) {
    let migration = include_str!("../../tachyon-db/migrations/20270107000000_svg_downloads.sql");
    let walks = async || -> Vec<Value> {
        sqlx::query_scalar("SELECT payload FROM jobs WHERE kind = 'file_attributes'")
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    assert_eq!(walks().await, Vec::<Value>::new(), "no files, no walk");
    let d = dirs();
    let (_gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    collection(&app, "media", json!({}), json!({})).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;
    let icon = post(&app, "/api/media", svg, "a.svg", None).await;
    assert_eq!(icon.status, 201, "{}", icon.json);
    let mut conn = pool.acquire().await.unwrap();
    tachyon_db::jobs::add(
        &mut conn,
        &tachyon_db::jobs::NewJob {
            kind: "file_attributes",
            document_id: None,
            collection_id: None,
            payload: json!({ "after": Uuid::max() }),
            // Not due, so no worker takes it.
            run_at: common::db_now(&pool).await + time::Duration::days(1),
            dedupe_key: Some("file_attributes".into()),
            created_by: None,
            key_id: None,
            max_attempts: None,
        },
    )
    .await
    .unwrap();
    sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    assert_eq!(walks().await, vec![json!({ "after": null })]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restore_renamed_file_keeps_its_object_through_the_walk(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    gate.open.send_replace(true);
    collection(&app, "media", json!({}), json!({})).await;
    let page = post(&app, "/api/media", b"<x:html>hi</x:html>", "a.xml", None).await;
    assert_eq!(page.status, 201, "{}", page.json);
    let key = key_of(&pool, &page).await;
    let id = page.json["id"].as_str().unwrap();
    ok(&app, "DELETE", &format!("/api/media/{id}"), None).await;
    let other = post(&app, "/api/media", b"<x:html>2</x:html>", "a.xml", None).await;
    assert_eq!(other.status, 201, "{}", other.json);
    let back = ok(
        &app,
        "POST",
        &format!("/api/media/trash/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(back["filename"], "a-1.xml");
    // Renamed, its object stays under the key it was stored with.
    assert!(key.ends_with("/a.xml"), "{key}");
    gate.disposition.lock().unwrap().clear();
    walk_attributes(&pool).await;
    until("the walk is done", async || walked(&pool).await).await;
    until("the walk's cleanup of its key has run", async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND payload->'keys' ? $1
               AND state IN ('queued', 'running') AND run_at <= now()",
        )
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap()
            == 0
    })
    .await;
    assert!(d.root.join(&key).exists(), "the object is kept");
    let (status, _, body) = fetch(&app, &back["url"]).await;
    assert_eq!(
        (status, body),
        (StatusCode::OK, b"<x:html>hi</x:html>".to_vec())
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_released_while_stored_again_loses_its_object(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 2).await;
    collection(&app, "media", json!({}), json!({})).await;
    let page = post(&app, "/api/media", b"<x:html>hi</x:html>", "a.xml", None).await;
    assert_eq!(page.status, 201, "{}", page.json);
    let key = key_of(&pool, &page).await;
    *gate.hold.lock().unwrap() = Some(key.clone());
    gate.disposition.lock().unwrap().clear();
    walk_attributes(&pool).await;
    until_waiting(&gate, 1).await;
    // Replaced while the walk stores it again: the old file goes, and its cleanup runs.
    let id = page.json["id"].as_str().unwrap();
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/media/{id}"),
        Some(b"<x:html>new</x:html>"),
        "b.xml",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let object = d.root.join(&key);
    until("the old file is cleaned up", async || !object.exists()).await;
    gate.open.send_replace(true);
    until("the walk is done", async || walked(&pool).await).await;
    until("what the walk stored is cleaned up too", async || {
        !object.exists()
    })
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_that_cant_be_stored_again_is_passed_over(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    gate.open.send_replace(true);
    collection(&app, "media", json!({}), json!({})).await;
    let stuck = post(&app, "/api/media", b"<x:html>1</x:html>", "a.xml", None).await;
    let next = post(&app, "/api/media", b"<x:html>2</x:html>", "b.xml", None).await;
    let (stuck_key, next_key) = (key_of(&pool, &stuck).await, key_of(&pool, &next).await);
    *gate.fail.lock().unwrap() = Some(stuck_key.clone());
    gate.disposition.lock().unwrap().clear();
    walk_attributes(&pool).await;
    until("the walk gets past the file", async || {
        // Its retries, without their waits.
        sqlx::query(
            "UPDATE jobs SET run_at = now() WHERE kind = 'file_attributes' AND state = 'queued'",
        )
        .execute(&pool)
        .await
        .unwrap();
        walked(&pool).await
    })
    .await;
    assert!(
        gate.disposition.lock().unwrap().contains_key(&next_key),
        "the file after it is stored again"
    );
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND state <> 'cancelled'
           AND payload->'keys' ? $1",
    )
    .bind(&stuck_key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        pending, 1,
        "one cleanup of its key, however often it was tried"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restored_numbered_size_is_numbered_again_not_twice(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 40, "height": 30}]}),
        json!({}),
    )
    .await;
    let red = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 150, Rgb([255, 0, 0])));
    let first = post(
        &app,
        "/api/images?wait=true",
        &png(red.clone()),
        "logo.png",
        None,
    )
    .await;
    assert_eq!(first.status, 201, "{}", first.json);
    let bmp = fixtures::encoded(&red, image::ImageFormat::Bmp);
    let second = post(&app, "/api/images?wait=true", &bmp, "logo.bmp", None).await;
    assert_eq!(
        second.json["sizes"]["thumb"]["filename"],
        "logo-40x30-1.png"
    );
    let id = second.json["id"].as_str().unwrap().to_owned();
    ok(&app, "DELETE", &format!("/api/images/{id}"), None).await;
    // Its size's name, taken while it's in the trash.
    let small = png(fixtures::gradient(30, 20));
    let squatter = post(&app, "/api/images", &small, "logo-40x30-1.png", None).await;
    assert_eq!(
        squatter.json["filename"], "logo-40x30-1.png",
        "{}",
        squatter.json
    );
    let restored = ok(
        &app,
        "POST",
        &format!("/api/images/trash/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(restored["filename"], "logo.bmp", "{restored}");
    let thumb = &restored["sizes"]["thumb"];
    assert_eq!(thumb["filename"], "logo-40x30-2.png", "{restored}");
    assert_eq!(thumb["formats"]["webp"]["filename"], "logo-40x30-2.webp");
    serves(&app, thumb).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_version_restore_gets_sizes_written_while_it_waited(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated(&pool, &d).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({"versions": {"maxVersions": 10}}),
    )
    .await;
    let image = png(fixtures::gradient(200, 100));
    let first = post(&app, "/api/images", &image, "a.png", None).await;
    assert_eq!(first.status, 201, "{}", first.json);
    let id = first.json["id"].as_str().unwrap().to_owned();
    let one = format!("/api/images/{id}");
    until_waiting(&gate, 1).await;
    let versions = ok(&app, "GET", &format!("{one}/versions"), None).await;
    let first_version = versions["docs"][0]["id"].as_str().unwrap().to_owned();
    // Replaced while its sizes are being made: the first file is only in a version.
    let res = upload(&app, "PATCH", &one, Some(&image), "b.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // The restore reads the version, then waits on the document while the job writes.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1 FOR UPDATE")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&mut *hold)
        .await
        .unwrap();
    let restore = {
        let (app, uri) = (
            app.clone(),
            format!("{one}/versions/{first_version}/restore"),
        );
        tokio::spawn(async move { send(&app, "POST", &uri, None).await })
    };
    until("the restore waits", async || lock_waiters(&pool).await >= 1).await;
    gate.open.send_replace(true);
    until("the first file's sizes are written", async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM files WHERE filename = 'a.png' AND sizes ? 'thumb'
               AND sizes->'thumb' <> 'null'::jsonb",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
            == 1
    })
    .await;
    hold.commit().await.unwrap();
    let res = restore.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    let doc = ok(&app, "GET", &one, None).await;
    assert_eq!(doc["filename"], "a.png", "{doc}");
    assert_eq!(doc["sizes"]["thumb"]["filename"], "a-50x25.png", "{doc}");
    serves(&app, &doc["sizes"]["thumb"]).await;
}

/// The size job of `file`.
async fn size_job_of(pool: &PgPool, file: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'image_sizes' AND payload->>'file' = $1")
        .bind(file.to_string())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Another worker takes a size job over while it stores its last size: the size's write
/// rolls back with the job's completion and its verify run, and the job is left as the
/// taker has it. The API runs on a slow pool, so a transaction left open would keep its
/// locks: the file's rows are free as soon as the run ends.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_job_taken_over_at_its_last_size_writes_nothing(pool: PgPool) {
    let d = dirs();
    let slow = common::slow::slow_pool(&pool).await;
    let (gate, app) = gated_as(&slow, &d, StorageConfig::local(&d.root), 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let file = held(&pool, &id).await;
    until_waiting(&gate, 1).await;
    let job = size_job_of(&pool, file).await;
    let attempt = common::take_over(&pool, job).await;
    gate.open.send_replace(true);
    common::until_runs_end(&gate.running).await;
    let mut check = pool.begin().await.unwrap();
    for sql in [
        "SELECT id FROM documents WHERE id = $1 FOR UPDATE NOWAIT",
        "SELECT id FROM files WHERE id = $2 FOR UPDATE NOWAIT",
    ] {
        sqlx::query(sql)
            .bind(id.parse::<Uuid>().unwrap())
            .bind(file)
            .execute(&mut *check)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    check.rollback().await.unwrap();
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    let sizes = files::get(&pool, file).await.unwrap().sizes.0;
    assert!(sizes.get("thumb").is_none_or(Value::is_null), "{sizes:?}");
    let verify: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE dedupe_key LIKE 'image_sizes_verify:%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(verify, 0, "no verify run is queued");
    slow.close().await;
}

/// Another worker takes over a size job remaking a file's sizes after its collection
/// dropped them all, while it waits on the file's document: the sizes it dropped are back
/// with the job's completion rolled back, and no cleanup of their objects is queued.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_regenerate_taken_over_with_nothing_to_make_drops_nothing(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d, 0).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "thumb", "width": 50}]}),
        json!({}),
    )
    .await;
    let res = post(
        &app,
        "/api/images",
        &png(fixtures::gradient(200, 100)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let file = held(&pool, &id).await;
    // Its sizes made by a worker of its own, stopped once they're done.
    let first = sqlx::postgres::PgPoolOptions::new()
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let _ = tachyon_api::router_with(first.clone(), options(&d, 1, Duration::from_secs(600)))
        .await
        .unwrap();
    until("the size job is done", async || {
        jobs_in(&pool, "done").await == 1
    })
    .await;
    first.close().await;
    let made = files::get(&pool, file).await.unwrap().sizes.0;
    assert!(made["thumb"].is_object(), "{made:?}");
    // Its verify run, an hour off or not, would wait on the document as the job below does.
    sqlx::query("DELETE FROM jobs WHERE kind = 'image_sizes'")
        .execute(&pool)
        .await
        .unwrap();
    let schema = json!({"schema": {"slug": "images", "upload": {"imageSizes": []},
                                   "fields": [{"name": "alt", "type": "text"}]},
                     "confirm": true});
    ok(&app, "PUT", "/api/admin/collections/images", Some(schema)).await;
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1 FOR UPDATE")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&mut *hold)
        .await
        .unwrap();
    let running = tachyon_api::RunningJobs::default();
    let mut o = options(&d, 1, Duration::from_secs(600));
    o.jobs.running = running.clone();
    let _worker = tachyon_api::router_with(pool.clone(), o).await.unwrap();
    until("the size job waits", async || {
        common::holder_lock_waiters(&pool).await >= 1
    })
    .await;
    let job = size_job_of(&pool, file).await;
    let attempt = common::take_over(&pool, job).await;
    hold.commit().await.unwrap();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    assert_eq!(files::get(&pool, file).await.unwrap().sizes.0, made);
    let cleanups: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND payload ? 'keys'
           AND run_at <= now()",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cleanups, 0, "no object of a dropped size is to be deleted");
}

/// Another worker takes the walk that stores files again over while it stores one: the
/// run's completion rolls back, and the job is left as the taker has it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_attributes_walk_taken_over_leaves_the_job_to_the_taker(pool: PgPool) {
    let d = dirs();
    let (gate, app) = gated_as(&pool, &d, bucket(&d), 1).await;
    collection(&app, "media", json!({}), json!({})).await;
    let page = post(&app, "/api/media", b"<x:html>hi</x:html>", "a.xml", None).await;
    assert_eq!(page.status, 201, "{}", page.json);
    // A full batch and one more, so a run that completed would queue the next batch.
    for i in 0..50 {
        let more = post(
            &app,
            "/api/media",
            b"<x:html>hi</x:html>",
            &format!("b{i}.xml"),
            None,
        )
        .await;
        assert_eq!(more.status, 201, "{}", more.json);
    }
    *gate.hold.lock().unwrap() = Some(key_of(&pool, &page).await);
    gate.disposition.lock().unwrap().clear();
    walk_attributes(&pool).await;
    until_waiting(&gate, 1).await;
    let job: Uuid = sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'file_attributes'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let attempt = common::take_over_and_finish(&pool, job).await;
    gate.open.send_replace(true);
    common::until_runs_end(&gate.running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("done".to_owned(), attempt, None)
    );
    // A next batch starts after the last file it walked.
    let next: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'file_attributes' AND payload->>'after' IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(next, 0, "the next batch was queued");
}

/// GPS in an upload reaches no copy anyone can fetch: not the stored original, not a size,
/// not a size's other formats. Sizes are made from the stripped original.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_copy_carries_the_uploads_gps(pool: PgPool) {
    // The TIFF header every EXIF block starts with, whatever the container.
    const EXIF: &[u8] = b"MM\0\x2a\0\0\0\x08";
    let holds = |bytes: &[u8]| bytes.windows(EXIF.len()).any(|w| w == EXIF);
    let d = dirs();
    let app = admin(&pool, &d, 1).await;
    collection(
        &app,
        "images",
        json!({"imageSizes": [{"name": "small", "width": 32}]}),
        json!({}),
    )
    .await;
    let jpeg = fixtures::with_exif(
        fixtures::encoded(&fixtures::gradient(64, 32), image::ImageFormat::Jpeg),
        fixtures::exif(None, true),
    );
    assert!(holds(&jpeg));
    let res = post(&app, "/api/images?wait=true", &jpeg, "gps.jpg", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let small = &res.json["sizes"]["small"];
    let mut copies = vec![&res.json, small];
    copies.extend(
        small["formats"]
            .as_object()
            .into_iter()
            .flat_map(|f| f.values()),
    );
    assert!(copies.len() > 2, "{small}");
    for copy in copies {
        let (status, _, body) = fetch(&app, &copy["url"]).await;
        assert_eq!(status, StatusCode::OK, "{copy}");
        assert!(
            !body.is_empty() && !holds(&body),
            "{}: EXIF served",
            copy["url"]
        );
    }
}
