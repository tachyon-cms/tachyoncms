//! The admin checks a schema before it sends it, mirroring the server's rules. Both sides
//! run the same fixture, so a case the admin refuses at a path is one the server refuses at
//! that path, with the message the fixture quotes, and a case it accepts is one the server
//! takes.

mod common;

use common::fixtures::suffix_slugs;
use common::{admin_app, send};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Rules about the slug itself: their cases keep the slug they were written with.
const SLUG_RULES: &[&str] = &["slug", "reservedSlug"];

/// Built in, so never renamed.
const BUILT_IN: &[&str] = &["users", "folders"];

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_admins_check_fixtures_match_the_server(pool: PgPool) {
    run_cases(
        pool,
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../admin/src/lib/builder/fixtures/schema-checks.json"
        ),
    )
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_admins_creator_presets_are_rules_the_server_takes(pool: PgPool) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/caller-default.json"
    );
    // Stored as written, so a draft holding a preset reads clean once saved.
    let answers = run_cases(pool, path).await;
    assert_eq!(answers.len(), 3);
    for (case, mut answer) in answers {
        if case["expected"].is_null() {
            // Labels the slug makes are filled into every answer, not stored.
            if case["schema"].get("labels").is_none() {
                answer["schema"].as_object_mut().unwrap().remove("labels");
            }
            assert_eq!(answer["schema"], case["schema"], "{}", case["name"]);
        }
    }
}

/// Sends each case of the fixture at `path` as the admin would, and fails listing every case
/// whose answer isn't the one it expects. Answers each case with the server's reply, its
/// slugs back as the fixture wrote them.
async fn run_cases(pool: PgPool, path: &str) -> Vec<(Value, Value)> {
    let mut answers = Vec::new();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = file["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    let app = admin_app(pool).await;
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let name = case["name"].as_str().unwrap();
        let rule = name.split(':').next().unwrap();
        // Collections can't be deleted, so each case gets slugs of its own.
        let suffix = match SLUG_RULES.contains(&rule) {
            true => String::new(),
            false => format!("_c{i}"),
        };
        let others: Vec<Value> = case["others"].as_array().cloned().unwrap_or_default();
        let slugs: Vec<String> = others
            .iter()
            .chain([&case["schema"]])
            .map(|s| s["slug"].as_str().unwrap().to_owned())
            .filter(|s| !BUILT_IN.contains(&s.as_str()))
            .collect();
        let renamed = |s: &Value| {
            let mut s = s.clone();
            suffix_slugs(&mut s, &slugs, &suffix);
            let slug = s["slug"].as_str().unwrap().to_owned();
            if slugs.contains(&slug) {
                s["slug"] = format!("{slug}{suffix}").into();
            }
            s
        };
        // An entry whose slug is already made is a change to it, so a later one can add
        // what needs the others first, such as a join.
        let mut made: Vec<String> = Vec::new();
        let mut setup_failed = false;
        for other in &others {
            let other = renamed(other);
            let slug = other["slug"].as_str().unwrap().to_owned();
            let res = match made.contains(&slug) {
                true => {
                    let uri = format!("/api/admin/collections/{slug}");
                    let body = json!({"schema": other, "confirm": true});
                    send(&app, "PUT", &uri, Some(&body.to_string())).await
                }
                false => {
                    send(
                        &app,
                        "POST",
                        "/api/admin/collections",
                        Some(&other.to_string()),
                    )
                    .await
                }
            };
            if !res.status.is_success() {
                failures.push(format!(
                    "{name}: making {slug}: {} {}",
                    res.status, res.json
                ));
                setup_failed = true;
                break;
            }
            made.push(slug);
        }
        if setup_failed {
            continue;
        }
        let schema = renamed(&case["schema"]);
        let res = match case["via"].as_str() {
            Some("put") => {
                let uri = format!(
                    "/api/admin/collections/{}",
                    schema["slug"].as_str().unwrap()
                );
                let body = json!({"schema": schema, "confirm": true});
                send(&app, "PUT", &uri, Some(&body.to_string())).await
            }
            _ => {
                send(
                    &app,
                    "POST",
                    "/api/admin/collections",
                    Some(&schema.to_string()),
                )
                .await
            }
        };
        answers.push((
            case.clone(),
            match suffix.is_empty() {
                true => res.json.clone(),
                false => serde_json::from_str(&res.json.to_string().replace(&suffix, "")).unwrap(),
            },
        ));
        let expected = &case["expected"];
        let status = res.status.as_u16();
        // The server names the slugs it was sent, which carry the suffix.
        let unsuffixed = |v: &Value| {
            let s = v.as_str().unwrap_or_default();
            match suffix.is_empty() {
                true => s.to_owned(),
                false => s.replace(&suffix, ""),
            }
        };
        let got = match status {
            422 => (
                // An upload node's path names its collection, which carries the suffix too.
                res.json["errors"][0]["path"]
                    .as_str()
                    .map(|_| unsuffixed(&res.json["errors"][0]["path"])),
                unsuffixed(&res.json["errors"][0]["message"]),
            ),
            _ => (None, unsuffixed(&res.json["detail"])),
        };
        let wrong = if expected.is_null() {
            !(200..300).contains(&status)
        } else {
            let path = expected["path"].as_str();
            let code = expected["code"].as_str();
            let message = expected["message"].as_str();
            let status_ok = match path {
                Some(_) => status == 422,
                None => status == 409,
            };
            !status_ok
                || got.0.as_deref() != path
                || code.is_some_and(|c| res.json["code"] != c)
                || message.is_none_or(|m| got.1 != m)
        };
        if wrong {
            failures.push(format!(
                "{name}: expected {expected}, got {status} path {:?} code {} message {:?}",
                got.0, res.json["code"], got.1
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    answers
}
