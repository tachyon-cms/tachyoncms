//! The upgrade drill's smoke test, against a live server on a restored database: a
//! released version's fixture (`tests/upgrade-fixtures/<tag>`) migrated by this binary,
//! or a fresh seed round-tripped through `pg_dump` and `pg_restore`. CI's `drill-upgrade`
//! and `drill-roundtrip` jobs run it; every test is ignored, as it needs that server.
//!
//! - `TACHYON_DRILL_URL`: the server, such as `http://127.0.0.1:3000`.
//! - `TACHYON_DRILL_EXPECT`: the fixture's `expect.json`.
//! - `TACHYON_DRILL_DATABASE_URL`: the server's database, for the job queue and for
//!   `tachyon users`.
//! - `TACHYON_DRILL_BIN`, optional: the `tachyon` to run `users` with, by default the
//!   one built beside this test.
//!
//! The tests share the server and run together. None of them changes a document
//! `expect.json` records, and `tachyon users set-password` changes an account other than
//! the Admin, so the others stay signed in.

use std::process::{Command, Stdio};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Fields a release after the fixture's adds to a document's answer, as
/// `(collection, field, last release without it)`; `"*"` is every collection. For a
/// fixture from that release or older they're taken out of the new answer before it's
/// hashed, so the hash still compares what the old release stored. A fixture this build
/// recorded (the round trip's, tagged `current`) keeps them. An entry names one
/// top-level field, as the answers are flat.
const ALLOWED_NEW_FIELDS: &[(&str, &str, &str)] = &[
    // A pending publish or unpublish, on a document whose draft the reader may read (#655).
    ("*", "_scheduled", "v0.7.0"),
];

/// `v1.2.3` as numbers; `None` for a tag that isn't a release, such as `current`.
fn release(tag: &str) -> Option<Vec<u64>> {
    tag.strip_prefix('v')?
        .split('.')
        .map(|n| n.parse().ok())
        .collect()
}

/// Whether a fixture tagged `tag` predates a field `without` is the last release without.
fn predates(tag: &str, without: &str) -> bool {
    let last = release(without).expect("ALLOWED_NEW_FIELDS names a release like v0.7.0");
    release(tag).is_some_and(|t| t <= last)
}

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set; see the file's header"))
}

fn expect() -> Value {
    let path = var("TACHYON_DRILL_EXPECT");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

/// Whether the fixture's scheduled publish is due by the database's clock. From then the
/// restored server runs it, and the scheduled document reads as published.
async fn schedule_due(expect: &Value) -> bool {
    let pool = sqlx::PgPool::connect(&var("TACHYON_DRILL_DATABASE_URL"))
        .await
        .unwrap();
    let due: bool = sqlx::query_scalar("SELECT $1::text::timestamptz <= now()")
        .bind(expect["scheduledJob"]["runAt"].as_str().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    due
}

/// The server, signed in as the fixture's Admin.
struct Drill {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Drill {
    async fn new(expect: &Value) -> Drill {
        let base = var("TACHYON_DRILL_URL").trim_end_matches('/').to_owned();
        let http = reqwest::Client::new();
        let admin = &expect["admin"];
        let body = json!({"email": admin["email"], "password": admin["password"], "bearer": true});
        let res = http
            .post(format!("{base}/api/auth/login"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = res.status();
        let answer: Value = res.json().await.unwrap();
        assert!(
            status.is_success(),
            "the Admin can't sign in: {status} {answer}"
        );
        let token = answer["token"].as_str().unwrap().to_owned();
        Drill { base, token, http }
    }

    /// `method` on `path` with `body` as JSON: the status and the JSON answer (null when
    /// empty).
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            req = req.json(&body);
        }
        answer(req.send().await.unwrap()).await
    }

    async fn ok(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let (status, answer) = self.call(method.clone(), path, body).await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {answer}"
        );
        answer
    }

    async fn get(&self, path: &str) -> Value {
        self.ok(reqwest::Method::GET, path, None).await
    }
}

async fn answer(res: reqwest::Response) -> (u16, Value) {
    let status = res.status().as_u16();
    let text = res.text().await.unwrap();
    let json = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (status, json)
}

/// `value` with `url` cut out of every string, as the fixture's `sha256WithoutPublicUrl`
/// was taken.
fn cut(value: Value, url: &str) -> Value {
    match value {
        Value::String(s) => Value::String(s.replace(url, "")),
        Value::Array(a) => Value::Array(a.into_iter().map(|v| cut(v, url)).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, cut(v, url))).collect()),
        other => other,
    }
}

/// The SHA-256 of `jq -cS .`: serde_json's map sorts its keys and prints compactly, as
/// `jq -cS` does for the values the seed writes.
fn hash(value: &Value) -> String {
    hex::encode(Sha256::digest(format!("{value}\n")))
}

#[tokio::test]
#[ignore]
async fn every_seeded_document_reads_back_the_same() {
    let expect = expect();
    let drill = Drill::new(&expect).await;
    let public_url = drill.get("/api/setup").await["publicUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    // Once published by its schedule, that document's answer changes; the schedule's
    // test checks it then.
    let published_by_schedule = if schedule_due(&expect).await {
        expect["scheduledJob"]["document"].as_str()
    } else {
        None
    };
    let mut wrong = Vec::new();
    let mut read = 0;
    for (collection, c) in expect["collections"].as_object().unwrap() {
        let draft = if c["drafts"] == true {
            "?draft=true"
        } else {
            ""
        };
        for id in c["ids"].as_array().unwrap() {
            let id = id.as_str().unwrap();
            let mut doc = drill.get(&format!("/api/{collection}/{id}{draft}")).await;
            let tag = expect["tag"].as_str().unwrap_or_default();
            for (_, field, _) in ALLOWED_NEW_FIELDS
                .iter()
                .filter(|(c, _, without)| (*c == "*" || c == collection) && predates(tag, without))
            {
                doc.as_object_mut().unwrap().remove(*field);
            }
            // Its stored file still serves, from the uploads that came with the dump.
            if let Some(url) = doc["url"].as_str().filter(|_| doc["filename"].is_string()) {
                let res = drill
                    .http
                    .get(url.replace(&public_url, &drill.base))
                    .bearer_auth(&drill.token)
                    .send()
                    .await
                    .unwrap();
                let status = res.status();
                let bytes = res.bytes().await.unwrap();
                assert!(
                    status.is_success(),
                    "{collection} {id}: its file {url}: {status}"
                );
                assert_eq!(Some(bytes.len() as u64), doc["filesize"].as_u64(), "{url}");
            }
            read += 1;
            if published_by_schedule == Some(id) {
                continue;
            }
            let doc = cut(doc, &public_url);
            if hash(&doc) != c["sha256WithoutPublicUrl"][id] {
                wrong.push(format!("{collection} {id}: {doc}"));
            }
        }
        // The bin still holds what was trashed. Users have no bin.
        if c["trash"].as_array().unwrap().is_empty() {
            continue;
        }
        let trash = drill
            .get(&format!("/api/{collection}/trash?limit=100"))
            .await;
        let mut held: Vec<&str> = trash["docs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["id"].as_str())
            .collect();
        held.sort_unstable();
        let mut want: Vec<&str> = c["trash"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        want.sort_unstable();
        for id in want {
            assert!(
                held.contains(&id),
                "{collection}: {id} is no longer in the bin"
            );
        }
    }
    assert!(read > 0, "expect.json records no documents");
    assert!(
        wrong.is_empty(),
        "answers that changed:\n{}",
        wrong.join("\n")
    );
}

#[tokio::test]
#[ignore]
async fn create_update_publish_upload_trash_restore_work() {
    use reqwest::Method;
    let drill = Drill::new(&expect()).await;
    let doc = drill
        .ok(
            Method::POST,
            "/api/kitchen",
            Some(json!({"title": "Drill: made"})),
        )
        .await;
    let id = doc["id"].as_str().unwrap().to_owned();
    let path = format!("/api/kitchen/{id}");
    drill
        .ok(
            Method::PATCH,
            &path,
            Some(json!({"title": "Drill: edited"})),
        )
        .await;
    drill
        .ok(Method::POST, &format!("{path}/publish"), None)
        .await;
    assert_eq!(drill.get(&path).await["title"], "Drill: edited");

    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/>"#;
    let form = reqwest::multipart::Form::new()
        .part(
            "file",
            reqwest::multipart::Part::bytes(svg.as_bytes().to_vec())
                .file_name("drill.svg")
                .mime_str("image/svg+xml")
                .unwrap(),
        )
        .text("_payload", r#"{"alt":"Drill upload"}"#);
    let res = drill
        .http
        .post(format!("{}/api/media", drill.base))
        .bearer_auth(&drill.token)
        .multipart(form)
        .send()
        .await
        .unwrap();
    let (status, media) = answer(res).await;
    assert!((200..300).contains(&status), "upload: {status} {media}");
    let media_id = media["id"].as_str().unwrap();
    let file = drill
        .http
        .get(format!(
            "{}/api/media/file/{}",
            drill.base,
            media["filename"].as_str().unwrap()
        ))
        .bearer_auth(&drill.token)
        .send()
        .await
        .unwrap();
    assert!(
        file.status().is_success(),
        "the upload's file: {}",
        file.status()
    );
    // The server cleans an SVG before storing it, so it's measured, not compared.
    let stored = file.bytes().await.unwrap();
    assert_eq!(Some(stored.len() as u64), media["filesize"].as_u64());
    assert!(stored.starts_with(b"<svg"), "{stored:?}");

    drill.ok(Method::DELETE, &path, None).await;
    let (status, _) = drill.call(Method::GET, &path, None).await;
    assert_eq!(status, 404, "a trashed document still reads");
    let trash = drill.get("/api/kitchen/trash?limit=100").await;
    assert!(
        trash["docs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == id),
        "{trash}"
    );
    drill
        .ok(
            Method::POST,
            &format!("/api/kitchen/trash/{id}/restore"),
            None,
        )
        .await;
    assert_eq!(drill.get(&path).await["title"], "Drill: edited");
    drill
        .ok(Method::DELETE, &format!("/api/media/{media_id}"), None)
        .await;
}

#[tokio::test]
#[ignore]
async fn a_seeded_documents_versions_list() {
    let expect = expect();
    let drill = Drill::new(&expect).await;
    let mut most = 0;
    for (collection, c) in expect["collections"].as_object().unwrap() {
        if c["drafts"] != true {
            continue;
        }
        for id in c["ids"].as_array().unwrap() {
            let id = id.as_str().unwrap();
            let list = drill
                .get(&format!("/api/{collection}/{id}/versions?limit=100"))
                .await;
            let versions = list["docs"].as_array().unwrap();
            assert!(!versions.is_empty(), "{collection} {id} lists no versions");
            for v in versions {
                let vid = v["id"].as_str().unwrap();
                drill
                    .get(&format!("/api/{collection}/{id}/versions/{vid}"))
                    .await;
            }
            most = most.max(versions.len());
        }
    }
    // The seed saves one document five times: create, two edits, publish, an edit.
    assert!(
        most >= 5,
        "no seeded document kept its history: at most {most} versions"
    );
}

#[tokio::test]
#[ignore]
async fn the_seeded_schedule_is_still_queued() {
    let expect = expect();
    let job = &expect["scheduledJob"];
    let id: uuid::Uuid = job["id"].as_str().unwrap().parse().unwrap();
    let (collection, document) = (
        job["collection"].as_str().unwrap(),
        job["document"].as_str().unwrap(),
    );
    let pool = sqlx::PgPool::connect(&var("TACHYON_DRILL_DATABASE_URL"))
        .await
        .unwrap();
    // A fixture outlives its schedule's date (seed.sh): from then the restored server
    // runs the job, so the test checks whichever state the database's clock says is due.
    let read = || async {
        sqlx::query_as::<
            _,
            (
                String,
                String,
                Option<uuid::Uuid>,
                String,
                bool,
                Option<String>,
            ),
        >(
            "SELECT state, kind, document_id, to_char(run_at AT TIME ZONE 'UTC', \
             'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), run_at <= now(), payload->>'version' \
             FROM jobs WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&pool)
        .await
        .unwrap()
        .expect("the scheduled job is gone")
    };
    let (mut state, kind, job_document, run_at, due, version) = read().await;
    assert_eq!(kind, job["kind"].as_str().unwrap());
    assert_eq!(
        job_document.map(|d| d.to_string()).as_deref(),
        Some(document)
    );
    assert_eq!(run_at, job["runAt"].as_str().unwrap());
    let drill = Drill::new(&expect).await;
    let schedule_path = format!("/api/{collection}/{document}/schedule");
    if !due {
        assert_eq!(state, "queued");
        let schedule = drill.get(&schedule_path).await;
        assert_eq!(schedule["publishAt"], job["runAt"], "{schedule}");
    } else {
        // Due before the server started, so its workers take it within a few polls.
        for _ in 0..300 {
            if state != "queued" && state != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            state = read().await.0;
        }
        assert_eq!(state, "done", "the due publish didn't run");
        let published = drill.get(&format!("/api/{collection}/{document}")).await;
        assert_eq!(published["status"], "published", "{published}");
        assert!(published["publishedAt"].is_string(), "{published}");
        // What went live is the version the schedule held.
        let version = version.expect("the publish job names no version");
        let held = drill
            .get(&format!("/api/{collection}/{document}/versions/{version}"))
            .await;
        let data = held["data"].as_object().expect("the version has no data");
        assert!(!data.is_empty(), "{held}");
        for (field, value) in data {
            assert_eq!(&published[field], value, "{field}: {published}");
        }
        let schedule = drill.get(&schedule_path).await;
        assert_eq!(schedule["publishAt"], Value::Null, "{schedule}");
    }
    pool.close().await;
}

#[tokio::test]
#[ignore]
async fn tachyon_users_set_password_works_on_the_restored_database() {
    // An account the fixture recorded, but not the one the other tests are signed in as.
    let expect = expect();
    let drill = Drill::new(&expect).await;
    let mut email = None;
    for id in expect["collections"]["users"]["ids"].as_array().unwrap() {
        let user = drill
            .get(&format!("/api/users/{}", id.as_str().unwrap()))
            .await;
        let found = user["email"].as_str().expect("an account with no email");
        if found != expect["admin"]["email"] {
            email = Some(found.to_owned());
            break;
        }
    }
    let email = email.expect("expect.json records no account but the signed-in Admin");
    let password = "a drill passphrase, long enough";
    let mut cmd = Command::new(
        std::env::var("TACHYON_DRILL_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_tachyon").into()),
    );
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut child = cmd
        .args(["users", "set-password", &email])
        .current_dir(dir.path())
        .env("TACHYON_DATABASE_URL", var("TACHYON_DRILL_DATABASE_URL"))
        .env("TACHYON_AUTH__BREACH_CHECK", "false")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let base = var("TACHYON_DRILL_URL").trim_end_matches('/').to_owned();
    let res = reqwest::Client::new()
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"email": email, "password": password, "bearer": true}))
        .send()
        .await
        .unwrap();
    let (status, body) = answer(res).await;
    assert_eq!(status, 200, "the new password doesn't sign in: {body}");
}

#[test]
fn only_an_older_fixture_drops_a_newer_field() {
    assert!(predates("v0.6.0", "v0.7.0"));
    assert!(predates("v0.7.0", "v0.7.0"));
    assert!(!predates("v0.8.0", "v0.7.0"));
    assert!(!predates("v0.10.0", "v0.7.0"));
    assert!(!predates("current", "v0.7.0"));
}
