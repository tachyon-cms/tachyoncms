mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use common::{ADMIN, PASSWORD, Res, add_user, send, send_body, signed_in};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{ImportConfig, JobsConfig, Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
use uuid::Uuid;

/// A server with one job worker, whose files and spools sit in a directory of its own, set
/// up with its Admin.
struct Site {
    raw: Router,
    admin: Router,
    pool: PgPool,
    _dir: tempfile::TempDir,
}

impl Site {
    async fn as_role(&self, email: &str, role: &str) -> Router {
        add_user(&self.pool, email, role).await;
        signed_in(self.raw.clone(), email).await
    }
}

async fn site_with(pool: &PgPool, import: ImportConfig) -> Site {
    site_workers(pool, import, 1).await
}

async fn site_workers(pool: &PgPool, import: ImportConfig, workers: usize) -> Site {
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    let configs = BTreeMap::from([(
        "default".to_owned(),
        StorageConfig::local(dir.path().join("store")),
    )]);
    let options = Options {
        import,
        jobs: JobsConfig {
            workers,
            ..Default::default()
        },
        uploads: UploadsConfig {
            temp_dir: spool,
            storages: Arc::new(Storages::open(&configs).unwrap()),
            ..UploadsConfig::default()
        },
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
    Site {
        raw,
        admin,
        pool: pool.clone(),
        _dir: dir,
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

/// A collection of products with drafts: a unique `sku`, a `title`, a `price`, and the
/// fields `extra` lists. Drafts may share a unique value; what's published can't.
async fn products(site: &Site, extra: Value) -> Value {
    products_in(site, true, extra).await
}

/// `products`, with drafts or without.
async fn products_in(site: &Site, drafts: bool, extra: Value) -> Value {
    let mut fields = vec![
        json!({"name": "sku", "type": "text", "unique": true}),
        json!({"name": "title", "type": "text"}),
        json!({"name": "price", "type": "number", "label": "Price"}),
    ];
    if let Value::Array(more) = extra {
        fields.extend(more);
    }
    let mut schema = json!({"slug": "products", "fields": fields});
    if drafts {
        schema["versions"] = json!({"drafts": true});
    }
    ok(
        &site.admin,
        "POST",
        "/api/admin/collections",
        Some(schema.clone()),
    )
    .await;
    schema
}

/// Uploads `bytes` as `name` for an import into `collection`; the transfer's id.
async fn upload(app: &Router, collection: &str, name: &str, bytes: &[u8]) -> String {
    let (kind, body) = common::multipart(Some(bytes), name, None);
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/admin/transfers?collection={collection}"))
        .header("content-type", kind);
    let res = send_body(app, req, Body::from(body)).await;
    assert_eq!(res.status, 201, "upload: {}", res.json);
    res.json["id"].as_str().unwrap().to_owned()
}

async fn dry_run(app: &Router, id: &str, options: &Value) -> Res {
    call(
        app,
        "POST",
        &format!("/api/admin/transfers/{id}/dry-run"),
        Some(options.clone()),
    )
    .await
}

async fn run(app: &Router, id: &str) -> Res {
    call(app, "POST", &format!("/api/admin/transfers/{id}/run"), None).await
}

async fn transfer(app: &Router, id: &str) -> Value {
    ok(app, "GET", &format!("/api/admin/transfers/{id}"), None).await
}

async fn ledger(app: &Router, id: &str, pass: &str) -> Vec<Value> {
    let j = ok(
        app,
        "GET",
        &format!("/api/admin/transfers/{id}/rows?pass={pass}&limit=100"),
        None,
    )
    .await;
    j["docs"].as_array().unwrap().clone()
}

/// Uploads, dry-runs and (with `real`) runs `bytes` with `options`, waiting each out; the
/// transfer's id.
async fn import(site: &Site, app: &Router, bytes: &[u8], options: &Value, real: bool) -> String {
    let id = upload(app, options["collection"].as_str().unwrap(), "p.csv", bytes).await;
    let res = dry_run(app, &id, options).await;
    assert_eq!(res.status, 202, "dry run: {}", res.json);
    common::run_due(&site.pool).await;
    let t = transfer(app, &id).await;
    assert_eq!(t["state"], "reviewed", "{t}");
    if real {
        let res = run(app, &id).await;
        assert_eq!(res.status, 202, "run: {}", res.json);
        common::run_due(&site.pool).await;
        let t = transfer(app, &id).await;
        assert_eq!(t["state"], "done", "{t}");
    }
    id
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn documents(pool: &PgPool) -> i64 {
    count(pool, "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id WHERE c.slug = 'products'").await
}

async fn versions(pool: &PgPool) -> i64 {
    count(pool, "SELECT count(*) FROM versions").await
}

fn csv_of(rows: &[&str]) -> Vec<u8> {
    let mut out = "sku,title,Price\n".to_owned();
    for r in rows {
        out.push_str(r);
        out.push('\n');
    }
    out.into_bytes()
}

fn ten() -> Vec<u8> {
    let rows: Vec<String> = (1..=10).map(|i| format!("S-{i},Thing {i},{i}.5")).collect();
    csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_csv_imports_and_reports_bad_rows_by_line(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let mut rows: Vec<String> = (1..=10).map(|i| format!("S-{i},Thing {i},{i}")).collect();
    rows[3] = "S-4,Thing 4,1.234,50".into();
    rows[6] = "S-7,Thing 7,lots".into();
    let file = "sku,title,Price\n".to_owned()
        + &rows.join("\n").replace("1.234,50", "\"1.234,50\"")
        + "\n";
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, file.as_bytes(), &options, true).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"], json!({"created": 8, "failed": 2}), "{t}");
    assert_eq!(documents(&pool).await, 8);
    let failed: Vec<Value> = ledger(&site.admin, &id, "real")
        .await
        .into_iter()
        .filter(|r| r["outcome"] == "failed")
        .collect();
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0]["line"], 5, "the header is line 1");
    assert_eq!(
        failed[0]["notes"][0]["path"], "Price",
        "the column, not the field"
    );
    assert!(
        failed[0]["notes"][0]["message"]
            .as_str()
            .unwrap()
            .contains("1.234,50")
    );
    assert_eq!(failed[1]["line"], 8);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_run_writes_nothing_and_matches_the_real_run(pool: PgPool) {
    let site = site(&pool).await;
    products_in(&site, false, json!([])).await;
    let mut file = ten();
    file.extend_from_slice(b"S-1,Again,1\n");
    let options = json!({"collection": "products", "mode": "create"});
    let jobs = "SELECT count(*) FROM jobs WHERE kind <> 'import'";
    let before = (
        documents(&pool).await,
        versions(&pool).await,
        count(&pool, jobs).await,
    );
    let id = import(&site, &site.admin, &file, &options, false).await;
    let after = (
        documents(&pool).await,
        versions(&pool).await,
        count(&pool, jobs).await,
    );
    assert_eq!(before, after, "the dry run wrote nothing");
    let t = transfer(&site.admin, &id).await;
    let dry = t["plan"]["counts"].clone();
    assert_eq!(dry["would_create"], 10, "{t}");
    assert_eq!(dry["failed"], 1, "the second S-1 clashes: {t}");
    let res = run(&site.admin, &id).await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"]["created"], dry["would_create"]);
    assert_eq!(t["counts"]["failed"], dry["failed"]);
    assert!(
        ledger(&site.admin, &id, "dry").await.is_empty(),
        "the run took the dry rows away"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_second_identical_run_records_no_versions(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let mut rows: Vec<String> = (1..=10)
        .map(|i| format!("S-{i},Thing {i},{i},published"))
        .collect();
    let header = "sku,title,Price,_status\n";
    let file = |rows: &[String]| (header.to_owned() + &rows.join("\n") + "\n").into_bytes();
    let options =
        json!({"collection": "products", "mode": "upsert", "matchField": "sku", "publish": true});
    let first = import(&site, &site.admin, &file(&rows), &options, true).await;
    let t = transfer(&site.admin, &first).await;
    assert_eq!(t["counts"], json!({"created": 10}), "{t}");
    let published = count(&pool, "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id WHERE c.slug = 'products' AND d.published IS NOT NULL").await;
    assert_eq!(published, 10, "each row published");
    let kept = versions(&pool).await;
    let second = import(&site, &site.admin, &file(&rows), &options, true).await;
    let t = transfer(&site.admin, &second).await;
    assert_eq!(t["counts"], json!({"unchanged": 10}), "{t}");
    assert_eq!(
        versions(&pool).await,
        kept,
        "no version for a row that changed nothing"
    );
    // Three rows fixed: only they change.
    for i in [2, 5, 8] {
        rows[i] = format!("S-{},Better {},{},published", i + 1, i + 1, i + 1);
    }
    let third = import(&site, &site.admin, &file(&rows), &options, true).await;
    let t = transfer(&site.admin, &third).await;
    assert_eq!(t["counts"], json!({"unchanged": 7, "updated": 3}), "{t}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn run_with_other_options_than_the_dry_run_is_409_changed(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &ten(), &options, false).await;
    let other = json!({"collection": "products", "mode": "upsert", "matchField": "sku"});
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/run"),
        Some(other),
    )
    .await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "changed");
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/run"),
        Some(options),
    )
    .await;
    assert_eq!(res.status, 202, "the same options run: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_change_after_the_dry_run_is_409_changed(pool: PgPool) {
    let site = site(&pool).await;
    let mut schema = products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &ten(), &options, false).await;
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "colour", "type": "text"}));
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    common::run_due(&pool).await;
    let res = run(&site.admin, &id).await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "changed");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_run_stops_at_its_fence(pool: PgPool) {
    let cfg = ImportConfig {
        batch_rows: 50,
        ..ImportConfig::default()
    };
    let site = site_with(&pool, cfg).await;
    products(&site, json!([])).await;
    let rows: Vec<String> = (1..=120).map(|i| format!("S-{i},Thing {i},{i}")).collect();
    let file = csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>());
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &file, &options, false).await;
    let transfer_id: Uuid = id.parse().unwrap();
    let pause = tachyon_api::pause_next_batch(transfer_id);
    let res = run(&site.admin, &id).await;
    assert_eq!(res.status, 202, "{}", res.json);
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'import'")
        .execute(&pool)
        .await
        .unwrap();
    pause.reached().await;
    // Another run takes the transfer over, waiting on the fence the paused batch holds.
    let taker = {
        let pool = pool.clone();
        tokio::spawn(async move {
            sqlx::query("UPDATE transfers SET attempt = attempt + 1 WHERE id = $1")
                .bind(transfer_id)
                .execute(&pool)
                .await
                .unwrap();
        })
    };
    common::until_lock_wait(&pool, "%attempt = attempt + 1%").await;
    pause.resume();
    taker.await.unwrap();
    common::run_due(&pool).await;
    assert_eq!(
        documents(&pool).await,
        50,
        "the batch that held the fence, and no later one"
    );
    assert_eq!(ledger(&site.admin, &id, "real").await.len(), 50);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM jobs WHERE kind = 'import' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "done", "its job ended");
    let t = transfer(&site.admin, &id).await;
    assert_eq!(
        t["state"], "running",
        "the run that took it over owns it: {t}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deadlock_replays_row_by_row(pool: PgPool) {
    let site = site(&pool).await;
    ok(
        &site.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "brands", "fields": [
        {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}]})),
    )
    .await;
    products(
        &site,
        json!([{"name": "brand", "type": "relationship", "relationTo": "brands"}]),
    )
    .await;
    let brand = ok(
        &site.admin,
        "POST",
        "/api/brands",
        Some(json!({"name": "Acme", "slug": "acme"})),
    )
    .await;
    let brand_id: Uuid = brand["id"].as_str().unwrap().parse().unwrap();
    let file = b"sku,title,brand\nS-1,One,acme\nS-2,Two,acme\n";
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, file, &options, false).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["plan"]["counts"], json!({"would_create": 2}), "{t}");
    // An editor's write holds the brand while the batch wants it.
    let mut editor = pool.acquire().await.unwrap();
    sqlx::query("BEGIN").execute(&mut *editor).await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1 FOR UPDATE")
        .bind(brand_id)
        .execute(&mut *editor)
        .await
        .unwrap();
    let res = run(&site.admin, &id).await;
    assert_eq!(res.status, 202, "{}", res.json);
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'import'")
        .execute(&pool)
        .await
        .unwrap();
    // The batch waits, gives up after its lock timeout, and replays row by row, waiting again.
    common::until_lock_wait(&pool, "%SHARE%").await;
    until_no_lock_wait(&pool).await;
    common::until_lock_wait(&pool, "%SHARE%").await;
    sqlx::query("ROLLBACK").execute(&mut *editor).await.unwrap();
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(t["counts"], json!({"created": 2}), "{t}");
}

/// Waits until no session of this test's database waits on a lock.
async fn until_no_lock_wait(pool: &PgPool) {
    for _ in 0..600 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if !waiting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("a lock wait never ended");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_rows_need_the_publish_right(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let author = site.as_role("author@example.com", "author").await;
    let file = b"sku,title,_status\nS-1,One,published\n";
    let options = json!({"collection": "products", "mode": "create", "publish": true});
    let id = import(&site, &author, file, &options, true).await;
    let rows = ledger(&author, &id, "real").await;
    assert_eq!(rows[0]["outcome"], "created", "{rows:?}");
    assert!(rows[0]["notes"].to_string().contains("draft"), "{rows:?}");
    let published = count(&pool, "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id WHERE c.slug = 'products' AND d.published IS NOT NULL").await;
    assert_eq!(published, 0, "left as a draft");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rows_run_with_the_importers_rights(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([{"name": "cost", "type": "number", "access": {"create": {"role": ["admin"]}, "update": {"role": ["admin"]}}}])).await;
    let author = site.as_role("author@example.com", "author").await;
    let file = b"sku,title,cost\nS-1,One,\nS-2,Two,5\n";
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &author, file, &options, true).await;
    let t = transfer(&author, &id).await;
    assert_eq!(t["counts"], json!({"created": 1, "failed": 1}), "{t}");
    let rows = ledger(&author, &id, "real").await;
    assert_eq!(rows[1]["outcome"], "failed");
    let message = rows[1]["notes"][0]["message"].as_str().unwrap();
    assert!(message.contains("`cost`"), "{rows:?}");
}

/// A collection without drafts whose `slug` is unique, with a `parent` link to itself.
async fn pages(site: &Site) {
    let schema = json!({"slug": "pages", "fields": [
        {"name": "title", "type": "text"},
        {"name": "slug", "type": "slug", "unique": true},
        {"name": "parent", "type": "relationship", "relationTo": "pages"}
    ]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    common::run_due(&site.pool).await;
}

fn batched() -> ImportConfig {
    ImportConfig {
        batch_rows: 50,
        ..ImportConfig::default()
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_run_sees_two_rows_with_one_slug_across_batches(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    pages(&site).await;
    let mut file = "title,slug\n".to_owned();
    for i in 1..=260 {
        let slug = if i == 250 {
            "page-5".to_owned()
        } else {
            format!("page-{i}")
        };
        file.push_str(&format!("Page {i},{slug}\n"));
    }
    let options = json!({"collection": "pages", "mode": "create"});
    let id = import(&site, &site.admin, file.as_bytes(), &options, false).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(
        t["plan"]["counts"],
        json!({"would_create": 259, "failed": 1}),
        "{t}"
    );
    let problems = t["plan"]["problems"].as_array().unwrap();
    assert_eq!(problems[0]["line"], 251, "row 250, under its header");
    assert_eq!(problems[0]["notes"][0]["path"], "slug");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_dry_run_link_to_an_earlier_batchs_row_passes(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    pages(&site).await;
    let mut file = "title,slug,parent\n".to_owned();
    for i in 1..=60 {
        let parent = if i == 60 { "page-1" } else { "" };
        file.push_str(&format!("Page {i},page-{i},{parent}\n"));
    }
    let options = json!({"collection": "pages", "mode": "create"});
    let id = import(&site, &site.admin, file.as_bytes(), &options, true).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["plan"]["counts"], json!({"would_create": 60}), "{t}");
    assert_eq!(
        t["counts"],
        json!({"created": 60}),
        "and the real run agrees: {t}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn past_planned_entries_the_review_says_where_checks_stopped(pool: PgPool) {
    let cfg = ImportConfig {
        planned_entries: 10,
        ..batched()
    };
    let site = site_with(&pool, cfg).await;
    pages(&site).await;
    let mut file = "title,slug\n".to_owned();
    for i in 1..=60 {
        file.push_str(&format!("Page {i},page-{i}\n"));
    }
    let options = json!({"collection": "pages", "mode": "create"});
    let id = import(&site, &site.admin, file.as_bytes(), &options, false).await;
    let t = transfer(&site.admin, &id).await;
    let notes = t["plan"]["notes"].to_string();
    assert!(notes.contains("Checks between rows stopped at row"), "{t}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn atomic_writes_nothing_on_one_bad_row_and_lists_every_failure(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let mut rows: Vec<String> = (1..=10).map(|i| format!("S-{i},Thing {i},{i}")).collect();
    for i in [2, 5, 8] {
        rows[i] = format!("S-{},Thing,lots", i + 1);
    }
    let file = csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>());
    let options = json!({"collection": "products", "mode": "create", "atomic": true});
    let id = upload(&site.admin, "products", "p.csv", &file).await;
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    common::run_due(&pool).await;
    assert_eq!(run(&site.admin, &id).await.status, 202);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(documents(&pool).await, 0, "nothing written");
    let failed: Vec<Value> = ledger(&site.admin, &id, "real")
        .await
        .into_iter()
        .filter(|r| r["outcome"] == "failed")
        .collect();
    let lines: Vec<i64> = failed.iter().map(|r| r["line"].as_i64().unwrap()).collect();
    assert_eq!(lines, vec![4, 7, 10], "every failure, not only the first");
    // It wrote nothing, so there's nothing to go on from.
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/resume"),
        None,
    )
    .await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "atomic");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn atomic_past_atomic_rows_is_refused(pool: PgPool) {
    let cfg = ImportConfig {
        atomic_rows: 5,
        ..ImportConfig::default()
    };
    let site = site_with(&pool, cfg).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create", "atomic": true});
    let id = upload(&site.admin, "products", "p.csv", &ten()).await;
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "An all-or-nothing import takes at most 5 rows."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn atomic_past_atomic_bytes_is_refused(pool: PgPool) {
    let cfg = ImportConfig {
        atomic_bytes: 100,
        ..ImportConfig::default()
    };
    let site = site_with(&pool, cfg).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create", "atomic": true});
    let id = upload(&site.admin, "products", "p.csv", &ten()).await;
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "An all-or-nothing import takes at most 100 bytes of rows."
    );
}

/// 120 products, three batches of 50 under `batched()`.
fn many() -> Vec<u8> {
    let rows: Vec<String> = (1..=120).map(|i| format!("S-{i},Thing {i},{i}")).collect();
    csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>())
}

async fn due_now(pool: &PgPool) {
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'import' AND state = 'queued'")
        .execute(pool)
        .await
        .unwrap();
}

/// Cancels `id` from a task of its own, once it's waiting on the batch holding the fence.
async fn cancel_while_paused(site: &Site, id: &str) -> tokio::task::JoinHandle<Res> {
    let (app, uri) = (
        site.admin.clone(),
        format!("/api/admin/transfers/{id}/cancel"),
    );
    let cancel = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
    common::until_lock_wait(&site.pool, "%state = 'cancelled'%").await;
    cancel
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancel_stops_after_the_current_batch(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    let expires: Option<time::OffsetDateTime> =
        sqlx::query_scalar("SELECT expires_at FROM transfers WHERE id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(expires, None, "a running transfer doesn't expire");
    let cancel = cancel_while_paused(&site, &id).await;
    pause.resume();
    let res = cancel.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "cancelled", "{t}");
    assert_eq!(
        documents(&pool).await,
        50,
        "that batch committed, no later one"
    );
    assert_eq!(t["counts"], json!({"created": 50}));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancelled_dry_run_must_be_run_again(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = upload(&site.admin, "products", "p.csv", &many()).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    let cancel = cancel_while_paused(&site, &id).await;
    pause.resume();
    assert_eq!(cancel.await.unwrap().status, 200);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "cancelled", "{t}");
    assert!(
        ledger(&site.admin, &id, "dry").await.is_empty(),
        "its dry rows are gone"
    );
    let res = run(&site.admin, &id).await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "changed");
    // A new dry run, then the run.
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    common::run_due(&pool).await;
    assert_eq!(run(&site.admin, &id).await.status, 202);
    common::run_due(&pool).await;
    assert_eq!(documents(&pool).await, 120);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn resume_finishes_without_doubling(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    // Cancelled after its first batch.
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    let cancel = cancel_while_paused(&site, &id).await;
    pause.resume();
    assert_eq!(cancel.await.unwrap().status, 200);
    common::run_due(&pool).await;
    assert_eq!(documents(&pool).await, 50);
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/resume"),
        None,
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(t["counts"], json!({"created": 120}), "counted once each");
    assert_eq!(documents(&pool).await, 120, "none twice");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_killed_run_goes_on_from_its_cursor(pool: PgPool) {
    let site = site_workers(&pool, batched(), 2).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    let transfer_id: Uuid = id.parse().unwrap();
    // Let the first batch through, then hold the second.
    let first = tachyon_api::pause_next_batch(transfer_id);
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    first.reached().await;
    let second = tachyon_api::pause_next_batch(transfer_id);
    first.resume();
    second.reached().await;
    assert_eq!(documents(&pool).await, 50);
    // Its server dies mid-batch: the connection goes, and its transaction with it.
    let killed: i64 = sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
         WHERE datname = current_database() AND state = 'idle in transaction'
           AND query LIKE '%lock_timeout%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(killed, 1);
    second.resume();
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(t["counts"], json!({"created": 120}), "{t}");
    assert_eq!(
        documents(&pool).await,
        120,
        "the killed batch wrote nothing, and nothing twice"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_second_import_waits_without_spending_attempts(pool: PgPool) {
    let site = site_workers(&pool, batched(), 2).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let first = import(&site, &site.admin, &many(), &options, false).await;
    let second = import(&site, &site.admin, &ten(), &options, false).await;
    let pause = tachyon_api::pause_next_batch(first.parse().unwrap());
    assert_eq!(run(&site.admin, &first).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    assert_eq!(run(&site.admin, &second).await.status, 202);
    let job: Uuid = sqlx::query_scalar("SELECT job_id FROM transfers WHERE id = $1")
        .bind(second.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    for _ in 0..3 {
        due_now(&pool).await;
        // Claimed by the free worker, and put off for its turn.
        for _ in 0..600 {
            let later: bool = sqlx::query_scalar(
                "SELECT state = 'queued' AND run_at > now() + interval '20 seconds' FROM jobs WHERE id = $1",
            )
            .bind(job)
            .fetch_one(&pool)
            .await
            .unwrap();
            if later {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    let (attempts, state): (i32, String) =
        sqlx::query_as("SELECT attempts, state FROM jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (attempts, state.as_str()),
        (0, "queued"),
        "three waits spent nothing"
    );
    let t = transfer(&site.admin, &second).await;
    assert_eq!(t["state"], "running", "untouched while it waits: {t}");
    pause.resume();
    common::run_due(&pool).await;
    assert_eq!(documents(&pool).await, 130);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_change_mid_run_pauses_cleanly(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    let mut schema = products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "colour", "type": "text"}));
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    pause.resume();
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "paused", "{t}");
    let job_state: String = sqlx::query_scalar(
        "SELECT j.state FROM jobs j JOIN transfers t ON t.job_id = j.id WHERE t.id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(job_state, "done", "the job ended cleanly");
    // The mapping still fits: it goes on.
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/resume"),
        None,
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(documents(&pool).await, 120);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_trashes_only_what_was_created(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "upsert", "matchField": "sku"});
    import(
        &site,
        &site.admin,
        &csv_of(&["S-1,One,1", "S-2,Two,2"]),
        &options,
        true,
    )
    .await;
    let file = csv_of(&[
        "S-1,Uno,1",
        "S-2,Dos,2",
        "S-3,Three,3",
        "S-4,Four,4",
        "S-5,Five,5",
    ]);
    let id = import(&site, &site.admin, &file, &options, true).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"], json!({"created": 3, "updated": 2}), "{t}");
    let res = ok(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/undo"),
        None,
    )
    .await;
    assert_eq!(res, json!({"trashed": 3, "refused": []}));
    let trashed = count(
        &pool,
        "SELECT count(*) FROM documents WHERE deleted_at IS NOT NULL",
    )
    .await;
    assert_eq!(trashed, 3);
    assert_eq!(
        documents(&pool).await,
        5,
        "the two updated stay, the three in the trash"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_lists_what_the_caller_may_not_delete(pool: PgPool) {
    let site = site(&pool).await;
    let schema = json!({"slug": "products", "access": {"delete": {"role": ["admin"]}}, "fields": [
        {"name": "sku", "type": "text", "unique": true}, {"name": "title", "type": "text"},
        {"name": "price", "type": "number"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    common::run_due(&pool).await;
    let author = site.as_role("author@example.com", "author").await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(
        &site,
        &author,
        &csv_of(&["S-1,One,1", "S-2,Two,2"]),
        &options,
        true,
    )
    .await;
    let res = ok(
        &author,
        "POST",
        &format!("/api/admin/transfers/{id}/undo"),
        None,
    )
    .await;
    assert_eq!(res["trashed"], 0, "{res}");
    let refused = res["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 2, "{res}");
    assert_eq!(refused[0]["title"], "One");
    assert!(
        refused[0]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{res}"
    );
    let trashed = count(
        &pool,
        "SELECT count(*) FROM documents WHERE deleted_at IS NOT NULL",
    )
    .await;
    assert_eq!(trashed, 0);
    // An Admin may.
    let res = ok(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/undo"),
        None,
    )
    .await;
    assert_eq!(res, json!({"trashed": 2, "refused": []}));
}

fn rows_of(n: usize, bad: &[usize]) -> Vec<Value> {
    (1..=n)
        .map(|i| match bad.contains(&i) {
            true => json!({"sku": format!("S-{i}"), "title": "Bad", "price": "lots"}),
            false => json!({"sku": format!("S-{i}"), "title": format!("Thing {i}"), "price": i}),
        })
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_shot_a_small_json_import_answers_200_with_the_report(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let body = json!({"rows": rows_of(3, &[2]), "options": {"mode": "create"}});
    let res = call(&site.admin, "POST", "/api/products/import", Some(body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json["counts"],
        json!({"created": 2, "failed": 1}),
        "{}",
        res.json
    );
    assert_eq!(res.json["transfer"]["state"], "done");
    let problems = res.json["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1);
    assert_eq!(
        problems[0]["line"], 2,
        "a JSON row's line is its place in the array"
    );
    assert_eq!(problems[0]["notes"][0]["path"], "price");
    assert_eq!(documents(&pool).await, 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_shot_a_large_import_answers_202_with_location(pool: PgPool) {
    let cfg = ImportConfig {
        inline_rows: 5,
        ..ImportConfig::default()
    };
    let site = site_with(&pool, cfg).await;
    products(&site, json!([])).await;
    let body =
        json!({"rows": rows_of(20, &[]), "options": {"collection": "products", "mode": "create"}});
    let res = call(&site.admin, "POST", "/api/products/import", Some(body)).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap();
    assert_eq!(
        res.headers["location"],
        format!("/api/admin/transfers/{id}").as_str()
    );
    assert!(
        res.json.get("counts").is_none(),
        "a 202 carries only the transfer"
    );
    common::run_due(&pool).await;
    assert_eq!(
        transfer(&site.admin, id).await["counts"],
        json!({"created": 20})
    );
    // A multipart file works the same, its options in `_data`.
    let (kind, form) = common::multipart(Some(&ten()), "p.csv", Some(&json!({"mode": "create"})));
    let req = Request::builder()
        .method("POST")
        .uri("/api/products/import")
        .header("content-type", kind);
    let res = send_body(&site.admin, req, Body::from(form)).await;
    assert_eq!(res.status, 202, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_shot_dry_run_true_queues_a_dry_run_only(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let body = json!({"rows": rows_of(3, &[]), "options": {"mode": "create"}});
    let res = call(
        &site.admin,
        "POST",
        "/api/products/import?dryRun=true",
        Some(body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["transfer"]["state"], "reviewed");
    assert_eq!(res.json["counts"], json!({"would_create": 3}));
    assert_eq!(documents(&pool).await, 0, "nothing written");
    // A caller who may not create there can't import there.
    let viewer = site.as_role("viewer@example.com", "viewer").await;
    let body = json!({"rows": rows_of(1, &[]), "options": {"mode": "create"}});
    let res = call(&viewer, "POST", "/api/products/import", Some(body)).await;
    assert_eq!(res.status, 403, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bare_quote_in_a_cell_imports_every_row(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let file = b"sku,title,Price\nS-1,Monitor 27\" wide,100\nS-2,Keyboard,20\nS-3,Cable 6\" long,5\nS-4,Mouse,10\n";
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, file, &options, true).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"], json!({"created": 4}), "{t}");
    assert_eq!(t["progress"]["total"], 4, "{t}");
}

/// The `products` drafts' `field` values, in `sku` order.
async fn drafts_of(pool: &PgPool, field: &str) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT d.draft -> $1 FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'products' ORDER BY d.draft ->> 'sku'",
    )
    .bind(field)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_semicolon_file_imports_without_a_delimiter_option(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let file = b"sku;title;Price\r\nS-1;One;1\r\nS-2;Two;2\r\nS-3;Three;3\r\n";
    let (kind, body) = common::multipart(Some(file), "eu.csv", None);
    let req = Request::builder()
        .method("POST")
        .uri("/api/admin/transfers?collection=products")
        .header("content-type", kind);
    let res = send_body(&site.admin, req, Body::from(body)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["preview"]["delimiter"], ";", "{}", res.json);
    assert_eq!(
        res.json["preview"]["columns"],
        json!(["sku", "title", "Price"])
    );
    let id = res.json["id"].as_str().unwrap().to_owned();
    let options = json!({"collection": "products", "mode": "create"});
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "reviewed", "{t}");
    assert_eq!(t["counts"], json!({"would_create": 3}), "{t}");
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/run"),
        Some(options),
    )
    .await;
    assert_eq!(
        res.status, 202,
        "the options as sent still run: {}",
        res.json
    );
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"], json!({"created": 3}), "{t}");
    assert_eq!(
        drafts_of(&pool, "title").await,
        vec![json!("One"), json!("Two"), json!("Three")]
    );
    assert_eq!(
        drafts_of(&pool, "price").await,
        vec![json!(1), json!(2), json!(3)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_map_naming_a_column_the_file_lacks_is_refused(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let id = upload(&site.admin, "products", "p.csv", &ten()).await;
    let options = json!({"collection": "products", "mode": "create", "map": {"Cost": "price"}});
    let res = dry_run(&site.admin, &id, &options).await;
    assert_eq!(res.status, 422, "{}", res.json);
    assert!(
        res.json.to_string().contains("isn't in this file"),
        "{}",
        res.json
    );
}

/// Holds transfer `id`'s first batch of a real run, runs `between` once that batch is
/// past the importer's check, then lets it through and runs the rest.
async fn between_batches(site: &Site, id: &str, between: impl AsyncFnOnce()) {
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, id).await.status, 202);
    due_now(&site.pool).await;
    pause.reached().await;
    between().await;
    pause.resume();
    common::run_due(&site.pool).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_revoked_key_ends_the_import_at_the_next_batch(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    let admin: Uuid = sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = $1")
        .bind(ADMIN)
        .fetch_one(&pool)
        .await
        .unwrap();
    let key = tachyon_db::auth::create_api_key(
        &pool,
        admin,
        "import",
        "imprtkey",
        &[0; 32],
        &["admin".to_owned()],
        None,
    )
    .await
    .unwrap()
    .id;
    sqlx::query("UPDATE transfers SET key_id = $2 WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    between_batches(&site, &id, async || {
        sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    })
    .await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "The account or key that made this import is gone."
    );
    assert_eq!(
        documents(&pool).await,
        50,
        "the batch under way, no later one"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_demoted_importer_ends_the_import_at_the_next_batch(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let author = site.as_role("author@example.com", "author").await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &author, &many(), &options, false).await;
    between_batches(&site, &id, async || {
        sqlx::query("UPDATE accounts SET role = 'viewer' WHERE email = 'author@example.com'")
            .execute(&pool)
            .await
            .unwrap();
    })
    .await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    let message = t["plan"]["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("may no longer import into products"),
        "{t}"
    );
    assert_eq!(
        documents(&pool).await,
        50,
        "the batch under way, no later one"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_keeps_a_document_changed_since_the_import_unless_forced(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let file = csv_of(&["S-1,One,1", "S-2,Two,2"]);
    let id = import(&site, &site.admin, &file, &options, true).await;
    // Someone edits S-2 after the import.
    sqlx::query(
        "UPDATE documents SET updated_at = now() + interval '1 minute' WHERE draft ->> 'sku' = 'S-2'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let uri = format!("/api/admin/transfers/{id}/undo");
    let res = ok(&site.admin, "POST", &uri, None).await;
    assert_eq!(res["trashed"], 1, "{res}");
    let refused = res["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{res}");
    assert_eq!(refused[0]["title"], "Two");
    assert!(
        refused[0]["message"]
            .as_str()
            .unwrap()
            .contains("changed since the import"),
        "{res}"
    );
    let res = ok(&site.admin, "POST", &format!("{uri}?force=true"), None).await;
    assert_eq!(
        res,
        json!({"trashed": 1, "refused": []}),
        "forced, it goes too"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_paused_one_shot_run_can_resume(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let body = json!({"rows": rows_of(3, &[]), "options": {"mode": "create"}});
    let res = call(&site.admin, "POST", "/api/products/import", Some(body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    let t = transfer(&site.admin, &id).await;
    assert!(
        t["plan"]["columns"].is_object(),
        "judged without a dry run: {t}"
    );
    // As a schema change mid-run would leave it.
    sqlx::query("UPDATE transfers SET state = 'paused' WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/resume"),
        None,
    )
    .await;
    assert_eq!(res.status, 202, "its mapping still fits: {}", res.json);
    common::run_due(&pool).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(documents(&pool).await, 3, "nothing twice");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_duplicate_key_across_a_resume_is_still_told(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    let mut rows: Vec<String> = (1..=120).map(|i| format!("S-{i},Thing {i},{i}")).collect();
    rows[99] = "S-10,Again,1".into();
    let file = csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>());
    let options = json!({"collection": "products", "mode": "upsert", "matchField": "sku"});
    let id = import(&site, &site.admin, &file, &options, false).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    let cancel = cancel_while_paused(&site, &id).await;
    pause.resume();
    assert_eq!(cancel.await.unwrap().status, 200);
    common::run_due(&pool).await;
    let uri = format!("/api/admin/transfers/{id}/resume");
    assert_eq!(call(&site.admin, "POST", &uri, None).await.status, 202);
    common::run_due(&pool).await;
    let failed: Vec<Value> = ledger(&site.admin, &id, "real")
        .await
        .into_iter()
        .filter(|r| r["outcome"] == "failed")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["line"], 101);
    assert!(
        failed[0]["notes"].to_string().contains("line 11"),
        "{failed:?}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn long_keys_that_start_alike_stay_apart_across_a_resume(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    products(&site, json!([])).await;
    // Every sku shares its first 200 characters: only what follows tells them apart.
    let head = "S".repeat(200);
    let mut rows: Vec<String> = (1..=120)
        .map(|i| format!("{head}-{i},Thing {i},{i}"))
        .collect();
    rows[99] = format!("{head}-10,Again,1");
    let file = csv_of(&rows.iter().map(String::as_str).collect::<Vec<_>>());
    let options = json!({"collection": "products", "mode": "upsert", "matchField": "sku"});
    let id = import(&site, &site.admin, &file, &options, false).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    pause.reached().await;
    let cancel = cancel_while_paused(&site, &id).await;
    pause.resume();
    assert_eq!(cancel.await.unwrap().status, 200);
    common::run_due(&pool).await;
    let uri = format!("/api/admin/transfers/{id}/resume");
    assert_eq!(call(&site.admin, "POST", &uri, None).await.status, 202);
    common::run_due(&pool).await;
    let failed: Vec<Value> = ledger(&site.admin, &id, "real")
        .await
        .into_iter()
        .filter(|r| r["outcome"] == "failed")
        .collect();
    assert_eq!(failed.len(), 1, "only the true duplicate: {failed:?}");
    assert_eq!(failed[0]["line"], 101);
    assert!(
        failed[0]["notes"].to_string().contains("line 11"),
        "{failed:?}"
    );
    assert_eq!(documents(&pool).await, 119);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_of_a_paused_import_keeps_a_document_changed_since(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    let mut schema = products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &many(), &options, false).await;
    let (first, second) = (
        tachyon_api::pause_next_batch(id.parse().unwrap()),
        tachyon_api::pause_next_batch(id.parse().unwrap()),
    );
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&pool).await;
    first.reached().await;
    first.resume();
    second.reached().await;
    // Someone edits S-2, which the first batch wrote, while the import goes on; then a
    // schema change pauses it.
    sqlx::query(
        "UPDATE documents SET updated_at = now() + interval '1 minute' WHERE draft ->> 'sku' = 'S-2'",
    )
    .execute(&pool)
    .await
    .unwrap();
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "colour", "type": "text"}));
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    second.resume();
    common::run_due(&pool).await;
    assert_eq!(documents(&pool).await, 50, "the first batch only");
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["state"], "paused", "{t}");
    assert_eq!(t["finishedAt"], Value::Null, "{t}");
    let uri = format!("/api/admin/transfers/{id}/undo");
    let res = ok(&site.admin, "POST", &uri, None).await;
    assert_eq!(res["trashed"], 49, "{res}");
    let refused = res["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{res}");
    assert_eq!(refused[0]["title"], "Thing 2");
    assert!(
        refused[0]["message"]
            .as_str()
            .unwrap()
            .contains("changed since the import"),
        "{res}"
    );
}

/// Times a generated 100k-row CSV through its dry run and its real run, at the batch size
/// `TACHYON_TIME_BATCH_ROWS` gives (200 unset). Run by hand, in release:
/// `TACHYON_TIME_BATCH_ROWS=100 cargo test --release -p tachyon-api --test imports
/// -- --ignored --nocapture time_a_100k_row_import`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
#[ignore = "a timing, run by hand"]
async fn time_a_100k_row_import(pool: PgPool) {
    const ROWS: usize = 100_000;
    let batch_rows = std::env::var("TACHYON_TIME_BATCH_ROWS")
        .map_or(200, |v| v.parse().expect("a number of rows"));
    let site = site_with(
        &pool,
        ImportConfig {
            batch_rows,
            ..ImportConfig::default()
        },
    )
    .await;
    products(&site, json!([])).await;
    let mut file = "sku,title,price\n".to_owned();
    for i in 1..=ROWS {
        file.push_str(&format!("S-{i},Thing number {i},{}\n", i % 1000));
    }
    let options = json!({"collection": "products", "mode": "create"});
    let id = upload(&site.admin, "products", "p.csv", file.as_bytes()).await;
    let until = async |state: &str| {
        loop {
            due_now(&pool).await;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let t = transfer(&site.admin, &id).await;
            if t["state"] == state {
                return;
            }
            assert!(
                matches!(
                    t["state"].as_str(),
                    Some("uploaded" | "dry_running" | "reviewed" | "running")
                ),
                "{t}"
            );
        }
    };
    let start = std::time::Instant::now();
    assert_eq!(dry_run(&site.admin, &id, &options).await.status, 202);
    until("reviewed").await;
    let dry = start.elapsed();
    let start = std::time::Instant::now();
    assert_eq!(run(&site.admin, &id).await.status, 202);
    until("done").await;
    let real = start.elapsed();
    assert_eq!(documents(&pool).await, ROWS as i64);
    eprintln!(
        "batch_rows {batch_rows}: dry run {:.1} s, real run {:.1} s ({:.0} rows/s)",
        dry.as_secs_f64(),
        real.as_secs_f64(),
        ROWS as f64 / real.as_secs_f64()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_nul_in_a_row_is_that_rows_error_and_the_import_ends_done(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "upsert", "matchField": "sku"});
    let file = csv_of(&["S-1,One,1", "S-\u{0}2,Two,2", "S-3,Thr\u{0}ee,3"]);
    let id = import(&site, &site.admin, &file, &options, true).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["counts"], json!({"created": 1, "failed": 2}), "{t}");
    for r in ledger(&site.admin, &id, "real").await {
        assert!(!r.to_string().contains("\\u0000"), "{r}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_nul_in_a_column_name_or_the_options_is_refused_not_a_fault(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let json_file = br#"[{"sku":"S-1","ti\u0000tle":"One"}]"#;
    let id = upload(&site.admin, "products", "p.json", json_file).await;
    let res = dry_run(
        &site.admin,
        &id,
        &json!({"collection": "products", "mode": "create"}),
    )
    .await;
    assert_eq!(res.status, 422, "{}", res.json);
    assert!(res.json.to_string().contains("NUL"), "{}", res.json);
    let id = upload(&site.admin, "products", "p.csv", &csv_of(&["S-1,One,1"])).await;
    let options =
        json!({"collection": "products", "mode": "create", "map": {"title\u{0}": "title"}});
    let res = dry_run(&site.admin, &id, &options).await;
    assert_eq!(res.status, 400, "{}", res.json);
    assert!(res.json.to_string().contains("NUL"), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_nul_in_a_transfer_query_is_refused_not_a_fault(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let id = upload(&site.admin, "products", "p.csv", &csv_of(&["S-1,One,1"])).await;
    for uri in [
        "/api/admin/transfers?state=%00".to_owned(),
        "/api/admin/transfers?kind=%00".to_owned(),
        "/api/admin/transfers?collection=%00".to_owned(),
        format!("/api/admin/transfers/{id}/rows?outcome=%00"),
        format!("/api/admin/transfers/{id}/report.csv?outcome=%00"),
    ] {
        let res = call(&site.admin, "GET", &uri, None).await;
        assert!(
            !res.status.is_server_error(),
            "{uri}: {} {}",
            res.status,
            res.json
        );
    }
}

/// A real import of `many()` paused after its first batch of 50; its id.
async fn paused_after_one_batch(site: &Site) -> String {
    let mut schema = products(site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(site, &site.admin, &many(), &options, false).await;
    let (first, second) = (
        tachyon_api::pause_next_batch(id.parse().unwrap()),
        tachyon_api::pause_next_batch(id.parse().unwrap()),
    );
    assert_eq!(run(&site.admin, &id).await.status, 202);
    due_now(&site.pool).await;
    first.reached().await;
    first.resume();
    second.reached().await;
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "colour", "type": "text"}));
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    second.resume();
    common::run_due(&site.pool).await;
    assert_eq!(transfer(&site.admin, &id).await["state"], "paused");
    id
}

/// The id of the document the first created ledger row of `id` names.
async fn first_created(site: &Site, id: &str) -> Uuid {
    let rows = ledger(&site.admin, id, "real").await;
    let r = rows.iter().find(|r| r["outcome"] == "created").unwrap();
    r["document"].as_str().unwrap().parse().unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_holds_a_document_from_its_check_to_its_trashing(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    let id = paused_after_one_batch(&site).await;
    let doc = first_created(&site, &id).await;
    let pause = tachyon_api::pause_next_undo(doc);
    let (app, uri) = (
        site.admin.clone(),
        format!("/api/admin/transfers/{id}/undo"),
    );
    let undo = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
    pause.reached().await;
    // Someone saves the document after undo found it unchanged: the save waits.
    let edit = {
        let pool = pool.clone();
        tokio::spawn(async move {
            sqlx::query(
                "UPDATE documents SET updated_at = now() + interval '1 minute' WHERE id = $1",
            )
            .bind(doc)
            .execute(&pool)
            .await
            .unwrap();
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !edit.is_finished(),
        "the save went between undo's check and its trashing"
    );
    pause.resume();
    let res = undo.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["trashed"], 50, "{}", res.json);
    edit.await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_import_cant_resume_while_its_undo_runs(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    let id = paused_after_one_batch(&site).await;
    let doc = first_created(&site, &id).await;
    let pause = tachyon_api::pause_next_undo(doc);
    let (app, uri) = (
        site.admin.clone(),
        format!("/api/admin/transfers/{id}/undo"),
    );
    let undo = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
    pause.reached().await;
    let resume = format!("/api/admin/transfers/{id}/resume");
    let res = call(&site.admin, "POST", &resume, None).await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "undoing", "{}", res.json);
    let again = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/undo"),
        None,
    )
    .await;
    assert_eq!(
        again.status, 409,
        "a second undo waits its turn: {}",
        again.json
    );
    assert_eq!(again.json["code"], "undoing");
    pause.resume();
    assert_eq!(undo.await.unwrap().json["trashed"], 50);
    let res = call(&site.admin, "POST", &resume, None).await;
    assert_eq!(res.status, 202, "once undo's done it may: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn undo_refuses_a_document_whose_write_time_isnt_known(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, &csv_of(&["S-1,One,1"]), &options, true).await;
    sqlx::query("UPDATE transfer_rows SET written_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE transfers SET finished_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let uri = format!("/api/admin/transfers/{id}/undo");
    let res = ok(&site.admin, "POST", &uri, None).await;
    assert_eq!(res["trashed"], 0, "{res}");
    assert_eq!(res["refused"].as_array().unwrap().len(), 1, "{res}");
    let res = ok(&site.admin, "POST", &format!("{uri}?force=true"), None).await;
    assert_eq!(res["trashed"], 1, "{res}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_ledger_row_is_timed_by_its_documents_write(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    import(
        &site,
        &site.admin,
        &csv_of(&["S-1,One,1", "S-2,Two,2"]),
        &options,
        true,
    )
    .await;
    let dry: i64 = count(
        &pool,
        "SELECT count(*) FROM transfer_rows WHERE pass = 'dry' AND written_at IS NOT NULL",
    )
    .await;
    assert_eq!(dry, 0, "a dry run wrote nothing");
    let off: i64 = count(
        &pool,
        "SELECT count(*) FROM transfer_rows r JOIN documents d ON d.id = r.document_id
         WHERE r.pass = 'real' AND r.written_at IS DISTINCT FROM d.updated_at",
    )
    .await;
    assert_eq!(off, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_import_takes_the_rights_its_mode_needs(pool: PgPool) {
    let site = site(&pool).await;
    let schema = json!({"slug": "products", "access": {"create": {"role": ["admin"]}}, "fields": [
        {"name": "sku", "type": "text", "unique": true}, {"name": "title", "type": "text"},
        {"name": "price", "type": "number"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    common::run_due(&pool).await;
    let create = json!({"collection": "products", "mode": "create"});
    import(&site, &site.admin, &csv_of(&["S-1,One,1"]), &create, true).await;
    // An editor may change products but not create them: an update import is theirs.
    let editor = site.as_role("editor@example.com", "editor").await;
    let update = json!({"collection": "products", "mode": "update", "matchField": "sku"});
    let id = import(&site, &editor, &csv_of(&["S-1,Won,1"]), &update, true).await;
    assert_eq!(
        transfer(&editor, &id).await["counts"],
        json!({"updated": 1})
    );
    for mode in ["create", "upsert"] {
        let options = json!({"collection": "products", "mode": mode, "matchField": "sku"});
        let id = upload(&editor, "products", "p.csv", &csv_of(&["S-2,Two,2"])).await;
        let res = dry_run(&editor, &id, &options).await;
        assert_eq!(res.status, 403, "{mode}: {}", res.json);
    }
    let res = call(
        &editor,
        "POST",
        "/api/products/import",
        Some(json!({"rows": [{"sku": "S-1", "title": "Once"}], "options": update})),
    )
    .await;
    assert_eq!(res.status, 200, "one-shot update: {}", res.json);
    let res = call(
        &editor,
        "POST",
        "/api/products/import",
        Some(json!({"rows": [{"sku": "S-3"}], "options": create})),
    )
    .await;
    assert_eq!(res.status, 403, "one-shot create: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_audit_log_names_who_started_each_pass(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let editor = site.as_role("editor@example.com", "editor").await;
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &editor, &csv_of(&["S-1,One,1"]), &options, false).await;
    // An Admin runs and undoes the editor's import: the rights stay the editor's, the
    // record names the Admin.
    assert_eq!(run(&site.admin, &id).await.status, 202);
    common::run_due(&pool).await;
    ok(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/undo"),
        None,
    )
    .await;
    let user = async |email: &str| -> Uuid {
        sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = $1")
            .bind(email)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let (admin, by) = (user(ADMIN).await, user("editor@example.com").await);
    let rows: Vec<(String, String, Uuid, Value)> = sqlx::query_as(
        "SELECT action, actor_type, actor_id, detail FROM audit_log WHERE subject_id = $1 ORDER BY id",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_all(&pool)
    .await
    .unwrap();
    let seen: Vec<(&str, Uuid)> = rows.iter().map(|r| (r.0.as_str(), r.2)).collect();
    assert_eq!(
        seen,
        vec![
            ("transfer.dry_run", by),
            ("transfer.run", admin),
            ("transfer.undo", admin),
        ]
    );
    for r in &rows {
        assert_eq!(r.1, "user");
        assert_eq!(r.3["createdBy"], json!(by), "{r:?}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_undo_cut_off_is_recorded_and_lets_the_transfer_go(pool: PgPool) {
    let site = site_with(&pool, batched()).await;
    let id = paused_after_one_batch(&site).await;
    let doc = first_created(&site, &id).await;
    let pause = tachyon_api::pause_next_undo(doc);
    let (app, uri) = (
        site.admin.clone(),
        format!("/api/admin/transfers/{id}/undo"),
    );
    let undo = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
    pause.reached().await;
    // The request goes, as one past its time limit or whose client hung up does.
    undo.abort();
    assert!(undo.await.is_err_and(|e| e.is_cancelled()));
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'transfer.undo' AND subject_id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 1, "an undo that started is on record");
    let resume = format!("/api/admin/transfers/{id}/resume");
    for _ in 0..50 {
        let res = call(&site.admin, "POST", &resume, None).await;
        if res.status == 202 {
            return;
        }
        assert_eq!(res.json["code"], "undoing", "{}", res.json);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the cut-off undo still holds the transfer");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_plan_counts_rows_over_several_lines(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!([])).await;
    let file = b"sku,title,price\nS-1,\"One\nand a half\",1\nS-2,Two,2\nS-3,\"Three\nor\nso\",3\n";
    let options = json!({"collection": "products", "mode": "create"});
    let id = import(&site, &site.admin, file, &options, false).await;
    let t = transfer(&site.admin, &id).await;
    assert_eq!(t["plan"]["multiline"], 2, "{t}");
    assert!(
        t["plan"]["notes"]
            .to_string()
            .contains("2 rows run over more than one line"),
        "{t}"
    );
    for r in ledger(&site.admin, &id, "dry").await {
        assert_eq!(
            r["notes"],
            Value::Null,
            "a row of a few lines has no note: {r}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_list_judges_an_import_by_its_mode_as_its_page_does(pool: PgPool) {
    let site = site(&pool).await;
    let mut schema = products(&site, json!([])).await;
    let editor = site.as_role("editor@example.com", "editor").await;
    let create = json!({"collection": "products", "mode": "create"});
    let made = import(&site, &editor, &csv_of(&["S-1,One,1"]), &create, false).await;
    let fresh = upload(&editor, "products", "p.csv", &csv_of(&["S-2,Two,2"])).await;
    // The editor may update products still, but no longer create them.
    schema["access"] = json!({"create": {"role": ["admin"]}});
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    let page = call(
        &editor,
        "GET",
        &format!("/api/admin/transfers/{made}"),
        None,
    )
    .await;
    assert_eq!(page.status, 404, "{}", page.json);
    let list = ok(&editor, "GET", "/api/admin/transfers", None).await;
    let ids: Vec<&str> = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![fresh.as_str()],
        "the create import goes, the one with no mode stays"
    );
    assert_eq!(list["totalDocs"], 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn import_off_refuses_upload_and_one_shot(pool: PgPool) {
    let site = site(&pool).await;
    let schema = products(&site, json!([])).await;
    let options = json!({"collection": "products", "mode": "create"});
    // Uploaded and checked while import was on.
    let id = import(&site, &site.admin, &ten(), &options, false).await;
    let mut off = schema.clone();
    off["import"] = json!(false);
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": off})),
    )
    .await;
    let says = |res: &Res| {
        assert_eq!(res.status, 403, "{}", res.json);
        assert_eq!(res.json["detail"], "This collection doesn't allow import.");
    };
    let (kind, body) = common::multipart(Some(&ten()), "p.csv", None);
    let req = Request::builder()
        .method("POST")
        .uri("/api/admin/transfers?collection=products")
        .header("content-type", kind);
    says(&send_body(&site.admin, req, Body::from(body)).await);
    let rows = json!({"rows": [{"title": "x"}], "options": {"mode": "create"}});
    says(&call(&site.admin, "POST", "/api/products/import", Some(rows)).await);
    says(&dry_run(&site.admin, &id, &options).await);
    says(&run(&site.admin, &id).await);
    assert_eq!(documents(&pool).await, 0);
    // What it made is still theirs to read and remove.
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}
