#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use axum::http::Request;
use common::{assert_problem, send, send_with};
use serde_json::json;
use sqlx::PgPool;

const POSTS: &str =
    r#"{"slug": "posts", "fields": [{"name": "title", "type": "text", "required": true}]}"#;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_and_list_collections(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = send(&app, "POST", "/api/admin/collections", Some(POSTS)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["schema"]["slug"], "posts");
    assert_eq!(res.json["schemaVersion"], 1);

    let res = send(&app, "GET", "/api/admin/collections", None).await;
    assert_eq!(res.status, 200);
    let slugs: Vec<&str> = res.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["schema"]["slug"].as_str().unwrap())
        .collect();
    // The system collections are listed too.
    assert_eq!(slugs, ["folders", "posts", "users"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn duplicate_collection_is_409(pool: PgPool) {
    let app = common::admin_app(pool).await;
    send(&app, "POST", "/api/admin/collections", Some(POSTS)).await;
    let res = send(&app, "POST", "/api/admin/collections", Some(POSTS)).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], "collection `posts` already exists");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn invalid_schemas_are_422(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for body in [
        r#"{"slug": "Posts", "fields": []}"#,
        r#"{"slug": "admin", "fields": []}"#,
    ] {
        let res = send(&app, "POST", "/api/admin/collections", Some(body)).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], "slug");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unknown_field_options_are_422(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let body =
        r#"{"slug": "posts", "fields": [{"name": "t", "type": "text", "searchable": true}]}"#;
    let res = send(&app, "POST", "/api/admin/collections", Some(body)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "field `t`: unknown option `searchable`"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn malformed_bodies_are_400(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for body in [
        r#"{"slug": "#,
        r#"{"slug": "posts"}"#,
        r#"{"slug": "posts", "fields": [{"name": "x", "type": "nope"}]}"#,
    ] {
        let res = send(&app, "POST", "/api/admin/collections", Some(body)).await;
        assert_problem(&res, 400);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unknown_routes_are_problem_404(pool: PgPool) {
    let app = common::admin_app(pool).await;
    assert_problem(&send(&app, "GET", "/nope", None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn request_ids_are_echoed_or_generated(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let ok = send_with(
        &app,
        Request::builder()
            .uri("/nope")
            .header("x-request-id", "abc-123_X"),
        None,
    )
    .await;
    assert_eq!(ok.headers["x-request-id"], "abc-123_X");
    assert_eq!(ok.json["requestId"], "abc-123_X");

    // Untrusted IDs that could forge log lines are replaced.
    let bad = send_with(
        &app,
        Request::builder()
            .uri("/nope")
            .header("x-request-id", "a b\tc"),
        None,
    )
    .await;
    let id = bad.headers["x-request-id"].to_str().unwrap();
    assert_ne!(id, "a b\tc");
    assert_eq!(id.len(), 36, "expected a generated UUID, got {id}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn relationships_must_target_existing_collections(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let to_nowhere = r#"{"slug": "posts", "fields": [{"name": "a", "type": "relationship", "relationTo": "authors"}]}"#;
    let res = send(&app, "POST", "/api/admin/collections", Some(to_nowhere)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "relationTo `authors` doesn't match an existing collection"
    );

    let to_self = r#"{"slug": "pages", "fields": [{"name": "parent", "type": "relationship", "relationTo": "pages"}]}"#;
    assert_eq!(
        send(&app, "POST", "/api/admin/collections", Some(to_self))
            .await
            .status,
        201
    );

    let global = r#"{"slug": "settings", "kind": "global", "fields": []}"#;
    assert_eq!(
        send(&app, "POST", "/api/admin/collections", Some(global))
            .await
            .status,
        201
    );
    let to_global = r#"{"slug": "notes", "fields": [{"name": "s", "type": "relationship", "relationTo": "settings"}]}"#;
    assert_problem(
        &send(&app, "POST", "/api/admin/collections", Some(to_global)).await,
        422,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn misspelt_keys_are_named_before_other_schema_errors(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let body = r#"{"slug": "posts", "fields": [{"nmae": "title", "type": "text"}]}"#;
    let res = send(&app, "POST", "/api/admin/collections", Some(body)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "field `fields.0`: unknown option `nmae`"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_options_name_the_field(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "posts", "fields": [
        {"name": "kind", "type": "select", "options": [1, 2]}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "field `kind`: each option must be text, or {\"label\": \"…\", \"value\": \"…\"}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn schemas_come_back_without_default_options(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "posts", "fields": [
        {"type": "row", "fields": [{"name": "title", "type": "text", "required": true}]}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(
        res.json["schema"],
        json!({"slug": "posts", "kind": "collection",
            "labels": {"singular": "Post", "plural": "Posts"}, "fields": [
            {"type": "row", "fields": [{"name": "title", "type": "text", "required": true}]}
        ]})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn schema_names_a_configured_storage(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let images = |upload: serde_json::Value| {
        json!({"slug": "images", "upload": upload, "fields": []}).to_string()
    };
    for (upload, path, message) in [
        (
            json!({"storage": "nope"}),
            "upload.storage",
            "no storage named `nope` is configured; this server has default",
        ),
        (
            json!({"disableLocalStorage": true}),
            "upload.storage",
            "disableLocalStorage is set, but `default` is local storage; name a bucket",
        ),
        (
            json!({"constructorOptions": {"limitInputPixels": 50_000_001}}),
            "upload.constructorOptions.limitInputPixels",
            "50000001 is above this server's limit of 50000000 (`[uploads] max_pixels`)",
        ),
    ] {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&images(upload.clone())),
        )
        .await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], path, "{upload}");
        assert_eq!(res.json["errors"][0]["message"], message, "{upload}");
    }
    for dir in ["../x", "/etc", "a//b", "./x", "x/", "a\\b", "", "."] {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&images(json!({ "staticDir": dir }))),
        )
        .await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], "upload.staticDir", "{dir:?}");
        assert_eq!(
            res.json["errors"][0]["message"],
            format!(
                "`{dir}` has to be a relative path of plain names, like media/images: no empty, `.` or `..` parts, no leading or trailing /, and no backslash"
            ),
            "{dir:?}"
        );
    }
    let ok = images(json!({
        "storage": "default", "staticDir": "media/images",
        "constructorOptions": {"limitInputPixels": 50_000_000}
    }));
    let res = send(&app, "POST", "/api/admin/collections", Some(&ok)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    // A change is checked the same way.
    let change = json!({"schema": {"slug": "images", "upload": {"storage": "nope"}, "fields": []}});
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/images",
        Some(&change.to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "upload.storage");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn schemas_show_each_caller_only_what_they_can_read(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    let editors = json!({"read": {"role": "editor"}});
    for body in [
        json!({"slug": "seo", "kind": "block", "fields": [
            {"name": "path", "type": "text"},
            {"name": "score", "type": "number", "access": editors}
        ]}),
        json!({"slug": "unused", "kind": "block", "fields": [{"name": "x", "type": "text"}]}),
        json!({"slug": "posts", "access": {"update": {"role": "editor"}}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": editors},
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "seo"}]}
        ]}),
        json!({"slug": "payroll", "access": editors, "fields": [{"name": "amount", "type": "number"}]}),
        json!({"slug": "media", "upload": {"staticDir": "private/media",
                "filenameCompoundIndex": ["tenant"],
                "pasteURL": {"allowList": [{"hostname": "intranet.internal"}]}},
               "fields": [{"name": "tenant", "type": "text", "access": {"read": {"role": "admin"}}}]}),
    ] {
        let res = send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let key = |scopes: serde_json::Value| {
        let admin = admin.clone();
        async move {
            let body = json!({"name": "k", "scopes": scopes}).to_string();
            send(&admin, "POST", "/api/auth/keys", Some(&body))
                .await
                .json["key"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let (read_key, admin_key) = (
        key(json!(["posts:read"])).await,
        key(json!(["admin"])).await,
    );
    let viewer = common::app_as(&pool, "v@example.com", "viewer").await;
    let author = common::app_as(&pool, "a@example.com", "author").await;
    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let get = async |app: &axum::Router, key: Option<&str>, uri: &str| {
        let mut req = Request::builder().method("GET").uri(uri);
        if let Some(key) = key {
            req = req.header("authorization", format!("Bearer {key}"));
        }
        send_with(app, req, None).await
    };
    let listed = |res: &common::Res| -> Vec<String> {
        assert_eq!(res.status, 200, "{}", res.json);
        res.json["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["schema"]["slug"].as_str().unwrap().to_owned())
            .collect()
    };
    let names = |schema: &serde_json::Value| -> Vec<String> {
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["name"].as_str().map(str::to_owned))
            .collect()
    };

    // Who may change schemas sees them whole, by session or admin key.
    for (app, key) in [(&admin, None), (&anon, Some(admin_key.as_str()))] {
        let res = get(app, key, "/api/admin/collections").await;
        assert_eq!(
            listed(&res),
            [
                "folders", "media", "payroll", "posts", "seo", "unused", "users"
            ]
        );
        let posts = get(app, key, "/api/admin/collections/posts").await;
        assert_eq!(posts.json["schema"]["access"]["update"]["role"], "editor");
        assert!(names(&posts.json["schema"]).contains(&"secret".to_owned()));
        let media = get(app, key, "/api/admin/collections/media").await;
        assert_eq!(media.json["schema"]["upload"]["staticDir"], "private/media");
        let upload = &media.json["schema"]["upload"];
        assert_eq!(upload["filenameCompoundIndex"], json!(["tenant"]));
        assert_eq!(
            upload["pasteURL"]["allowList"][0]["hostname"],
            "intranet.internal"
        );
    }

    // Everyone else: what they can read, with no rules and no storage internals.
    let cases: [(&axum::Router, Option<&str>, &[&str], bool); 4] = [
        (
            &viewer,
            None,
            &["folders", "media", "posts", "seo", "users"],
            false,
        ),
        (
            &author,
            None,
            &["folders", "media", "posts", "seo", "users"],
            false,
        ),
        (
            &editor,
            None,
            &["folders", "media", "payroll", "posts", "seo", "users"],
            true,
        ),
        // A key reads as its owner, an admin here, but only what its scopes reach.
        (&anon, Some(read_key.as_str()), &["posts", "seo"], true),
    ];
    for (app, key, slugs, editor) in cases {
        let res = get(app, key, "/api/admin/collections").await;
        assert_eq!(listed(&res), slugs);
        let text = res.json.to_string();
        // Nor a hidden field named in the filename index, nor the hosts pasting may reach;
        // only that pasting a URL is on.
        for internal in [
            "\"access\"",
            "staticDir",
            "private/media",
            "\"storage\"",
            "tenant",
            "allowList",
            "intranet",
        ] {
            assert!(!text.contains(internal), "{internal}: {text}");
        }
        let media = get(app, key, "/api/admin/collections/media").await;
        if media.status == 200 {
            assert_eq!(media.json["schema"]["upload"]["pasteURL"], true);
        }
        let posts = get(app, key, "/api/admin/collections/posts").await;
        assert_eq!(posts.status, 200, "{}", posts.json);
        assert_eq!(
            names(&posts.json["schema"]).contains(&"secret".to_owned()),
            editor
        );
        let seo = get(app, key, "/api/admin/collections/seo").await;
        assert_eq!(
            names(&seo.json["schema"]).contains(&"score".to_owned()),
            editor
        );
        // What they can't read reads as what isn't there.
        for slug in ["nope", "unused"].into_iter().chain(
            ["payroll", "users"]
                .into_iter()
                .filter(|s| !slugs.contains(s)),
        ) {
            let res = get(app, key, &format!("/api/admin/collections/{slug}")).await;
            assert_problem(&res, 404);
        }
    }
    assert_problem(&get(&anon, None, "/api/admin/collections").await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_shown_schema_names_nothing_the_caller_cant_read(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    let ed = json!({"read": {"role": "editor"}});
    let post = |admin: &axum::Router, uri: &str, body: serde_json::Value| {
        let (admin, uri) = (admin.clone(), uri.to_owned());
        async move {
            let res = send(&admin, "POST", &uri, Some(&body.to_string())).await;
            assert_eq!(res.status, 201, "{}", res.json);
        }
    };
    post(
        &admin,
        "/api/admin/collections",
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    post(
        &admin,
        "/api/admin/collections",
        json!({"slug": "media", "upload": true, "fields": []}),
    )
    .await;
    post(
        &admin,
        "/api/admin/collections",
        json!({"slug": "payroll", "access": ed, "fields": [
            {"name": "amount", "type": "number"},
            {"name": "post", "type": "relationship", "relationTo": "authors"}
        ]}),
    )
    .await;
    let posts = json!({
        "slug": "posts",
        "url": "/blog/{slug}",
        "defaultPopulate": {"title": true, "secret": true},
        "fields": [
            {"type": "row", "fields": [
                {"name": "title", "type": "text", "admin": {"condition": {"field": "secret", "equals": "x"}}},
                {"name": "secret", "type": "text", "access": ed}
            ]},
            {"name": "slug", "type": "slug", "from": "secret"},
            {"name": "author", "type": "relationship", "relationTo": "authors",
             "filterOptions": {"name": {"exists": true}}},
            {"name": "pay", "type": "relationship", "relationTo": "payroll"},
            {"name": "either", "type": "relationship", "relationTo": ["authors", "payroll"]},
            {"name": "pic", "type": "upload", "relationTo": "media",
             "filterOptions": {"mimeType": {"like": "image"}}},
            {"name": "authorName", "type": "text", "virtual": "author.name"},
            {"name": "payAmount", "type": "number", "virtual": "pay.amount"},
            {"name": "body", "type": "richText", "relationTo": ["authors", "payroll"]}
        ]
    });
    // A slug made from `secret` is refused now; one stored before that still loads.
    let mut allowed = posts.clone();
    allowed["fields"][1]["from"] = json!("title");
    post(&admin, "/api/admin/collections", allowed).await;
    sqlx::query("UPDATE collections SET schema = $1 WHERE slug = 'posts'")
        .bind(&posts)
        .execute(&pool)
        .await
        .unwrap();
    post(
        &admin,
        "/api/admin/collections",
        json!({"slug": "memos", "url": "/m/{title}/{secret}", "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": ed}
        ]}),
    )
    .await;
    // An upload's `filename` is a built-in, readable unless a field declared over it says
    // otherwise.
    for (slug, filename) in [
        ("pics", json!([])),
        (
            "photos",
            json!([{"name": "filename", "type": "text", "access": ed}]),
        ),
    ] {
        post(
            &admin,
            "/api/admin/collections",
            json!({"slug": slug, "upload": true, "url": "/f/{filename}", "fields": filename}),
        )
        .await;
    }
    let authors = json!({"schema": {"slug": "authors", "fields": [
        {"name": "name", "type": "text"},
        {"name": "posts", "type": "join", "collection": "posts", "on": "author",
         "where": {"secret": {"equals": "x"}}, "defaultSort": "secret"},
        {"name": "pays", "type": "join", "collection": "payroll", "on": "post"}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/authors",
        Some(&authors.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);

    let viewer = common::app_as(&pool, "v@example.com", "viewer").await;
    let shown = |slug: &'static str| {
        let viewer = viewer.clone();
        async move {
            let res = send(
                &viewer,
                "GET",
                &format!("/api/admin/collections/{slug}"),
                None,
            )
            .await;
            assert_eq!(res.status, 200, "{}", res.json);
            res.json["schema"].clone()
        }
    };
    let p = shown("posts").await;
    assert_eq!(
        p,
        json!({"slug": "posts", "kind": "collection", "url": "/blog/{slug}",
            "labels": {"singular": "Post", "plural": "Posts"}, "fields": [
            {"type": "row", "fields": [{"name": "title", "type": "text"}]},
            {"name": "slug", "type": "slug"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "either", "type": "relationship", "relationTo": ["authors"]},
            {"name": "pic", "type": "upload", "relationTo": "media"},
            {"name": "authorName", "type": "text", "virtual": "author.name"},
            {"name": "body", "type": "richText", "relationTo": ["authors"]}
        ]})
    );
    let a = shown("authors").await;
    assert_eq!(
        a["fields"],
        json!([
            {"name": "name", "type": "text"},
            {"name": "posts", "type": "join", "collection": "posts", "on": "author"}
        ])
    );
    // A `url` stays while every field it names is readable, as the links it makes reach
    // the caller anyway; one naming a field they can't read goes.
    assert_eq!(shown("memos").await.get("url"), None);
    assert_eq!(shown("pics").await["url"], "/f/{filename}");
    assert_eq!(shown("photos").await.get("url"), None);
    // Only the fields stored, none of those an upload collection adds.
    assert_eq!(shown("media").await["fields"], json!([]));
    // Those who may change schemas still see them as saved.
    let res = send(&admin, "GET", "/api/admin/collections/posts", None).await;
    assert_eq!(res.json["schema"]["url"], "/blog/{slug}");
    assert_eq!(
        res.json["schema"]["fields"][2]["filterOptions"],
        json!({"name": {"exists": true}})
    );
    assert_eq!(
        res.json["schema"]["fields"][0]["fields"][1]["name"],
        "secret"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_write_meeting_an_index_built_for_a_change_gets_the_unique_error(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let res = send(&app, "POST", "/api/admin/collections", Some(POSTS)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(&app, "POST", "/api/posts", Some(r#"{"title": "a"}"#)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    // A change making `title` unique has built its index, but not committed yet.
    let unique: tachyon_core::CollectionSchema = serde_json::from_value(json!({"slug": "posts",
        "fields": [{"name": "title", "type": "text", "required": true, "unique": true}]}))
    .unwrap();
    let renames = tachyon_core::diff::Renames::new();
    let save = tachyon_db::schema_change::Save {
        slug: "posts",
        schema: &unique,
        renames: &renames,
        new: false,
        version: None,
        allow_skip_safe_fetch: true,
    };
    let built = tachyon_db::schema_change::prebuild(&pool, &[save])
        .await
        .unwrap();
    let res = send(&app, "POST", "/api/posts", Some(r#"{"title": "a"}"#)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "title", "message": "must be unique; another document already uses this value"}])
    );
    built.discard().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_write_meeting_an_index_built_for_a_renamed_field_gets_the_unique_error(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "code", "type": "number"}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&posts.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(
        &app,
        "POST",
        "/api/posts",
        Some(r#"{"title": "a", "code": 5}"#),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    // `code` goes, and `title` takes its name, unique, as text: the index is built for the
    // new `code` while writes still go by the old schema, where `code` is a number.
    let unique: tachyon_core::CollectionSchema = serde_json::from_value(json!({"slug": "posts",
        "fields": [{"name": "code", "type": "text", "unique": true}]}))
    .unwrap();
    let renames: tachyon_core::diff::Renames =
        serde_json::from_value(json!({"title": "code"})).unwrap();
    let save = tachyon_db::schema_change::Save {
        slug: "posts",
        schema: &unique,
        renames: &renames,
        new: false,
        version: None,
        allow_skip_safe_fetch: true,
    };
    let built = tachyon_db::schema_change::prebuild(&pool, &[save])
        .await
        .unwrap();
    let res = send(
        &app,
        "POST",
        "/api/posts",
        Some(r#"{"title": "b", "code": 5}"#),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "code", "message": "must be unique; another document already uses this value"}])
    );
    built.discard().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_saves_at_once_leave_requests_a_connection(pool: PgPool) {
    // Three connections and no workers: room for one save building an index, and requests.
    let small = sqlx::postgres::PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let app = common::admin_app(small).await;
    let slugs = ["a", "b", "c"];
    let schema = |slug: &str, unique: bool| json!({"slug": slug, "fields": [{"name": "t", "type": "text", "unique": unique}]});
    for slug in slugs {
        let body = schema(slug, false).to_string();
        let res = send(&app, "POST", "/api/admin/collections", Some(&body)).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // A writer mid-transaction keeps every index build waiting, and its save with it.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, id, 'published', '{}' FROM collections
         WHERE schema->>'slug' = 'a'",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&mut *writer)
    .await
    .unwrap();
    let saves: Vec<_> = slugs
        .iter()
        .map(|slug| {
            let (app, uri) = (app.clone(), format!("/api/admin/collections/{slug}"));
            let body = json!({"schema": schema(slug, true)}).to_string();
            tokio::spawn(async move { send(&app, "PUT", &uri, Some(&body)).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    for _ in 0..3 {
        let res = send(&app, "GET", "/api/b", None).await;
        assert_eq!(res.status, 200, "starved: {}", res.json);
    }
    writer.commit().await.unwrap();
    let mut saved = 0;
    for save in saves {
        let res = save.await.unwrap();
        if res.status == 200 {
            saved += 1;
        } else {
            assert_problem(&res, 409);
            assert_eq!(res.json["detail"], tachyon_db::indexes::BUSY);
        }
    }
    assert!(saved >= 1, "one save at least had room");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_save_cut_short_keeps_its_room_until_its_work_ends(pool: PgPool) {
    // Three connections and no workers: room for one save at a time.
    let small = sqlx::postgres::PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let app = common::admin_app(small).await;
    let schema = |slug: &str, unique: bool| json!({"slug": slug, "fields": [{"name": "t", "type": "text", "unique": unique}]});
    for slug in ["a", "b"] {
        let body = schema(slug, false).to_string();
        let res = send(&app, "POST", "/api/admin/collections", Some(&body)).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // A writer mid-transaction keeps the first save's index build waiting.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, id, 'published', '{}' FROM collections
         WHERE schema->>'slug' = 'a'",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&mut *writer)
    .await
    .unwrap();
    let put = |slug: &str| {
        let body = json!({"schema": schema(slug, true)}).to_string();
        let (app, uri) = (app.clone(), format!("/api/admin/collections/{slug}"));
        async move { send(&app, "PUT", &uri, Some(&body)).await }
    };
    let cut = tokio::time::timeout(std::time::Duration::from_millis(500), put("a")).await;
    assert!(cut.is_err(), "the first save should still be building");
    // Its work goes on, so the second still finds no room.
    let res = tokio::time::timeout(std::time::Duration::from_secs(10), put("b"))
        .await
        .expect("the second save took the first's room and waits on its build");
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], tachyon_db::indexes::BUSY);
    writer.commit().await.unwrap();
    for _ in 0..200 {
        let res = send(&app, "GET", "/api/admin/collections/a", None).await;
        if res.json["schema"]["fields"][0]["unique"] == true {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the first save never finished");
}
