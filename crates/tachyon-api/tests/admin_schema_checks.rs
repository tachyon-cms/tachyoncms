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

/// `users` is built in, so it's never renamed.
const USERS: &str = "users";

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_admins_check_fixtures_match_the_server(pool: PgPool) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/schema-checks.json"
    );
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
            .filter(|s| s != USERS)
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
        for other in &others {
            let res = send(
                &app,
                "POST",
                "/api/admin/collections",
                Some(&renamed(other).to_string()),
            )
            .await;
            assert_eq!(
                res.status, 201,
                "{name}: creating {}: {}",
                other["slug"], res.json
            );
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
                res.json["errors"][0]["path"].as_str().map(str::to_owned),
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
}
