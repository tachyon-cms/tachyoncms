//! Each schema refusal is answered at its place in the schema the client sent, so an
//! editor can show it beside the field or option at fault. Messages read as before.

mod common;

use axum::Router;
use common::{assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

const BAD_NAME: &str = "field name `1x` must start with a letter and use only letters, digits and underscores (64 at most)";

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> common::Res {
    send(app, method, uri, Some(&body.to_string())).await
}

async fn create(app: &Router, schema: Value) {
    let res = call(app, "POST", "/api/admin/collections", schema).await;
    assert_eq!(res.status, 201, "{}", res.json);
}

/// The first error's `(path, message)` for a refused request.
async fn refused(app: &Router, method: &str, uri: &str, body: Value) -> (String, String) {
    let res = call(app, method, uri, body).await;
    assert_problem(&res, 422);
    let e = &res.json["errors"][0];
    (
        e["path"].as_str().unwrap().to_owned(),
        e["message"].as_str().unwrap().to_owned(),
    )
}

/// `schema` refused on create.
async fn refused_new(app: &Router, schema: Value) -> (String, String) {
    refused(app, "POST", "/api/admin/collections", schema).await
}

/// `schema` refused as a change to its collection.
async fn refused_change(app: &Router, schema: Value) -> (String, String) {
    let uri = format!(
        "/api/admin/collections/{}",
        schema["slug"].as_str().unwrap()
    );
    refused(app, "PUT", &uri, json!({"schema": schema, "confirm": true})).await
}

fn at(path: &str, message: &str) -> (String, String) {
    (path.to_owned(), message.to_owned())
}

fn bad_name() -> Value {
    json!({"name": "1x", "type": "text"})
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_top_level_option_is_refused_at_its_path(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "body", "type": "textarea"},
        {"name": "slug", "type": "text"},
        {"name": "subtitle", "type": "text", "minLength": 5, "maxLength": 2}
    ]});
    assert_eq!(
        refused_new(&app, schema).await,
        at(
            "fields.3.maxLength",
            "field `subtitle`: minLength is greater than maxLength"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn fields_in_a_group_an_array_and_a_tab_are_refused_at_their_place(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let t = |name: &str| json!({"name": name, "type": "text"});
    let group = json!({"slug": "posts", "fields": [
        t("a"), {"name": "g", "type": "group", "fields": [bad_name()]}
    ]});
    assert_eq!(
        refused_new(&app, group).await,
        at("fields.1.fields.0", BAD_NAME)
    );
    let array = json!({"slug": "posts", "fields": [
        t("a"), t("b"), {"name": "list", "type": "array", "fields": [bad_name()]}
    ]});
    assert_eq!(
        refused_new(&app, array).await,
        at("fields.2.fields.0", BAD_NAME)
    );
    let tabs = json!({"slug": "posts", "fields": [
        t("a"), t("b"), t("c"), t("d"),
        {"type": "tabs", "tabs": [
            {"label": "One", "fields": [t("e")]},
            {"label": "Two", "fields": [bad_name()]}
        ]}
    ]});
    assert_eq!(
        refused_new(&app, tabs).await,
        at("fields.4.tabs.1.fields.0", BAD_NAME)
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn fields_in_a_block_type_and_an_upload_node_are_refused_at_their_place(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let blocks = json!({"slug": "pages", "fields": [
        {"name": "layout", "type": "blocks", "blocks": [
            {"slug": "hero", "fields": [
                {"name": "title", "type": "text"}, {"name": "id", "type": "text"}
            ]}
        ]}
    ]});
    assert_eq!(
        refused_new(&app, blocks).await,
        at("fields.0.blocks.0.fields.1", "field name `id` is reserved")
    );
    let node = json!({"slug": "pages", "fields": [
        {"name": "body", "type": "richText", "relationTo": ["media"], "upload": {
            "collections": {"media": {"fields": [bad_name()]}}
        }}
    ]});
    assert_eq!(
        refused_new(&app, node).await,
        at("fields.0.upload.collections.media.fields.0", BAD_NAME)
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_shared_blocks_own_field_is_refused_at_its_place(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let cta = json!({"slug": "cta", "kind": "block", "fields": [bad_name()]});
    assert_eq!(refused_new(&app, cta).await, at("fields.0", BAD_NAME));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn each_variant_carries_a_path(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let t = json!({"name": "t", "type": "text"});
    let cases = [
        (json!([t, bad_name()]), at("fields.1", BAD_NAME)),
        (
            json!([{"name": "id", "type": "text"}]),
            at("fields.0", "field name `id` is reserved"),
        ),
        (
            json!([t, {"name": "u", "type": "text"}, t]),
            at("fields.2", "field `t` is defined more than once"),
        ),
        (
            json!([t, {"name": "x", "type": "text", "nmae": 1}]),
            at("fields.1.nmae", "field `x`: unknown option `nmae`"),
        ),
        (
            json!([{"name": "n", "type": "number", "min": 3, "max": 1}]),
            at("fields.0.max", "field `n`: min is greater than max"),
        ),
    ];
    for (fields, want) in cases {
        let schema = json!({"slug": "posts", "fields": fields});
        assert_eq!(refused_new(&app, schema).await, want);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn slug_errors_are_refused_at_slug(pool: PgPool) {
    let app = common::admin_app(pool).await;
    assert_eq!(
        refused_new(&app, json!({"slug": "Bad", "fields": []})).await,
        at(
            "slug",
            "collection slug `Bad` must start with a lowercase letter and use only lowercase letters, digits and underscores (64 at most)"
        )
    );
    assert_eq!(
        refused_new(&app, json!({"slug": "blocks", "fields": []})).await,
        at("slug", "collection slug `blocks` is reserved")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn check_as_and_upload_errors_are_refused_at_the_field(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let t = json!({"name": "t", "type": "text"});
    let drafts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
        t, {"name": "publishedAt", "type": "date"}
    ]});
    assert_eq!(
        refused_new(&app, drafts).await,
        at("fields.1", "field name `publishedAt` is reserved")
    );
    let join = json!({"slug": "site", "kind": "global", "fields": [
        t, {"name": "posts", "type": "join", "collection": "posts", "on": "site"}
    ]});
    assert_eq!(
        refused_new(&app, join).await,
        at(
            "fields.1",
            "field `posts`: globals can't have join fields, since nothing links to a global"
        )
    );
    let caller = json!({"slug": "site", "kind": "global", "fields": [
        t, {"name": "owner", "type": "relationship", "relationTo": "users", "default": "$user.id",
            "access": {"create": false, "update": false}}
    ]});
    assert_eq!(
        refused_new(&app, caller).await,
        at(
            "fields.1",
            "field `owner`: default: `$user.id` names whoever creates the document, so it fits only a collection's own documents, not a global's or a user's"
        )
    );
    let built_in = json!({"slug": "media", "upload": true, "fields": [
        {"name": "alt", "type": "text"}, {"name": "filesize", "type": "text"}
    ]});
    assert_eq!(
        refused_new(&app, built_in).await,
        at(
            "fields.1",
            "field `filesize`: is built in to upload collections as a number field; it can take a label, admin options and access rules, not another type"
        )
    );
    let edits = json!({"slug": "media", "upload": true, "fields": [
        {"name": "alt", "type": "text"}, {"name": "uploadEdits", "type": "json"}
    ]});
    assert_eq!(
        refused_new(&app, edits).await,
        at("fields.1", "field name `uploadEdits` is reserved")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn world_checks_are_refused_at_the_option(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    let t = |name: &str| json!({"name": name, "type": "text"});
    let missing = json!({"slug": "posts", "fields": [
        t("a"), {"name": "author", "type": "relationship", "relationTo": "nope"}
    ]});
    assert_eq!(
        refused_new(&app, missing).await,
        at(
            "fields.1.relationTo",
            "relationTo `nope` doesn't match an existing collection"
        )
    );
    let join = |collection: &str, on: &str| {
        json!({"slug": "posts", "fields": [
            t("a"), t("b"),
            {"name": "rel", "type": "join", "collection": collection, "on": on}
        ]})
    };
    assert_eq!(
        refused_new(&app, join("nope", "post")).await,
        at(
            "fields.2.collection",
            "field `rel`: collection `nope` doesn't exist"
        )
    );
    assert_eq!(
        refused_new(&app, join("authors", "nothing")).await,
        at("fields.2.on", "field `rel`: authors has no field `nothing`")
    );
    let virtual_field = json!({"slug": "posts", "fields": [
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        t("b"), t("c"),
        {"name": "authorName", "type": "text", "virtual": "author.missing"}
    ]});
    assert_eq!(
        refused_new(&app, virtual_field).await,
        at(
            "fields.3.virtual",
            "field `authorName`: authors has no field `missing` to read"
        )
    );
    let node = json!({"slug": "pages", "fields": [
        {"name": "body", "type": "richText", "relationTo": ["authors"], "upload": {
            "collections": {"authors": {}}
        }}
    ]});
    assert_eq!(
        refused_new(&app, node).await,
        at(
            "fields.0.upload.collections",
            "`authors` doesn't hold files; upload nodes link only to collections with upload on"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_field_errors_are_refused_at_the_field(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let users = send(&app, "GET", "/api/admin/collections/users", None).await;
    assert_eq!(users.status, 200, "{}", users.json);
    let mut schema = users.json["schema"].clone();
    let fields = schema["fields"].as_array_mut().unwrap();
    let n = fields.len();
    fields.push(json!({"name": "role", "type": "text"}));
    assert_eq!(
        refused_change(&app, schema.clone()).await,
        at(
            &format!("fields.{n}"),
            "field `role`: users keep email, role and password in their account, so a field can't use that name"
        )
    );
    let fields = schema["fields"].as_array_mut().unwrap();
    fields.pop();
    fields.retain(|f| f["name"] != "name");
    assert_eq!(
        refused_change(&app, schema).await,
        at(
            "fields",
            "field `name`: users need a text field called name, which setup and sign-in fill"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn collection_options_are_refused_at_their_path(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let t = json!({"name": "title", "type": "text"});
    let autosave = json!({"slug": "posts", "fields": [t],
        "versions": {"drafts": {"autosave": {"interval": 50}}}});
    assert_eq!(
        refused_new(&app, autosave).await,
        at(
            "versions.drafts.autosave.interval",
            "versions.drafts.autosave.interval: must be from 100 to 600000 milliseconds"
        )
    );
    let url = json!({"slug": "posts", "fields": [t], "url": "blog"});
    assert_eq!(
        refused_new(&app, url).await,
        at("url", "url: must start with http://, https://, / or #")
    );
    let sizes = json!({"slug": "media", "fields": [], "upload": {"imageSizes": [
        {"name": "thumb", "width": 100}, {"name": "thumb", "width": 200}
    ]}});
    assert_eq!(
        refused_new(&app, sizes).await,
        at(
            "upload.imageSizes.1.name",
            "upload.imageSizes.1.name: `thumb` is used by another size"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn errors_about_another_schema_have_no_path(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let name = json!({"name": "name", "type": "text"});
    create(&app, json!({"slug": "categories", "fields": [name]})).await;
    let category = json!({"name": "category", "type": "relationship", "relationTo": "categories"});
    create(
        &app,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}, category]}),
    )
    .await;
    let joined = json!({"slug": "categories", "fields": [
        name, {"name": "posts", "type": "join", "collection": "posts", "on": "category"}
    ]});
    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/categories",
        json!({"schema": joined, "confirm": true}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let dropped = json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]});
    assert_eq!(
        refused_change(&app, dropped).await,
        at(
            "",
            "this change would break categories: field `posts`: posts has no field `category`"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn messages_are_unchanged(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(&app, json!({"slug": "docs", "fields": []})).await;
    // A link target's message is the bare one, as before; only its path moved from the
    // field's name (`fields.cover.relationTo`) to its index in the schema sent.
    let cover = json!({"slug": "pages", "fields": [
        {"name": "cover", "type": "upload", "relationTo": "docs"}
    ]});
    assert_eq!(
        refused_new(&app, cover).await,
        at(
            "fields.0.relationTo",
            "`docs` doesn't hold files; an upload field links only to collections with upload on"
        )
    );
    let interval = json!({"slug": "pages", "fields": [],
        "versions": {"drafts": {"autosave": {"interval": 50}}}});
    assert_eq!(
        refused_new(&app, interval).await.1,
        "versions.drafts.autosave.interval: must be from 100 to 600000 milliseconds"
    );
    let order = json!({"slug": "pages", "fields": [
        {"name": "n", "type": "number", "min": 3, "max": 1}
    ]});
    assert_eq!(
        refused_new(&app, order).await.1,
        "field `n`: min is greater than max"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn shared_block_references_are_refused_at_the_reference(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let pages = |reference: &str| {
        json!({"slug": "pages", "fields": [
            {"name": "title", "type": "text"},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "h", "type": "text"}]},
                {"blockRef": reference}
            ]}
        ]})
    };
    assert_eq!(
        refused_new(&app, pages("nope")).await,
        at(
            "fields.1.blocks.1",
            "field `layout`: blockRef `nope` doesn't match a shared block"
        )
    );
    create(&app, json!({"slug": "docs", "upload": true, "fields": []})).await;
    let cover = json!({"name": "cover", "type": "upload", "relationTo": "docs"});
    create(
        &app,
        json!({"slug": "cta", "kind": "block", "fields": [cover]}),
    )
    .await;
    // Set by SQL: `check_upload_referrers` refuses this change through every route, and
    // the test pins a stored state the checks didn't refuse at write time.
    sqlx::query("UPDATE collections SET schema = schema - 'upload' WHERE slug = 'docs'")
        .execute(&pool)
        .await
        .unwrap();
    let app = common::signed_in(tachyon_api::router(pool).await.unwrap(), common::ADMIN).await;
    // Inside a shared block, at the reference: the block's own fields aren't in the schema sent.
    assert_eq!(
        refused_new(&app, pages("cta")).await,
        at(
            "fields.1.blocks.1",
            "`docs` doesn't hold files; an upload field links only to collections with upload on"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn join_options_and_folders_are_refused_at_the_option(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let name = json!({"name": "name", "type": "text"});
    create(&app, json!({"slug": "authors", "fields": [name]})).await;
    let author = json!({"name": "author", "type": "relationship", "relationTo": "authors"});
    create(&app, json!({"slug": "posts", "fields": [author]})).await;
    let join = |option: Value| {
        let mut rel =
            json!({"name": "posts", "type": "join", "collection": "posts", "on": "author"});
        rel.as_object_mut()
            .unwrap()
            .extend(option.as_object().unwrap().clone());
        json!({"slug": "authors", "fields": [name, {"name": "b", "type": "text"}, rel]})
    };
    assert_eq!(
        refused_change(&app, join(json!({"where": {"titel": {"equals": "x"}}}))).await,
        at(
            "fields.2.where",
            "field `posts`: where[titel][equals]: unknown field `titel`"
        )
    );
    assert_eq!(
        refused_change(&app, join(json!({"defaultSort": "titel"}))).await,
        at(
            "fields.2.defaultSort",
            "field `posts`: sort: unknown field `titel`"
        )
    );
    let global = json!({"slug": "site", "kind": "global", "folders": true, "fields": []});
    assert_eq!(
        refused_new(&app, global).await,
        at("folders", "field ``: unknown option `folders`")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_and_a_preview_refuse_a_missing_target_at_relation_to(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let schema = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "author", "type": "relationship", "relationTo": "nope"}
    ]});
    let want = at(
        "fields.1.relationTo",
        "relationTo `nope` doesn't match an existing collection",
    );
    assert_eq!(refused_change(&app, schema.clone()).await, want);
    let preview = "/api/admin/collections/posts/preview";
    assert_eq!(
        refused(&app, "POST", preview, json!({"schema": schema})).await,
        want
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn default_populate_is_refused_at_the_key(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = |dp: Value| {
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}],
            "defaultPopulate": dp})
    };
    assert_eq!(
        refused_new(&app, schema(json!({"titel": true}))).await,
        at(
            "defaultPopulate.titel",
            "defaultPopulate[titel]: unknown field"
        )
    );
    assert_eq!(
        refused_new(&app, schema(json!({"title": true, "createdAt": false}))).await,
        at(
            "defaultPopulate",
            "defaultPopulate: use either true or false throughout, not both"
        )
    );
    // A dot in a key would make the path ambiguous, so it stays at the option.
    assert_eq!(
        refused_new(&app, schema(json!({"a.b": true}))).await,
        at("defaultPopulate", "defaultPopulate[a.b]: unknown field")
    );
    // Nor can a key holding `][` pass for two keys.
    assert_eq!(
        refused_new(&app, schema(json!({"a][b": true}))).await,
        at("defaultPopulate", "defaultPopulate[a][b]: unknown field")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_header_name_never_makes_a_path(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "media", "fields": [], "upload": {
        "modifyResponseHeaders": {"x.a: b": "1"}
    }});
    assert_eq!(
        refused_new(&app, schema).await,
        at(
            "upload.modifyResponseHeaders",
            "upload.modifyResponseHeaders.x.a: b: isn't a valid header name"
        )
    );
    let not_text = json!({"slug": "media", "fields": [], "upload": {
        "modifyResponseHeaders": {"x.a: b": 1}
    }});
    assert_eq!(
        refused_new(&app, not_text).await,
        at(
            "upload.modifyResponseHeaders",
            "upload.modifyResponseHeaders.x.a: b: invalid type: integer `1`, expected a string"
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn nested_unknown_keys_are_refused_at_the_key(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let t = json!({"name": "title", "type": "text"});
    let versions = json!({"slug": "posts", "fields": [t], "versions": {"drafts": {"foo": 1}}});
    assert_eq!(
        refused_new(&app, versions).await,
        at(
            "versions.drafts.foo",
            "versions.drafts: unknown option `foo`"
        )
    );
    let admin = json!({"slug": "posts", "fields": [t], "admin": {"previews": true}});
    assert_eq!(
        refused_new(&app, admin).await,
        at("admin.previews", "admin: unknown option `previews`")
    );
}
