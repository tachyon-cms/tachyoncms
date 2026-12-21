mod common;

use axum::Router;
use common::{assert_problem, send};
use serde_json::json;
use sqlx::PgPool;
use time::format_description::well_known::Rfc3339;

async fn app(pool: PgPool) -> Router {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "items", "fields": [
        {"name": "title", "type": "text"},
        {"name": "price", "type": "number", "filterable": true},
        {"name": "live", "type": "boolean"}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201);
    for (title, price, live) in [("a", 1, true), ("b", 2, false), ("c", 3, true)] {
        let body = json!({"title": title, "price": price, "live": live}).to_string();
        assert_eq!(
            send(&app, "POST", "/api/items", Some(&body)).await.status,
            201
        );
    }
    app
}

fn titles(json: &serde_json::Value) -> Vec<&str> {
    json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["title"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filters_and_sorts(pool: PgPool) {
    let app = app(pool).await;
    let res = send(
        &app,
        "GET",
        "/api/items?where[live][equals]=true&sort=-price",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(titles(&res.json), ["c", "a"]);
    let res = send(
        &app,
        "GET",
        "/api/items?where[or][0][price][lt]=2&where[or][1][title][equals]=c&sort=title",
        None,
    )
    .await;
    assert_eq!(titles(&res.json), ["a", "c"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cursor_pagination(pool: PgPool) {
    let app = app(pool).await;
    let first = send(&app, "GET", "/api/items?sort=price&limit=2", None).await;
    assert_eq!(titles(&first.json), ["a", "b"]);
    assert_eq!(first.json["page"], 1);
    let cursor = first.json["nextCursor"].as_str().unwrap().to_owned();
    let second = send(
        &app,
        "GET",
        &format!("/api/items?sort=price&limit=2&after={cursor}"),
        None,
    )
    .await;
    assert_eq!(titles(&second.json), ["c"]);
    assert!(second.json.get("page").is_none());
    assert!(second.json.get("nextCursor").is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cursor_pages_past_a_string_in_a_number_field(pool: PgPool) {
    let app = app(pool.clone()).await;
    // Left over from before `price` was a number: c holds a string, b nothing. Both sort
    // after every number, c first as the newer.
    sqlx::query(
        "UPDATE documents SET published = CASE published->>'title'
             WHEN 'c' THEN published || '{\"price\": \"str\"}'
             ELSE published - 'price' END
         WHERE published->>'title' IN ('b', 'c')",
    )
    .execute(&pool)
    .await
    .unwrap();
    for sort in ["price", "-price"] {
        let mut seen = Vec::new();
        let mut uri = format!("/api/items?sort={sort}&limit=1");
        loop {
            let res = send(&app, "GET", &uri, None).await;
            assert_eq!(res.status, 200, "{uri}: {}", res.json);
            seen.extend(titles(&res.json).into_iter().map(str::to_owned));
            let Some(cursor) = res.json["nextCursor"].as_str() else {
                break;
            };
            uri = format!("/api/items?sort={sort}&limit=1&after={cursor}");
            assert!(seen.len() < 3, "{sort}: {seen:?}");
        }
        assert_eq!(seen, ["a", "c", "b"], "{sort}");
    }
    // A cursor is only for the sort it was made for, direction and all.
    let first = send(&app, "GET", "/api/items?sort=price&limit=1", None).await;
    let cursor = first.json["nextCursor"].as_str().unwrap();
    for (sort, ok) in [
        ("sort=price&", true),
        ("sort=-price&", false),
        ("sort=title&", false),
        ("", false),
    ] {
        let res = send(
            &app,
            "GET",
            &format!("/api/items?{sort}after={cursor}"),
            None,
        )
        .await;
        if ok {
            assert_eq!(res.status, 200, "{sort}: {}", res.json);
        } else {
            assert_problem(&res, 400);
            assert_eq!(
                res.json["detail"], "after doesn't match this sort; start again without it",
                "{sort}"
            );
        }
    }
    // A number cursor carries exact decimal text; text that isn't a decimal is refused, and
    // a token from before cursors recorded their sort still resumes from a JSON number.
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let id = "00000000-0000-0000-0000-000000000009";
    for (parts, status) in [
        (
            format!("\"12345678901234567890.123\", \"{id}\", \"price\""),
            200,
        ),
        (format!("\"1 OR 1\", \"{id}\", \"price\""), 400),
        (format!("\"12345678901234567890.123\", \"{id}\""), 400),
        (format!("2, \"{id}\""), 200),
        // More fraction digits than Postgres's numeric takes: never bound. (Too many before
        // the point makes a token longer than a URI may be.)
        (
            format!("\"1.{}\", \"{id}\", \"price\"", "5".repeat(16_384)),
            400,
        ),
    ] {
        let cursor = hex(&format!("[{parts}]"));
        let uri = format!("/api/items?sort=price&after={cursor}");
        let res = send(&app, "GET", &uri, None).await;
        assert_eq!(
            res.status,
            status,
            "{}: {}",
            &parts[..40.min(parts.len())],
            res.json
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn system_timestamps_filter_at_full_precision(pool: PgPool) {
    let app = app(pool).await;
    let doc = send(&app, "GET", "/api/items?where[title][equals]=b", None)
        .await
        .json["docs"][0]
        .clone();
    let id = doc["id"].as_str().unwrap();
    let ids = |json: &serde_json::Value| -> Vec<String> {
        json["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap().to_owned())
            .collect()
    };
    use time::format_description::well_known::Rfc3339;
    let rfc = |t: time::OffsetDateTime| t.format(&Rfc3339).unwrap();
    for target in ["createdAt", "updatedAt"] {
        let at = doc[target].as_str().unwrap();
        let t = time::OffsetDateTime::parse(at, &Rfc3339).unwrap();
        // Digits past the microsecond are accepted and dropped: Postgres can't hold them.
        let nanos = rfc(t.replace_nanosecond(t.nanosecond() + 999).unwrap());
        let west = rfc(t.to_offset(time::UtcOffset::from_hms(-7, 0, 0).unwrap()));
        let east = rfc(t.to_offset(time::UtcOffset::from_hms(5, 30, 0).unwrap()));
        // Whether each filter, given the same instant, finds the document.
        for (op, value, finds) in [
            ("equals", at.to_owned(), true),
            ("not_equals", at.to_owned(), false),
            ("gt", at.to_owned(), false),
            ("gte", at.to_owned(), true),
            ("lt", at.to_owned(), false),
            ("lte", at.to_owned(), true),
            ("in", format!("{at},2001-01-01T00:00:00Z"), true),
            ("not_in", at.to_owned(), false),
            ("equals", nanos, true),
            ("equals", west, true),
            ("equals", east.replace('+', "%2B"), true),
        ] {
            let res = send(
                &app,
                "GET",
                &format!("/api/items?where[{target}][{op}]={value}"),
                None,
            )
            .await;
            assert_eq!(res.status, 200, "{target} {op} {value}: {}", res.json);
            assert_eq!(
                ids(&res.json).iter().any(|d| d == id),
                finds,
                "{target} {op} {value}: {}",
                res.json
            );
        }
    }
    // A `+` left raw in a URL reads as a space; the 400 says how to send it if it came that way.
    for target in ["createdAt", "updatedAt"] {
        let qs = format!("where[{target}][gt]=2026-10-12T09:30:00+02:00");
        let res = send(&app, "GET", &format!("/api/items?{qs}"), None).await;
        assert_problem(&res, 400);
        assert_eq!(
            res.json["detail"],
            format!(
                "where[{target}][gt]: expected a date-time like 2026-10-12T09:30:00Z; if you sent this in a URL, a `+` there reads as a space, so write it as %2B"
            ),
            "{qs}"
        );
    }
    // A cursor on updatedAt carries the full value and pages without a gap or a repeat.
    let first = send(&app, "GET", "/api/items?sort=updatedAt&limit=2", None).await;
    assert_eq!(titles(&first.json), ["a", "b"]);
    let cursor = first.json["nextCursor"].as_str().unwrap().to_owned();
    let second = send(
        &app,
        "GET",
        &format!("/api/items?sort=updatedAt&limit=2&after={cursor}"),
        None,
    )
    .await;
    assert_eq!(second.status, 200, "{}", second.json);
    assert_eq!(titles(&second.json), ["c"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_parameters_are_400(pool: PgPool) {
    let app = app(pool).await;
    let number_cursor = {
        let first = send(&app, "GET", "/api/items?sort=price&limit=1", None).await;
        first.json["nextCursor"].as_str().unwrap().to_owned()
    };
    let cases: Vec<(String, &str)> = vec![
        (
            "where[price][gt]=abc".into(),
            "where[price][gt]: expected a number",
        ),
        (
            "where[live][equals]=yes".into(),
            "where[live][equals]: expected true or false",
        ),
        (
            "where[nope][equals]=1".into(),
            "where[nope][equals]: unknown field `nope`",
        ),
        (
            "sort=price,title".into(),
            "sort: sorting by more than one field isn't supported yet",
        ),
        (
            "wehre[price][gt]=1".into(),
            "unknown query parameter `wehre`",
        ),
        ("after=zz".into(), "after isn't a valid cursor"),
        (
            format!("sort=title&after={number_cursor}"),
            "after doesn't match this sort; start again without it",
        ),
        (
            format!("page=2&after={number_cursor}"),
            "use either page or after, not both",
        ),
        ("depth=6".into(), "depth must be between 0 and 5"),
        ("limit[x]=1".into(), "limit must be a single value"),
    ];
    for (qs, detail) in cases {
        let res = send(&app, "GET", &format!("/api/items?{qs}"), None).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail, "{qs}");
    }
    let one = send(&app, "GET", "/api/items?limit=1", None).await;
    let id = one.json["docs"][0]["id"].as_str().unwrap();
    assert_problem(
        &send(&app, "GET", &format!("/api/items/{id}?sort=price"), None).await,
        400,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn hostile_cursors_dates_and_nuls_are_400s(pool: PgPool) {
    use tachyon_core::query::{Cursor, Scalar};
    let app = app(pool).await;
    let garbage = Cursor {
        value: Some(Scalar::Text("garbage".into())),
        id: uuid::Uuid::nil(),
        sort: None,
    }
    .encode();
    for qs in [
        format!("sort=id&after={garbage}"),
        format!("sort=createdAt&after={garbage}"),
        "where[createdAt][gt]=9999-12-31T23:00:00-02:00".to_owned(),
        "where[title][equals]=a%00".to_owned(),
        "where[title][like]=a%00".to_owned(),
    ] {
        assert_problem(
            &send(&app, "GET", &format!("/api/items?{qs}"), None).await,
            400,
        );
    }

    let schema = r#"{"slug": "events", "fields": [{"name": "at", "type": "date"}]}"#;
    assert_eq!(
        send(&app, "POST", "/api/admin/collections", Some(schema))
            .await
            .status,
        201
    );
    let res = send(
        &app,
        "POST",
        "/api/events",
        Some(r#"{"at": "9999-12-31T23:00:00-02:00"}"#),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "at");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn near_pages_by_number_not_cursor(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "places", "fields": [{"name": "at", "type": "point"}]});
    assert_eq!(
        send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string())
        )
        .await
        .status,
        201
    );
    let cursor = tachyon_core::query::Cursor {
        value: None,
        id: uuid::Uuid::nil(),
        sort: None,
    }
    .encode();
    let res = send(
        &app,
        "GET",
        &format!("/api/places?where[at][near]=0,0&after={cursor}"),
        None,
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "results near a point are ordered by distance; page through them with page, not after"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn lists_say_whether_another_page_follows(pool: PgPool) {
    let app = app(pool).await;
    let first = send(&app, "GET", "/api/items?limit=2", None).await.json;
    assert_eq!(first["hasNextPage"], true);
    let last = send(&app, "GET", "/api/items?limit=2&page=2", None)
        .await
        .json;
    assert_eq!(last["hasNextPage"], false);
    let exact = send(&app, "GET", "/api/items?limit=3", None).await.json;
    assert_eq!(exact["hasNextPage"], false);
    assert!(
        exact.get("nextCursor").is_none(),
        "no cursor to an empty page"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn select_shapes_lists_and_single_reads(pool: PgPool) {
    let app = app(pool).await;
    let res = send(
        &app,
        "GET",
        "/api/items?select[title]=true&sort=title",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let first = &res.json["docs"][0];
    assert_eq!(first["title"], "a");
    let keys: Vec<&String> = first.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["id", "title"]);

    let id = first["id"].as_str().unwrap();
    let one = send(
        &app,
        "GET",
        &format!("/api/items/{id}?select[price]=false"),
        None,
    )
    .await;
    assert_eq!(one.status, 200, "{}", one.json);
    assert!(one.json.get("price").is_none());
    assert_eq!(one.json["title"], "a");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn select_skips_unselected_relationships(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"}
        ]}),
    ] {
        send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
    }
    let ann = send(&app, "POST", "/api/authors", Some(r#"{"name": "Ann"}"#)).await;
    let body = json!({"title": "Hi", "author": ann.json["id"]}).to_string();
    send(&app, "POST", "/api/posts", Some(&body)).await;

    let res = send(&app, "GET", "/api/posts?select[title]=true&depth=2", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(res.json["docs"][0].get("author").is_none());
    let res = send(&app, "GET", "/api/posts?select[author]=true", None).await;
    assert_eq!(
        res.json["docs"][0]["author"]["name"], "Ann",
        "a selected link still populates"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn select_on_globals(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "settings", "kind": "global", "fields": [
        {"name": "siteName", "type": "text"}, {"name": "tagline", "type": "text"}
    ]});
    send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    send(
        &app,
        "PATCH",
        "/api/globals/settings",
        Some(r#"{"siteName": "T", "tagline": "x"}"#),
    )
    .await;
    let res = send(
        &app,
        "GET",
        "/api/globals/settings?select[tagline]=true",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["tagline"], "x");
    assert!(res.json.get("siteName").is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_select_is_a_400_naming_the_parameter(pool: PgPool) {
    let app = app(pool).await;
    for (uri, detail) in [
        (
            "/api/items?select[nope]=true",
            "select[nope]: unknown field",
        ),
        (
            "/api/items?select[title]=true&select[price]=false",
            "select: use either true or false throughout, not both",
        ),
    ] {
        let res = send(&app, "GET", uri, None).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail);
    }
}

async fn linked(pool: PgPool) -> Router {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "authorName", "type": "text", "virtual": "author.name"},
            {"name": "links", "type": "array", "fields": [{"name": "url", "type": "url"}]}
        ]}),
    ] {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let ann = send(&app, "POST", "/api/authors", Some(r#"{"name": "Ann"}"#)).await;
    let bo = send(&app, "POST", "/api/authors", Some(r#"{"name": "Bo"}"#)).await;
    for (title, author, url) in [("a", &ann, "https://a.test"), ("b", &bo, "https://b.test")] {
        let body = json!({"title": title, "author": author.json["id"], "links": [{"url": url}]});
        send(&app, "POST", "/api/posts", Some(&body.to_string())).await;
    }
    app
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn where_reaches_through_relationships_and_into_lists(pool: PgPool) {
    let app = linked(pool).await;
    let res = send(
        &app,
        "GET",
        "/api/posts?where[author.name][equals]=Ann",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(titles(&res.json), ["a"]);
    let res = send(
        &app,
        "GET",
        "/api/posts?where[links.url][like]=b.test",
        None,
    )
    .await;
    assert_eq!(titles(&res.json), ["b"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtual_fields_can_be_filtered(pool: PgPool) {
    let app = linked(pool).await;
    let res = send(&app, "GET", "/api/posts?where[authorName][equals]=Bo", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(titles(&res.json), ["b"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_cross_paths_are_400s(pool: PgPool) {
    let app = linked(pool).await;
    for (uri, detail) in [
        (
            "/api/posts?where[author.nope][equals]=x",
            "where[author.nope][equals]: `author.nope`: authors has no field `nope`",
        ),
        (
            "/api/posts?sort=author.name",
            "sort: `author.name` goes through a relationship and can't be sorted yet",
        ),
        (
            "/api/posts?where[author.id][like]=a",
            "where[author.id][like]: like can't be used on this field",
        ),
    ] {
        let res = send(&app, "GET", uri, None).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail);
    }
}

/// `posts` with drafts: `ant` a draft, `bee` published, `cat` scheduled. `tags` without.
async fn states(pool: PgPool) -> Router {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "posts", "versions": {"drafts": true},
               "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "tags", "fields": [{"name": "title", "type": "text"}]}),
    ] {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    for title in ["ant", "bee", "cat"] {
        let body = json!({ "title": title }).to_string();
        let res = send(&app, "POST", "/api/posts", Some(&body)).await;
        assert_eq!(res.status, 201, "{}", res.json);
        let id = res.json["id"].as_str().unwrap().to_owned();
        let res = match title {
            "ant" => continue,
            "bee" => send(&app, "POST", &format!("/api/posts/{id}/publish"), None).await,
            _ => {
                let tomorrow = time::OffsetDateTime::now_utc() + time::Duration::days(1);
                let at = tomorrow.format(&Rfc3339).unwrap();
                let body = json!({ "publishAt": at }).to_string();
                let uri = format!("/api/posts/{id}/schedule");
                send(&app, "PUT", &uri, Some(&body)).await
            }
        };
        assert_eq!(res.status, 200, "{}", res.json);
    }
    app
}

async fn listed(app: &Router, query: &str) -> serde_json::Value {
    let res = send(
        app,
        "GET",
        &format!("/api/posts?draft=true&sort=title&{query}"),
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{query}: {}", res.json);
    res.json
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_filters_each_state(pool: PgPool) {
    let app = states(pool).await;
    for (state, title) in [("draft", "ant"), ("published", "bee"), ("scheduled", "cat")] {
        let json = listed(&app, &format!("where[_status][equals]={state}")).await;
        assert_eq!(titles(&json), [title], "{state}");
        assert_eq!(json["docs"][0]["status"], state);
    }
    let json = listed(&app, "where[_status][not_equals]=published").await;
    assert_eq!(titles(&json), ["ant", "cat"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_in_and_combined_with_and_or(pool: PgPool) {
    let app = states(pool).await;
    let json = listed(&app, "where[_status][in]=draft,published").await;
    assert_eq!(titles(&json), ["ant", "bee"]);
    let json = listed(
        &app,
        "where[_status][in]=draft,published&where[title][like]=a",
    )
    .await;
    assert_eq!(titles(&json), ["ant"]);
    let json = listed(
        &app,
        "where[and][0][_status][not_equals]=draft&where[and][1][title][like]=e",
    )
    .await;
    assert_eq!(titles(&json), ["bee"]);
    let json = listed(
        &app,
        "where[or][0][_status][equals]=scheduled&where[or][1][title][equals]=ant",
    )
    .await;
    assert_eq!(titles(&json), ["ant", "cat"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_counts_with_count_true(pool: PgPool) {
    let app = states(pool).await;
    for (query, total) in [
        ("where[_status][equals]=draft", 1),
        ("where[_status][in]=published,scheduled", 2),
        ("where[_status][not_equals]=scheduled", 2),
    ] {
        let json = listed(&app, &format!("{query}&limit=1&count=true")).await;
        assert_eq!(json["totalDocs"], total, "{query}: {json}");
        assert_eq!(json["docs"].as_array().unwrap().len(), 1, "{query}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_non_drafts_collection_refuses_status(pool: PgPool) {
    let app = states(pool).await;
    for uri in [
        "/api/tags?where[_status][equals]=published",
        "/api/tags?where[or][0][title][equals]=a&where[or][1][_status][in]=draft",
    ] {
        let res = send(&app, "GET", uri, None).await;
        assert_problem(&res, 400);
        assert_eq!(
            res.json["detail"], "`_status`: `tags` has no drafts",
            "{uri}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_status_value_or_operator_is_400(pool: PgPool) {
    let app = states(pool).await;
    for (query, detail) in [
        (
            "where[_status][equals]=live",
            "where[_status][equals]: `_status` is draft, published or scheduled",
        ),
        (
            "where[_status][in]=draft,live",
            "where[_status][in]: `_status` is draft, published or scheduled",
        ),
        (
            "where[_status][like]=dra",
            "where[_status][like]: `_status` takes equals, not_equals or in",
        ),
        (
            "where[_status][exists]=true",
            "where[_status][exists]: `_status` takes equals, not_equals or in",
        ),
        ("sort=_status", "sort: `_status` can't be sorted"),
    ] {
        let res = send(&app, "GET", &format!("/api/posts?draft=true&{query}"), None).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail, "{query}");
    }
}

/// A schema stored before `status` was reserved: its field holds the key in reads and
/// filters, and `_status` still reaches the document's state.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_legacy_status_field_still_filters_as_itself(pool: PgPool) {
    let collection = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO collections (id, tenant_id, slug, kind, schema)
         VALUES ($1, $2, 'posts', 'collection', $3)",
    )
    .bind(collection)
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "status", "type": "text"}
        ]}),
    )
    .execute(&pool)
    .await
    .unwrap();
    // Each field value names the other document's state.
    for (title, state, field) in [("d", "draft", "published"), ("p", "published", "draft")] {
        let data = json!({ "title": title, "status": field });
        sqlx::query(
            "INSERT INTO documents (id, tenant_id, collection_id, status, published, draft,
                                    published_at)
             VALUES ($1, $2, $3, $4, CASE WHEN $4 = 'published' THEN $5 END, $5,
                     CASE WHEN $4 = 'published' THEN now() END)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(collection)
        .bind(state)
        .bind(&data)
        .execute(&pool)
        .await
        .unwrap();
    }
    let app = common::admin_app(pool).await;
    let json = listed(&app, "where[status][equals]=published").await;
    assert_eq!(titles(&json), ["d"]);
    assert_eq!(json["docs"][0]["status"], "published", "the field's value");
    let json = listed(&app, "where[_status][equals]=published").await;
    assert_eq!(titles(&json), ["p"]);
    let json = listed(
        &app,
        "where[status][like]=raf&where[_status][equals]=published",
    )
    .await;
    assert_eq!(titles(&json), ["p"]);
}

/// Without `draft=true` only published copies are read, so `draft` and `scheduled` find
/// nothing: a document that isn't live yet has no published copy.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_reads_the_state_in_published_copies_too(pool: PgPool) {
    let app = states(pool).await;
    let res = send(&app, "GET", "/api/posts?where[_status][equals]=draft", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(titles(&res.json).is_empty(), "{}", res.json);
    let res = send(
        &app,
        "GET",
        "/api/posts?where[_status][in]=published,scheduled&sort=title",
        None,
    )
    .await;
    assert_eq!(titles(&res.json), ["bee"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_filters_the_trash_too(pool: PgPool) {
    let app = states(pool).await;
    let list = listed(&app, "").await;
    for doc in list["docs"].as_array().unwrap() {
        let uri = format!("/api/posts/{}", doc["id"].as_str().unwrap());
        assert_eq!(send(&app, "DELETE", &uri, None).await.status, 204);
    }
    let res = send(
        &app,
        "GET",
        "/api/posts/trash?where[_status][equals]=draft",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // The trash cancels what was scheduled, so `cat`, trashed last, is a draft there too.
    assert_eq!(titles(&res.json), ["cat", "ant"]);
}
