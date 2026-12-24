#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use common::{
    ADMIN, PASSWORD, add_user, admin_app, app_as, assert_problem, send, signed_in, with_key,
};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admins_manage_users_and_others_cant(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let body =
        json!({"email": "Ed@Example.com", "name": "Ed", "password": PASSWORD, "role": "editor"});
    let res = send(&admin, "POST", "/api/users", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["email"], "ed@example.com");
    assert_eq!(res.json["role"], "editor");
    assert_eq!(res.json["name"], "Ed");
    assert!(res.json.get("password").is_none());
    let ed = res.json["id"].as_str().unwrap().to_owned();

    let list = send(&admin, "GET", "/api/users?sort=createdAt", None).await;
    assert_eq!(list.status, 200, "{}", list.json);
    let emails: Vec<&str> = list.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["email"].as_str().unwrap())
        .collect();
    assert_eq!(emails, [ADMIN, "ed@example.com"]);

    let dup = send(&admin, "POST", "/api/users", Some(&body.to_string())).await;
    assert_problem(&dup, 409);
    let bad_role =
        json!({"email": "x@example.com", "name": "X", "password": PASSWORD, "role": "nope"});
    assert_problem(
        &send(&admin, "POST", "/api/users", Some(&bad_role.to_string())).await,
        422,
    );

    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ed@example.com",
    )
    .await;
    let other =
        json!({"email": "y@example.com", "name": "Y", "password": PASSWORD, "role": "viewer"});
    assert_problem(
        &send(&editor, "POST", "/api/users", Some(&other.to_string())).await,
        403,
    );
    assert_problem(&send(&editor, "GET", "/api/users", None).await, 403);

    let promoted = send(
        &admin,
        "PATCH",
        &format!("/api/users/{ed}"),
        Some(r#"{"role": "admin"}"#),
    )
    .await;
    assert_eq!(promoted.json["role"], "admin", "{}", promoted.json);
    assert_eq!(
        send(&admin, "DELETE", &format!("/api/users/{ed}"), None)
            .await
            .status,
        204
    );
    assert_problem(&send(&editor, "GET", "/api/auth/me", None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_see_and_edit_only_themselves(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let me_id = add_user(&pool, "v@example.com", "viewer").await;
    let other_id = add_user(&pool, "w@example.com", "viewer").await;
    let viewer = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "v@example.com",
    )
    .await;

    let mine = send(&viewer, "GET", &format!("/api/users/{me_id}"), None).await;
    assert_eq!(mine.status, 200, "{}", mine.json);
    assert_eq!(mine.json["email"], "v@example.com");
    assert_problem(
        &send(&viewer, "GET", &format!("/api/users/{other_id}"), None).await,
        403,
    );

    let renamed = send(
        &viewer,
        "PATCH",
        &format!("/api/users/{me_id}"),
        Some(r#"{"name": "Vee"}"#),
    )
    .await;
    assert_eq!(renamed.json["name"], "Vee", "{}", renamed.json);
    assert_problem(
        &send(
            &viewer,
            "PATCH",
            &format!("/api/users/{other_id}"),
            Some(r#"{"name": "x"}"#),
        )
        .await,
        403,
    );
    let promote = send(
        &viewer,
        "PATCH",
        &format!("/api/users/{me_id}"),
        Some(r#"{"role": "admin"}"#),
    )
    .await;
    assert_problem(&promote, 403);

    let no_password = send(
        &viewer,
        "PATCH",
        &format!("/api/users/{me_id}"),
        Some(r#"{"email": "new@example.com"}"#),
    )
    .await;
    assert_problem(&no_password, 403);
    let body = json!({"email": "new@example.com", "currentPassword": PASSWORD});
    let moved = send(
        &viewer,
        "PATCH",
        &format!("/api/users/{me_id}"),
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(moved.json["email"], "new@example.com", "{}", moved.json);

    // Admins can change email and role directly.
    let res = send(
        &admin,
        "PATCH",
        &format!("/api/users/{other_id}"),
        Some(r#"{"email": "w2@example.com", "role": "editor"}"#),
    )
    .await;
    assert_eq!(
        (res.json["email"].as_str(), res.json["role"].as_str()),
        (Some("w2@example.com"), Some("editor"))
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_email_cant_be_the_password(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let me_id = add_user(&pool, "v@example.com", "viewer").await;
    let viewer = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "v@example.com",
    )
    .await;
    let change = json!({"current": PASSWORD, "new": "v2@example.com"});
    let res = send(
        &viewer,
        "POST",
        "/api/auth/password",
        Some(&change.to_string()),
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    let body = json!({"email": " V2@Example.com ", "currentPassword": "v2@example.com"});
    let res = send(
        &viewer,
        "PATCH",
        &format!("/api/users/{me_id}"),
        Some(&body.to_string()),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "email");
    assert_eq!(
        res.json["errors"][0]["message"],
        "a password can't be the account's email"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_email_signs_out_other_sessions(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let here = app_as(&pool, "ed@example.com", "editor").await;
    let there = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ed@example.com",
    )
    .await;
    let me = send(&here, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = json!({"email": "ed2@example.com", "currentPassword": PASSWORD});
    let res = send(
        &here,
        "PATCH",
        &format!("/api/users/{me}"),
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(res.json["email"], "ed2@example.com", "{}", res.json);
    assert_eq!(send(&here, "GET", "/api/auth/me", None).await.status, 200);
    assert_problem(&send(&there, "GET", "/api/auth/me", None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn managing_users_never_hands_out_more_than_you_hold(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let admin_id = send(&admin, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let hal_id = send(&hal, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let vic = common::add_user(&pool, "vic@example.com", "viewer").await;
    let call = |app: &axum::Router, method: &'static str, url: String, body: serde_json::Value| {
        let app = app.clone();
        async move { send(&app, method, &url, Some(&body.to_string())).await }
    };
    let me = format!("/api/users/{hal_id}");
    let ada = format!("/api/users/{admin_id}");
    let refused = [
        call(&hal, "PATCH", me.clone(), json!({"role": "admin"})).await,
        call(&hal, "PATCH", me.clone(), json!({"role": "editor"})).await,
        call(&hal, "PATCH", ada.clone(), json!({"role": "viewer"})).await,
        call(
            &hal,
            "PATCH",
            ada.clone(),
            json!({"password": "a takeover passphrase"}),
        )
        .await,
        call(
            &hal,
            "POST",
            "/api/users".into(),
            json!({"email": "x@example.com", "name": "X", "password": PASSWORD, "role": "admin"}),
        )
        .await,
        call(
            &hal,
            "POST",
            "/api/admin/roles".into(),
            json!({"slug": "boss", "name": "Boss",
            "abilities": {"content": "all", "schemas": true, "users": true}}),
        )
        .await,
        call(
            &hal,
            "PUT",
            "/api/admin/roles/helper".into(),
            json!({"name": "Helper",
            "abilities": {"content": "all", "schemas": false, "users": true}}),
        )
        .await,
    ];
    for res in &refused {
        assert_problem(res, 403);
    }
    // What a helper holds, they may hand out.
    let res = call(
        &hal,
        "PATCH",
        format!("/api/users/{vic}"),
        json!({"role": "helper"}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // An Admin still may do all of it.
    let res = call(&admin, "PATCH", me.clone(), json!({"role": "editor"})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = call(
        &admin,
        "PUT",
        "/api/admin/roles/helper".into(),
        json!({"name": "Helper",
        "abilities": {"content": "all", "schemas": true, "users": true}}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn managing_users_cant_cut_down_or_borrow_a_stronger_role(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for (slug, content, users) in [
        ("helper", "read", true),
        ("lead", "all", true),
        ("spare", "all", false),
        ("hr", "read", false),
        ("reader", "read", false),
    ] {
        let role = json!({"slug": slug, "name": slug,
                          "abilities": {"content": content, "schemas": false, "users": users}});
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // A rule naming `hr` lets it read what its abilities alone don't say.
    let files = json!({"slug": "files", "access": {"read": {"role": "hr"}},
                       "fields": [{"name": "title", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&files.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    common::add_user(&pool, "lee@example.com", "lead").await;
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let me = send(&hal, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let me = format!("/api/users/{me}");
    let vic = common::add_user(&pool, "vic@example.com", "viewer").await;
    let vic = format!("/api/users/{vic}");
    // Someone who already holds `hr` is out of reach as much as the role is.
    let hru = common::add_user(&pool, "hru@example.com", "hr").await;
    let hru = format!("/api/users/{hru}");
    for body in [
        json!({"password": "a takeover passphrase"}),
        json!({"email": "mine@example.com"}),
        json!({"name": "Renamed"}),
    ] {
        let res = send(&hal, "PATCH", &hru, Some(&body.to_string())).await;
        assert_problem(&res, 403);
    }
    assert_problem(&send(&hal, "DELETE", &hru, None).await, 403);
    let weak =
        json!({"name": "Lead", "abilities": {"content": "read", "schemas": false, "users": false}});
    let refused = [
        send(
            &hal,
            "PUT",
            "/api/admin/roles/lead",
            Some(&weak.to_string()),
        )
        .await,
        send(&hal, "DELETE", "/api/admin/roles/spare", None).await,
        send(&hal, "PATCH", &me, Some(r#"{"role": "reader"}"#)).await,
        send(&hal, "PATCH", &me, Some(r#"{"role": "hr"}"#)).await,
        send(&hal, "PATCH", &vic, Some(r#"{"role": "hr"}"#)).await,
        send(
            &hal,
            "POST",
            "/api/users",
            Some(
                &json!({"email": "x@example.com", "name": "X", "password": PASSWORD, "role": "hr"})
                    .to_string(),
            ),
        )
        .await,
    ];
    for res in &refused {
        assert_problem(res, 403);
    }
    let lead = send(&admin, "GET", "/api/admin/roles", None).await;
    let lead = lead.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["slug"] == "lead")
        .unwrap()
        .clone();
    assert_eq!(lead["abilities"]["content"], "all", "{lead}");
    // Roles within reach that no rule names, their own role, and a no-op on themselves.
    for (url, role) in [(&vic, "reader"), (&vic, "helper"), (&me, "helper")] {
        let body = json!({"role": role}).to_string();
        let res = send(&hal, "PATCH", url, Some(&body)).await;
        assert_eq!(res.status, 200, "{role}: {}", res.json);
    }
    let res = send(
        &hal,
        "PUT",
        "/api/admin/roles/reader",
        Some(&weak.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // An Admin still may do all of it.
    let res = send(&admin, "PATCH", &vic, Some(r#"{"role": "hr"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send(
        &admin,
        "PUT",
        "/api/admin/roles/lead",
        Some(&weak.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send(&admin, "DELETE", "/api/admin/roles/spare", None).await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_an_admin_changes_or_deletes_an_admin(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    // A second Admin, so deleting one isn't refused as the last.
    let ann = common::add_user(&pool, "ann@example.com", "admin").await;
    let ann = format!("/api/users/{ann}");
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    for body in [
        json!({"email": "hal2@example.com"}),
        json!({"name": "Hacked"}),
    ] {
        let res = send(&hal, "PATCH", &ann, Some(&body.to_string())).await;
        assert_problem(&res, 403);
    }
    assert_problem(&send(&hal, "DELETE", &ann, None).await, 403);
    let res = send(&admin, "PATCH", &ann, Some(r#"{"name": "Ann"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // An Admin still edits themselves.
    let ann_app = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ann@example.com",
    )
    .await;
    let res = send(&ann_app, "PATCH", &ann, Some(r#"{"name": "Ann B"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(send(&admin, "DELETE", &ann, None).await.status, 204);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_account_able_to_do_more_is_out_of_reach(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for role in [
        json!({"slug": "helper", "name": "Helper",
               "abilities": {"content": "read", "schemas": false, "users": true}}),
        json!({"slug": "developer", "name": "Developer",
               "abilities": {"content": "read", "schemas": true, "users": false}}),
    ] {
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let dev = common::add_user(&pool, "dev@example.com", "developer").await;
    let dev = format!("/api/users/{dev}");
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    for body in [
        json!({"password": "a takeover passphrase"}),
        json!({"email": "mine@example.com"}),
    ] {
        let res = send(&hal, "PATCH", &dev, Some(&body.to_string())).await;
        assert_problem(&res, 403);
    }
    assert_problem(&send(&hal, "DELETE", &dev, None).await, 403);
    let reset = json!({"password": "a reset long passphrase"});
    let res = send(&admin, "PATCH", &dev, Some(&reset.to_string())).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(send(&admin, "DELETE", &dev, None).await.status, 204);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn managing_users_still_reaches_yourself_and_your_equals(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let me = send(&hal, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let me = format!("/api/users/{me}");
    for body in [
        json!({"name": "Hal"}),
        json!({"email": "hal2@example.com", "currentPassword": PASSWORD}),
    ] {
        let res = send(&hal, "PATCH", &me, Some(&body.to_string())).await;
        assert_eq!(res.status, 200, "{body}: {}", res.json);
    }
    // Another helper, and a viewer below.
    for (email, role) in [("hap@example.com", "helper"), ("vic@example.com", "viewer")] {
        let id = common::add_user(&pool, email, role).await;
        let url = format!("/api/users/{id}");
        let res = send(&hal, "PATCH", &url, Some(r#"{"name": "Renamed"}"#)).await;
        assert_eq!(res.status, 200, "{role}: {}", res.json);
        assert_eq!(send(&hal, "DELETE", &url, None).await.status, 204, "{role}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_last_admin_is_protected_everywhere(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let me = send(&admin, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let demote = send(
        &admin,
        "PATCH",
        &format!("/api/users/{me}"),
        Some(r#"{"role": "editor"}"#),
    )
    .await;
    assert_problem(&demote, 409);
    assert_problem(
        &send(&admin, "DELETE", &format!("/api/users/{me}"), None).await,
        409,
    );
    assert_eq!(
        send(&admin, "GET", "/api/auth/me", None).await.json["role"],
        "admin"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn custom_roles_can_be_added_used_and_removed_when_unused(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let roles = send(&admin, "GET", "/api/admin/roles", None).await;
    let slugs: Vec<&str> = roles.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["admin", "author", "editor", "viewer"]);

    let reviewer = json!({"slug": "reviewer", "name": "Reviewer",
                          "abilities": {"content": "read", "schemas": false, "users": false}});
    assert_eq!(
        send(
            &admin,
            "POST",
            "/api/admin/roles",
            Some(&reviewer.to_string())
        )
        .await
        .status,
        201
    );
    let user =
        json!({"email": "r@example.com", "name": "R", "password": PASSWORD, "role": "reviewer"});
    let created = send(&admin, "POST", "/api/users", Some(&user.to_string())).await;
    assert_eq!(created.status, 201, "{}", created.json);
    let id = created.json["id"].as_str().unwrap();
    assert_problem(
        &send(&admin, "DELETE", "/api/admin/roles/reviewer", None).await,
        409,
    );
    let change = json!({"name": "Proofreader", "abilities": {"content": "own", "schemas": false, "users": false}});
    assert_eq!(
        send(
            &admin,
            "PUT",
            "/api/admin/roles/reviewer",
            Some(&change.to_string())
        )
        .await
        .status,
        200
    );
    assert_problem(
        &send(
            &admin,
            "PUT",
            "/api/admin/roles/admin",
            Some(&change.to_string()),
        )
        .await,
        409,
    );
    assert_problem(
        &send(&admin, "DELETE", "/api/admin/roles/editor", None).await,
        409,
    );
    send(
        &admin,
        "PATCH",
        &format!("/api/users/{id}"),
        Some(r#"{"role": "viewer"}"#),
    )
    .await;
    assert_eq!(
        send(&admin, "DELETE", "/api/admin/roles/reviewer", None)
            .await
            .status,
        204
    );

    let editor = app_as(&pool, "e@example.com", "editor").await;
    assert_problem(
        &send(
            &editor,
            "POST",
            "/api/admin/roles",
            Some(&reviewer.to_string()),
        )
        .await,
        403,
    );
    let bad = json!({"slug": "Bad Slug", "name": "x", "abilities": {"content": "read", "schemas": false, "users": false}});
    assert_problem(
        &send(&admin, "POST", "/api/admin/roles", Some(&bad.to_string())).await,
        422,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_users_collection_keeps_its_credentials_apart(pool: PgPool) {
    let admin = admin_app(pool).await;
    let users = send(&admin, "GET", "/api/admin/collections/users", None).await;
    assert_eq!(users.status, 200, "{}", users.json);
    for reserved in ["email", "role", "password", "currentPassword"] {
        let change = json!({"schema": {"slug": "users", "fields": [
            {"name": "name", "type": "text", "required": true},
            {"name": reserved, "type": "text"}
        ]}});
        let res = send(
            &admin,
            "PUT",
            "/api/admin/collections/users",
            Some(&change.to_string()),
        )
        .await;
        assert_problem(&res, 422);
    }
    let added = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        {"name": "bio", "type": "textarea"}
    ]}});
    assert_eq!(
        send(
            &admin,
            "PUT",
            "/api/admin/collections/users",
            Some(&added.to_string())
        )
        .await
        .status,
        200
    );
    let again = json!({"slug": "users", "fields": []});
    assert_problem(
        &send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&again.to_string()),
        )
        .await,
        409,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_profile_field_a_rule_reads_is_for_user_managers_to_set(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let users = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        {"name": "team", "type": "text"},
        {"name": "badge", "type": "text", "access": {"update": {"role": "viewer"}}},
        {"name": "nick", "type": "text"}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        Some(&users.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let boards = json!({"slug": "boards",
        "access": {"read": {"or": [{"team": "$user.team"}, {"badge": {"in": ["$user.badge"]}}]}},
        "fields": [{"name": "team", "type": "text"}, {"name": "badge", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&boards.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let viv = app_as(&pool, "viv@example.com", "viewer").await;
    let me = send(&viv, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let me = format!("/api/users/{me}");
    // `/api/access` says so before anyone tries.
    let fields = |res: common::Res| res.json["collections"]["users"]["fields"].clone();
    let shown = fields(send(&viv, "GET", "/api/access", None).await);
    assert_eq!(shown["team"]["update"], false, "{shown}");
    assert_eq!(shown["nick"]["update"], true, "{shown}");
    assert_eq!(shown["badge"]["update"], true, "{shown}");
    let shown = fields(send(&admin, "GET", "/api/access", None).await);
    assert_eq!(shown["team"]["update"], true, "{shown}");
    let res = send(&viv, "PATCH", &me, Some(r#"{"team": "red"}"#)).await;
    assert_problem(&res, 403);
    assert!(
        res.json["detail"].as_str().unwrap().contains("`team`"),
        "{}",
        res.json
    );
    for body in [r#"{"nick": "V"}"#, r#"{"badge": "gold"}"#] {
        let res = send(&viv, "PATCH", &me, Some(body)).await;
        assert_eq!(res.status, 200, "{body}: {}", res.json);
    }
    let res = send(&admin, "PATCH", &me, Some(r#"{"team": "red"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["team"], "red");
    // Holding the value already, setting it again changes nothing.
    let viv = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "viv@example.com",
    )
    .await;
    let res = send(&viv, "PATCH", &me, Some(r#"{"team": "red", "nick": "W"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_user_manager_hands_out_only_the_team_they_are_on(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let users = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        {"name": "team", "type": "text"}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        Some(&users.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let boards = json!({"slug": "boards", "access": {"read": {"team": "$user.team"}},
        "fields": [{"name": "team", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&boards.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = common::add_user(&pool, "hal@example.com", "helper").await;
    let res = send(
        &admin,
        "PATCH",
        &format!("/api/users/{hal}"),
        Some(r#"{"team": "blue"}"#),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let me = format!("/api/users/{hal}");
    let hal = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "hal@example.com",
    )
    .await;
    // Their own role: with a rule reading the profile, no other is within their reach.
    let vic = common::add_user(&pool, "vic@example.com", "helper").await;
    let vic = format!("/api/users/{vic}");
    let new = |team: &str| {
        json!({"email": format!("{team}@example.com"), "name": "N", "password": PASSWORD,
               "role": "helper", "team": team})
        .to_string()
    };
    let refused = [
        send(&hal, "PATCH", &vic, Some(r#"{"team": "red"}"#)).await,
        send(&hal, "PATCH", &me, Some(r#"{"team": "red"}"#)).await,
        send(&hal, "POST", "/api/users", Some(&new("red"))).await,
    ];
    for res in &refused {
        assert_problem(res, 403);
        assert!(
            res.json["detail"].as_str().unwrap().contains("`team`"),
            "{}",
            res.json
        );
    }
    // Their own team they may hand out; only an Admin hands out any.
    let res = send(&hal, "PATCH", &vic, Some(r#"{"team": "blue"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send(&hal, "POST", "/api/users", Some(&new("blue"))).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(&admin, "PATCH", &vic, Some(r#"{"team": "red"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_ruled_role_is_in_reach_when_the_rule_lets_you_as_far(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for (slug, users) in [("manager", true), ("helper", true), ("hr", false)] {
        let role = json!({"slug": slug, "name": slug,
                          "abilities": {"content": "read", "schemas": false, "users": users}});
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // Viewers and managers alike update notes; only `hr` reads files.
    for schema in [
        json!({"slug": "notes", "access": {"update": {"or": [{"role": "viewer"}, {"role": "manager"}]}},
               "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "files", "access": {"read": {"role": "hr"}},
               "fields": [{"name": "title", "type": "text"}]}),
    ] {
        let res = send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let new = |email: &str, role: &str| {
        json!({"email": email, "name": "N", "password": PASSWORD, "role": role}).to_string()
    };
    let max = app_as(&pool, "max@example.com", "manager").await;
    let res = send(
        &max,
        "POST",
        "/api/users",
        Some(&new("v1@example.com", "viewer")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let v1 = format!("/api/users/{}", res.json["id"].as_str().unwrap());
    let res = send(&max, "PATCH", &v1, Some(r#"{"name": "Renamed"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_problem(
        &send(
            &max,
            "POST",
            "/api/users",
            Some(&new("h1@example.com", "hr")),
        )
        .await,
        403,
    );
    // A helper isn't let through as far as a viewer, so viewers are out of its reach.
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    assert_problem(
        &send(
            &hal,
            "POST",
            "/api/users",
            Some(&new("v2@example.com", "viewer")),
        )
        .await,
        403,
    );
    assert_problem(
        &send(&hal, "PATCH", &v1, Some(r#"{"name": "X"}"#)).await,
        403,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_reading_the_callers_role_names_every_role(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for (slug, users) in [("helper", true), ("reader", false)] {
        let role = json!({"slug": slug, "name": slug,
                          "abilities": {"content": "read", "schemas": false, "users": users}});
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // `reader` is named nowhere, but this rule lets in whichever role a post names.
    let notes = json!({"slug": "notes", "access": {"read": {"audience": "$user.role"}},
        "fields": [{"name": "audience", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&notes.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let vic = common::add_user(&pool, "vic@example.com", "viewer").await;
    let vic = format!("/api/users/{vic}");
    let res = send(&hal, "PATCH", &vic, Some(r#"{"role": "reader"}"#)).await;
    assert_problem(&res, 403);
    let res = send(&admin, "PATCH", &vic, Some(r#"{"role": "reader"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // And whoever holds one is out of reach too.
    let res = send(&hal, "PATCH", &vic, Some(r#"{"name": "Renamed"}"#)).await;
    assert_problem(&res, 403);
}

/// Users with a `team` and a `blocked` list that rules trust, and a manager, Hal, on team
/// blue who blocks red and green. Returns the Admin's app and Hal's.
async fn teams(pool: &PgPool, boards_read: serde_json::Value) -> (axum::Router, axum::Router) {
    teams_with(pool, boards_read, json!({"name": "team", "type": "text"})).await
}

/// `teams`, with `team` defined as given.
async fn teams_with(
    pool: &PgPool,
    boards_read: serde_json::Value,
    team: serde_json::Value,
) -> (axum::Router, axum::Router) {
    let admin = admin_app(pool.clone()).await;
    let users = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        team,
        {"name": "blocked", "type": "select", "multiple": true, "options": ["red", "green", "blue"]}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        Some(&users.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let boards = json!({"slug": "boards", "access": {"read": boards_read},
        "fields": [{"name": "team", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&boards.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let manager = json!({"slug": "manager", "name": "Manager",
                         "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&manager.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = add_user(pool, "hal@example.com", "manager").await;
    let set = json!({"team": "blue", "blocked": ["red", "green"]}).to_string();
    let res = send(&admin, "PATCH", &format!("/api/users/{hal}"), Some(&set)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let hal = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "hal@example.com",
    )
    .await;
    (admin, hal)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_reset_racing_a_move_to_another_team_is_judged_on_the_move(pool: PgPool) {
    let (_, hal) = teams(&pool, json!({"team": "$user.team"})).await;
    let bea = add_user(&pool, "bea@example.com", "manager").await;
    sqlx::query(
        r#"UPDATE documents SET published = published || '{"team": "blue"}' WHERE id = $1"#,
    )
    .bind(bea)
    .execute(&pool)
    .await
    .unwrap();
    // An Admin's move of Bea to red, not committed yet: the reset's first look sees blue.
    let mut moving = pool.begin().await.unwrap();
    sqlx::query(r#"UPDATE documents SET published = published || '{"team": "red"}' WHERE id = $1"#)
        .bind(bea)
        .execute(&mut *moving)
        .await
        .unwrap();
    let reset = tokio::spawn({
        let hal = hal.clone();
        async move {
            let body = json!({"password": "a takeover passphrase"}).to_string();
            send(&hal, "PATCH", &format!("/api/users/{bea}"), Some(&body)).await
        }
    });
    // Commit once the reset waits on Bea's row, or has already answered without waiting.
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting || reset.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    moving.commit().await.unwrap();
    assert_problem(&reset.await.unwrap(), 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manager_cant_take_over_someone_on_another_team(pool: PgPool) {
    let (admin, hal) = teams(&pool, json!({"team": "$user.team"})).await;
    let mut urls = Vec::new();
    for (email, team) in [("bob@example.com", "red"), ("bea@example.com", "blue")] {
        let id = add_user(&pool, email, "manager").await;
        let url = format!("/api/users/{id}");
        let body = json!({"team": team}).to_string();
        assert_eq!(send(&admin, "PATCH", &url, Some(&body)).await.status, 200);
        urls.push(url);
    }
    let reset = json!({"password": "a takeover passphrase"}).to_string();
    // Bob holds Hal's own role but is on team red: a new password for him would be a
    // way into red's boards.
    for body in [reset.as_str(), r#"{"name": "Renamed"}"#] {
        assert_problem(&send(&hal, "PATCH", &urls[0], Some(body)).await, 403);
    }
    assert_problem(&send(&hal, "DELETE", &urls[0], None).await, 403);
    // Bea is on Hal's own team.
    let res = send(&hal, "PATCH", &urls[1], Some(&reset)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send(&admin, "PATCH", &urls[0], Some(&reset)).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_reading_the_profile_keeps_a_role_out_of_reach(pool: PgPool) {
    // Viewers on your team read boards; managers read none.
    let (_, hal) = teams(
        &pool,
        json!({"and": [{"role": "viewer"}, {"team": "$user.team"}]}),
    )
    .await;
    let new =
        json!({"email": "v@example.com", "name": "V", "password": PASSWORD, "role": "viewer"});
    assert_problem(
        &send(&hal, "POST", "/api/users", Some(&new.to_string())).await,
        403,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trusted_list_is_handed_out_whole_or_not_at_all(pool: PgPool) {
    // Shorter `blocked` lists let more in, so a part of yours is no safer than any list.
    let (_, hal) = teams(&pool, json!({"team": {"not_in": "$user.blocked"}})).await;
    let vic = add_user(&pool, "vic@example.com", "manager").await;
    let vic = format!("/api/users/{vic}");
    let res = send(&hal, "PATCH", &vic, Some(r#"{"blocked": ["red"]}"#)).await;
    assert_problem(&res, 403);
    for body in [
        r#"{"blocked": ["red", "green"]}"#,
        r#"{"blocked": null}"#,
        r#"{"blocked": []}"#,
    ] {
        let res = send(&hal, "PATCH", &vic, Some(body)).await;
        assert_eq!(res.status, 200, "{body}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_empty_trusted_value_is_no_value(pool: PgPool) {
    let (admin, hal) = teams(&pool, json!({"team": "$user.team"})).await;
    let bea = add_user(&pool, "bea@example.com", "manager").await;
    let bea = format!("/api/users/{bea}");
    // A rule reads `""` as no team at all, so it's no more than clearing it.
    let res = send(&admin, "PATCH", &bea, Some(r#"{"team": ""}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let reset = json!({"password": "a takeover passphrase"}).to_string();
    for body in [reset.as_str(), r#"{"team": ""}"#] {
        let res = send(&hal, "PATCH", &bea, Some(body)).await;
        assert_eq!(res.status, 200, "{body}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trusted_field_with_its_own_rule_still_guards_its_account(pool: PgPool) {
    // Viewers may set their own team; an Admin put Bob, a manager, on red.
    let team = json!({"name": "team", "type": "text", "access": {"update": {"role": "viewer"}}});
    let (admin, hal) = teams_with(&pool, json!({"team": "$user.team"}), team).await;
    let bob = add_user(&pool, "bob@example.com", "manager").await;
    let bob = format!("/api/users/{bob}");
    let res = send(&admin, "PATCH", &bob, Some(r#"{"team": "red"}"#)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let reset = json!({"password": "a takeover passphrase"}).to_string();
    assert_problem(&send(&hal, "PATCH", &bob, Some(&reset)).await, 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_default_team_is_handed_out_like_a_sent_one(pool: PgPool) {
    let team = json!({"name": "team", "type": "text", "default": "red"});
    let (admin, hal) = teams_with(&pool, json!({"team": "$user.team"}), team).await;
    let new = |email: &str, team: Option<&str>| {
        let mut body =
            json!({"email": email, "name": "N", "password": PASSWORD, "role": "manager"});
        if let Some(t) = team {
            body["team"] = t.into();
        }
        body.to_string()
    };
    let res = send(
        &hal,
        "POST",
        "/api/users",
        Some(&new("r@example.com", None)),
    )
    .await;
    assert_problem(&res, 403);
    assert!(
        res.json["detail"].as_str().unwrap().contains("`team`"),
        "{}",
        res.json
    );
    let res = send(
        &hal,
        "POST",
        "/api/users",
        Some(&new("b@example.com", Some("blue"))),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(
        &admin,
        "POST",
        "/api/users",
        Some(&new("a@example.com", None)),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
}

/// One user read the way the list reads each user: `depth`, `select` and `format` shape
/// it alike, a field the caller can't read is hidden alike, and an unknown parameter is
/// refused alike.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_user_reads_as_the_list_reads_them(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let role = json!({"slug": "helper", "name": "helper",
                      "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let users = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        {"name": "mentor", "type": "relationship", "relationTo": "users"},
        {"name": "secret", "type": "text", "access": {"read": {"role": "admin"}}}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        Some(&users.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let mut mentor = serde_json::Value::Null;
    let mut ids = Vec::new();
    for name in ["c", "b", "a"] {
        let body = json!({"email": format!("{name}@example.com"), "name": name,
            "password": PASSWORD, "role": "viewer", "secret": name, "mentor": mentor});
        let res = send(&admin, "POST", "/api/users", Some(&body.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
        mentor = res.json["id"].clone();
        ids.push(mentor.as_str().unwrap().to_owned());
    }
    let (c, b, a) = (&ids[0], &ids[1], &ids[2]);
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let queries = [
        "depth=0",
        "depth=1",
        "depth=2",
        "select[name]=true",
        "select[secret]=true",
        "select[mentor]=true&depth=1",
        "format=text",
        "draft=true",
        "draft=false",
        "populate[users][name]=true&depth=1",
        "joins=false",
        "nope=1",
    ];
    for (who, app) in [("admin", &admin), ("helper", &hal)] {
        for q in queries {
            let one = send(app, "GET", &format!("/api/users/{a}?{q}"), None).await;
            let list = send(
                app,
                "GET",
                &format!("/api/users?where[id][equals]={a}&{q}"),
                None,
            )
            .await;
            assert_eq!(one.status, list.status, "{who} {q}: {}", one.json);
            if list.status == 200 {
                assert_eq!(one.json, list.json["docs"][0], "{who} {q}");
            } else {
                assert_eq!(one.json["detail"], list.json["detail"], "{who} {q}");
            }
        }
    }
    let read = |app: &axum::Router, q: &str| {
        let (app, url) = (app.clone(), format!("/api/users/{a}?{q}"));
        async move { send(&app, "GET", &url, None).await }
    };
    let res = read(&admin, "depth=0").await;
    assert_eq!(res.json["mentor"], json!(b), "{}", res.json);
    assert_eq!(res.json["secret"], "a");
    let res = read(&admin, "depth=1").await;
    assert_eq!(res.json["mentor"]["name"], "b", "{}", res.json);
    assert_eq!(res.json["mentor"]["mentor"], json!(c));
    // An account's email and role are its own: a linked user never carries them.
    let list = send(
        &admin,
        "GET",
        &format!("/api/users?where[id][equals]={a}&depth=1"),
        None,
    )
    .await;
    for doc in [&res.json, &list.json["docs"][0]] {
        assert_eq!(doc["email"], "a@example.com", "{doc}");
        assert!(doc["mentor"].get("email").is_none(), "{doc}");
        assert!(doc["mentor"].get("role").is_none(), "{doc}");
    }
    let res = read(&admin, "depth=2").await;
    assert_eq!(res.json["mentor"]["mentor"]["name"], "c", "{}", res.json);
    let res = read(&hal, "depth=1").await;
    assert_eq!(res.json["mentor"]["name"], "b", "{}", res.json);
    assert!(res.json.get("secret").is_none(), "{}", res.json);
    assert!(res.json["mentor"].get("secret").is_none(), "{}", res.json);
    let res = read(&admin, "select[name]=true").await;
    assert_eq!(res.json["name"], "a", "{}", res.json);
    assert!(res.json.get("mentor").is_none(), "{}", res.json);
    assert_eq!(res.json["email"], "a@example.com");
    assert_problem(&read(&hal, "select[secret]=true").await, 400);
    assert_problem(&read(&admin, "nope=1").await, 400);

    // Their own account reads as a list entry of it shows it; anyone else's, not at all.
    let viv = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "a@example.com",
    )
    .await;
    let res = read(&viv, "depth=2").await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["mentor"]["mentor"]["name"], "c", "{}", res.json);
    assert!(res.json.get("secret").is_none(), "{}", res.json);
    assert_eq!(res.json, read(&hal, "depth=2").await.json);
    assert_problem(&read(&viv, "select[secret]=true").await, 400);
    let theirs = send(&viv, "GET", &format!("/api/users/{b}?depth=1"), None).await;
    assert_problem(&theirs, 403);
}

/// A clash on a unique profile field is that field's 422, as on any document; a clash on
/// any other unique index of `documents` is the generic 409.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_unique_profile_clash_is_a_field_error_and_any_other_a_409(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let users = json!({"schema": {"slug": "users", "fields": [
        {"name": "name", "type": "text", "required": true},
        {"name": "handle", "type": "text", "unique": true}
    ]}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        Some(&users.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let user = |email: &str, handle: &str| {
        json!({"email": email, "name": "Ed", "password": PASSWORD, "handle": handle}).to_string()
    };
    let res = send(
        &admin,
        "POST",
        "/api/users",
        Some(&user("a@example.com", "ed")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(
        &admin,
        "POST",
        "/api/users",
        Some(&user("b@example.com", "ed")),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "handle",
                "message": "must be unique; another document already uses this value"}])
    );
    // An index no field owns, as a schema change's leftovers could be. The server's own
    // index builds (`CONCURRENTLY`, started at boot and by the schema change above) can
    // deadlock with this plain build, and Postgres then aborts one of them: try again.
    for attempt in 1.. {
        match sqlx::query("CREATE UNIQUE INDEX test_one_name ON documents ((published->>'name'))")
            .execute(&pool)
            .await
        {
            Ok(_) => break,
            Err(sqlx::Error::Database(e))
                if e.code().as_deref() == Some("40P01") && attempt < 10 =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(e) => panic!("{e}"),
        }
    }
    let res = send(
        &admin,
        "POST",
        "/api/users",
        Some(&user("c@example.com", "eve")),
    )
    .await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "a document with this value already exists"
    );
}

/// The email and password hash on `id`'s account row.
async fn login_row(pool: &PgPool, id: uuid::Uuid) -> (String, String) {
    sqlx::query_as("SELECT email, password_hash FROM accounts WHERE user_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_users_email_can_be_invited_again(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "author").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{ann}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let body = json!({"email": "ann@example.com", "password": PASSWORD, "name": "Ann 2"});
    let res = send(&admin, "POST", "/api/users", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let again = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ann@example.com",
    )
    .await;
    let me = send(&again, "GET", "/api/auth/me", None).await;
    assert_eq!(me.json["id"], res.json["id"], "{}", me.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_users_old_password_signs_in_nothing(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "author").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{ann}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let body = json!({"email": "ann@example.com", "password": PASSWORD}).to_string();
    let res = send(&admin, "POST", "/api/auth/login", Some(&body)).await;
    assert_problem(&res, 401);
    assert_eq!(
        login_row(&pool, ann).await,
        (
            format!("deleted:{ann}"),
            tachyon_db::auth::DELETED_HASH.to_owned()
        )
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_email_change_to_a_freed_address_goes_through(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "author").await;
    let bob = add_user(&pool, "bob@example.com", "author").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{ann}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let res = send(
        &admin,
        "PATCH",
        &format!("/api/users/{bob}"),
        Some(r#"{"email": "ann@example.com"}"#),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["email"], "ann@example.com");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_out_of_reach_delete_leaves_the_login_as_it_was(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for role in [
        json!({"slug": "helper", "name": "Helper",
               "abilities": {"content": "read", "schemas": false, "users": true}}),
        json!({"slug": "developer", "name": "Developer",
               "abilities": {"content": "read", "schemas": true, "users": false}}),
    ] {
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let dev = add_user(&pool, "dev@example.com", "developer").await;
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let before = login_row(&pool, dev).await;
    let res = send(&hal, "DELETE", &format!("/api/users/{dev}"), None).await;
    assert_problem(&res, 403);
    assert_eq!(login_row(&pool, dev).await, before);
    let still = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "dev@example.com",
    )
    .await;
    let me = send(&still, "GET", "/api/auth/me", None).await;
    assert_eq!(me.json["id"], dev.to_string(), "{}", me.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_delete_leaves_the_login_as_it_was(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let me: uuid::Uuid = send(&admin, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let before = login_row(&pool, me).await;
    let res = send(&admin, "DELETE", &format!("/api/users/{me}"), None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "This is the last Admin. Make someone else an Admin first."
    );
    assert_eq!(login_row(&pool, me).await, before);

    let ann = add_user(&pool, "ann@example.com", "author").await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "author", "type": "relationship", "relationTo": "users"}
    ]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&posts.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let post = json!({"author": ann}).to_string();
    let res = send(&admin, "POST", "/api/posts", Some(&post)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let before = login_row(&pool, ann).await;
    let res = send(&admin, "DELETE", &format!("/api/users/{ann}"), None).await;
    assert_problem(&res, 409);
    assert_eq!(login_row(&pool, ann).await, before);
    let still = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ann@example.com",
    )
    .await;
    let me = send(&still, "GET", "/api/auth/me", None).await;
    assert_eq!(me.json["id"], ann.to_string(), "{}", me.json);
}

/// Adds the custom role `reviewer` and a user holding it.
async fn reviewer_held(pool: &PgPool) -> (axum::Router, uuid::Uuid) {
    let admin = admin_app(pool.clone()).await;
    let role = json!({"slug": "reviewer", "name": "Reviewer",
                      "abilities": {"content": "read", "schemas": false, "users": false}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let r = add_user(pool, "r@example.com", "reviewer").await;
    (admin, r)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_role_only_deleted_users_held_can_be_deleted(pool: PgPool) {
    let (admin, r) = reviewer_held(&pool).await;
    let res = send(&admin, "DELETE", &format!("/api/users/{r}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let res = send(&admin, "DELETE", "/api/admin/roles/reviewer", None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let role: String = sqlx::query_scalar("SELECT role FROM accounts WHERE user_id = $1")
        .bind(r)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "viewer");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_live_holder_still_keeps_the_role(pool: PgPool) {
    let (admin, _) = reviewer_held(&pool).await;
    let res = send(&admin, "DELETE", "/api/admin/roles/reviewer", None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "Some users have the role `reviewer`. Give them another role first."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_builtin_role_still_refuses(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let res = send(&admin, "DELETE", "/api/admin/roles/editor", None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "`editor` is a built-in role and can't be changed or removed."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_role_delete_moves_no_deleted_holder(pool: PgPool) {
    let (admin, r) = reviewer_held(&pool).await;
    add_user(&pool, "live@example.com", "reviewer").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{r}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let res = send(&admin, "DELETE", "/api/admin/roles/reviewer", None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "Some users have the role `reviewer`. Give them another role first."
    );
    let role: String = sqlx::query_scalar("SELECT role FROM accounts WHERE user_id = $1")
        .bind(r)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "reviewer");
    let kept: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM roles WHERE slug = 'reviewer')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(kept);
}

/// Sends `body` to `uri` as `app` while a delete of user `id` is open in another transaction,
/// commits the delete once the request waits on it, and returns the answer.
async fn while_deleting(
    pool: &PgPool,
    app: &axum::Router,
    method: &'static str,
    uri: String,
    body: String,
    id: uuid::Uuid,
) -> common::Res {
    let users: uuid::Uuid = sqlx::query_scalar("SELECT id FROM collections WHERE slug = 'users'")
        .fetch_one(pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    tachyon_db::documents::delete_in(
        &mut tx,
        users,
        id,
        None,
        None,
        tachyon_db::DocCopy::Published,
    )
    .await
    .unwrap();
    let app = app.clone();
    let req = tokio::spawn(async move { send(&app, method, &uri, Some(&body)).await });
    common::until_lock_wait(pool, "%").await;
    tx.commit().await.unwrap();
    // Only a real hang runs out this long.
    tokio::time::timeout(std::time::Duration::from_secs(60), req)
        .await
        .expect("the request never finished")
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_account_change_racing_a_delete_finds_no_one(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let tombstone = |id: uuid::Uuid| {
        (
            format!("deleted:{id}"),
            tachyon_db::auth::DELETED_HASH.to_owned(),
        )
    };
    for body in [
        json!({"email": "new@example.com"}),
        json!({"password": "another long passphrase"}),
    ] {
        let ann = add_user(&pool, "ann@example.com", "author").await;
        let uri = format!("/api/users/{ann}");
        let res = while_deleting(&pool, &admin, "PATCH", uri, body.to_string(), ann).await;
        assert_problem(&res, 404);
        assert_eq!(login_row(&pool, ann).await, tombstone(ann), "{body}");
    }
    // The address the email change asked for is still free.
    let res = send(
        &admin,
        "POST",
        "/api/users",
        Some(&json!({"email": "new@example.com", "password": PASSWORD, "name": "N"}).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    // Their own password change, racing the same delete, leaves the wiped hash too.
    let ann = add_user(&pool, "ann@example.com", "author").await;
    let own = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ann@example.com",
    )
    .await;
    let body = json!({"current": PASSWORD, "new": "another long passphrase"}).to_string();
    let res = while_deleting(&pool, &own, "POST", "/api/auth/password".into(), body, ann).await;
    assert!(
        res.status == 401 || res.status == 404,
        "{} {}",
        res.status,
        res.json
    );
    assert_eq!(login_row(&pool, ann).await, tombstone(ann));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_tombstone_signs_in_as_nothing(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "author").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{ann}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let wrong = json!({"email": "nobody@example.com", "password": PASSWORD}).to_string();
    let wrong = send(&admin, "POST", "/api/auth/login", Some(&wrong)).await;
    for password in [PASSWORD, tachyon_db::auth::DELETED_HASH] {
        let body = json!({"email": format!("deleted:{ann}"), "password": password}).to_string();
        let res = send(&admin, "POST", "/api/auth/login", Some(&body)).await;
        assert_problem(&res, 401);
        assert_eq!(res.json["detail"], wrong.json["detail"]);
    }
}

/// Each role's `holders` from `GET /api/admin/roles`, by slug; `None` where the key is absent.
async fn holders(app: &axum::Router) -> Vec<(String, Option<i64>)> {
    let res = send(app, "GET", "/api/admin/roles", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let slug = r["slug"].as_str().unwrap().to_owned();
            (slug, r.get("holders").map(|h| h.as_i64().unwrap()))
        })
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_roles_list_counts_live_holders(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    add_user(&pool, "al@example.com", "author").await;
    let gone = add_user(&pool, "bo@example.com", "author").await;
    let reviewer = json!({"slug": "reviewer", "name": "Reviewer",
                          "abilities": {"content": "read", "schemas": false, "users": false}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&reviewer.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let res = send(&admin, "DELETE", &format!("/api/users/{gone}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);

    assert_eq!(
        holders(&admin).await,
        [
            ("admin".into(), Some(1)),
            ("author".into(), Some(1)),
            ("editor".into(), Some(0)),
            ("viewer".into(), Some(0)),
            ("reviewer".into(), Some(0)),
        ]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_key_sees_holders(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let made = send(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(&json!({"name": "k", "scopes": ["admin"]}).to_string()),
    )
    .await;
    assert_eq!(made.status, 201, "{}", made.json);
    let key = with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made.json["key"].as_str().unwrap(),
    );
    let got = holders(&key).await;
    assert_eq!(got[0], ("admin".into(), Some(1)));
    assert!(got.iter().all(|(_, h)| h.is_some()), "{got:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_editor_gets_the_roles_without_holders(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let got = holders(&editor).await;
    assert_eq!(got.len(), 4, "{got:?}");
    assert!(got.iter().all(|(_, h)| h.is_none()), "{got:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_custom_user_manager_sees_holders(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let role = json!({"slug": "people", "name": "People",
                      "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let manager = app_as(&pool, "pm@example.com", "people").await;
    let got = holders(&manager).await;
    assert!(got.contains(&("admin".into(), Some(1))), "{got:?}");
    assert!(got.contains(&("people".into(), Some(1))), "{got:?}");
    assert!(got.iter().all(|(_, h)| h.is_some()), "{got:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_wrong_or_missing_current_password_on_an_email_change_is_coded(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let me_id = add_user(&pool, "au@example.com", "author").await;
    let author = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "au@example.com",
    )
    .await;
    let me = format!("/api/users/{me_id}");
    for body in [
        json!({"email": "new@example.com", "currentPassword": "wrong"}),
        json!({"email": "new@example.com"}),
    ] {
        let res = send(&author, "PATCH", &me, Some(&body.to_string())).await;
        assert_problem(&res, 403);
        assert_eq!(res.json["code"], "current_password", "{body}");
        assert_eq!(
            res.json["detail"],
            "Confirm your current password (currentPassword) to change your email."
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_self_edit_refusals_carry_no_code(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let me_id = add_user(&pool, "au@example.com", "author").await;
    let author = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "au@example.com",
    )
    .await;
    let me = format!("/api/users/{me_id}");
    for body in [
        json!({"role": "editor"}),
        json!({"password": "another long passphrase"}),
    ] {
        let res = send(&author, "PATCH", &me, Some(&body.to_string())).await;
        assert_problem(&res, 403);
        assert!(res.json.get("code").is_none(), "{body}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_linked_user_is_refused_with_a_code_and_a_count_for_an_admin_only(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let notes = json!({"slug": "notes", "fields": [
        {"name": "about", "type": "relationship", "relationTo": "users"}
    ]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&notes.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let vic = common::add_user(&pool, "vic@example.com", "viewer").await;
    let note = json!({"about": vic}).to_string();
    let res = send(&admin, "POST", "/api/notes", Some(&note)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let vic = format!("/api/users/{vic}");

    let res = send(&admin, "DELETE", &vic, None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "linked", "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "1 other document links to this one; remove that link first"
    );
    // A user manager who isn't an Admin learns that links exist, not how many.
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let res = send(&hal, "DELETE", &vic, None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "linked", "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "Other documents link to this one; remove those links first"
    );
}

/// A new account with a taken email answers with a code the admin can put under the Email
/// field, whatever the sentence.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_account_with_a_taken_email_answers_with_its_code(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    add_user(&pool, "ed@example.com", "editor").await;
    let body =
        json!({"email": "ED@example.com", "name": "Ed", "password": PASSWORD, "role": "editor"});
    let res = send(&admin, "POST", "/api/users", Some(&body.to_string())).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "email_taken", "{}", res.json);
}

/// An Admin moving someone onto a taken email gets the same code.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_giving_a_taken_email_answers_with_its_code(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ed = add_user(&pool, "ed@example.com", "editor").await;
    let body = json!({"email": ADMIN}).to_string();
    let res = send(&admin, "PATCH", &format!("/api/users/{ed}"), Some(&body)).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "email_taken", "{}", res.json);
}

/// So does changing your own email to one that's taken.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn your_own_taken_email_answers_with_its_code(pool: PgPool) {
    let _admin = admin_app(pool.clone()).await;
    let ed = add_user(&pool, "ed@example.com", "editor").await;
    let own = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "ed@example.com",
    )
    .await;
    let body = json!({"email": ADMIN, "currentPassword": PASSWORD}).to_string();
    let res = send(&own, "PATCH", &format!("/api/users/{ed}"), Some(&body)).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "email_taken", "{}", res.json);
}

/// The stored abilities of `slug`.
async fn abilities_of(pool: &PgPool, slug: &str) -> serde_json::Value {
    sqlx::query_scalar("SELECT abilities FROM roles WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn creating_a_role_that_exists_changes_nothing(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let lead = json!({"slug": "lead", "name": "Lead",
                      "abilities": {"content": "all", "schemas": false, "users": true}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&lead.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let again = json!({"slug": "lead", "name": "Lesser",
                       "abilities": {"content": "read", "schemas": false, "users": false}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&again.to_string())).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], "role `lead` already exists");
    assert_eq!(abilities_of(&pool, "lead").await, lead["abilities"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_racing_another_for_the_same_slug_doesnt_overwrite_it(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let helper = json!({"slug": "helper", "name": "Helper",
                        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "POST",
        "/api/admin/roles",
        Some(&helper.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    // An Admin's create of `lead`, not committed yet: Hal's create sees the slug free.
    let strong = json!({"content": "all", "schemas": false, "users": true});
    let mut creating = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO roles (tenant_id, slug, name, abilities) VALUES ($1, 'lead', 'Lead', $2)",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(&strong)
    .execute(&mut *creating)
    .await
    .unwrap();
    let racing = tokio::spawn({
        let hal = hal.clone();
        async move {
            let body = json!({"slug": "lead", "name": "Lead",
                              "abilities": {"content": "read", "schemas": false, "users": false}});
            send(&hal, "POST", "/api/admin/roles", Some(&body.to_string())).await
        }
    });
    // Commit once Hal's create waits on the slug, or has already answered without waiting.
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting || racing.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    creating.commit().await.unwrap();
    let res = racing.await.unwrap();
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], "role `lead` already exists");
    assert_eq!(abilities_of(&pool, "lead").await, strong);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_update_racing_a_delete_doesnt_bring_the_role_back(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let lead = json!({"slug": "lead", "name": "Lead",
                      "abilities": {"content": "read", "schemas": false, "users": false}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&lead.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    // Another Admin's delete of `lead`, not committed yet: the update still finds it.
    let mut deleting = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM roles WHERE slug = 'lead'")
        .execute(&mut *deleting)
        .await
        .unwrap();
    let racing = tokio::spawn({
        let admin = admin.clone();
        async move {
            let body = json!({"name": "Lead",
                              "abilities": {"content": "all", "schemas": false, "users": false}});
            send(
                &admin,
                "PUT",
                "/api/admin/roles/lead",
                Some(&body.to_string()),
            )
            .await
        }
    });
    // Commit once the update waits on the row, or has already answered without waiting.
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting || racing.is_finished() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    deleting.commit().await.unwrap();
    assert_problem(&racing.await.unwrap(), 404);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM roles WHERE slug = 'lead'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Returns once a query waits on a lock, or `task` has answered without waiting.
async fn until_waiting<T>(pool: &PgPool, task: &tokio::task::JoinHandle<T>) {
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting || task.is_finished() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Hal, a user manager who can't grant `content: all`, sends `method` to `lead` while an
/// Admin's raise of it to `content: all` is not committed yet. The write must not land.
async fn write_racing_a_raise(pool: PgPool, method: &str, body: Option<String>) {
    let admin = admin_app(pool.clone()).await;
    for role in [
        json!({"slug": "helper", "name": "Helper",
               "abilities": {"content": "read", "schemas": false, "users": true}}),
        json!({"slug": "lead", "name": "Lead",
               "abilities": {"content": "read", "schemas": false, "users": false}}),
    ] {
        let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let hal = app_as(&pool, "hal@example.com", "helper").await;
    let raised = json!({"content": "all", "schemas": false, "users": false});
    let mut raising = pool.begin().await.unwrap();
    sqlx::query("UPDATE roles SET abilities = $1 WHERE slug = 'lead'")
        .bind(&raised)
        .execute(&mut *raising)
        .await
        .unwrap();
    let method = method.to_owned();
    let racing =
        tokio::spawn(
            async move { send(&hal, &method, "/api/admin/roles/lead", body.as_deref()).await },
        );
    until_waiting(&pool, &racing).await;
    raising.commit().await.unwrap();
    let res = racing.await.unwrap();
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "stale", "{}", res.json);
    assert_eq!(abilities_of(&pool, "lead").await, raised);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manager_cant_cut_down_a_role_raised_meanwhile(pool: PgPool) {
    let cut = json!({"name": "Lead",
                     "abilities": {"content": "read", "schemas": false, "users": false}});
    write_racing_a_raise(pool, "PUT", Some(cut.to_string())).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manager_cant_delete_a_role_raised_meanwhile(pool: PgPool) {
    write_racing_a_raise(pool, "DELETE", None).await;
}
