mod common;

use axum::Router;
use common::{assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::documents::MISSING_LINK;

async fn create(app: &Router, url: &str, body: Value) -> Value {
    let res = send(app, "POST", url, Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    res.json
}

async fn app(pool: PgPool) -> Router {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "authors", "fields": [
            {"name": "name", "type": "text"},
            {"name": "mentor", "type": "relationship", "relationTo": "authors"}
        ]}),
    )
    .await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true}
        ]}),
    )
    .await;
    app
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn populates_to_the_requested_depth(pool: PgPool) {
    let app = app(pool).await;
    let mentor = create(&app, "/api/authors", json!({"name": "Mo"})).await;
    let ann = create(
        &app,
        "/api/authors",
        json!({"name": "Ann", "mentor": mentor["id"]}),
    )
    .await;
    let post = create(
        &app,
        "/api/posts",
        json!({"title": "Hi", "author": ann["id"]}),
    )
    .await;
    let url = format!("/api/posts/{}", post["id"].as_str().unwrap());

    let d0 = send(&app, "GET", &format!("{url}?depth=0"), None)
        .await
        .json;
    assert_eq!(d0["author"], ann["id"]);
    let d1 = send(&app, "GET", &url, None).await.json;
    assert_eq!(d1["author"]["name"], "Ann");
    assert_eq!(
        d1["author"]["mentor"], mentor["id"],
        "depth 1 stops after one hop"
    );
    let d2 = send(&app, "GET", &format!("{url}?depth=2"), None)
        .await
        .json;
    assert_eq!(d2["author"]["mentor"]["name"], "Mo");

    let list = send(&app, "GET", "/api/posts", None).await.json;
    assert_eq!(list["docs"][0]["author"]["name"], "Ann");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn links_must_point_at_live_documents_of_the_right_collection(pool: PgPool) {
    let app = app(pool).await;
    let other_post = create(&app, "/api/posts", json!({"title": "x"})).await;
    for author in [
        other_post["id"].clone(),
        json!("0199d5c4-0000-7000-8000-000000000000"),
    ] {
        let body = json!({"title": "t", "author": author}).to_string();
        let res = send(&app, "POST", "/api/posts", Some(&body)).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], "author");
    }
    let me = create(&app, "/api/posts", json!({"title": "me"})).await;
    let url = format!("/api/posts/{}", me["id"].as_str().unwrap());
    let res = send(
        &app,
        "PATCH",
        &url,
        Some(&json!({"related": [me["id"]]}).to_string()),
    )
    .await;
    assert_eq!(
        res.status, 200,
        "a document may link to itself: {}",
        res.json
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn many_missing_links_are_refused_with_a_short_list(pool: PgPool) {
    let app = app(pool).await;
    let related: Vec<String> = (0..3_000)
        .map(|i| format!("0199d5c4-0000-7000-8000-{i:012x}"))
        .collect();
    let body = json!({"title": "t", "related": related}).to_string();
    let res = send(&app, "POST", "/api/posts", Some(&body)).await;
    assert_problem(&res, 422);
    let errors = res.json["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1001);
    assert_eq!(errors[0]["path"], "related.0");
    assert_eq!(
        errors[1000],
        json!({"path": "", "message": "and more errors, not listed"})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn linked_documents_are_protected_and_listed(pool: PgPool) {
    let app = app(pool).await;
    let ann = create(&app, "/api/authors", json!({"name": "Ann"})).await;
    let ann_url = format!("/api/authors/{}", ann["id"].as_str().unwrap());
    let post = create(
        &app,
        "/api/posts",
        json!({"title": "Hi", "author": ann["id"]}),
    )
    .await;

    let res = send(&app, "DELETE", &ann_url, None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "1 other document links to this one; remove that link first"
    );
    assert_eq!(res.json["code"], "linked", "{}", res.json);

    let refs = send(&app, "GET", &format!("{ann_url}/references"), None)
        .await
        .json;
    assert_eq!(
        refs["docs"],
        json!([{"collection": "posts", "id": post["id"], "path": "author", "copy": "published"}])
    );

    let post_url = format!("/api/posts/{}", post["id"].as_str().unwrap());
    assert_eq!(send(&app, "DELETE", &post_url, None).await.status, 204);
    assert_eq!(send(&app, "DELETE", &ann_url, None).await.status, 204);
}

/// References come a page at a time, as a list does: `limit` and `page`, newest first.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn references_come_a_page_at_a_time(pool: PgPool) {
    let app = app(pool).await;
    let ann = create(&app, "/api/authors", json!({"name": "Ann"})).await;
    let refs = format!("/api/authors/{}/references", ann["id"].as_str().unwrap());
    let mut posts = Vec::new();
    for i in 0..3 {
        let body = json!({"title": format!("p{i}"), "author": ann["id"]});
        posts.push(create(&app, "/api/posts", body).await["id"].clone());
    }
    posts.reverse();
    let page = |q: &str| {
        let uri = format!("{refs}{q}");
        let app = app.clone();
        async move { send(&app, "GET", &uri, None).await }
    };
    let ids = |v: &Value| -> Vec<Value> {
        v["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].clone())
            .collect()
    };
    let all = page("").await.json;
    assert_eq!(ids(&all), posts);
    assert_eq!(
        (&all["limit"], &all["page"], &all["hasNextPage"]),
        (&json!(10), &json!(1), &json!(false))
    );
    let first = page("?limit=2").await.json;
    assert_eq!(ids(&first), posts[..2]);
    assert_eq!(first["hasNextPage"], true);
    let second = page("?limit=2&page=2").await.json;
    assert_eq!(ids(&second), posts[2..]);
    assert_eq!(second["hasNextPage"], false);
    assert_eq!(page("?limit=100000").await.json["limit"], 100);
    for q in ["?limit=0", "?page=0", "?nope=1"] {
        assert_problem(&page(q).await, 400);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn polymorphic_links_store_populate_and_filter(pool: PgPool) {
    let app = app(pool).await;
    create(&app, "/api/admin/collections", json!({"slug": "menus", "fields": [
        {"name": "label", "type": "text"},
        {"name": "target", "type": "relationship", "relationTo": ["posts", "authors"]},
        {"name": "extras", "type": "relationship", "relationTo": ["posts", "authors"], "hasMany": true}
    ]}))
    .await;
    let ann = create(&app, "/api/authors", json!({"name": "Ann"})).await;
    let post = create(&app, "/api/posts", json!({"title": "Hi"})).await;
    let menu = create(
        &app,
        "/api/menus",
        json!({
            "label": "Top",
            "target": {"relationTo": "authors", "value": ann["id"]},
            "extras": [{"relationTo": "posts", "value": post["id"]}]
        }),
    )
    .await;
    assert_eq!(menu["target"]["relationTo"], "authors");
    assert_eq!(menu["target"]["value"]["name"], "Ann", "populated in place");
    assert_eq!(menu["extras"][0]["value"]["title"], "Hi");

    let wrong = send(
        &app,
        "POST",
        "/api/menus",
        Some(&json!({"target": {"relationTo": "posts", "value": ann["id"]}}).to_string()),
    )
    .await;
    assert_problem(&wrong, 422);
    assert_eq!(wrong.json["errors"][0]["path"], "target");

    let by_collection = send(
        &app,
        "GET",
        "/api/menus?where[target.relationTo][equals]=authors&depth=0",
        None,
    )
    .await
    .json;
    assert_eq!(by_collection["docs"][0]["target"]["value"], ann["id"]);
    let by_link = send(
        &app,
        "GET",
        &format!(
            "/api/menus?where[extras][contains]={}",
            post["id"].as_str().unwrap()
        ),
        None,
    )
    .await
    .json;
    assert_eq!(by_link["docs"][0]["label"], "Top");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_cannot_borrow_another_links_collection(pool: PgPool) {
    let app = app(pool).await;
    create(&app, "/api/admin/collections", json!({"slug": "menus", "fields": [
        {"name": "target", "type": "relationship", "relationTo": ["posts", "authors"]},
        {"name": "extras", "type": "relationship", "relationTo": ["posts", "authors"], "hasMany": true}
    ]}))
    .await;
    let ann = create(&app, "/api/authors", json!({"name": "Ann"})).await;
    // The first link is right; the second claims Ann is a post.
    let body = json!({
        "target": {"relationTo": "authors", "value": ann["id"]},
        "extras": [{"relationTo": "posts", "value": ann["id"]}]
    });
    let res = send(&app, "POST", "/api/menus", Some(&body.to_string())).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "extras.0");
}

async fn blog(pool: PgPool, default_populate: Option<serde_json::Value>) -> (Router, String) {
    let app = common::admin_app(pool).await;
    let mut authors = json!({"slug": "authors", "fields": [
        {"name": "name", "type": "text"}, {"name": "bio", "type": "textarea"}
    ]});
    if let Some(dp) = default_populate {
        authors["defaultPopulate"] = dp;
    }
    for schema in [
        authors,
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"}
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
    let ann = send(
        &app,
        "POST",
        "/api/authors",
        Some(r#"{"name": "Ann", "bio": "Writes"}"#),
    )
    .await;
    let body = json!({"title": "Hi", "author": ann.json["id"]}).to_string();
    let post = send(&app, "POST", "/api/posts", Some(&body)).await;
    (app, post.json["id"].as_str().unwrap().to_owned())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn populate_shapes_linked_documents_per_collection(pool: PgPool) {
    let (app, post) = blog(pool, None).await;
    let res = send(
        &app,
        "GET",
        &format!("/api/posts/{post}?populate[authors][name]=true"),
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let author = res.json["author"].as_object().unwrap();
    let keys: Vec<&String> = author.keys().collect();
    assert_eq!(keys, ["id", "name"]);
    let list = send(&app, "GET", "/api/posts?populate[authors][bio]=false", None).await;
    assert!(list.json["docs"][0]["author"].get("bio").is_none());
    assert_eq!(list.json["docs"][0]["author"]["name"], "Ann");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn default_populate_applies_when_no_populate_is_given(pool: PgPool) {
    let (app, post) = blog(pool, Some(json!({"name": true}))).await;
    let res = send(&app, "GET", &format!("/api/posts/{post}"), None).await;
    let keys: Vec<&String> = res.json["author"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["id", "name"]);
    let res = send(
        &app,
        "GET",
        &format!("/api/posts/{post}?populate[authors][bio]=true"),
        None,
    )
    .await;
    let keys: Vec<&String> = res.json["author"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["bio", "id"], "populate wins over defaultPopulate");
    let direct = send(&app, "GET", "/api/authors", None).await;
    assert_eq!(
        direct.json["docs"][0]["bio"], "Writes",
        "defaultPopulate only shapes populated copies"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_populate_is_a_400(pool: PgPool) {
    let (app, post) = blog(pool, None).await;
    for (q, detail) in [
        (
            "populate[nope][name]=true",
            "populate[nope]: no such collection",
        ),
        (
            "populate[authors][nope]=true",
            "populate[authors][nope]: unknown field",
        ),
        (
            "populate=authors",
            "populate: expected populate[collection][field]=true",
        ),
    ] {
        let res = send(&app, "GET", &format!("/api/posts/{post}?{q}"), None).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail, "{q}");
    }
}

async fn capped(pool: PgPool) -> (Router, String) {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "people", "fields": [
            {"name": "name", "type": "text"},
            {"name": "mentor", "type": "relationship", "relationTo": "people"}
        ]}),
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "people", "maxDepth": 1},
            {"name": "editor", "type": "relationship", "relationTo": "people"},
            {"name": "pinned", "type": "relationship", "relationTo": "people", "maxDepth": 0}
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
    let bo = send(&app, "POST", "/api/people", Some(r#"{"name": "Bo"}"#)).await;
    let ann = send(
        &app,
        "POST",
        "/api/people",
        Some(&json!({"name": "Ann", "mentor": bo.json["id"]}).to_string()),
    )
    .await;
    let body = json!({"title": "Hi", "author": ann.json["id"], "editor": ann.json["id"], "pinned": ann.json["id"]});
    let post = send(&app, "POST", "/api/posts", Some(&body.to_string())).await;
    (app, post.json["id"].as_str().unwrap().to_owned())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn max_depth_caps_population_per_field(pool: PgPool) {
    let (app, post) = capped(pool).await;
    let res = send(&app, "GET", &format!("/api/posts/{post}?depth=2"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(
        res.json["pinned"].is_string(),
        "maxDepth 0 never populates: {}",
        res.json
    );
    assert_eq!(res.json["author"]["name"], "Ann");
    assert!(
        res.json["author"]["mentor"].is_string(),
        "maxDepth 1 stops after one level"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_same_document_through_two_fields_gets_each_fields_depth(pool: PgPool) {
    let (app, post) = capped(pool).await;
    let res = send(&app, "GET", &format!("/api/posts/{post}?depth=2"), None).await;
    assert!(res.json["author"]["mentor"].is_string());
    assert_eq!(
        res.json["editor"]["mentor"]["name"], "Bo",
        "no cap: full depth"
    );
}

async fn with_virtuals(pool: PgPool) -> (Router, Value) {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "authors", "fields": [
            {"name": "name", "type": "text"},
            {"name": "profile", "type": "group", "fields": [{"name": "city", "type": "text"}]}
        ]}),
        json!({"slug": "guests", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "authorName", "type": "text", "virtual": "author.name"},
            {"name": "authorCity", "type": "text", "virtual": "author.profile.city"},
            {"name": "people", "type": "relationship", "relationTo": ["authors", "guests"], "hasMany": true},
            {"name": "peopleNames", "type": "text", "virtual": "people.name"}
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
    let ann = send(
        &app,
        "POST",
        "/api/authors",
        Some(r#"{"name": "Ann", "profile": {"city": "Leeds"}}"#),
    )
    .await;
    let gus = send(&app, "POST", "/api/guests", Some(r#"{"name": "Gus"}"#)).await;
    let body = json!({
        "title": "Hi",
        "author": ann.json["id"],
        "people": [
            {"relationTo": "authors", "value": ann.json["id"]},
            {"relationTo": "guests", "value": gus.json["id"]}
        ]
    });
    let post = send(&app, "POST", "/api/posts", Some(&body.to_string())).await;
    assert_eq!(post.status, 201, "{}", post.json);
    (app, post.json)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtual_fields_read_through_links(pool: PgPool) {
    let (app, created) = with_virtuals(pool).await;
    assert_eq!(
        created["authorName"], "Ann",
        "write responses show virtuals too"
    );
    let id = created["id"].as_str().unwrap();
    for depth in [0, 1] {
        let res = send(&app, "GET", &format!("/api/posts/{id}?depth={depth}"), None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert_eq!(res.json["authorName"], "Ann");
        assert_eq!(res.json["authorCity"], "Leeds");
        assert_eq!(res.json["peopleNames"], json!(["Ann", "Gus"]));
    }
    let list = send(&app, "GET", "/api/posts", None).await;
    assert_eq!(list.json["docs"][0]["authorName"], "Ann");

    // No link: no value.
    let bare = send(&app, "POST", "/api/posts", Some(r#"{"title": "Alone"}"#)).await;
    assert!(bare.json.get("authorName").is_none(), "{}", bare.json);
    assert!(bare.json.get("peopleNames").is_none(), "{}", bare.json);

    let refused = send(
        &app,
        "PATCH",
        &format!("/api/posts/{id}"),
        Some(r#"{"authorName": "x"}"#),
    )
    .await;
    assert_problem(&refused, 422);
    assert_eq!(refused.json["errors"][0]["path"], "authorName");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtual_fields_in_populated_documents(pool: PgPool) {
    let (app, created) = with_virtuals(pool).await;
    let schema = json!({"slug": "lists", "fields": [
        {"name": "post", "type": "relationship", "relationTo": "posts"}
    ]});
    send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    let list = send(
        &app,
        "POST",
        "/api/lists",
        Some(&json!({"post": created["id"]}).to_string()),
    )
    .await;
    let id = list.json["id"].as_str().unwrap();
    let res = send(&app, "GET", &format!("/api/lists/{id}"), None).await;
    assert_eq!(res.json["post"]["authorName"], "Ann", "{}", res.json);
    let shaped = send(
        &app,
        "GET",
        &format!("/api/lists/{id}?populate[posts][authorName]=true"),
        None,
    )
    .await;
    let keys: Vec<&String> = shaped.json["post"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["authorName", "id"], "{}", shaped.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn select_picks_virtual_fields(pool: PgPool) {
    let (app, created) = with_virtuals(pool).await;
    let id = created["id"].as_str().unwrap();
    let res = send(
        &app,
        "GET",
        &format!("/api/posts/{id}?select[authorName]=true"),
        None,
    )
    .await;
    let keys: Vec<&String> = res.json.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["authorName", "id"]);
    let res = send(
        &app,
        "GET",
        &format!("/api/posts/{id}?select[authorName]=false"),
        None,
    )
    .await;
    assert!(res.json.get("authorName").is_none());
    assert_eq!(res.json["authorCity"], "Leeds");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtual_targets_must_have_the_field(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let authors = json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]});
    send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&authors.to_string()),
    )
    .await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "v", "type": "text", "virtual": "author.nope"}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&posts.to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "field `v`: authors has no field `nope` to read"
    );

    let ok = json!({"slug": "posts", "fields": [
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]});
    send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&ok.to_string()),
    )
    .await;
    let change = json!({"schema": posts});
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&change.to_string()),
    )
    .await;
    assert_problem(&res, 422);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtuals_skip_deleted_documents_and_fill_inside_groups(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    for schema in [
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "people", "type": "relationship", "relationTo": "authors", "hasMany": true},
            {"name": "meta", "type": "group", "fields": [
                {"name": "by", "type": "text", "virtual": "author.name"}
            ]},
            {"name": "names", "type": "text", "virtual": "people.name"}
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
    let body = json!({"author": ann.json["id"], "people": [ann.json["id"], bo.json["id"]]});
    let post = send(&app, "POST", "/api/posts", Some(&body.to_string())).await;
    assert_eq!(
        post.json["meta"]["by"], "Ann",
        "a virtual inside a group: {}",
        post.json
    );

    // Deleted behind the API's back (deleting through it is refused while linked).
    sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1")
        .bind(uuid::Uuid::parse_str(ann.json["id"].as_str().unwrap()).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let id = post.json["id"].as_str().unwrap();
    let res = send(&app, "GET", &format!("/api/posts/{id}"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(
        res.json.get("meta").and_then(|m| m.get("by")).is_none(),
        "{}",
        res.json
    );
    assert_eq!(res.json["names"], json!(["Bo"]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn populate_without_fields_names_the_collection(pool: PgPool) {
    let (app, post) = blog(pool, None).await;
    let res = send(
        &app,
        "GET",
        &format!("/api/posts/{post}?populate[authors]=true"),
        None,
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "populate[authors]: expected populate[authors][field]=true"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_document_read_at_depth_saves_back_unchanged(pool: PgPool) {
    let admin = app(pool.clone()).await;
    // Editors read secrets; a viewer can't, so one is a link they hold only as an ID.
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "secrets", "access": {"read": {"role": "editor"}}, "fields": [
            {"name": "title", "type": "text"}
        ]}),
    )
    .await;
    let mine = json!({"role": ["admin", "viewer"]});
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "pages", "access": {"create": mine, "update": mine}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "links", "type": "relationship", "relationTo": ["authors", "secrets"], "hasMany": true},
            {"name": "body", "type": "richText", "relationTo": ["authors"]}
        ]}),
    )
    .await;
    let ann = create(&admin, "/api/authors", json!({"name": "Ann"})).await;
    let bo = create(&admin, "/api/authors", json!({"name": "Bo"})).await;
    let secret = create(&admin, "/api/secrets", json!({"title": "S"})).await;
    let other = create(&admin, "/api/secrets", json!({"title": "T"})).await;
    let (ann, bo) = (ann["id"].as_str().unwrap(), bo["id"].as_str().unwrap());
    let secret = secret["id"].as_str().unwrap();
    let page = create(
        &admin,
        "/api/pages",
        json!({
            "title": "Hi",
            "author": ann,
            "links": [{"relationTo": "authors", "value": bo}, {"relationTo": "secrets", "value": secret}],
            "body": {"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "by", "marks": [
                    {"type": "link", "attrs": {"doc": {"relationTo": "authors", "value": ann}}}
                ]}]},
                {"type": "relationship", "attrs": {"relationTo": "authors", "value": bo}}
            ]}
        }),
    )
    .await;
    let url = format!("/api/pages/{}", page["id"].as_str().unwrap());
    let viewer = common::app_as(&pool, "viewer@example.com", "viewer").await;
    let stored = send(&admin, "GET", &format!("{url}?depth=0"), None)
        .await
        .json;

    // Read at the default depth, then sent straight back.
    let read = send(&viewer, "GET", &url, None).await.json;
    assert_eq!(read["author"]["name"], "Ann", "populated: {read}");
    assert_eq!(read["links"][0]["value"]["name"], "Bo");
    assert_eq!(
        read["links"][1]["value"], secret,
        "a hidden link stays an ID"
    );
    let content = &read["body"]["content"];
    assert_eq!(
        content[0]["content"][0]["marks"][0]["attrs"]["doc"]["value"]["name"],
        "Ann"
    );
    assert_eq!(content[1]["attrs"]["value"]["name"], "Bo");
    let res = send(&viewer, "PATCH", &url, Some(&read.to_string())).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // Each link is stored as the bare ID it was.
    let saved = send(&admin, "GET", &format!("{url}?depth=0"), None)
        .await
        .json;
    for key in ["author", "links", "body"] {
        assert_eq!(saved[key], stored[key], "{key}");
    }

    // A link to a document the viewer can't read is refused as one to no document, whether
    // it's sent as an ID or as a document holding it.
    let missing = "0199d5c4-0000-7000-8000-00000000dead";
    let other = other["id"].as_str().unwrap();
    let mut refusals = Vec::new();
    for target in [
        json!(other),
        json!({"id": other, "title": "T"}),
        json!(missing),
        json!({"id": missing}),
    ] {
        let body = json!({"links": [{"relationTo": "secrets", "value": target}]});
        let res = send(&viewer, "PATCH", &url, Some(&body.to_string())).await;
        assert_problem(&res, 422);
        refusals.push(res.json["errors"].clone());
    }
    assert!(refusals.windows(2).all(|w| w[0] == w[1]), "{refusals:?}");
    assert_eq!(refusals[0][0]["path"], "links.0", "{refusals:?}");

    // An object with no document ID is a 422 where it sits.
    for (body, path) in [
        (json!({"author": {"name": "Ann"}}), "author"),
        (
            json!({"links": [{"relationTo": "authors", "value": {"id": "nope"}}]}),
            "links",
        ),
    ] {
        let res = send(&viewer, "PATCH", &url, Some(&body.to_string())).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], path, "{}", res.json);
    }
}

/// `tags` and `topics`, each with a `state` and readable by admins only, and `posts`
/// whose `tags` takes one or two live tags and whose `about` takes live tags or topics.
async fn filtered(app: &Router, drafts: bool) {
    let live = json!({"state": {"equals": "live"}});
    for slug in ["tags", "topics"] {
        create(
            app,
            "/api/admin/collections",
            json!({"slug": slug, "access": {"read": {"role": ["admin"]}},
                   "fields": [{"name": "state", "type": "text"}]}),
        )
        .await;
    }
    let mut posts = json!({"slug": "posts", "access": {"read": true}, "fields": [
        {"name": "title", "type": "text"},
        {"name": "tags", "type": "relationship", "relationTo": "tags", "hasMany": true,
         "minRows": 1, "maxRows": 2, "filterOptions": live},
        {"name": "about", "type": "relationship", "relationTo": ["tags", "topics"],
         "hasMany": true, "filterOptions": live}
    ]});
    if drafts {
        posts["versions"] = json!({"drafts": true});
    }
    create(app, "/api/admin/collections", posts).await;
}

fn errors(res: &common::Res) -> Vec<(String, String)> {
    res.json["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = |k: &str| e[k].as_str().unwrap().to_owned();
            (s("path"), s("message"))
        })
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn relationship_row_limits_and_filter_options_bind_writes(pool: PgPool) {
    let app = common::admin_app(pool).await;
    // minRows and maxRows need hasMany, and filterOptions must fit the target's fields.
    for (field, message) in [
        (
            json!({"name": "t", "type": "relationship", "relationTo": "posts", "maxRows": 2}),
            "minRows and maxRows only apply with hasMany",
        ),
        (
            json!({"name": "t", "type": "relationship", "relationTo": "posts", "hasMany": true,
                   "minRows": 2, "maxRows": 1}),
            "minRows is greater than maxRows",
        ),
    ] {
        let body = json!({"slug": "posts", "fields": [field]}).to_string();
        let res = send(&app, "POST", "/api/admin/collections", Some(&body)).await;
        assert_problem(&res, 422);
        assert!(res.json.to_string().contains(message), "{}", res.json);
    }
    let typo = json!({"slug": "posts", "fields": [
        {"name": "t", "type": "relationship", "relationTo": "posts",
         "filterOptions": {"titel": {"equals": "x"}}}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&typo.to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["path"], "fields.0.filterOptions",
        "{}",
        res.json
    );

    filtered(&app, false).await;
    let saved = send(&app, "GET", "/api/admin/collections/posts", None)
        .await
        .json;
    let tags = &saved["schema"]["fields"][1];
    assert_eq!(
        (tags["minRows"].clone(), tags["maxRows"].clone()),
        (json!(1), json!(2))
    );
    assert_eq!(tags["filterOptions"], json!({"state": {"equals": "live"}}));

    let tag = |status: &'static str| {
        let app = app.clone();
        async move { create(&app, "/api/tags", json!({"state": status})).await["id"].clone() }
    };
    let (a, b, c, off) = (
        tag("live").await,
        tag("live").await,
        tag("live").await,
        tag("off").await,
    );
    let topic = create(&app, "/api/topics", json!({"state": "off"})).await["id"].clone();
    let post = |body: Value| {
        let app = app.clone();
        async move { send(&app, "POST", "/api/posts", Some(&body.to_string())).await }
    };
    let missing = |path: &str| vec![(path.to_owned(), MISSING_LINK.to_owned())];

    let res = post(json!({"tags": [a, b, c]})).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res)[0].0, "tags", "{}", res.json);
    assert!(errors(&res)[0].1.contains("at most 2"), "{}", res.json);
    let res = post(json!({"tags": [a, off]})).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("tags.1"));
    // Each target of a polymorphic field.
    let res = post(json!({"tags": [a], "about": [
        {"relationTo": "tags", "value": b},
        {"relationTo": "topics", "value": topic}
    ]}))
    .await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("about.1"));
    let res = post(json!({"tags": [a, b], "about": [{"relationTo": "tags", "value": c}]})).await;
    assert_eq!(res.status, 201, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn relationship_min_rows_counts_the_links(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true,
             "minRows": 2}
        ]}),
    )
    .await;
    let one = create(&app, "/api/posts", json!({})).await["id"].clone();
    let res = send(
        &app,
        "POST",
        "/api/posts",
        Some(&json!({"related": [one]}).to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res)[0].0, "related", "{}", res.json);
    assert!(errors(&res)[0].1.contains("at least 2"), "{}", res.json);
    create(&app, "/api/posts", json!({"related": [one, one]})).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn relationship_filter_options_skip_links_the_caller_cant_read(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    filtered(&app, false).await;
    let tag = create(&app, "/api/tags", json!({"state": "live"})).await["id"].clone();
    let post = create(&app, "/api/posts", json!({"tags": [tag]})).await;
    let url = format!("/api/posts/{}", post["id"].as_str().unwrap());
    let tag_url = format!("/api/tags/{}", tag.as_str().unwrap());
    let res = send(&app, "PATCH", &tag_url, Some(r#"{"state": "off"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);

    // The editor can't read tags, so checking the stored link would tell them about it.
    let editor = common::app_as(&pool, "editor@example.com", "editor").await;
    let flat = send(&editor, "GET", &format!("{url}?depth=0"), None)
        .await
        .json;
    let body = json!({"title": "Edited", "tags": flat["tags"]}).to_string();
    let res = send(&editor, "PATCH", &url, Some(&body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // The admin can, and the tag no longer fits.
    let res = send(&app, "PATCH", &url, Some(&body)).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), vec![("tags.0".into(), MISSING_LINK.into())]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publishing_checks_relationship_filter_options(pool: PgPool) {
    let app = common::admin_app(pool).await;
    filtered(&app, true).await;
    let tag = create(&app, "/api/tags", json!({"state": "live"})).await["id"].clone();
    let post = create(&app, "/api/posts", json!({"tags": [tag]})).await;
    assert_eq!(post["status"], "draft");
    let tag_url = format!("/api/tags/{}", tag.as_str().unwrap());
    let res = send(&app, "PATCH", &tag_url, Some(r#"{"state": "off"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let publish = format!("/api/posts/{}/publish", post["id"].as_str().unwrap());
    let res = send(&app, "POST", &publish, None).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), vec![("tags.0".into(), MISSING_LINK.into())]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn tightening_relationship_rows_previews_and_needs_confirmation(pool: PgPool) {
    let app = app(pool).await;
    let one = create(&app, "/api/posts", json!({"title": "One"})).await["id"].clone();
    let two = create(&app, "/api/posts", json!({"title": "Two"})).await["id"].clone();
    create(
        &app,
        "/api/posts",
        json!({"title": "Three", "related": [one, two]}),
    )
    .await;
    let fields = json!([
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true,
         "maxRows": 1}
    ]);
    let body = |confirm: bool| {
        json!({"schema": {"slug": "posts", "fields": fields}, "confirm": confirm}).to_string()
    };
    let res = send(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        Some(&body(false)),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["invalid"], 1, "{}", res.json);
    assert_eq!(
        res.json["examples"][0]["errors"][0]["path"], "related",
        "{}",
        res.json
    );
    assert_eq!(res.json["needsConfirmation"], true);
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&body(false)),
    )
    .await;
    assert_problem(&res, 409);
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&body(true)),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let saved = send(&app, "GET", "/api/admin/collections/posts", None)
        .await
        .json;
    assert_eq!(saved["schema"]["fields"][2]["maxRows"], 1);
}

async fn put_schema(app: &Router, slug: &str, schema: Value, confirm: bool) -> common::Res {
    let body = json!({"schema": schema, "confirm": confirm}).to_string();
    let url = format!("/api/admin/collections/{slug}");
    send(app, "PUT", &url, Some(&body)).await
}

/// The users schema as stored, with `fields` added.
async fn users_with(app: &Router, fields: Value) {
    let mut users = send(app, "GET", "/api/admin/collections/users", None)
        .await
        .json["schema"]
        .clone();
    let list = users["fields"].as_array_mut().unwrap();
    list.extend(fields.as_array().unwrap().iter().cloned());
    let res = put_schema(app, "users", users, false).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

async fn key(app: &Router, pool: &PgPool, scopes: Value) -> Router {
    let body = json!({"name": "k", "scopes": scopes}).to_string();
    let res = send(app, "POST", "/api/auth/keys", Some(&body)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    common::with_key(anon, res.json["key"].as_str().unwrap())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_that_cant_read_users_still_meets_a_filter_on_them(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    users_with(&app, json!([{"name": "team", "type": "text"}])).await;
    let reviewer = json!({"name": "reviewer", "type": "relationship", "relationTo": "users",
                          "filterOptions": {"team": {"equals": "legal"}}});
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "reviews", "fields": [reviewer]}),
    )
    .await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "notes", "versions": {"drafts": true}, "fields": [reviewer]}),
    )
    .await;
    let team = |email: &'static str, team: &'static str| {
        let (app, pool) = (app.clone(), pool.clone());
        async move {
            let id = common::add_user(&pool, email, "viewer").await;
            let body = json!({"team": team}).to_string();
            let res = send(&app, "PATCH", &format!("/api/users/{id}"), Some(&body)).await;
            assert_eq!(res.status, 200, "{}", res.json);
            id
        }
    };
    let sales = team("sam@example.com", "sales").await;
    let legal = team("lee@example.com", "legal").await;
    let k = key(
        &app,
        &pool,
        json!(["reviews:read", "reviews:write", "notes:read", "notes:write"]),
    )
    .await;
    for slug in ["reviews", "notes"] {
        let url = format!("/api/{slug}");
        let res = send(
            &k,
            "POST",
            &url,
            Some(&json!({"reviewer": sales}).to_string()),
        )
        .await;
        assert_problem(&res, 422);
        assert_eq!(
            errors(&res),
            vec![("reviewer".into(), MISSING_LINK.into())],
            "{slug}"
        );
        let res = send(
            &k,
            "POST",
            &url,
            Some(&json!({"reviewer": legal}).to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{slug}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn profile_links_are_checked_on_every_account_write(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    filtered(&app, false).await;
    users_with(
        &app,
        json!([{"name": "fav", "type": "relationship", "relationTo": "tags",
                "filterOptions": {"state": {"equals": "live"}}}]),
    )
    .await;
    let tag = |state: &'static str| {
        let app = app.clone();
        async move { create(&app, "/api/tags", json!({"state": state})).await["id"].clone() }
    };
    let (live, other, off) = (tag("live").await, tag("live").await, tag("off").await);
    let account = |email: &str, fav: &Value| {
        json!({"email": email, "name": "U", "password": common::PASSWORD, "fav": fav}).to_string()
    };
    let gone = json!("0199d5c4-0000-7000-8000-00000000000a");
    for (i, fav) in [&off, &gone].into_iter().enumerate() {
        let body = account(&format!("u{i}@example.com"), fav);
        let res = send(&app, "POST", "/api/users", Some(&body)).await;
        assert_problem(&res, 422);
        assert_eq!(errors(&res), vec![("fav".into(), MISSING_LINK.into())]);
    }
    let body = account("ok@example.com", &live);
    let res = send(&app, "POST", "/api/users", Some(&body)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let me = format!("/api/users/{}", res.json["id"].as_str().unwrap());

    // A change of profile, by an Admin or by its owner.
    let res = send(&app, "PATCH", &me, Some(&json!({"fav": off}).to_string())).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), vec![("fav".into(), MISSING_LINK.into())]);
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let own = common::signed_in(anon, "ok@example.com").await;
    // A viewer can't read tags, so even a live one is missing to them.
    let res = send(&own, "PATCH", &me, Some(&json!({"fav": other}).to_string())).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), vec![("fav".into(), MISSING_LINK.into())]);
}

/// `tags` with a `state`, and `posts` whose `tag` takes any tag, with one post linking an
/// `off` tag; and the posts schema with `filter` on `tag`.
async fn linked_off(app: &Router) -> Value {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "tags", "fields": [{"name": "state", "type": "text"}]}),
    )
    .await;
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags"}
        ]}),
    )
    .await;
    let off = create(app, "/api/tags", json!({"state": "off"})).await["id"].clone();
    let live = create(app, "/api/tags", json!({"state": "live"})).await["id"].clone();
    create(app, "/api/posts", json!({"tag": off})).await;
    create(app, "/api/posts", json!({"tag": live})).await;
    json!({"slug": "posts", "fields": [
        {"name": "tag", "type": "relationship", "relationTo": "tags",
         "filterOptions": {"state": {"equals": "live"}}}
    ]})
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_filter_over_stored_links_that_dont_fit_needs_confirmation(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = linked_off(&app).await;
    let body = json!({"schema": schema}).to_string();
    let res = send(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        Some(&body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        (res.json["documents"].clone(), res.json["invalid"].clone()),
        (json!(2), json!(1))
    );
    assert_eq!(
        res.json["examples"][0]["errors"],
        json!([{"path": "tag", "message": MISSING_LINK}])
    );
    assert_eq!(res.json["needsConfirmation"], true);
    assert_problem(&put_schema(&app, "posts", schema.clone(), false).await, 409);
    let res = put_schema(&app, "posts", schema, true).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filter_can_lose_no_field_it_names(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = linked_off(&app).await;
    assert_eq!(put_schema(&app, "posts", schema, true).await.status, 200);
    let renamed = json!({"schema": {"slug": "tags", "fields": [{"name": "phase", "type": "text"}]},
                         "renames": {"state": "phase"}, "confirm": true});
    let dropped = json!({"schema": {"slug": "tags", "fields": []}, "confirm": true});
    for body in [renamed, dropped] {
        let res = send(
            &app,
            "PUT",
            "/api/admin/collections/tags",
            Some(&body.to_string()),
        )
        .await;
        assert_problem(&res, 422);
        let message = res.json["errors"][0]["message"].as_str().unwrap();
        assert!(
            message.contains("this change would break posts")
                && message.contains("fields.tag.filterOptions"),
            "{}",
            res.json
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filtered_relationships_in_drafts_versions_groups_lists_and_globals(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "tags", "fields": [{"name": "state", "type": "text"}]}),
    )
    .await;
    let live = json!({"state": {"equals": "live"}});
    let tag = json!({"name": "tag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": live});
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            tag,
            {"name": "g", "type": "group", "fields": [tag]},
            {"name": "rows", "type": "array", "fields": [tag]}
        ]}),
    )
    .await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "site", "kind": "global", "fields": [tag]}),
    )
    .await;
    let new_tag = |state: &'static str| {
        let app = app.clone();
        async move { create(&app, "/api/tags", json!({"state": state})).await["id"].clone() }
    };
    let (a, b, off) = (
        new_tag("live").await,
        new_tag("live").await,
        new_tag("off").await,
    );
    let missing = |path: &str| vec![(path.to_owned(), MISSING_LINK.to_owned())];

    let post = create(
        &app,
        "/api/posts",
        json!({"tag": a, "g": {"tag": a}, "rows": [{"tag": a}]}),
    )
    .await;
    let url = format!("/api/posts/{}", post["id"].as_str().unwrap());
    let send_json = |method: &'static str, url: String, body: Value| {
        let app = app.clone();
        async move { send(&app, method, &url, Some(&body.to_string())).await }
    };
    let res = send_json("POST", format!("{url}/publish"), json!({})).await;
    assert_eq!(res.status, 200, "{}", res.json);

    // Nested in a group and in a list row.
    let res = send_json("PATCH", url.clone(), json!({"g": {"tag": off}})).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("g.tag"));
    let res = send_json(
        "PATCH",
        url.clone(),
        json!({"rows": [{"tag": a}, {"tag": off}]}),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("rows.1.tag"));
    // A draft save: a new post on a drafts collection is a draft, and a PATCH writes the draft.
    let res = send_json("POST", "/api/posts".into(), json!({"tag": off})).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("tag"));

    // A version linking `a` restored once `a` no longer fits.
    let res = send_json(
        "PATCH",
        url.clone(),
        json!({"tag": b, "g": {"tag": b}, "rows": []}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send_json(
        "PATCH",
        format!("/api/tags/{}", a.as_str().unwrap()),
        json!({"state": "off"}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // A write that doesn't send a field leaves its stored links unchecked.
    let res = send_json("PATCH", url.clone(), json!({"title": "Hi"})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let versions = send(&app, "GET", &format!("{url}/versions"), None)
        .await
        .json;
    let first = versions["docs"].as_array().unwrap().last().unwrap()["id"].clone();
    let restore = format!("{url}/versions/{}/restore", first.as_str().unwrap());
    let res = send_json("POST", restore, json!({})).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "tag", "{}", res.json);

    // A global.
    let res = send_json("PATCH", "/api/globals/site".into(), json!({"tag": off})).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), missing("tag"));
    let res = send_json("PATCH", "/api/globals/site".into(), json!({"tag": b})).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

/// What a filter tests is the schema's to choose, as a join's `where` is, so it may test a
/// field the person linking can't read; whether the link is accepted then says whether it
/// matched.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filter_may_test_a_field_the_caller_cant_read(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "tags", "access": {"read": true}, "fields": [
            {"name": "secret", "type": "text", "access": {"read": {"role": ["admin"]}}}
        ]}),
    )
    .await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags",
             "filterOptions": {"secret": {"equals": "yes"}}}
        ]}),
    )
    .await;
    let yes = create(&app, "/api/tags", json!({"secret": "yes"})).await["id"].clone();
    let no = create(&app, "/api/tags", json!({"secret": "no"})).await["id"].clone();
    let editor = common::app_as(&pool, "ed@example.com", "editor").await;
    let res = send(
        &editor,
        "POST",
        "/api/posts",
        Some(&json!({"tag": no}).to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), vec![("tag".into(), MISSING_LINK.into())]);
    let res = send(
        &editor,
        "POST",
        "/api/posts",
        Some(&json!({"tag": yes}).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn renaming_a_field_and_the_filter_naming_it_together_needs_no_confirmation(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let posts = |name: &str| {
        json!({"slug": "posts", "fields": [
            {"name": name, "type": "text"},
            {"name": "related", "type": "relationship", "relationTo": "posts",
             "filterOptions": {name: {"equals": "Live"}}}
        ]})
    };
    create(&app, "/api/admin/collections", posts("title")).await;
    let live = create(&app, "/api/posts", json!({"title": "Live"})).await["id"].clone();
    create(&app, "/api/posts", json!({"title": "Two", "related": live})).await;
    let body = json!({"schema": posts("heading"), "renames": {"title": "heading"}});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["invalid"], 0, "{}", res.json);
    assert_eq!(res.json["needsConfirmation"], false, "{}", res.json);
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_filter_counts_each_misfit_link_where_it_sits(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    for slug in ["tags", "topics"] {
        create(
            &app,
            "/api/admin/collections",
            json!({"slug": slug, "fields": [{"name": "state", "type": "text"}]}),
        )
        .await;
    }
    let posts = |filter: Value| {
        let tag = json!({"name": "tag", "type": "relationship", "relationTo": "tags",
                         "filterOptions": filter});
        json!({"slug": "posts", "fields": [
            {"name": "about", "type": "relationship", "relationTo": ["tags", "topics"],
             "hasMany": true, "filterOptions": filter},
            {"name": "g", "type": "group", "fields": [tag]},
            {"name": "rows", "type": "array", "fields": [tag]}
        ]})
    };
    create(&app, "/api/admin/collections", posts(Value::Null)).await;
    let doc = |slug: &'static str, state: &'static str| {
        let app = app.clone();
        async move { create(&app, &format!("/api/{slug}"), json!({"state": state})).await["id"].clone() }
    };
    let (tag, topic) = (doc("tags", "live").await, doc("topics", "off").await);
    let (off, gone) = (doc("tags", "off").await, doc("tags", "off").await);
    let about = create(
        &app,
        "/api/posts",
        json!({"about": [{"relationTo": "tags", "value": tag},
                         {"relationTo": "topics", "value": topic}]}),
    )
    .await["id"]
        .clone();
    let rows = create(
        &app,
        "/api/posts",
        json!({"rows": [{"tag": tag}, {"tag": off}]}),
    )
    .await["id"]
        .clone();
    create(&app, "/api/posts", json!({"g": {"tag": gone}})).await;
    // A target trashed since: publishing refuses the link anyway, as missing.
    sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1::uuid")
        .bind(gone.as_str().unwrap())
        .execute(&pool)
        .await
        .unwrap();

    let body = json!({"schema": posts(json!({"state": {"equals": "live"}}))}).to_string();
    let res = send(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        Some(&body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["invalid"], 2, "{}", res.json);
    let mut found: Vec<(Value, Value)> = res.json["examples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].clone(), e["errors"].clone()))
        .collect();
    found.sort_by_key(|(id, _)| id.to_string());
    let missing = |path: &str| json!([{"path": path, "message": MISSING_LINK}]);
    assert_eq!(
        found,
        vec![(about, missing("about.1")), (rows, missing("rows.1.tag"))]
    );
}
