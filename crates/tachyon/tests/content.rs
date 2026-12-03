//! `tachyon content push` as a process, against a real server on a test database (spec
//! D16). "No writes" means no new `documents`, `versions` or `files` rows and every
//! `updated_at` unchanged, read from the database before and after.

mod support;

use std::path::Path;
use std::process::{Command, Output};

use reqwest::Method;
use serde_json::{Value, json};
use sqlx::PgPool;

/// Writes `text` to `dir/rel`, making its folders.
fn put(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A finished push: its exit code and what it printed.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "exit {:?}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.stdout, self.stderr
        )
    }
}

/// `tachyon content push <dir> <extra>` against the server on `port` with `key`.
async fn push(port: u16, key: &str, dir: &Path, extra: &[&str]) -> Run {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("TACHYON_") || name.ends_with("_PROXY") {
            cmd.env_remove(k);
        }
    }
    cmd.args(["content", "push"])
        .arg(dir)
        .args(extra)
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .env("TACHYON_API_KEY", key);
    let out: Output = tokio::task::spawn_blocking(move || cmd.output().unwrap())
        .await
        .unwrap();
    Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Row counts of `documents`, `versions` and `files`, and every document's `updated_at`.
async fn writes(pool: &PgPool) -> (i64, i64, i64, Vec<String>) {
    let n = |q: &'static str| async move {
        sqlx::query_scalar::<_, i64>(q)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let stamps = sqlx::query_scalar::<_, String>(
        "SELECT id::text || ' ' || updated_at::text FROM documents ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (
        n("SELECT count(*) FROM documents").await,
        n("SELECT count(*) FROM versions").await,
        n("SELECT count(*) FROM files").await,
        stamps,
    )
}

/// A server with `authors`, `posts` (drafts, linking authors), `parts` (drafts, linking
/// each other) and a `settings` global never saved; its port, an Admin, and a `*:write` key.
async fn site(pool: PgPool) -> (u16, support::Admin, String) {
    let (port, admin) = support::serve(pool).await;
    for schema in [
        json!({"slug": "authors", "fields": [
            {"name": "name", "type": "text"},
            {"name": "slug", "type": "slug"},
        ]}),
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text", "maxLength": 40},
            {"name": "slug", "type": "slug"},
            {"name": "summary", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "content", "type": "richText"},
        ]}),
        json!({"slug": "parts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
            {"name": "next", "type": "relationship", "relationTo": "parts"},
        ]}),
        json!({"slug": "settings", "kind": "global", "fields": [
            {"name": "tagline", "type": "text"},
        ]}),
    ] {
        support::apply_schema(&admin, schema).await;
    }
    let key = support::key(&admin, &["*:write"]).await;
    (port, admin, key)
}

/// `GET path` as the Admin: the JSON answer.
async fn get(admin: &support::Admin, path: &str) -> Value {
    let (status, res) = admin.send(Method::GET, path, None).await;
    assert_eq!(status, 200, "{path}: {res}");
    res
}

/// The one document in `c` whose slug is `slug`, its draft where `c` has drafts.
async fn by_slug(admin: &support::Admin, c: &str, slug: &str) -> Value {
    let draft = if c == "authors" { "" } else { "&draft=true" };
    let res = get(
        admin,
        &format!("/api/{c}?where[slug][equals]={slug}&depth=0{draft}"),
    )
    .await;
    let docs = res["docs"].as_array().unwrap();
    assert_eq!(docs.len(), 1, "{c}/{slug}: {res}");
    docs[0].clone()
}

fn sample(dir: &Path) {
    put(dir, "authors/ann.md", "---\nname: Ann\n---\n");
    put(
        dir,
        "posts/hello-world.md",
        "---\ntitle: Hello world\nauthor: ann\n---\nThe *first* post.\n",
    );
    put(
        dir,
        "posts/intro.json",
        r#"{"title": "Intro", "summary": "Where to start"}"#,
    );
    put(dir, "globals/settings.json", r#"{"tagline": "Hi"}"#);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn push_twice_writes_nothing_the_second_time(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    sample(dir.path());

    let first = push(port, &key, dir.path(), &[]).await;
    assert_eq!(first.code, Some(0), "{first:?}");
    let lines = first.lines();
    let at = |prefix: &str| {
        lines
            .iter()
            .position(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("no line {prefix:?}: {first:?}"))
    };
    // The post links the author made in this run, so it's written after it.
    assert!(at("+ create authors/ann") < at("+ create posts/hello-world"));
    at("+ create posts/intro");
    at("+ create globals/settings");
    assert!(first.stdout.contains("(posts/hello-world.md)"), "{first:?}");
    assert_eq!(
        lines.last(),
        Some(&"pushed 4: 4 created, 0 updated, 0 unchanged, 0 failed"),
        "{first:?}"
    );
    let ann = by_slug(&admin, "authors", "ann").await;
    let post = by_slug(&admin, "posts", "hello-world").await;
    assert_eq!(post["author"], ann["id"]);
    assert_eq!(post["title"], "Hello world");
    assert_eq!(get(&admin, "/api/globals/settings").await["tagline"], "Hi");

    let before = writes(&pool).await;
    let second = push(port, &key, dir.path(), &[]).await;
    assert_eq!(second.code, Some(0), "{second:?}");
    let lines = second.lines();
    let (summary, rest) = lines.split_last().unwrap();
    assert_eq!(rest.len(), 4, "{second:?}");
    assert!(rest.iter().all(|l| l.starts_with("= ")), "{second:?}");
    assert_eq!(
        *summary, "pushed 4: 0 created, 0 updated, 4 unchanged, 0 failed",
        "{second:?}"
    );
    assert!(second.stderr.is_empty(), "{second:?}");
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn dry_run_writes_nothing(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    sample(dir.path());
    put(dir.path(), "posts/_draft.md", "---\ntitle: Hidden\n---\n");

    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &["--dry-run"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.stdout.contains("+ create posts/hello-world"), "{run:?}");
    assert!(run.stdout.contains("+ create globals/settings"), "{run:?}");
    assert!(
        run.stdout
            .ends_with("pushed 4: 4 created, 0 updated, 0 unchanged, 0 failed\n"),
        "{run:?}"
    );
    // The hidden name is one count line.
    assert!(run.stderr.contains("! 1 hidden name skipped"), "{run:?}");
    assert_eq!(writes(&pool).await, before);

    // Pushed for real, then changed: the dry run names the change and writes nothing.
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    put(
        dir.path(),
        "posts/intro.json",
        r#"{"title": "Start here", "summary": "Where to start"}"#,
    );
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &["--dry-run"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(
        run.lines().contains(&"~ update posts/intro: title"),
        "{run:?}"
    );
    assert_eq!(writes(&pool).await, before);
    assert_eq!(by_slug(&admin, "posts", "intro").await["title"], "Intro");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_422_file_fails_and_the_rest_go(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    sample(dir.path());
    let long = "x".repeat(41);
    put(
        dir.path(),
        "posts/long.md",
        &format!("---\ntitle: {long}\n---\n"),
    );
    // A file that can't be read fails too, before any request.
    put(dir.path(), "posts/typo.md", "---\ntitel: A\n---\n");

    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr
            .lines()
            .any(|l| l.starts_with("✗ posts/long.md: title: ")),
        "{run:?}"
    );
    assert!(
        run.stderr
            .contains("✗ posts/typo.md: `titel` isn't a field of posts"),
        "{run:?}"
    );
    assert!(run.stdout.contains("+ create posts/hello-world"), "{run:?}");
    assert!(
        run.stdout
            .ends_with("pushed 6: 4 created, 0 updated, 0 unchanged, 2 failed\n"),
        "{run:?}"
    );
    by_slug(&admin, "posts", "intro").await;
    let none = get(&admin, "/api/posts?where[slug][equals]=long&draft=true").await;
    assert_eq!(none["docs"], json!([]));
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_are_refused_with_one_line(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "users/ann.md", "---\nname: Ann\n---\n");
    put(dir.path(), "users/bob.json", r#"{"name": "Bob"}"#);
    put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");

    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    let refused: Vec<&str> = run
        .stderr
        .lines()
        .filter(|l| l.contains("users can't be pushed"))
        .collect();
    assert_eq!(
        refused,
        ["✗ users: users can't be pushed: passwords can't travel in files"],
        "{run:?}"
    );
    assert!(run.stdout.contains("+ create authors/ann"), "{run:?}");
    by_slug(&admin, "authors", "ann").await;
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn link_cycles_between_new_documents_converge(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "parts/part-1.md",
        "---\ntitle: One\nnext: part-2\n---\n",
    );
    put(
        dir.path(),
        "parts/part-2.md",
        "---\ntitle: Two\nnext: part-1\n---\n",
    );

    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.stdout.contains("+ create parts/part-1"), "{run:?}");
    assert!(run.stdout.contains("+ create parts/part-2"), "{run:?}");
    let one = by_slug(&admin, "parts", "part-1").await;
    let two = by_slug(&admin, "parts", "part-2").await;
    assert_eq!(one["next"], two["id"]);
    assert_eq!(two["next"], one["id"]);
    assert_eq!(one["title"], "One");

    let before = writes(&pool).await;
    let again = push(port, &key, dir.path(), &[]).await;
    assert_eq!(again.code, Some(0), "{again:?}");
    assert_eq!(again.lines()[..2], ["= parts/part-1", "= parts/part-2"]);
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_removed_key_leaves_the_server_value(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    let file = "posts/intro.md";
    put(dir.path(), file, "---\ntitle: Intro\nsummary: Short\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));

    put(dir.path(), file, "---\ntitle: Intro again\n---\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(
        run.lines().contains(&"~ update posts/intro: title"),
        "{run:?}"
    );
    let doc = by_slug(&admin, "posts", "intro").await;
    assert_eq!(doc["title"], "Intro again");
    assert_eq!(doc["summary"], "Short");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn null_clears_it(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    let file = "posts/intro.md";
    put(dir.path(), file, "---\ntitle: Intro\nsummary: Short\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));

    put(dir.path(), file, "---\ntitle: Intro\nsummary: null\n---\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(
        run.lines().contains(&"~ update posts/intro: summary"),
        "{run:?}"
    );
    assert_eq!(
        by_slug(&admin, "posts", "intro").await["summary"],
        Value::Null
    );
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_collection_folders_named_are_pushed(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    sample(dir.path());

    let run = push(port, &key, dir.path(), &["--collection", "authors"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        run.lines(),
        [
            "+ create authors/ann                  (authors/ann.md)",
            "pushed 1: 1 created, 0 updated, 0 unchanged, 0 failed"
        ],
        "{run:?}"
    );
    by_slug(&admin, "authors", "ann").await;
    let none = get(&admin, "/api/posts?draft=true").await;
    assert_eq!(none["docs"], json!([]));

    // A name no folder has stops the run before anything is written.
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &["--collection", "post"]).await;
    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(run.stderr.contains("--collection post: "), "{run:?}");
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn published_copies_wait_for_publish(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "posts/intro.json",
        r#"{"title": "Intro", "_published": {"title": "Old"}}"#,
    );
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr
            .contains("✗ posts/intro.json: `_published` is read by push --publish (step 7)"),
        "{run:?}"
    );
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

/// File names and server text are untrusted: control and bidi characters print escaped.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn printed_names_escape_control_and_bidi_characters(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "posts/evil\u{202e}gpj.md",
        "---\ntitle: A\n---\n",
    );
    put(dir.path(), "posts/bell\u{7}.md", "---\ntitle: A\n---\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(!run.stderr.contains('\u{202e}'), "{run:?}");
    assert!(!run.stderr.contains('\u{7}'), "{run:?}");
    assert!(run.stderr.contains("\\u{202e}"), "{run:?}");
    assert!(run.stderr.contains("\\u{7}"), "{run:?}");
    admin.close().await;
}
