//! The admin's shared fixtures hold only schemas the server accepts, so a condition path
//! the server refuses never becomes a fixture.

mod common;

use common::fixtures::suffix_slugs;
use common::{admin_app, send};
use serde_json::Value;
use sqlx::PgPool;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_condition_fixtures_are_accepted_schemas(pool: PgPool) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/form/fixtures/conditions.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    let app = admin_app(pool).await;
    // Collections can't be deleted, so each fixture's slugs get its own suffix.
    for (i, fixture) in fixtures.iter().enumerate() {
        let suffix = format!("_{i}");
        let schemas = fixture["schemas"].as_array().unwrap();
        let slugs: Vec<String> = schemas
            .iter()
            .map(|s| s["slug"].as_str().unwrap().to_owned())
            .collect();
        for s in schemas {
            let mut s = s.clone();
            let slug = format!("{}{suffix}", s["slug"].as_str().unwrap());
            s["slug"] = slug.into();
            suffix_slugs(&mut s, &slugs, &suffix);
            let res = send(&app, "POST", "/api/admin/collections", Some(&s.to_string())).await;
            assert_eq!(res.status, 201, "{}: {}", fixture["name"], res.json);
        }
    }
}

#[test]
fn admin_roundtrip_fixtures_are_in_the_servers_compact_form() {
    // The builder's draft is clean only if what it loaded is what the server stores, so each
    // fixture has to come back from `to_compact_json` unchanged.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/roundtrip.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let schema: tachyon_core::schema::CollectionSchema =
            serde_json::from_value(f.clone()).unwrap();
        assert_eq!(schema.to_compact_json(), f, "{}", f["slug"]);
    }
}

/// Runs what a save runs on a fixture's `schema`, with its `others` in place: option types,
/// parsing, unknown keys, shared blocks, the schema's own check, then the targets in other
/// schemas. Answers the fixture, for its own assertions.
fn server_takes(path: &str) -> Value {
    use tachyon_core::schema::CollectionSchema;
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let inputs: Vec<&Value> = [&file["schema"]]
        .into_iter()
        .chain(file["others"].as_array().unwrap())
        .collect();
    let raw: Vec<CollectionSchema> = inputs
        .iter()
        .map(|v| {
            CollectionSchema::check_option_types(v)
                .unwrap_or_else(|e| panic!("{}: {e}", v["slug"]));
            let schema: CollectionSchema = serde_json::from_value((*v).clone()).unwrap();
            schema
                .reject_unknown_options(v)
                .unwrap_or_else(|e| panic!("{}: {e}", v["slug"]));
            schema
        })
        .collect();
    let world: Vec<CollectionSchema> = raw
        .iter()
        .map(|s| {
            let expanded = s
                .expand(|slug: &str| raw.iter().find(|r| r.slug == slug))
                .unwrap_or_else(|e| panic!("{}: {e}", s.slug));
            expanded
                .check()
                .unwrap_or_else(|e| panic!("{}: {e}", s.slug));
            expanded
        })
        .collect();
    // As the save's `check_virtuals` runs them on the saved schema, `world[0]`.
    let lookup = |slug: &str| world.iter().find(|c| c.slug == slug);
    world[0]
        .check_virtual_targets(lookup)
        .and_then(|()| world[0].check_join_targets(lookup))
        .and_then(|()| world[0].check_link_targets(lookup))
        .unwrap();
    file
}

#[test]
fn admin_add_field_fixture_is_a_schema_the_server_takes() {
    // Add field writes each type as this fixture has it (AddField.svelte.test.ts).
    let file = server_takes(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/add-field.json"
    ));
    // One field of every type the picker offers, after the title and author it starts
    // from, then Flexible content from a shared block.
    assert_eq!(
        file["schema"]["fields"].as_array().unwrap().len(),
        2 + 24 + 1
    );
}

#[test]
fn admin_settings_fixture_is_a_schema_the_server_takes() {
    // The settings forms write each kind's options as this fixture has them
    // (options/*.svelte.test.ts), every one set away from its default.
    let file = server_takes(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/settings.json"
    ));
    // And as the server stores them, so a draft holding them reads clean once saved.
    let schema: tachyon_core::schema::CollectionSchema =
        serde_json::from_value(file["schema"].clone()).unwrap();
    assert_eq!(schema.to_compact_json(), file["schema"]);
}

#[test]
fn admin_password_checks_match_check_password() {
    // password.ts mirrors `check_password`; both run this fixture so they can't drift.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/users/fixtures/password-checks.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let got = match tachyon_core::auth::check_password(
            f["password"].as_str().unwrap(),
            f["email"].as_str().unwrap(),
        ) {
            Ok(()) => Value::Null,
            Err("a password needs at least 12 characters") => "short".into(),
            Err("a password can be at most 256 characters") => "long".into(),
            Err("a password can't be one character repeated") => "repeated".into(),
            Err("a password can't be the account's email") => "email".into(),
            Err(e) => panic!("no fixture name for {e:?}"),
        };
        assert_eq!(got, f["problem"], "{}", f["password"]);
    }
}

#[test]
fn admin_ability_covers_match_covers() {
    // roles.ts mirrors `Abilities::covers`; both run this fixture so they can't drift.
    use tachyon_core::auth::Abilities;
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/users/fixtures/abilities-cover.json"
    );
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let all: Vec<Abilities> = serde_json::from_value(file["abilities"].clone()).unwrap();
    let covers: Vec<Vec<bool>> = serde_json::from_value(file["covers"].clone()).unwrap();
    assert_eq!(all.len(), 12);
    assert_eq!(covers.len(), 12);
    for (i, a) in all.iter().enumerate() {
        assert_eq!(covers[i].len(), 12);
        for (j, b) in all.iter().enumerate() {
            assert_eq!(covers[i][j], a.covers(b), "{a:?} covers {b:?}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_role_checks_match_the_servers_check(pool: PgPool) {
    // roles.ts `checkRole` mirrors roles.rs `check`; both run this fixture so they can't
    // drift. `check` is private, so each row goes through the add-role route it guards.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/users/fixtures/role-checks.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    let app = admin_app(pool).await;
    for f in fixtures {
        let body = serde_json::json!({
            "slug": f["slug"],
            "name": f["name"],
            "abilities": {"content": "read", "schemas": false, "users": false},
        });
        let res = send(&app, "POST", "/api/admin/roles", Some(&body.to_string())).await;
        let errors: Vec<&Value> = f["errors"].as_array().unwrap().iter().collect();
        if errors.is_empty() {
            assert_eq!(res.status, 201, "{f}: {}", res.json);
        } else {
            assert_eq!(res.status, 422, "{f}: {}", res.json);
            let paths: Vec<&Value> = res.json["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| &e["path"])
                .collect();
            assert_eq!(paths, errors, "{f}");
        }
    }
}

#[test]
fn admin_rules_naming_matches_named_roles() {
    // roles.ts `rulesNaming` mirrors `named_roles`; both run this fixture so they can't
    // drift. A row the server refuses to parse names nobody, as it can never be stored.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/users/fixtures/named-roles.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let parsed =
            serde_json::from_value::<tachyon_core::schema::CollectionSchema>(f["schema"].clone());
        if f["refused"] == true {
            let e = parsed.expect_err(f["name"].as_str().unwrap()).to_string();
            assert!(e.contains("unknown field"), "{}: {e}", f["name"]);
            assert_eq!(f["named"], serde_json::json!([]), "{}", f["name"]);
            continue;
        }
        let schema = parsed.unwrap_or_else(|e| panic!("{}: {e}", f["name"]));
        let named: Vec<String> = tachyon_core::access::named_roles(&schema)
            .into_iter()
            .collect();
        assert_eq!(serde_json::json!(named), f["named"], "{}", f["name"]);
    }
}

#[test]
fn admin_scope_fixtures_match_parse_scopes_and_scope_allows() {
    // scopes.ts mirrors `parse_scopes` and what each scope includes (`scope_allows`); both
    // run this fixture so they can't drift.
    use tachyon_core::auth::{Action, Scope, parse_scopes, scopes_allow};
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/users/fixtures/scopes.json"
    );
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let scope = |column: &str, c: &str| match column {
        "read" => Scope::Read(c.into()),
        "readDrafts" => Scope::ReadDrafts(c.into()),
        "write" => Scope::Write(c.into()),
        "publish" => Scope::Publish(c.into()),
        "share" => Scope::Share(c.into()),
        _ => panic!("no column {column}"),
    };
    let rows = file["scopes"].as_array().unwrap();
    assert!(!rows.is_empty());
    for f in rows {
        let s = f["scope"].as_str().unwrap();
        let parsed = parse_scopes(&[s.to_owned()]);
        assert_eq!(parsed.is_ok(), f["valid"] == true, "{s}: {parsed:?}");
        if let Some(row) = f["row"].as_str() {
            let column = f["column"].as_str().unwrap();
            assert_eq!(parsed.unwrap(), [scope(column, row)], "{s}");
        } else if f["valid"] == true {
            assert_eq!(parsed.unwrap(), [Scope::Admin], "{s}");
        }
    }
    // What each column's own scope is for. Share links aren't an `Action`: `may_share`
    // (crate-private) grants them to `share` and `admin` alone, so no other column
    // includes Share. keys.rs:406 pins that over HTTP for every other column.
    let own = |column: &str| -> &[Action] {
        match column {
            "read" => &[Action::Read],
            "readDrafts" => &[Action::ReadDrafts],
            "write" => &[
                Action::Create,
                Action::Update,
                Action::Delete,
                Action::UpdateGlobal,
                Action::ReadVersions,
            ],
            "publish" => &[Action::Publish],
            "share" => &[],
            _ => panic!("no column {column}"),
        }
    };
    let implies = file["implies"].as_object().unwrap();
    assert_eq!(implies.len(), 5);
    for (col, includes) in implies {
        for other in implies.keys().filter(|o| *o != col) {
            let want = includes.as_array().unwrap().iter().any(|i| i == other);
            let got = other != "share"
                && own(other)
                    .iter()
                    .all(|a| scopes_allow(&[scope(col, "posts")], *a, "posts"));
            assert_eq!(got, want, "{col} implies {other}");
        }
        // A tick on All content includes that column, and what it implies, everywhere.
        for a in own(col).iter().chain(
            includes
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|i| own(i.as_str().unwrap())),
        ) {
            assert!(
                scopes_allow(&[scope(col, "*")], *a, "posts"),
                "*:{col} {a:?}"
            );
        }
        // And nothing on another collection.
        for a in own(col) {
            assert!(
                !scopes_allow(&[scope(col, "pages")], *a, "posts"),
                "pages:{col} {a:?}"
            );
        }
    }
}
