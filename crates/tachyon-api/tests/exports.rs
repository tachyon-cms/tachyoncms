mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use common::{ADMIN, PASSWORD, Res, add_user, send, send_body, signed_in};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{ImportConfig, JobsConfig, Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
use tower::ServiceExt;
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

async fn site(pool: &PgPool) -> Site {
    site_with(pool, |_| {}).await
}

/// `site`, with `options` as `change` leaves them.
async fn site_with(pool: &PgPool, change: impl FnOnce(&mut Options)) -> Site {
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    let configs = BTreeMap::from([(
        "default".to_owned(),
        StorageConfig::local(dir.path().join("store")),
    )]);
    let options = Options {
        import: ImportConfig::default(),
        jobs: JobsConfig {
            workers: 1,
            ..Default::default()
        },
        uploads: UploadsConfig {
            temp_dir: spool,
            storages: Arc::new(Storages::open(&configs).unwrap()),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let mut options = options;
    change(&mut options);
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

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// A `GET` whose body isn't JSON: its status, headers and body, or the error reading the
/// body ended with.
struct Raw {
    status: StatusCode,
    headers: HeaderMap,
    body: Result<Bytes, String>,
}

impl Raw {
    fn text(&self) -> String {
        let bytes = self.body.as_ref().expect("a whole body");
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.text()).unwrap()
    }
}

async fn raw(app: &Router, uri: &str) -> Raw {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body = res
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .map_err(|e| e.to_string());
    Raw {
        status,
        headers,
        body,
    }
}

/// A CSV's rows, its byte order mark gone, each as its cells.
fn rows_of(csv: &str) -> Vec<Vec<String>> {
    let csv = csv.strip_prefix('\u{feff}').expect("a byte order mark");
    csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(csv.as_bytes())
        .records()
        .map(|r| r.unwrap().iter().map(str::to_owned).collect())
        .collect()
}

/// `products` with a title, a price, a unique sku and a field only Editors and Admins read.
async fn products(site: &Site, access: Value) -> Value {
    let schema = json!({"slug": "products", "access": access, "fields": [
        {"name": "title", "type": "text"},
        {"name": "price", "type": "number"},
        {"name": "sku", "type": "text", "unique": true},
        {"name": "cost", "type": "number", "access": {"read": {"role": ["editor", "admin"]}}},
        {"name": "owner", "type": "relationship", "relationTo": "users", "default": "$user.id", "access": {"create": false, "update": false}}
    ]});
    ok(
        &site.admin,
        "POST",
        "/api/admin/collections",
        Some(schema.clone()),
    )
    .await;
    schema
}

async fn add(app: &Router, slug: &str, doc: Value) -> String {
    let made = ok(app, "POST", &format!("/api/{slug}"), Some(doc)).await;
    made["doc"]["id"]
        .as_str()
        .or_else(|| made["id"].as_str())
        .unwrap()
        .to_owned()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn export_honours_where_sort_and_select(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    for (title, price) in [("b", 2), ("a", 1), ("c", 3), ("d", -4)] {
        add(
            &site.admin,
            "products",
            json!({"title": title, "price": price}),
        )
        .await;
    }
    let got = raw(
        &site.admin,
        "/api/products/export?where[price][gt]=1&sort=-title&select[title]=true",
    )
    .await;
    assert_eq!(got.status, 200);
    assert_eq!(got.headers["content-type"], "text/csv; charset=utf-8");
    let disposition = got.headers["content-disposition"].to_str().unwrap();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    assert_eq!(got.headers["cache-control"], "private, no-store");
    let rows = rows_of(&got.text());
    assert_eq!(rows[0], ["id", "title"]);
    let titles: Vec<&str> = rows[1..].iter().map(|r| r[1].as_str()).collect();
    assert_eq!(titles, ["c", "b"]);

    let json = raw(&site.admin, "/api/products/export?format=json&sort=price").await;
    assert_eq!(json.headers["content-type"], "application/json");
    let prices: Vec<i64> = json
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["price"].as_i64().unwrap())
        .collect();
    assert_eq!(prices, [-4, 1, 2, 3]);
    let csv = raw(
        &site.admin,
        "/api/products/export?sort=price&select[price]=true",
    )
    .await;
    assert_eq!(rows_of(&csv.text())[1][1], "-4", "a number isn't escaped");

    let nd = raw(
        &site.admin,
        "/api/products/export?format=ndjson&limit=2&page=2&sort=price",
    )
    .await;
    assert_eq!(nd.headers["content-type"], "application/x-ndjson");
    let lines: Vec<Value> = nd
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let prices: Vec<i64> = lines.iter().map(|d| d["price"].as_i64().unwrap()).collect();
    assert_eq!(prices, [2, 3], "the second page of two");

    for (query, says) in [
        ("format=xml", "format must be csv, json or ndjson"),
        ("depth=3", "depth must be 0, 1 or 2"),
        ("page=2", "page needs a limit"),
        ("joins=false", "unknown query parameter `joins`"),
    ] {
        let res = call(
            &site.admin,
            "GET",
            &format!("/api/products/export?{query}"),
            None,
        )
        .await;
        assert_eq!(res.status, 400, "{query}: {}", res.json);
        assert_eq!(res.json["detail"], says, "{query}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn export_pages_through_more_than_a_list_page(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let mut conn = pool.acquire().await.unwrap();
    let c: Uuid = sqlx::query_scalar("SELECT id FROM collections WHERE slug = 'products'")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    // 250 documents straight into the table: a list page is 100.
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $2, $1, 'published',
                jsonb_build_object('title', 't' || lpad(n::text, 3, '0'), 'price', n)
         FROM generate_series(1, 250) AS n",
    )
    .bind(c)
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    let all = raw(&site.admin, "/api/products/export?format=json&sort=price").await;
    let prices: Vec<i64> = all
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["price"].as_i64().unwrap())
        .collect();
    assert_eq!(prices, (1..=250).collect::<Vec<_>>());
    let some = raw(
        &site.admin,
        "/api/products/export?limit=120&page=2&sort=price",
    )
    .await;
    let rows = rows_of(&some.text());
    assert_eq!(rows.len(), 1 + 120, "{}", rows.len());
    let price = rows[0].iter().position(|h| h == "price").unwrap();
    assert_eq!(rows[1][price], "121");
    assert_eq!(rows[120][price], "240");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn export_reads_only_what_a_list_would(pool: PgPool) {
    let site = site(&pool).await;
    products(
        &site,
        json!({"read": {"owner": "$user.id"}, "create": true}),
    )
    .await;
    let author = site.as_role("author@example.com", "author").await;
    add(&author, "products", json!({"title": "mine"})).await;
    add(
        &site.admin,
        "products",
        json!({"title": "theirs", "cost": 9}),
    )
    .await;
    let csv = raw(&author, "/api/products/export").await;
    assert_eq!(csv.status, 200);
    let rows = rows_of(&csv.text());
    assert!(
        !rows[0].contains(&"cost".to_owned()),
        "a field they can't read has no column: {:?}",
        rows[0]
    );
    let titles: Vec<&str> = rows[1..].iter().map(|r| r[1].as_str()).collect();
    assert_eq!(titles, ["mine"]);
    let json = raw(&author, "/api/products/export?format=json")
        .await
        .json();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert!(json[0].get("cost").is_none(), "{json}");
    // A filter on a field they can't read is one on a field that isn't there.
    let res = call(
        &author,
        "GET",
        "/api/products/export?where[cost][equals]=9",
        None,
    )
    .await;
    assert_eq!(res.status, 400, "{}", res.json);
    // Signed out, the list's answer.
    let anonymous = raw(&site.raw, "/api/products/export").await;
    let list = raw(&site.raw, "/api/products").await;
    assert_eq!(anonymous.status, list.status);
    // The list refuses `users`, so does its export; users have their own.
    let res = call(&site.admin, "GET", "/api/%75sers/export", None).await;
    assert_eq!(res.status, 404, "{}", res.json);
    assert_eq!(raw(&site.admin, "/api/users/export").await.status, 200);
    let res = call(&author, "GET", "/api/users/export", None).await;
    assert_eq!(res.status, 403, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn drafts_export_only_for_those_who_read_drafts(pool: PgPool) {
    let site = site(&pool).await;
    let schema = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [{"name": "title", "type": "text"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    add(&site.admin, "posts", json!({"title": "only a draft"})).await;
    let viewer = site.as_role("viewer@example.com", "viewer").await;
    let got = raw(&site.admin, "/api/posts/export?format=json&draft=true")
        .await
        .json();
    assert_eq!(got[0]["title"], "only a draft", "{got}");
    let res = call(&viewer, "GET", "/api/posts/export?draft=true", None).await;
    let list = call(&viewer, "GET", "/api/posts?draft=true", None).await;
    assert_eq!(res.status, list.status, "{}", res.json);
    let got = raw(&viewer, "/api/posts/export?format=json").await;
    assert!(!got.text().contains("only a draft"), "{}", got.text());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failure_mid_stream_ends_the_body_unclean(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let c: Uuid = sqlx::query_scalar("SELECT id FROM collections WHERE slug = 'products'")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $2, $1, 'published',
                jsonb_build_object('title', 't' || n)
         FROM generate_series(1, 150) AS n",
    )
    .bind(c)
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&pool)
    .await
    .unwrap();
    for format in ["csv", "json", "ndjson"] {
        tachyon_api::fail_export_after(c, 1);
        let got = raw(
            &site.admin,
            &format!("/api/products/export?format={format}"),
        )
        .await;
        assert_eq!(got.status, 200, "the first page made it");
        assert!(
            got.body.is_err(),
            "{format}: a cut-off body reads as an error, not its end"
        );
    }
    // The first page failing is a problem answer, not a cut-off one.
    tachyon_api::fail_export_after(c, 0);
    let res = call(&site.admin, "GET", "/api/products/export?format=json", None).await;
    assert_eq!(res.status, 503, "{}", res.json);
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

/// Imports `bytes` into `collection`, upserting by id, dry run first: the real run's counts.
async fn reimport(site: &Site, collection: &str, name: &str, bytes: &[u8]) -> Value {
    let id = upload(&site.admin, collection, name, bytes).await;
    let options = json!({"collection": collection, "mode": "upsert", "matchField": "id"});
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/dry-run"),
        Some(options),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&site.pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "reviewed", "{t}");
    let problems = &t["plan"]["problems"];
    assert_eq!(problems, &json!([]), "dry run: {t}");
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/run"),
        None,
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&site.pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "done", "{t}");
    t["counts"].clone()
}

/// A collection with a field of every kind, a linked brand and two documents using them.
async fn every_kind(site: &Site) {
    for slug in ["brands", "shops"] {
        let schema = json!({"slug": slug, "fields": [{"name": "name", "type": "text"}]});
        ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let brand = add(&site.admin, "brands", json!({"name": "Acme"})).await;
    let shop = add(&site.admin, "shops", json!({"name": "Corner"})).await;
    let schema = json!({"slug": "things", "fields": [
        {"name": "title", "type": "text"},
        {"name": "summary", "type": "textarea"},
        {"name": "price", "type": "number"},
        {"name": "sizes", "type": "number", "hasMany": true},
        {"name": "tags", "type": "text", "hasMany": true},
        {"name": "inStock", "type": "checkbox"},
        {"name": "launch", "type": "date"},
        {"name": "day", "type": "date", "dateOnly": true},
        {"name": "contact", "type": "email"},
        {"name": "colour", "type": "select", "options": ["red", "blue"]},
        {"name": "colours", "type": "select", "options": ["red", "blue"], "multiple": true},
        {"name": "snippet", "type": "code"},
        {"name": "where", "type": "point"},
        {"name": "brand", "type": "relationship", "relationTo": "brands"},
        {"name": "brands", "type": "relationship", "relationTo": "brands", "hasMany": true},
        {"name": "seller", "type": "relationship", "relationTo": ["brands", "shops"]},
        {"name": "extra", "type": "json"},
        {"name": "seo", "type": "group", "fields": [
            {"name": "title", "type": "text"},
            {"name": "inner", "type": "group", "fields": [{"name": "note", "type": "text"}]}
        ]},
        {"name": "parts", "type": "array", "fields": [{"name": "name", "type": "text"}]},
        {"name": "layout", "type": "blocks", "blocks": [
            {"slug": "quote", "fields": [{"name": "text", "type": "text"}]}
        ]},
        {"name": "body", "type": "richText"}
    ]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(schema)).await;
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "=1+1 and a \"quote\""}]}]});
    add(
        &site.admin,
        "things",
        json!({
            "title": "-dash first", "summary": "two\nlines, and a comma", "price": -5.25,
            "sizes": [1, -2], "tags": ["=a", "b"], "inStock": true,
            "launch": "2026-03-01T10:00:00.000Z", "day": "2026-03-01",
            "contact": "a@example.com", "colour": "red", "colours": ["red", "blue"],
            "snippet": "@x = 1", "where": [12.5, -3.25], "brand": brand, "brands": [brand],
            "seller": {"relationTo": "shops", "value": shop},
            "extra": {"k": [1, "two"]}, "seo": {"title": "+plus", "inner": {"note": "'=quoted"}},
            "parts": [{"name": "p"}], "layout": [{"blockType": "quote", "text": "hi"}],
            "body": body
        }),
    )
    .await;
    add(&site.admin, "things", json!({"title": "bare"})).await;
}

async fn things(pool: &PgPool) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT d.published FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'things' ORDER BY d.id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn json_export_reimports_to_the_same_documents(pool: PgPool) {
    let site = site(&pool).await;
    every_kind(&site).await;
    let before = things(&pool).await;
    let json = raw(&site.admin, "/api/things/export?format=json").await;
    let counts = reimport(&site, "things", "things.json", json.body.as_ref().unwrap()).await;
    assert_eq!(counts, json!({"unchanged": 2}), "{counts}");
    assert_eq!(things(&pool).await, before);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn csv_export_reimports_with_the_same_columns(pool: PgPool) {
    let site = site(&pool).await;
    every_kind(&site).await;
    let before = things(&pool).await;
    let csv = raw(&site.admin, "/api/things/export").await;
    let text = csv.text();
    assert!(
        text.contains(",'-dash first,"),
        "formula cells escaped: {text}"
    );
    assert!(text.contains(",'+plus,"), "{text}");
    assert!(text.contains(",''=quoted"), "{text}");
    let counts = reimport(&site, "things", "things.csv", csv.body.as_ref().unwrap()).await;
    assert_eq!(counts, json!({"unchanged": 2}), "{counts}");
    assert_eq!(things(&pool).await, before);
}

/// Puts `n` documents titled `t1`… straight into `slug`, priced 1 to `n`: a list page is 100.
async fn many(pool: &PgPool, slug: &str, n: i32) -> Uuid {
    let c: Uuid = sqlx::query_scalar("SELECT id FROM collections WHERE schema->>'slug' = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $2, $1, 'published',
                jsonb_build_object('title', 't' || n, 'price', n)
         FROM generate_series(1, $3) AS n",
    )
    .bind(c)
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(n)
    .execute(pool)
    .await
    .unwrap();
    c
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_stores_a_file_to_download(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    many(&pool, "products", 150).await;
    let body =
        json!({"format": "csv", "sort": "price", "limit": 120, "where": {"price": {"gt": 5}}});
    let res = call(&site.admin, "POST", "/api/products/export", Some(body)).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        res.headers["location"],
        format!("/api/admin/transfers/{id}")
    );
    assert_eq!(res.json["transfer"]["kind"], "export");
    assert_eq!(
        res.json.as_object().unwrap().len(),
        1,
        "only the transfer: {}",
        res.json
    );
    common::run_due(&pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "done", "{t}");
    assert_eq!(t["counts"], json!({"rows": 120}), "{t}");
    assert!(t["expiresAt"].is_string(), "{t}");
    let file = raw(&site.admin, &format!("/api/admin/transfers/{id}/file")).await;
    assert_eq!(file.status, 200);
    assert_eq!(file.headers["content-type"], "application/octet-stream");
    let disposition = file.headers["content-disposition"].to_str().unwrap();
    assert!(
        disposition.starts_with("attachment;") && disposition.contains("products.csv"),
        "{disposition}"
    );
    let direct = raw(
        &site.admin,
        "/api/products/export?sort=price&limit=120&where[price][gt]=5",
    )
    .await;
    assert_eq!(file.body.unwrap(), direct.body.unwrap());
    assert_eq!(
        t["size"].as_i64().unwrap() as usize,
        file_len(&site, &id).await
    );

    // Another editor's export is missing to them, as any transfer is.
    let editor = site.as_role("editor@example.com", "editor").await;
    let res = call(
        &editor,
        "GET",
        &format!("/api/admin/transfers/{id}/file"),
        None,
    )
    .await;
    assert_eq!(res.status, 404, "{}", res.json);

    for (body, says) in [
        (
            json!({"format": "xml"}),
            "format must be csv, json or ndjson",
        ),
        (json!({"depth": 3}), "depth must be 0, 1 or 2"),
        (json!([1]), "Send the export's parameters as a JSON object."),
    ] {
        let res = call(
            &site.admin,
            "POST",
            "/api/products/export",
            Some(body.clone()),
        )
        .await;
        assert_eq!(res.status, 400, "{body}: {}", res.json);
        assert_eq!(res.json["detail"], says, "{body}");
    }
    let huge = json!({"where": {"title": {"equals": "x".repeat(70_000)}}});
    let res = call(&site.admin, "POST", "/api/products/export", Some(huge)).await;
    assert_eq!(res.status, 413, "{}", res.json);
    let anonymous = call(&site.raw, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.json);
}

async fn file_len(site: &Site, id: &str) -> usize {
    raw(&site.admin, &format!("/api/admin/transfers/{id}/file"))
        .await
        .body
        .unwrap()
        .len()
}

/// Runs what's due in the background, pausing the export of `c` before its second page:
/// `between` runs there, then the run goes on to its end.
async fn between_pages(site: &Site, c: Uuid, between: impl AsyncFnOnce()) {
    let pause = tachyon_api::pause_next_export_page(c);
    let pool = site.pool.clone();
    let running = tokio::spawn(async move { common::run_due(&pool).await });
    pause.reached().await;
    between().await;
    pause.resume();
    running.await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_reads_with_its_makers_rights_at_each_page(pool: PgPool) {
    let site = site(&pool).await;
    products(
        &site,
        json!({"read": {"role": ["author", "editor", "admin"]}}),
    )
    .await;
    let c = many(&pool, "products", 150).await;
    let author = site.as_role("author@example.com", "author").await;
    let res = call(
        &author,
        "POST",
        "/api/products/export",
        Some(json!({"format": "json"})),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    between_pages(&site, c, async || {
        sqlx::query("UPDATE accounts SET role = 'viewer' WHERE email = 'author@example.com'")
            .execute(&pool)
            .await
            .unwrap();
    })
    .await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "The account or key that made this export may no longer read products.",
        "{t}"
    );
    let res = call(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}/file"),
        None,
    )
    .await;
    assert_eq!(res.status, 409, "nothing to serve: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancelled_export_stores_nothing(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    between_pages(&site, c, async || {
        let uri = format!("/api/admin/transfers/{id}/cancel");
        let res = call(&site.admin, "POST", &uri, None).await;
        assert_eq!(res.status, 200, "{}", res.json);
    })
    .await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "cancelled", "{t}");
    let res = call(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}/file"),
        None,
    )
    .await;
    assert_eq!(res.status, 409, "nothing to serve: {}", res.json);
    let res = call(
        &site.admin,
        "DELETE",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_exports_only_where_its_scopes_read(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let other = json!({"slug": "other", "fields": [{"name": "title", "type": "text"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(other)).await;
    let made = ok(
        &site.admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "reader", "scopes": ["other:read"]})),
    )
    .await;
    let key = made["key"].as_str().unwrap();
    let app = common::with_key(site.raw.clone(), key);
    for method in ["GET", "POST"] {
        let res = call(
            &app,
            method,
            "/api/products/export",
            (method == "POST").then(|| json!({})),
        )
        .await;
        assert_eq!(res.status, 403, "{method}: {}", res.json);
    }
    assert_eq!(raw(&app, "/api/other/export").await.status, 200);
    let res = call(&app, "POST", "/api/other/export", Some(json!({}))).await;
    assert_eq!(res.status, 202, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn export_off_refuses_both_forms(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let c = ok(&site.admin, "GET", "/api/admin/collections/products", None).await;
    let mut schema = c["schema"].clone();
    schema["export"] = json!(false);
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": schema})),
    )
    .await;
    for method in ["GET", "POST"] {
        let res = call(
            &site.admin,
            method,
            "/api/products/export",
            (method == "POST").then(|| json!({})),
        )
        .await;
        assert_eq!(res.status, 403, "{method}: {}", res.json);
        assert_eq!(res.json["detail"], "This collection doesn't allow export.");
    }
    // A file it exported before is kept from download too.
    let t: Uuid = sqlx::query_scalar(
        "INSERT INTO transfers (id, tenant_id, kind, format, collection_id, state, storage, key,
                                filename, size, sha256, created_by)
         SELECT gen_random_uuid(), $1, 'export', 'csv', c.id, 'done', 'default', 'k', 'p.csv', 0,
                '', a.user_id
         FROM collections c, accounts a WHERE c.schema->>'slug' = 'products' AND a.email = $2
         RETURNING id",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(ADMIN)
    .fetch_one(&pool)
    .await
    .unwrap();
    let res = call(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{t}/file"),
        None,
    )
    .await;
    assert_eq!(res.status, 403, "{}", res.json);
    // The list itself still reads.
    assert_eq!(
        call(&site.admin, "GET", "/api/products", None).await.status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_export_never_has_credentials(pool: PgPool) {
    let site = site(&pool).await;
    add_user(&pool, "viewer@example.com", "viewer").await;
    for format in ["csv", "json"] {
        let got = raw(&site.admin, &format!("/api/users/export?format={format}")).await;
        assert_eq!(got.status, 200);
        let text = got.text().to_lowercase();
        let words = ["password", "hash", "argon", "salt", "token", "$argon2"];
        for (i, word) in words.iter().enumerate() {
            // The message names the word by its place, not the body: that may hold it.
            assert!(
                !text.contains(word),
                "the {format} export holds credential word {i}"
            );
        }
        assert!(!text.contains("@example.com"), "no account's email: {text}");
    }
    let rows = rows_of(&raw(&site.admin, "/api/users/export").await.text());
    assert_eq!(rows.len(), 3, "the header and both profiles: {rows:?}");
}

/// `products` with `price` readable by Admins only, as a schema change mid-export makes it.
async fn hide_price(site: &Site, schema: &Value) {
    let mut changed = schema.clone();
    changed["fields"][1]["access"] = json!({"read": {"role": ["admin"]}});
    ok(
        &site.admin,
        "PUT",
        "/api/admin/collections/products",
        Some(json!({"schema": changed})),
    )
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_stops_when_its_collection_changes(pool: PgPool) {
    let site = site(&pool).await;
    let schema = products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let author = site.as_role("author@example.com", "author").await;
    let res = call(
        &author,
        "POST",
        "/api/products/export",
        Some(json!({"format": "json"})),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    between_pages(&site, c, async || hide_price(&site, &schema).await).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"], "The collection changed during the export; export again.",
        "{t}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_streamed_export_stops_when_its_collection_changes(pool: PgPool) {
    let site = site(&pool).await;
    let schema = products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let author = site.as_role("author@example.com", "author").await;
    let pause = tachyon_api::pause_next_export_page(c);
    let reading =
        tokio::spawn(async move { raw(&author, "/api/products/export?format=json").await });
    pause.reached().await;
    hide_price(&site, &schema).await;
    pause.resume();
    let got = reading.await.unwrap();
    assert_eq!(got.status, 200, "the first page made it");
    assert!(
        got.body.is_err(),
        "the rest is cut off, not read under the old rules"
    );
}

/// An export of `products` run to its end: its transfer id.
async fn done_export(site: &Site) -> String {
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    common::run_due(&site.pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "done", "{t}");
    id
}

async fn set_state(pool: &PgPool, id: &str, state: &str) {
    sqlx::query("UPDATE transfers SET state = $2 WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_never_runs_resumes_or_undoes_as_an_import(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let id = done_export(&site).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert!(
        t["progress"].get("pass").is_none(),
        "an export has no pass: {t}"
    );
    for state in ["failed", "cancelled", "paused", "reviewed"] {
        set_state(&pool, &id, state).await;
        for action in ["resume", "run", "undo", "dry-run"] {
            let uri = format!("/api/admin/transfers/{id}/{action}");
            let body =
                (action == "dry-run").then(|| json!({"collection": "products", "mode": "create"}));
            let res = call(&site.admin, "POST", &uri, body).await;
            assert_eq!(res.status, 400, "{state} {action}: {}", res.json);
        }
    }
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind IN ('import', 'export') AND state = 'queued'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(queued, 0, "nothing queued");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_is_served_only_once_done_while_its_collection_is_there(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let id = done_export(&site).await;
    let file = format!("/api/admin/transfers/{id}/file");
    assert_eq!(raw(&site.admin, &file).await.status, 200);
    set_state(&pool, &id, "running").await;
    let res = call(&site.admin, "GET", &file, None).await;
    assert_eq!(res.status, 409, "a run under way: {}", res.json);
    set_state(&pool, &id, "done").await;
    let res = call(
        &site.admin,
        "DELETE",
        "/api/admin/collections/products?confirm=true",
        None,
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    let res = call(&site.admin, "GET", &file, None).await;
    assert!(
        res.status.is_client_error(),
        "its collection is gone: {}",
        res.json
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_csv_read_at_depth_one_reimports_to_the_same_documents(pool: PgPool) {
    let site = site(&pool).await;
    every_kind(&site).await;
    let before = things(&pool).await;
    let csv = raw(&site.admin, "/api/things/export?depth=1").await;
    let rows = rows_of(&csv.text());
    let at = |name: &str| rows[0].iter().position(|h| h == name).unwrap();
    let first = rows
        .iter()
        .find(|r| r[at("title")] == "'-dash first")
        .unwrap();
    assert_eq!(
        first[at("brand.title")],
        "Acme",
        "the title beside the link"
    );
    assert!(
        first[at("brand")].parse::<Uuid>().is_ok(),
        "the link keeps its id: {}",
        first[at("brand")]
    );
    assert_eq!(first[at("seller.title")], "Corner");
    let counts = reimport(&site, "things", "things.csv", csv.body.as_ref().unwrap()).await;
    assert_eq!(counts, json!({"unchanged": 2}), "{counts}");
    assert_eq!(things(&pool).await, before);
}

/// Starts a streamed export of `products` as `app`, held before its second page: the
/// request, reading its body, and the pause.
async fn held_stream(
    app: &Router,
    c: Uuid,
) -> (tokio::task::JoinHandle<Raw>, Arc<tachyon_api::Pause>) {
    let pause = tachyon_api::pause_next_export_page(c);
    let app = app.clone();
    let reading = tokio::spawn(async move { raw(&app, "/api/products/export").await });
    pause.reached().await;
    (reading, pause)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn streams_are_capped_for_the_server_and_each_caller(pool: PgPool) {
    let site = site_with(&pool, |o| {
        o.export.max_streams = Some(2);
        o.export.per_caller = 1;
    })
    .await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let editor = site.as_role("editor@example.com", "editor").await;
    let viewer = site.as_role("viewer@example.com", "viewer").await;
    let (first, pause) = held_stream(&site.admin, c).await;
    // The same caller's second: 429, while one of theirs streams.
    let res = call(&site.admin, "GET", "/api/products/export?format=json", None).await;
    assert_eq!(res.status, 429, "{}", res.json);
    assert!(res.headers.contains_key("retry-after"));
    // Another caller's takes the server's last place; a third caller gets 503.
    let (second, pause2) = held_stream(&editor, c).await;
    let res = call(&viewer, "GET", "/api/products/export?format=json", None).await;
    assert_eq!(res.status, 503, "{}", res.json);
    assert!(res.headers.contains_key("retry-after"));
    pause.resume();
    pause2.resume();
    assert!(first.await.unwrap().body.is_ok());
    assert!(second.await.unwrap().body.is_ok());
    // Each place went back as its body ended.
    assert_eq!(raw(&viewer, "/api/products/export").await.status, 200);
    assert_eq!(raw(&site.admin, "/api/products/export").await.status, 200);

    // A client that goes mid-stream gives its place back too.
    let (gone, _pause) = held_stream(&viewer, c).await;
    gone.abort();
    let _ = gone.await;
    assert_eq!(raw(&viewer, "/api/products/export").await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_caller_has_few_export_jobs_waiting_at_once(pool: PgPool) {
    let site = site_with(&pool, |o| o.export.per_caller = 1).await;
    products(&site, json!({})).await;
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(res.status, 429, "{}", res.json);
    let editor = site.as_role("editor@example.com", "editor").await;
    let res = call(&editor, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(res.status, 202, "another caller's own: {}", res.json);
    common::run_due(&pool).await;
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    assert_eq!(res.status, 202, "once theirs is done: {}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_waits_for_a_running_import(pool: PgPool) {
    let site = site_with(&pool, |o| o.jobs.workers = 2).await;
    products(&site, json!({})).await;
    let csv: String = std::iter::once("title\n".to_owned())
        .chain((0..300).map(|i| format!("t{i}\n")))
        .collect();
    let id = upload(&site.admin, "products", "p.csv", csv.as_bytes()).await;
    let options = json!({"collection": "products", "mode": "create"});
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/dry-run"),
        Some(options),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    common::run_due(&pool).await;
    let pause = tachyon_api::pause_next_batch(id.parse().unwrap());
    let res = call(
        &site.admin,
        "POST",
        &format!("/api/admin/transfers/{id}/run"),
        None,
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    pause.reached().await;
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    let export = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    // The other worker takes the export, finds the bulk slot taken and puts it off.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let (attempts, later): (i32, bool) = sqlx::query_as(
            "SELECT attempts, run_at > now() + interval '10 seconds' FROM jobs WHERE kind = 'export'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if later {
            assert_eq!(attempts, 0, "a wait spends no attempt");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the export was never put off"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    pause.resume();
    common::run_due(&pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{export}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "done", "{t}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_stops_at_the_file_size_cap(pool: PgPool) {
    let site = site_with(&pool, |o| o.import.max_file_size = 2_000).await;
    products(&site, json!({})).await;
    many(&pool, "products", 150).await;
    let res = call(&site.admin, "POST", "/api/products/export", Some(json!({}))).await;
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    common::run_due(&pool).await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "This export is larger than 2000 bytes; narrow it with `where` or `limit`."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_is_kept_for_export_keep_days(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let id = done_export(&site).await;
    let days: f64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM expires_at - finished_at) / 86400)::float8 FROM transfers WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((days - 2.0).abs() < 0.01, "{days}");
}

/// An export of `products` made by `app` and run to its end: its file's URI.
async fn made_by(site: &Site, app: &Router) -> String {
    let res = call(
        app,
        "POST",
        "/api/products/export",
        Some(json!({"format": "json"})),
    )
    .await;
    assert_eq!(res.status, 202, "{}", res.json);
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    common::run_due(&site.pool).await;
    format!("/api/admin/transfers/{id}/file")
}

fn stale(res: &Res) {
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(res.json["code"], "stale", "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_goes_stale_when_a_field_rule_narrows(pool: PgPool) {
    let site = site(&pool).await;
    let schema = products(&site, json!({})).await;
    many(&pool, "products", 3).await;
    let author = site.as_role("author@example.com", "author").await;
    let file = made_by(&site, &author).await;
    assert_eq!(raw(&author, &file).await.status, 200);
    assert_eq!(
        raw(&site.admin, &file).await.status,
        200,
        "an Admin, judged by the maker's rights"
    );
    hide_price(&site, &schema).await;
    stale(&call(&author, "GET", &file, None).await);
    stale(&call(&site.admin, "GET", &file, None).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_goes_stale_when_its_maker_loses_the_collection(pool: PgPool) {
    let site = site(&pool).await;
    products(
        &site,
        json!({"read": {"role": ["author", "editor", "admin"]}}),
    )
    .await;
    many(&pool, "products", 3).await;
    let author = site.as_role("author@example.com", "author").await;
    let file = made_by(&site, &author).await;
    assert_eq!(raw(&site.admin, &file).await.status, 200);
    sqlx::query("UPDATE accounts SET role = 'viewer' WHERE email = 'author@example.com'")
        .execute(&pool)
        .await
        .unwrap();
    stale(&call(&site.admin, "GET", &file, None).await);
    // The maker can't see it any more at all.
    let res = call(&author, "GET", &file, None).await;
    assert!(res.status.is_client_error(), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_goes_stale_when_its_maker_is_deleted(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    many(&pool, "products", 3).await;
    let editor = site.as_role("editor@example.com", "editor").await;
    let file = made_by(&site, &editor).await;
    assert_eq!(raw(&site.admin, &file).await.status, 200);
    let id: Uuid =
        sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = 'editor@example.com'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let res = call(&site.admin, "DELETE", &format!("/api/users/{id}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    stale(&call(&site.admin, "GET", &file, None).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_job_fails_when_its_makers_rights_change_mid_way(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let author = site.as_role("author@example.com", "author").await;
    let res = call(&author, "POST", "/api/products/export", Some(json!({}))).await;
    let id = res.json["transfer"]["id"].as_str().unwrap().to_owned();
    between_pages(&site, c, async || {
        sqlx::query("UPDATE accounts SET role = 'editor' WHERE email = 'author@example.com'")
            .execute(&pool)
            .await
            .unwrap();
    })
    .await;
    let t = ok(
        &site.admin,
        "GET",
        &format!("/api/admin/transfers/{id}"),
        None,
    )
    .await;
    assert_eq!(t["state"], "failed", "{t}");
    assert_eq!(
        t["plan"]["error"]["message"],
        "Access changed during the export; export again."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stream_past_the_time_limit_ends_unclean(pool: PgPool) {
    // Set up at the usual time limit, which a loaded machine's schema change can need;
    // only the export is sent to a server on the same database with a short one.
    let site = site(&pool).await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let made = ok(
        &site.admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "exporter", "scopes": ["products:read"]})),
    )
    .await;
    let limit = std::time::Duration::from_secs(1);
    let short = Options {
        request_timeout: Some(limit),
        jobs: JobsConfig {
            workers: 0,
            ..Default::default()
        },
        ..Options::default()
    };
    let short = tachyon_api::router_with(pool.clone(), short).await.unwrap();
    let short = common::with_key(short, made["key"].as_str().unwrap());
    let started = std::time::Instant::now();
    let (reading, pause) = held_stream(&short, c).await;
    // Held past the request's time limit, polled to it rather than slept on blindly.
    while started.elapsed() <= limit + std::time::Duration::from_millis(50) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    pause.resume();
    let got = reading.await.unwrap();
    assert_eq!(got.status, 200);
    assert!(
        got.body.is_err(),
        "a CSV cut off reads as an error, not as its end"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_is_refused_before_a_slug_is_looked_up(pool: PgPool) {
    let site = site(&pool).await;
    let other = json!({"slug": "other", "fields": [{"name": "title", "type": "text"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(other)).await;
    let made = ok(
        &site.admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "reader", "scopes": ["other:read"]})),
    )
    .await;
    let app = common::with_key(site.raw.clone(), made["key"].as_str().unwrap());
    for method in ["GET", "POST"] {
        let body = (method == "POST").then(|| json!({}));
        let res = call(&app, method, "/api/nothing-here/export", body).await;
        assert_eq!(
            res.status, 403,
            "{method}: the same as for one that exists: {}",
            res.json
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_streamed_export_is_audited(pool: PgPool) {
    let site = site(&pool).await;
    products(&site, json!({})).await;
    add(&site.admin, "products", json!({"title": "secret-cell"})).await;
    assert_eq!(
        raw(
            &site.admin,
            "/api/products/export?format=json&where[title][like]=sec"
        )
        .await
        .status,
        200
    );
    let (action, detail): (String, Value) =
        sqlx::query_as("SELECT action, detail FROM audit_log WHERE action = 'export.stream'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(action, "export.stream");
    assert_eq!(detail["collection"], "products", "{detail}");
    assert_eq!(detail["format"], "json", "{detail}");
    assert_eq!(
        detail["params"]["where"]["title"]["like"], "sec",
        "{detail}"
    );
    assert!(
        !detail.to_string().contains("secret-cell"),
        "no cell data: {detail}"
    );
}

/// A signed-out GET of `products`' export from `peer`, read in a task of its own.
async fn from_peer(app: &Router, peer: &str) -> tokio::task::JoinHandle<Raw> {
    let peer: std::net::SocketAddr = peer.parse().unwrap();
    let app = app.clone();
    tokio::spawn(async move {
        let req = Request::builder()
            .uri("/api/products/export")
            .extension(axum::extract::ConnectInfo(peer))
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = res
            .into_body()
            .collect()
            .await
            .map(|b| b.to_bytes())
            .map_err(|e| e.to_string());
        Raw {
            status,
            headers,
            body,
        }
    })
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_signed_out_caller_counts_by_its_network(pool: PgPool) {
    let site = site_with(&pool, |o| {
        o.export.max_streams = Some(8);
        o.export.per_caller = 1;
    })
    .await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let pause = tachyon_api::pause_next_export_page(c);
    let first = from_peer(&site.raw, "[2001:db8:1:1::1]:4000").await;
    pause.reached().await;
    // Another address in the same /64 is the same caller.
    let second = from_peer(&site.raw, "[2001:db8:1:1::2]:4000")
        .await
        .await
        .unwrap();
    assert_eq!(second.status, 429);
    // One in another /64 isn't.
    let other = from_peer(&site.raw, "[2001:db8:1:2::1]:4000")
        .await
        .await
        .unwrap();
    assert_eq!(other.status, 200);
    pause.resume();
    assert!(first.await.unwrap().body.is_ok());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn signed_out_streams_leave_room_for_signed_in_ones(pool: PgPool) {
    let site = site_with(&pool, |o| o.export.max_streams = Some(2)).await;
    products(&site, json!({})).await;
    let c = many(&pool, "products", 150).await;
    let pause = tachyon_api::pause_next_export_page(c);
    let first = from_peer(&site.raw, "192.0.2.1:4000").await;
    pause.reached().await;
    // Half of the server's places go to signed-out callers, one here: the next is 503.
    let second = from_peer(&site.raw, "198.51.100.1:4000")
        .await
        .await
        .unwrap();
    assert_eq!(second.status, 503);
    assert!(second.headers.contains_key("retry-after"));
    // A signed-in caller still gets the other.
    assert_eq!(raw(&site.admin, "/api/products/export").await.status, 200);
    pause.resume();
    assert!(first.await.unwrap().body.is_ok());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn parallel_export_jobs_keep_to_the_per_caller_cap(pool: PgPool) {
    // No worker: a finished export no longer counts as under way, so one that ran to its
    // end before the last ask came in would let a third through.
    let site = site_with(&pool, |o| {
        o.export.per_caller = 2;
        o.jobs.workers = 0;
    })
    .await;
    products(&site, json!({})).await;
    let asks = (0..8).map(|_| call(&site.admin, "POST", "/api/products/export", Some(json!({}))));
    let answers = futures_util::future::join_all(asks).await;
    let accepted = answers.iter().filter(|r| r.status == 202).count();
    let refused = answers.iter().filter(|r| r.status == 429).count();
    assert_eq!(
        (accepted, refused),
        (2, 6),
        "{:?}",
        answers.iter().map(|r| r.status).collect::<Vec<_>>()
    );
    let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM transfers WHERE kind = 'export'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recorded, 2, "a refused one leaves no record");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn has_many_titles_line_up_with_their_ids(pool: PgPool) {
    let site = site(&pool).await;
    // A brand the viewer can't read isn't populated, so it has no title to show.
    let brands = json!({"slug": "brands", "access": {"read": {"name": {"not_equals": "hidden"}}},
                        "fields": [{"name": "name", "type": "text"}]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(brands)).await;
    let shown = add(&site.admin, "brands", json!({"name": "shown"})).await;
    let hidden = add(&site.admin, "brands", json!({"name": "hidden"})).await;
    let also = add(&site.admin, "brands", json!({"name": "also"})).await;
    let things = json!({"slug": "things", "fields": [
        {"name": "title", "type": "text"},
        {"name": "brands", "type": "relationship", "relationTo": "brands", "hasMany": true}
    ]});
    ok(&site.admin, "POST", "/api/admin/collections", Some(things)).await;
    add(
        &site.admin,
        "things",
        json!({"title": "t", "brands": [shown, hidden, also]}),
    )
    .await;
    let viewer = site.as_role("viewer@example.com", "viewer").await;
    let rows = rows_of(&raw(&viewer, "/api/things/export?depth=1").await.text());
    let at = |name: &str| rows[0].iter().position(|h| h == name).unwrap();
    let ids: Vec<Value> = serde_json::from_str(&rows[1][at("brands")]).unwrap();
    let titles: Vec<Value> = serde_json::from_str(&rows[1][at("brands.title")]).unwrap();
    assert_eq!(ids.len(), titles.len(), "{ids:?} {titles:?}");
    assert_eq!(titles, [json!("shown"), Value::Null, json!("also")]);
}
