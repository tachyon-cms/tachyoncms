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
    content("push", port, key, dir, extra).await
}

/// `tachyon content pull <dir> <extra>` against the server on `port` with `key`.
async fn pull(port: u16, key: &str, dir: &Path, extra: &[&str]) -> Run {
    content("pull", port, key, dir, extra).await
}

/// `tachyon content <command> <dir> <extra>` against the server on `port` with `key`.
async fn content(command: &str, port: u16, key: &str, dir: &Path, extra: &[&str]) -> Run {
    content_with(command, port, &[("TACHYON_API_KEY", key)], dir, extra).await
}

/// `content`, with the key given by `key_vars`, such as `TACHYON_API_KEY_FILE` and a path.
async fn content_with(
    command: &str,
    port: u16,
    key_vars: &[(&str, &str)],
    dir: &Path,
    extra: &[&str],
) -> Run {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("TACHYON_") || name.ends_with("_PROXY") {
            cmd.env_remove(k);
        }
    }
    cmd.args(["content", command])
        .arg(dir)
        .args(extra)
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .envs(key_vars.iter().copied());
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
            {"name": "content", "type": "richText", "relationTo": ["authors"]},
        ]}),
        json!({"slug": "parts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text", "maxLength": 40},
            {"name": "slug", "type": "slug"},
            {"name": "next", "type": "relationship", "relationTo": "parts"},
        ]}),
        // No drafts, and a required link: a cycle here can't be made without its links.
        json!({"slug": "chain", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "next", "type": "relationship", "relationTo": "chain", "required": true},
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

/// A database a test makes beside its own, dropped however the test ends: a failed
/// assertion would otherwise leave it on the server.
struct Scratch {
    name: String,
    /// The test's own database, to drop it from.
    on: sqlx::postgres::PgConnectOptions,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        use sqlx::Connection;
        let (name, on) = (self.name.clone(), self.on.clone());
        // Drop can't await, and the test's runtime may be unwinding: use a runtime of
        // its own, on a thread of its own.
        let dropped = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async {
                let mut c = sqlx::PgConnection::connect_with(&on).await?;
                let sql = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(&mut c)
                    .await?;
                c.close().await
            })
            .map_err(std::io::Error::other)
        })
        .join();
        if !std::thread::panicking() {
            dropped.unwrap().unwrap();
        }
    }
}

/// A second database beside the test's, `pull_b_<pid>_<tag>`, and a pool on it. The
/// database goes when the `Scratch` drops; close the pool first.
async fn second_db(pool: &PgPool, tag: &str) -> (Scratch, PgPool) {
    let name = format!("pull_b_{}_{tag}", std::process::id());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(pool)
        .await
        .unwrap();
    let on = (*pool.connect_options()).clone();
    let b = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(on.clone().database(&name))
        .await
        .unwrap();
    (Scratch { name, on }, b)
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

/// `TACHYON_API_KEY_FILE` gives the key; a run that stops over it never prints the key.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_api_key_comes_from_a_file(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let secrets = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = secrets.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let path = file("api-key", &format!("{key}\n"));
    let dir = tempfile::tempdir().unwrap();
    let pull_with = |vars: Vec<(&'static str, String)>| {
        let dir = dir.path().to_owned();
        async move {
            let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
            content_with("pull", port, &vars, &dir, &[]).await
        }
    };
    let run = pull_with(vec![("TACHYON_API_KEY_FILE", path.clone())]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    // A file that can't be read stops the run, naming it.
    let missing = secrets.path().join("missing").to_str().unwrap().to_owned();
    let run = pull_with(vec![("TACHYON_API_KEY_FILE", missing)]).await;
    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(run.stderr.contains("TACHYON_API_KEY_FILE"), "{run:?}");
    // Both forms holding the key: both are read, and the refusal names neither value.
    let run = pull_with(vec![
        ("TACHYON_API_KEY", key.clone()),
        ("TACHYON_API_KEY_FILE", path),
    ])
    .await;
    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(run.stderr.contains("not both"), "{run:?}");
    assert!(!format!("{run:?}").contains(&key), "{run:?}");
    // A key from a file that the server refuses: sent, refused, and not printed back.
    let wrong = format!("{key}x");
    let run = pull_with(vec![("TACHYON_API_KEY_FILE", file("wrong", &wrong))]).await;
    assert_eq!(run.code, Some(2), "{run:?}");
    assert!(!format!("{run:?}").contains(&key), "{run:?}");
    admin.close().await;
}

/// `+ create` lines keep one column for their files, however long a slug: the longest
/// name the run creates sets it, and short runs keep the usual width.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_lines_stay_aligned_past_a_long_slug(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    sample(dir.path());
    let long = "where-tachyoncms-is-headed-next";
    put(
        dir.path(),
        &format!("posts/{long}.json"),
        r#"{"title": "L"}"#,
    );
    let run = push(port, &key, dir.path(), &["--dry-run"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let creates: Vec<&str> = (run.lines().into_iter())
        .filter(|l| l.starts_with("+ create"))
        .collect();
    assert_eq!(creates.len(), 5, "{run:?}");
    let column = |l: &str| l.find(" (").unwrap();
    assert!(
        creates.iter().all(|l| column(l) == column(creates[0])),
        "{run:?}"
    );
    let want = format!("+ create posts/{long} (posts/{long}.json)");
    assert!(creates.contains(&want.as_str()), "{run:?}");
    // Short names only: the usual width.
    std::fs::remove_file(dir.path().join(format!("posts/{long}.json"))).unwrap();
    let run = push(port, &key, dir.path(), &["--dry-run"]).await;
    let intro = format!("+ create {:<28} (posts/intro.json)", "posts/intro");
    assert!(run.lines().contains(&intro.as_str()), "{run:?}");
    // A global already saved is updated, not created: its long name widens nothing.
    let global = "site_wide_announcement_banner";
    support::apply_schema(
        &admin,
        json!({"slug": global, "kind": "global", "fields": [{"name": "text", "type": "text"}]}),
    )
    .await;
    let at = format!("/api/globals/{global}");
    let (status, res) = (admin.send(Method::PATCH, &at, Some(json!({"text": "a"})))).await;
    assert_eq!(status, 200, "{res}");
    put(
        dir.path(),
        &format!("globals/{global}.json"),
        r#"{"text": "b"}"#,
    );
    let run = push(port, &key, dir.path(), &["--dry-run"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.lines().contains(&intro.as_str()), "{run:?}");
    admin.close().await;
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
    std::fs::write(dir.path().join("posts/bad.md"), b"\xff").unwrap();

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
            .contains("✗ posts/typo.md: `titel` isn't a field of posts this key can see"),
        "{run:?}"
    );
    // A read error names the file once.
    assert!(
        run.stderr
            .lines()
            .any(|l| l == "✗ posts/bad.md isn't UTF-8"),
        "{run:?}"
    );
    assert!(run.stdout.contains("+ create posts/hello-world"), "{run:?}");
    assert!(
        run.stdout
            .ends_with("pushed 7: 4 created, 0 updated, 0 unchanged, 3 failed\n"),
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
    assert_eq!(run.code, Some(0), "{run:?}");
    let refused: Vec<&str> = run
        .stderr
        .lines()
        .filter(|l| l.contains("users can't be pushed"))
        .collect();
    assert_eq!(
        refused,
        ["! users: skipped; users can't be pushed: passwords can't travel in files"],
        "{run:?}"
    );
    assert!(run.stdout.contains("+ create authors/ann"), "{run:?}");
    assert!(
        run.stdout
            .ends_with("pushed 1: 1 created, 0 updated, 0 unchanged, 0 failed\n"),
        "{run:?}"
    );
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

/// How many versions the document `id` has.
async fn versions(pool: &PgPool, id: &Value) -> i64 {
    let id: uuid::Uuid = id.as_str().unwrap().parse().unwrap();
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM versions WHERE document_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_prints_at_most_20_errors(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    let keys: String = (1..=25).map(|n| format!("k{n}: x\n")).collect();
    put(dir.path(), "posts/many.md", &format!("---\n{keys}---\n"));
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    let lines: Vec<&str> = run.stderr.lines().collect();
    assert_eq!(lines.len(), 21, "{run:?}");
    assert!(
        lines[..20]
            .iter()
            .all(|l| l.starts_with("✗ posts/many.md: `k"))
    );
    assert_eq!(lines[20], "✗ posts/many.md: and 5 more");
    assert!(run.stdout.ends_with("0 unchanged, 1 failed\n"), "{run:?}");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cycle_the_server_refuses_says_how_to_break_it(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "chain/a.md", "---\nnext: b\n---\n");
    put(dir.path(), "chain/b.md", "---\nnext: a\n---\n");
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    let hint = "these files link to each other; push one without the link first";
    for file in ["chain/a.md", "chain/b.md"] {
        assert!(run.stderr.contains(&format!("✗ {file}: next: ")), "{run:?}");
        assert!(run.stderr.contains(&format!("✗ {file}: {hint}")), "{run:?}");
    }
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rich_text_link_waits_for_its_document(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
    put(
        dir.path(),
        "posts/a-post.md",
        "---\ntitle: A post\n---\nBy [Ann](doc:authors/ann).\n",
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let lines = run.lines();
    let at = |p: &str| lines.iter().position(|l| l.starts_with(p)).unwrap();
    // `authors` sorts first anyway; the post is in a later round, not just later.
    assert!(at("+ create authors/ann") < at("+ create posts/a-post"));
    let ann = by_slug(&admin, "authors", "ann").await;
    let post = by_slug(&admin, "posts", "a-post").await;
    assert!(
        post["content"]
            .to_string()
            .contains(ann["id"].as_str().unwrap()),
        "{post}"
    );

    let before = writes(&pool).await;
    let again = push(port, &key, dir.path(), &[]).await;
    assert_eq!(
        again.lines()[..2],
        ["= authors/ann", "= posts/a-post"],
        "{again:?}"
    );
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

/// A rich text link to the slug a rename gives waits for the rename, even when the rename
/// itself waits for a new document.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rich_text_link_waits_for_a_rename(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    support::apply_schema(
        &admin,
        json!({"slug": "pages", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "body", "type": "richText", "relationTo": ["pages"]},
        ]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "pages/old.md", "");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let page = get(&admin, "/api/pages?where[slug][equals]=old").await["docs"][0].clone();
    let id = page["id"].as_str().unwrap();

    std::fs::remove_file(dir.path().join("pages/old.md")).unwrap();
    put(dir.path(), "authors/newbie.md", "---\nname: New\n---\n");
    put(
        dir.path(),
        "pages/new.md",
        &format!("---\nid: {id}\nauthor: newbie\n---\n"),
    );
    put(dir.path(), "pages/link.md", "See [it](doc:pages/new).\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let lines = run.lines();
    let at = |p: &str| lines.iter().position(|l| l.starts_with(p)).unwrap();
    assert!(
        at("~ update pages/new") < at("+ create pages/link"),
        "{run:?}"
    );
    let link = get(&admin, "/api/pages?where[slug][equals]=link").await["docs"][0].clone();
    assert!(link["body"].to_string().contains(id), "{link}");
    admin.close().await;
}

/// Two renames whose rich text links each other's new slug: each is renamed without the
/// link, which is written once both slugs are given.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn renames_linking_each_others_new_slugs_converge(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    support::apply_schema(
        &admin,
        json!({"slug": "pages", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "body", "type": "richText", "relationTo": ["pages"]},
        ]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "pages/a1.md", "");
    put(dir.path(), "pages/b1.md", "");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let id = |slug: &'static str| {
        let admin = &admin;
        async move {
            let res = get(admin, &format!("/api/pages?where[slug][equals]={slug}")).await;
            res["docs"][0]["id"].as_str().unwrap().to_owned()
        }
    };
    let (a, b) = (id("a1").await, id("b1").await);
    std::fs::remove_dir_all(dir.path().join("pages")).unwrap();
    put(
        dir.path(),
        "pages/a2.md",
        &format!("---\nid: {a}\n---\nSee [b](doc:pages/b2).\n"),
    );
    put(
        dir.path(),
        "pages/b2.md",
        &format!("---\nid: {b}\n---\nSee [a](doc:pages/a2).\n"),
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    for page in ["a2", "b2"] {
        let line = format!("~ update pages/{page}: body, slug");
        assert!(run.lines().contains(&line.as_str()), "{run:?}");
    }
    let before = writes(&pool).await;
    let again = push(port, &key, dir.path(), &[]).await;
    assert!(
        again.stdout.ends_with("2 unchanged, 0 failed\n"),
        "{again:?}"
    );
    assert_eq!(writes(&pool).await, before);
    let pages = get(&admin, "/api/pages?where[slug][in]=a2,b2&sort=slug").await;
    assert!(pages["docs"][0]["body"].to_string().contains(&b), "{pages}");
    assert!(pages["docs"][1]["body"].to_string().contains(&a), "{pages}");
    admin.close().await;
}

/// A cycle member whose peer fails is left made without its links, and says so.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cycle_whose_peer_fails_says_the_links_wait(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    let long = "x".repeat(41);
    put(
        dir.path(),
        "parts/part-1.md",
        "---\ntitle: One\nnext: part-2\n---\n",
    );
    put(
        dir.path(),
        "parts/part-2.md",
        &format!("---\ntitle: {long}\nnext: part-1\n---\n"),
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr.contains(
            "✗ parts/part-1.md: next: `parts/part-2` wasn't written: its file failed; \
             parts/part-1 is on the server without its links, and the next push adds them"
        ),
        "{run:?}"
    );
    assert_eq!(
        by_slug(&admin, "parts", "part-1").await["next"],
        Value::Null
    );
    admin.close().await;
}

/// Only the cycle is made without its links: a file that links into it waits, and is
/// written once, whole.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_downstream_of_a_cycle_is_written_once(pool: PgPool) {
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
    put(
        dir.path(),
        "parts/part-3.md",
        "---\ntitle: Three\nnext: part-1\n---\n",
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let one = by_slug(&admin, "parts", "part-1").await;
    let three = by_slug(&admin, "parts", "part-3").await;
    assert_eq!(three["next"], one["id"]);
    assert_eq!(versions(&pool, &three["id"]).await, 1);
    assert_eq!(versions(&pool, &one["id"]).await, 2);
    admin.close().await;
}

/// A file renames a document to a slug another document here still holds: a link by
/// that slug could mean either, so it fails rather than guess.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_to_a_slug_a_rename_takes_fails(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
    put(dir.path(), "authors/bob.md", "---\nname: Bob\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let ann = by_slug(&admin, "authors", "ann").await;
    let bob = by_slug(&admin, "authors", "bob").await;
    let ann_id = ann["id"].as_str().unwrap();

    std::fs::remove_dir_all(dir.path().join("authors")).unwrap();
    put(
        dir.path(),
        "authors/ann.md",
        &format!("---\nid: {ann_id}\nslug: bob\nname: Ann\n---\n"),
    );
    put(
        dir.path(),
        "posts/p.md",
        "---\ntitle: P\nauthor: bob\n---\n",
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    let line = format!(
        "✗ posts/p.md: author: `authors/bob` names two documents: {} here, and {ann_id}, \
         which authors/ann.md renames to it",
        bob["id"].as_str().unwrap()
    );
    assert!(run.stderr.contains(&line), "{run:?}");
    let none = get(&admin, "/api/posts?draft=true").await;
    assert_eq!(none["docs"], json!([]));
    admin.close().await;
}

/// A file renames a document away from a slug while a new file takes it: the rename goes
/// first, the new document is made, and a link by the slug names the new one.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_a_rename_frees_is_free_for_a_new_file(pool: PgPool) {
    let (port, admin, key) = site(pool).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let old = by_slug(&admin, "authors", "ann").await;
    let old_id = old["id"].as_str().unwrap();

    put(
        dir.path(),
        "authors/anna.md",
        &format!("---\nid: {old_id}\nname: Ann\n---\n"),
    );
    put(dir.path(), "authors/ann.md", "---\nname: New Ann\n---\n");
    put(
        dir.path(),
        "posts/p.md",
        "---\ntitle: P\nauthor: ann\n---\n",
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let lines = run.lines();
    let at = |prefix: &str| {
        lines
            .iter()
            .position(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("no line {prefix:?}: {run:?}"))
    };
    assert!(
        at("~ update authors/anna: slug") < at("+ create authors/ann "),
        "{run:?}"
    );
    assert_eq!(by_slug(&admin, "authors", "anna").await["id"], old["id"]);
    let new = by_slug(&admin, "authors", "ann").await;
    assert_eq!(new["name"], "New Ann");
    assert_eq!(by_slug(&admin, "posts", "p").await["author"], new["id"]);
    admin.close().await;
}

/// A new file takes the slug a rename frees only once the rename is written: when the
/// rename fails, the new file fails too, and nothing is created.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_a_failed_rename_still_holds_isnt_taken(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "posts/ann.md", "---\ntitle: Ann\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let old = by_slug(&admin, "posts", "ann").await;
    let old_id = old["id"].as_str().unwrap();

    // The rename is refused: the title is over its 40 characters.
    let long = "x".repeat(41);
    put(
        dir.path(),
        "posts/anna.md",
        &format!("---\nid: {old_id}\ntitle: {long}\n---\n"),
    );
    put(dir.path(), "posts/ann.md", "---\ntitle: New Ann\n---\n");
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.stderr
            .lines()
            .any(|l| l.starts_with("✗ posts/anna.md: title: ")),
        "{run:?}"
    );
    let held = format!(
        "✗ posts/ann.md: `posts/ann` is still the slug of {old_id}, whose rename in \
         posts/anna.md failed"
    );
    assert!(run.stderr.contains(&held), "{run:?}");
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

/// A rename that fails before any write (a link it can't resolve, or another file naming
/// the same document) still holds its slug: the new file taking it fails, nothing is
/// written, and the slug names one document.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_a_rename_that_cant_resolve_still_holds_isnt_taken(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "posts/ann.md", "---\ntitle: Ann\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let old_id = by_slug(&admin, "posts", "ann").await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let held = format!(
        "✗ posts/ann.md: `posts/ann` is still the slug of {old_id}, whose rename in \
         posts/anna.md failed"
    );
    put(dir.path(), "posts/ann.md", "---\ntitle: New Ann\n---\n");
    let slugs = || async {
        let res = get(&admin, "/api/posts?where[slug][equals]=ann&draft=true").await;
        res["docs"].as_array().unwrap().len()
    };

    // A link it can't resolve.
    put(
        dir.path(),
        "posts/anna.md",
        &format!("---\nid: {old_id}\ntitle: Ann\nauthor: nobody\n---\n"),
    );
    let before = writes(&pool).await;
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(run.stderr.contains("✗ posts/anna.md: author: "), "{run:?}");
    assert!(run.stderr.contains(&held), "{run:?}");
    assert_eq!(writes(&pool).await, before);
    assert_eq!(slugs().await, 1);

    // Another file naming the same document.
    put(
        dir.path(),
        "posts/anna.md",
        &format!("---\nid: {old_id}\ntitle: Ann\n---\n"),
    );
    put(
        dir.path(),
        "posts/twin.md",
        &format!("---\nid: {old_id}\ntitle: Ann\n---\n"),
    );
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(run.stderr.contains("names the same document"), "{run:?}");
    // Both files rename it away from `ann`; either is named.
    let held = format!("✗ posts/ann.md: `posts/ann` is still the slug of {old_id}, whose rename");
    assert!(run.stderr.contains(&held), "{run:?}");
    assert_eq!(writes(&pool).await, before);
    assert_eq!(slugs().await, 1);
    admin.close().await;
}

/// A rename whose rich text links a new document, which links the rename's new slug in
/// turn: the rename goes first without that link, and every link lands in one push.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rename_and_a_new_document_linking_each_other_converge(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    support::apply_schema(
        &admin,
        json!({"slug": "pages", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "body", "type": "richText", "relationTo": ["pages"]},
        ]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "pages/old.md", "");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let page = get(&admin, "/api/pages?where[slug][equals]=old").await["docs"][0].clone();
    let id = page["id"].as_str().unwrap();

    std::fs::remove_file(dir.path().join("pages/old.md")).unwrap();
    put(
        dir.path(),
        "pages/new.md",
        &format!("---\nid: {id}\n---\nSee [c](doc:pages/c).\n"),
    );
    put(dir.path(), "pages/c.md", "Back to [new](doc:pages/new).\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let c = get(&admin, "/api/pages?where[slug][equals]=c").await["docs"][0].clone();
    let new = get(&admin, "/api/pages?where[slug][equals]=new").await["docs"][0].clone();
    assert!(c["body"].to_string().contains(id), "{c}");
    assert!(
        new["body"].to_string().contains(c["id"].as_str().unwrap()),
        "{new}"
    );
    let before = writes(&pool).await;
    let again = push(port, &key, dir.path(), &[]).await;
    assert!(
        again.stdout.ends_with("2 unchanged, 0 failed\n"),
        "{again:?}"
    );
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

/// A rename whose relationship links the new document taking its old slug: the rename
/// goes first without the link, the new document follows, then the link.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rename_whose_relationship_links_the_create_at_its_old_slug_converges(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "parts/ann.md", "---\ntitle: Ann\n---\n");
    assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
    let old = by_slug(&admin, "parts", "ann").await;
    let old_id = old["id"].as_str().unwrap();

    put(
        dir.path(),
        "parts/anna.md",
        &format!("---\nid: {old_id}\ntitle: Ann\nnext: ann\n---\n"),
    );
    put(dir.path(), "parts/ann.md", "---\ntitle: New\n---\n");
    let run = push(port, &key, dir.path(), &[]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let new = by_slug(&admin, "parts", "ann").await;
    assert_eq!(new["title"], "New");
    let anna = by_slug(&admin, "parts", "anna").await;
    assert_eq!(anna["id"], old["id"]);
    assert_eq!(anna["next"], new["id"]);

    let before = writes(&pool).await;
    let again = push(port, &key, dir.path(), &[]).await;
    assert!(
        again.stdout.ends_with("2 unchanged, 0 failed\n"),
        "{again:?}"
    );
    assert_eq!(writes(&pool).await, before);
    admin.close().await;
}

/// A stand-in that takes ids on create but finds every one taken: what it was sent.
async fn taken_stub() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use axum::{body::Body, extract::Request, http::StatusCode, response::IntoResponse};
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"}]});
    let folders = json!({"slug": "things", "fields": [{"name": "title", "type": "text"}]});
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = sent.clone();
    let app = axum::Router::new().fallback(move |req: Request<Body>| {
        let (seen, posts, folders) = (seen.clone(), posts.clone(), folders.clone());
        async move {
            let (method, path) = (req.method().clone(), req.uri().path().to_owned());
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let all = json!({"read": true, "create": true, "update": true});
            let answer = match (method.as_str(), path.as_str()) {
                ("GET", "/api/access") => json!({"allowIDOnCreate": true, "globals": {},
                    "collections": {"posts": all, "things": all}}),
                ("GET", "/api/admin/collections") => {
                    json!({"docs": [{"schema": posts}, {"schema": folders}]})
                }
                ("GET", "/api/posts") => json!({"docs": [], "hasNextPage": false}),
                ("GET", _) => return StatusCode::NOT_FOUND.into_response(),
                ("POST", _) => {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    seen.lock().unwrap().push(v.clone());
                    if v.get("id").is_some() {
                        let taken = json!({"status": 409, "title": "Conflict",
                            "detail": "that id is taken; leave `id` out to get a new one"});
                        return (StatusCode::CONFLICT, axum::Json(taken)).into_response();
                    }
                    let made = json!({"id": "0190c5c8-7b5e-7c3a-9f1e-000000000001"});
                    return (StatusCode::CREATED, axum::Json(made)).into_response();
                }
                _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
            };
            axum::Json(answer).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, sent)
}

/// What a [`loop_stub`] was sent as batches: when, and each body.
type Batches = std::sync::Arc<std::sync::Mutex<Vec<(std::time::Instant, Value)>>>;

/// A stub server holding drafts `a`, `b` and `c` on a ring of links (a -> b -> c -> a),
/// whose single publish refuses each for its link, and whose batch publish answers each
/// of `script` in turn, its last over again. Once a batch is sent, `/api/access` gives the
/// key `publish` as its right in posts, or answers 500 when that's `"fail"`: the preflight
/// before sees the right whole. Its port, and the batches it was sent.
async fn loop_stub(script: Vec<(u16, Value)>, publish: Value) -> (u16, Batches) {
    use axum::{body::Body, extract::Request, http::StatusCode, response::IntoResponse};
    let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
        {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"},
        {"name": "next", "type": "relationship", "relationTo": "posts"}]});
    let id = |s: &str| format!("0190c5c8-7b5e-7c3a-9f1e-00000000000{s}");
    let at = "2026-12-01T00:00:00Z";
    let doc = |s: &str, next: &str| {
        json!({"id": id(s), "title": s.to_uppercase(), "slug": s, "next": id(next),
            "status": "draft", "updatedAt": at})
    };
    let docs = json!([doc("a", "b"), doc("b", "c"), doc("c", "a")]);
    let batches: Batches = Default::default();
    let seen = batches.clone();
    let app = axum::Router::new().fallback(move |req: Request<Body>| {
        let (seen, posts, docs) = (seen.clone(), posts.clone(), docs.clone());
        let (publish, script) = (publish.clone(), script.clone());
        async move {
            let (method, path) = (req.method().clone(), req.uri().path().to_owned());
            // The slugs a lookup asks for (`where[slug][in]=a,b`), or every one.
            let query = req.uri().query().unwrap_or_default().replace("%2C", ",");
            let asked = (query.split('&'))
                .find_map(|q| q.split_once("=").filter(|(k, _)| k.contains("slug")))
                .map(|(_, v)| v.split(',').map(str::to_owned).collect::<Vec<_>>());
            let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap();
            let sent = seen.lock().unwrap().len();
            let publish = match sent > 0 {
                true if publish == "fail" => {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                true => publish,
                false => json!(true),
            };
            let all = json!({"read": true, "readDrafts": true, "create": true, "update": true,
                "publish": publish});
            let answer = match (method.as_str(), path.as_str()) {
                ("GET", "/api/access") => json!({"globals": {}, "collections": {"posts": all}}),
                ("GET", "/api/admin/collections") => json!({"docs": [{"schema": posts}]}),
                ("GET", "/api/posts") => {
                    let docs = docs.as_array().unwrap().iter().filter(|d| {
                        asked
                            .as_ref()
                            .is_none_or(|a| a.iter().any(|s| d["slug"] == *s))
                    });
                    json!({"docs": docs.collect::<Vec<_>>(), "hasNextPage": false})
                }
                ("GET", _) => return StatusCode::NOT_FOUND.into_response(),
                ("POST", "/api/publish-batch") => {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    seen.lock().unwrap().push((std::time::Instant::now(), v));
                    let (status, answer) = script[sent.min(script.len() - 1)].clone();
                    let status = StatusCode::from_u16(status).unwrap();
                    let mut res = (status, axum::Json(answer)).into_response();
                    res.headers_mut()
                        .insert("retry-after", "0".parse().unwrap());
                    return res;
                }
                ("POST", p) if p.ends_with("/publish") => {
                    let refused = json!({"status": 422, "code": "missing-link", "errors": [
                        {"path": "next", "message": "links a draft"}]});
                    return (StatusCode::UNPROCESSABLE_ENTITY, axum::Json(refused)).into_response();
                }
                _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
            };
            axum::Json(answer).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, batches)
}

/// The ring [`loop_stub`] holds, as files: unchanged, each refused, all three held.
fn ring() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (p, next) in [("a", "b"), ("b", "c"), ("c", "a")] {
        let title = p.to_uppercase();
        put(
            dir.path(),
            &format!("posts/{p}.md"),
            &format!("---\ntitle: {title}\nnext: {next}\n---\n"),
        );
    }
    dir
}

/// The line a ring member keeps when it isn't published.
fn held(p: &str) -> String {
    format!("! posts/{p}: not published; next links to a document that isn't published")
}

/// The slug of the stub's document `id`.
fn slug_of(id: &Value) -> &'static str {
    match id.as_str().unwrap().chars().last() {
        Some('a') => "a",
        Some('b') => "b",
        _ => "c",
    }
}

/// The slugs of the documents a batch named, in its order.
fn named(batch: &Value) -> Vec<&'static str> {
    (batch["documents"].as_array().unwrap().iter())
        .map(|e| slug_of(&e["id"]))
        .collect()
}

/// A server without the batch route (a 404 or 405), or with a 429 or a 500, leaves each
/// member the line its single publish gave it (spec D5).
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_answered_without_entries_leaves_each_line() {
    let dir = ring();
    for (status, tries) in [(404, 1), (405, 1), (429, 1), (500, 1)] {
        let problem = json!({"status": status, "title": "No"});
        let (port, batches) = loop_stub(vec![(status, problem)], json!(true)).await;
        let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{status}: {run:?}");
        assert_eq!(
            sorted(&run.stderr),
            [held("a"), held("b"), held("c")],
            "{status}: {run:?}"
        );
        assert!(
            run.stdout.ends_with("; 3 not published\n"),
            "{status}: {run:?}"
        );
        assert_eq!(batches.lock().unwrap().len(), tries, "{status}: {run:?}");
    }
}

/// A run stopped by the batch's answer (a refused key) still says each held line.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_stopped_by_a_batch_still_says_each_held_line() {
    let dir = ring();
    let refused = (401, json!({"status": 401, "title": "Unauthorized"}));
    let (port, _) = loop_stub(vec![refused], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_ne!(run.code, Some(0), "{run:?}");
    for p in ["a", "b", "c"] {
        assert!(run.stderr.contains(&format!("{}\n", held(p))), "{run:?}");
    }
    assert!(run.stderr.contains("refused the key (401)"), "{run:?}");
}

/// A deadlock, which names no entry, is tried again 1 s and then 2 s later, 3 tries at
/// most; and a try that goes through publishes the loop (spec D5).
#[tokio::test(flavor = "multi_thread")]
async fn a_deadlocked_batch_is_tried_3_times_1_s_then_2_s_apart() {
    let dir = ring();
    let deadlock = (409, json!({"status": 409, "title": "Conflict"}));
    let (port, batches) = loop_stub(vec![deadlock.clone()], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(
        sorted(&run.stderr),
        [held("a"), held("b"), held("c")],
        "{run:?}"
    );
    let times: Vec<_> = batches.lock().unwrap().iter().map(|(t, _)| *t).collect();
    assert_eq!(times.len(), 3, "{run:?}");
    assert!(times[1] - times[0] >= std::time::Duration::from_secs(1));
    assert!(times[2] - times[1] >= std::time::Duration::from_secs(2));

    let docs = (200, json!({"docs": [{}, {}, {}]}));
    let (port, batches) = loop_stub(vec![deadlock, docs], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
    for p in ["a", "b", "c"] {
        let line = format!("^ publish posts/{p} (with 2 others)");
        assert!(run.lines().contains(&line.as_str()), "{line}: {run:?}");
    }
    assert_eq!(batches.lock().unwrap().len(), 2);
}

/// The 3 tries are the loop's, across its rounds: 2 deadlocks, a refusal naming one
/// entry, and the third deadlock ends it.
#[tokio::test(flavor = "multi_thread")]
async fn deadlocks_count_across_a_loops_rounds() {
    let dir = ring();
    let deadlock = (409, json!({"status": 409, "title": "Conflict"}));
    let refused = (422, json!({"status": 422, "documents": [1], "errors": []}));
    let script = vec![deadlock.clone(), deadlock.clone(), refused, deadlock];
    let (port, batches) = loop_stub(script, json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(
        sorted(&run.stderr),
        [held("a"), held("b"), held("c")],
        "{run:?}"
    );
    let batches = batches.lock().unwrap();
    assert_eq!(batches.len(), 4, "{run:?}");
    assert_eq!(named(&batches[3].1).len(), 2, "{run:?}");
}

/// A refusal's `documents` are read with care: repeats count once and an index past the
/// batch names nothing. Those named keep their lines and the rest go again; naming none
/// of the batch says nothing to go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusals_entries_are_filtered_and_named_once() {
    let dir = ring();
    let refused = (
        422,
        json!({"status": 422, "documents": [1, 1, 7], "errors": []}),
    );
    let docs = (200, json!({"docs": [{}, {}]}));
    let (port, batches) = loop_stub(vec![refused, docs], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    let batches = batches.lock().unwrap().clone();
    assert_eq!(batches.len(), 2, "{run:?}");
    let first = named(&batches[0].1);
    let out = first[1];
    assert_eq!(run.stderr, format!("{}\n", held(out)), "{run:?}");
    let rest: Vec<_> = first.iter().copied().filter(|p| *p != out).collect();
    assert_eq!(named(&batches[1].1), rest, "{run:?}");
    for p in rest {
        let line = format!("^ publish posts/{p} (with 1 other)");
        assert!(run.lines().contains(&line.as_str()), "{line}: {run:?}");
    }

    let past = (422, json!({"status": 422, "documents": [7], "errors": []}));
    let (port, batches) = loop_stub(vec![past], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(
        sorted(&run.stderr),
        [held("a"), held("b"), held("c")],
        "{run:?}"
    );
    assert_eq!(batches.lock().unwrap().len(), 1);
}

/// A batch taken with neither `docs` nor `documents` says nothing of what went live: the
/// first member fails with why, and the rest keep their lines.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_taken_without_docs_fails_each_member() {
    let dir = ring();
    let (port, _) = loop_stub(vec![(200, json!({}))], json!(true)).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    // Each may have gone live, so none is told it links a document that isn't published.
    let want: Vec<String> = ["a", "b", "c"]
        .into_iter()
        .map(|p| {
            format!(
                "✗ posts/{p}.md: POST /api/publish-batch answered without `docs`; it may have gone live"
            )
        })
        .collect();
    assert_eq!(sorted(&run.stderr), want, "{run:?}");
    assert!(run.stdout.ends_with("; 3 publish failed\n"), "{run:?}");
}

/// A batch answered 403 naming no entry is told apart by `/api/access`: a right still
/// there leaves each member its line; a right gone gives the first member the lost-scope
/// line; an access read that fails is the first member's failure. The rest keep their
/// lines (spec D5).
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_answered_403_asks_access_whether_the_right_is_gone() {
    let dir = ring();
    let forbidden = (403, json!({"status": 403, "title": "Forbidden"}));
    let (port, batches) = loop_stub(vec![forbidden.clone()], json!("conditional")).await;
    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        sorted(&run.stderr),
        [held("a"), held("b"), held("c")],
        "{run:?}"
    );
    assert_eq!(batches.lock().unwrap().len(), 1);

    for (right, why) in [
        (
            json!(false),
            "this key can't publish in posts any more; nothing more is published this run",
        ),
        (json!("fail"), "GET /api/access answered 500"),
    ] {
        let (port, batches) = loop_stub(vec![forbidden.clone()], right).await;
        let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        let first = named(&batches.lock().unwrap()[0].1)[0];
        let mut want = vec![format!("✗ posts/{first}.md: {why}")];
        want.extend(
            ["a", "b", "c"]
                .into_iter()
                .filter(|p| *p != first)
                .map(held),
        );
        want.sort();
        assert_eq!(sorted(&run.stderr), want, "{run:?}");
        assert!(
            run.stdout
                .ends_with("; 1 publish failed, 2 not published\n"),
            "{run:?}"
        );
        assert_eq!(batches.lock().unwrap().len(), 1);
    }
}

/// `text`'s lines, sorted.
fn sorted(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    lines
}

/// A schedule push can't read for a reason it doesn't know (here a 503) holds the publish
/// back: no publish POST, and the file fails (spec m5, fail closed).
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_schedule_holds_the_publish_back() {
    use axum::{body::Body, extract::Request, http::StatusCode, response::IntoResponse};
    let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
        {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"}]});
    let id = "0190c5c8-7b5e-7c3a-9f1e-000000000001";
    let doc = json!({"id": id, "title": "A", "slug": "a", "status": "draft",
        "updatedAt": "2026-12-01T00:00:00Z"});
    let posted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = posted.clone();
    let app = axum::Router::new().fallback(move |req: Request<Body>| {
        let (seen, posts, doc) = (seen.clone(), posts.clone(), doc.clone());
        async move {
            let (method, path) = (req.method().clone(), req.uri().path().to_owned());
            let all = json!({"read": true, "readDrafts": true, "create": true, "update": true,
                "publish": true});
            let answer = match (method.as_str(), path.as_str()) {
                ("GET", "/api/access") => json!({"globals": {}, "collections": {"posts": all}}),
                ("GET", "/api/admin/collections") => json!({"docs": [{"schema": posts}]}),
                ("GET", "/api/posts") => json!({"docs": [doc], "hasNextPage": false}),
                ("GET", p) if p.ends_with("/schedule") => {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                ("GET", _) => return StatusCode::NOT_FOUND.into_response(),
                (_, p) => {
                    seen.lock().unwrap().push(format!("{method} {p}"));
                    return StatusCode::METHOD_NOT_ALLOWED.into_response();
                }
            };
            axum::Json(answer).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");

    let run = push(port, "tcy_x", dir.path(), &["--publish"]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(run.lines().contains(&"= posts/a"), "{run:?}");
    assert!(run.stderr.starts_with("✗ posts/a.md: "), "{run:?}");
    assert_eq!(*posted.lock().unwrap(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_id_is_left_out_only_where_a_slug_finds_the_document() {
    let (port, sent) = taken_stub().await;
    let dir = tempfile::tempdir().unwrap();
    let id = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70";
    put(
        dir.path(),
        "posts/intro.json",
        &format!(r#"{{"id": "{id}", "title": "Intro"}}"#),
    );
    put(
        dir.path(),
        "things/one.json",
        &format!(r#"{{"id": "{id}", "title": "One"}}"#),
    );
    let run = push(port, "tcy_x", dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(
        run.lines().contains(
            &"+ create posts/intro (new id 0190c5c8-7b5e-7c3a-9f1e-000000000001; that id is taken here)"
        ),
        "{run:?}"
    );
    assert!(
        run.stderr.contains(
            "✗ things/one.json: that id is taken here (in use, trashed or deleted); \
             give the file a new id or remove it"
        ),
        "{run:?}"
    );
    // posts: with the id, then once without; things: never without it.
    let sent = sent.lock().unwrap();
    let ids: Vec<bool> = sent.iter().map(|b| b.get("id").is_some()).collect();
    assert_eq!(ids, [true, false, true], "{sent:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_that_cant_read_its_new_draft_doesnt_create_twice(pool: PgPool) {
    let (port, admin, _) = site(pool.clone()).await;
    // `memos`: no draft is readable; `notes`: only drafts titled "open" are.
    for (slug, rule) in [
        ("memos", json!(false)),
        ("notes", json!({"title": {"equals": "open"}})),
    ] {
        support::apply_schema(
            &admin,
            json!({"slug": slug, "versions": {"drafts": true},
                   "access": {"readDrafts": rule}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
            ]}),
        )
        .await;
    }
    // `logs`: no drafts, and only documents titled "open" are readable.
    support::apply_schema(
        &admin,
        json!({"slug": "logs", "access": {"read": {"title": {"equals": "open"}}}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
        ]}),
    )
    .await;
    // Access rules never bind an Admin.
    let key = support::user_key(&admin, "editor", &["*:write"]).await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "memos/one.md", "---\ntitle: One\n---\n");

    let before = writes(&pool).await;
    for _ in 0..2 {
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(
                "✗ memos/one.md: this key can't read the drafts it would create in memos; \
                 it needs read:drafts"
            ),
            "{run:?}"
        );
    }
    assert_eq!(writes(&pool).await, before);

    // Conditional: the new draft may be hidden from the key, so creates are refused too,
    // even with an `id`, and a document it can find is still updated.
    put(dir.path(), "notes/shut.md", "---\ntitle: closed\n---\n");
    put(
        dir.path(),
        "notes/known.md",
        "---\nid: 0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f79\ntitle: closed\n---\n",
    );
    let line = "this key reads drafts in notes only conditionally, so push can't find what \
                it would create; use a key with read:drafts for new files";
    let before = writes(&pool).await;
    for _ in 0..2 {
        let run = push(port, &key, dir.path(), &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        for file in ["shut", "known"] {
            let failed = format!("✗ notes/{file}.md: {line}");
            assert!(run.stderr.contains(&failed), "{run:?}");
        }
    }
    assert_eq!(writes(&pool).await, before);
    std::fs::remove_file(dir.path().join("notes/shut.md")).unwrap();
    std::fs::remove_file(dir.path().join("notes/known.md")).unwrap();

    // Without drafts, a conditional read rule can hide a new document just the same.
    put(dir.path(), "logs/shut.md", "---\ntitle: closed\n---\n");
    let line = "this key reads logs only conditionally, so push can't find what it would \
                create; use a key that reads all of logs for new files";
    let before = writes(&pool).await;
    for _ in 0..2 {
        let run = push(port, &key, dir.path(), &["--collection", "logs"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        let failed = format!("✗ logs/shut.md: {line}");
        assert!(run.stderr.contains(&failed), "{run:?}");
    }
    assert_eq!(writes(&pool).await, before);
    let (status, res) = admin
        .send(
            Method::POST,
            "/api/notes",
            Some(json!({"title": "open", "slug": "open"})),
        )
        .await;
    assert_eq!(status, 201, "{res}");
    put(dir.path(), "notes/open.md", "---\ntitle: open\n---\n");
    let run = push(port, &key, dir.path(), &["--collection", "notes"]).await;
    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(run.lines().contains(&"= notes/open"), "{run:?}");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rich_document_pushed_twice_is_unchanged(pool: PgPool) {
    let (port, admin, key) = site(pool.clone()).await;
    support::apply_schema(
        &admin,
        json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug"},
            {"name": "body", "type": "richText", "relationTo": ["authors"], "blocks": [
                {"slug": "callout", "fields": [
                    {"name": "kind", "type": "text"},
                    {"name": "body", "type": "richText"},
                ]},
            ]},
            {"name": "tags", "type": "select", "multiple": true, "options": ["a", "b", "c"]},
            {"name": "people", "type": "relationship", "relationTo": "authors", "hasMany": true},
            {"name": "when", "type": "date"},
            {"name": "score", "type": "number"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "robots", "type": "text", "default": "index"},
                {"name": "title", "type": "text"},
            ]},
            {"name": "links", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "url", "type": "text"},
            ]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [
                    {"name": "heading", "type": "text"},
                    {"name": "size", "type": "number"},
                ]},
            ]},
        ]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
    put(dir.path(), "authors/bob.md", "---\nname: Bob\n---\n");
    put(
        dir.path(),
        "pages/rich.md",
        concat!(
            "---\n",
            "title: Rich\n",
            "tags: [a, c]\n",
            "people: [ann, bob]\n",
            "when: 2026-12-03T10:00:00+01:00\n",
            "score: 3.0\n",
            "seo:\n",
            "  title: Hi\n",
            "links:\n",
            "  - label: One\n",
            "    url: https://example.com/1\n",
            "  - label: Two\n",
            "    url: https://example.com/2\n",
            "layout:\n",
            "  - blockType: hero\n",
            "    heading: Big\n",
            "    size: 2.0\n",
            "---\n",
            "## A heading\n",
            "\n",
            "Some *text* with a [link](doc:authors/ann) and `code`.\n",
            "\n",
            "- one\n",
            "- two\n",
            "  1. nested\n",
            "\n",
            "1. first\n",
            "2. second\n",
            "\n",
            "- [ ] todo\n",
            "- [x] done\n",
            "\n",
            "| a | b |\n",
            "|---|---|\n",
            "| 1 | 2 |\n",
            "\n",
            "```rust\n",
            "fn main() {}\n",
            "```\n",
            "\n",
            ":::callout{kind=\"note\"}\n",
            "Inside **bold**.\n",
            ":::\n",
            "\n",
            "> quoted\n",
            "\n",
            "---\n",
        ),
    );

    let first = push(port, &key, dir.path(), &[]).await;
    assert_eq!(first.code, Some(0), "{first:?}");
    assert!(first.stdout.contains("+ create pages/rich"), "{first:?}");

    let unchanged = || async {
        let before = writes(&pool).await;
        let again = push(port, &key, dir.path(), &[]).await;
        assert_eq!(again.code, Some(0), "{again:?}");
        let lines = again.lines();
        let (summary, rest) = lines.split_last().unwrap();
        assert!(rest.iter().all(|l| l.starts_with("= ")), "{again:?}");
        assert_eq!(
            *summary, "pushed 3: 0 created, 0 updated, 3 unchanged, 0 failed",
            "{again:?}"
        );
        assert_eq!(writes(&pool).await, before);
    };
    unchanged().await;

    // Written by an update this time, it reads back the same way.
    let rich = dir.path().join("pages/rich.md");
    let text = std::fs::read_to_string(&rich).unwrap();
    std::fs::write(&rich, text.replace("title: Rich", "title: Richer")).unwrap();
    let edit = push(port, &key, dir.path(), &[]).await;
    assert!(
        edit.lines().contains(&"~ update pages/rich: title"),
        "{edit:?}"
    );
    unchanged().await;
    admin.close().await;
}

/// A create answered without an `id` fails its file, alone and inside a link cycle, and
/// never stops the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_answered_without_an_id_fails_its_file() {
    use axum::{extract::Request, http::StatusCode, response::IntoResponse};
    let parts = json!({"slug": "parts", "fields": [
        {"name": "slug", "type": "slug"},
        {"name": "next", "type": "relationship", "relationTo": "parts"}]});
    let app = axum::Router::new().fallback(move |req: Request| {
        let parts = parts.clone();
        async move {
            let all = json!({"read": true, "create": true, "update": true});
            let answer = match (req.method().as_str(), req.uri().path()) {
                ("GET", "/api/access") => json!({"globals": {}, "collections": {"parts": all}}),
                ("GET", "/api/admin/collections") => json!({"docs": [{"schema": parts}]}),
                ("GET", "/api/parts") => json!({"docs": [], "hasNextPage": false}),
                ("POST", "/api/parts") => {
                    return (StatusCode::CREATED, axum::Json(json!({"slug": "x"}))).into_response();
                }
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            axum::Json(answer).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "parts/solo.md", "");
    put(dir.path(), "parts/a.md", "---\nnext: b\n---\n");
    put(dir.path(), "parts/b.md", "---\nnext: a\n---\n");
    let run = push(port, "tcy_x", dir.path(), &[]).await;
    assert_eq!(run.code, Some(1), "{run:?}");
    for file in ["solo", "a", "b"] {
        let line = format!("✗ parts/{file}.md: POST /api/parts answered without an id");
        assert!(run.stderr.contains(&line), "{run:?}");
    }
    assert!(
        run.stdout
            .ends_with("pushed 3: 0 created, 0 updated, 0 unchanged, 3 failed\n"),
        "{run:?}"
    );
}

/// Before any write, push checks the key holds every right the run needs (spec D13).
mod preflight {
    use super::*;

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_write_only_key_with_publish_stops_before_writing(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        sample(dir.path());

        let before = writes(&pool).await;
        for extra in [&["--publish"][..], &["--publish", "--dry-run"]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(2), "{run:?}");
            assert_eq!(
                run.stderr, "posts: this key can't publish; give it posts:publish (or *:publish)\n",
                "{run:?}"
            );
            assert!(run.stdout.is_empty(), "{run:?}");
        }
        assert_eq!(writes(&pool).await, before);

        // Without `--publish` the same key pushes.
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_key_that_cant_read_a_link_target_fails_that_file(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        // The server hides links into authors from this key, so push can't tell them from
        // a typo before reading: the file fails, and the run goes on.
        let key = support::user_key(&admin, "editor", &["posts:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "posts/hello-world.md",
            "---\ntitle: Hello\nauthor: ann\n---\nSee [Bo](doc:authors/bo).\n",
        );
        put(dir.path(), "posts/intro.md", "---\ntitle: Intro\n---\n");

        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(
            run.stderr,
            "✗ posts/hello-world.md: `author` isn't a field of posts this key can see\n\
             ✗ posts/hello-world.md: content: line 5: this field can't link to documents\n",
            "{run:?}"
        );
        assert!(
            run.lines()
                .contains(&"pushed 2: 1 created, 0 updated, 0 unchanged, 1 failed"),
            "{run:?}"
        );
        let res = get(
            &admin,
            "/api/posts?where[slug][equals]=hello-world&draft=true",
        )
        .await;
        assert_eq!(res["docs"], json!([]), "{res}");
        by_slug(&admin, "posts", "intro").await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_read_only_key_pushing_an_unchanged_folder_exits_0(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        sample(dir.path());
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        // Drafts read, nothing written: an unchanged document needs no update right.
        let reader = support::key(&admin, &["*:read:drafts"]).await;

        let before = writes(&pool).await;
        for extra in [&[][..], &["--dry-run"]] {
            let run = push(port, &reader, dir.path(), extra).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            let lines = run.lines();
            let (summary, rest) = lines.split_last().unwrap();
            assert_eq!(rest.len(), 4, "{run:?}");
            assert!(rest.iter().all(|l| l.starts_with("= ")), "{run:?}");
            assert_eq!(
                *summary, "pushed 4: 0 created, 0 updated, 4 unchanged, 0 failed",
                "{run:?}"
            );
            assert!(run.stderr.is_empty(), "{run:?}");
        }
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    /// A post linking a slug a rename frees for a new document is updated to the new one,
    /// so it needs the update right even though it reads as unchanged before the run.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_to_a_slug_a_rename_frees_needs_update(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
        put(
            dir.path(),
            "posts/p.md",
            "---\ntitle: P\nauthor: ann\n---\n",
        );
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        let old = by_slug(&admin, "authors", "ann").await;
        let old_id = old["id"].as_str().unwrap();
        put(
            dir.path(),
            "authors/anna.md",
            &format!("---\nid: {old_id}\nname: Ann\n---\n"),
        );
        put(dir.path(), "authors/ann.md", "---\nname: New Ann\n---\n");
        let key = support::key(&admin, &["authors:write", "posts:read:drafts"]).await;

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr, "posts: this key can't update; give it posts:write (or *:write)\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn missing_rights_are_one_line_per_collection(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = support::user_key(&admin, "editor", &["posts:read:drafts"]).await;
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/posts",
                Some(json!({"title": "Intro", "slug": "intro"})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/intro.md", "---\ntitle: Start\n---\n");
        put(dir.path(), "posts/new.md", "---\ntitle: New\n---\n");

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "posts: this key can't create, update or publish; give it posts:write and \
             posts:publish (or *:write and *:publish)\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);

        // Two collections short: a line each, in order.
        let key = support::key(&admin, &["posts:write", "authors:read"]).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
        put(dir.path(), "posts/new.md", "---\ntitle: New\n---\n");
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "authors: this key can't create; give it authors:write (or *:write)\n\
             posts: this key can't publish; give it posts:publish (or *:publish)\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }
}

/// `--publish` (spec D13): each document with drafts is published after its write, unless
/// its draft holds what no file said.
mod publish {
    use super::*;

    /// A key of an editor that writes and publishes everywhere.
    async fn publisher(admin: &support::Admin) -> String {
        support::user_key(admin, "editor", &["*:write", "*:publish"]).await
    }

    /// The published copy of `c`'s document `slug`, if it has one.
    async fn live(admin: &support::Admin, c: &str, slug: &str) -> Option<Value> {
        let res = get(
            admin,
            &format!("/api/{c}?where[slug][equals]={slug}&depth=0"),
        )
        .await;
        res["docs"].as_array().unwrap().first().cloned()
    }

    /// PATCHes the draft of `c`'s document `slug` as the Admin.
    async fn edit(admin: &support::Admin, c: &str, slug: &str, body: Value) {
        let id = by_slug(admin, c, slug).await["id"].clone();
        let at = format!("/api/{c}/{}", id.as_str().unwrap());
        let (status, res) = admin.send(Method::PATCH, &at, Some(body)).await;
        assert_eq!(status, 200, "{res}");
    }

    /// Two drafts already here, `a` linking `b`: `b` is published first, though `a` sorts
    /// first, so `a`'s publish doesn't link a draft (spec D13, n5). One run.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_linking_another_this_run_publishes_goes_live_in_the_same_run(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "parts/a.md", "---\ntitle: A\nnext: b\n---\n");
        put(dir.path(), "parts/b.md", "---\ntitle: B\n---\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let lines = run.lines();
        for l in ["^ publish parts/a", "^ publish parts/b"] {
            assert!(lines.contains(&l), "{l}: {run:?}");
        }
        let b = by_slug(&admin, "parts", "b").await["id"].clone();
        assert_eq!(live(&admin, "parts", "a").await.unwrap()["next"], b);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn publish_key_publishes(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        sample(dir.path());

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let lines = run.lines();
        for l in ["^ publish posts/hello-world", "^ publish posts/intro"] {
            assert!(lines.contains(&l), "{l}: {run:?}");
        }
        // Authors and the global have no drafts: live already, nothing said.
        assert_eq!(lines.iter().filter(|l| l.starts_with("^ ")).count(), 2);
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(
            live(&admin, "posts", "hello-world").await.unwrap()["title"],
            "Hello world"
        );
        assert_eq!(
            live(&admin, "posts", "intro").await.unwrap()["summary"],
            "Where to start"
        );

        // Published and unchanged: nothing to publish, nothing written.
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(!run.stdout.contains("^ "), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(writes(&pool).await, before);

        // A draft pushed without `--publish` is published by the next push with it, though
        // its file didn't change.
        put(
            dir.path(),
            "posts/intro.json",
            r#"{"title": "Start", "summary": "Where to start"}"#,
        );
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        assert_eq!(
            live(&admin, "posts", "intro").await.unwrap()["title"],
            "Intro"
        );
        // The summary counts the publish, which a log keeping only the last line would
        // otherwise lose; a dry run counts its forecast.
        let summary = "pushed 4: 0 created, 0 updated, 4 unchanged, 0 failed; 1 published";
        let run = push(port, &key, dir.path(), &["--publish", "--dry-run"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines().contains(&"^ publish posts/intro (forecast)"),
            "{run:?}"
        );
        assert_eq!(run.lines().last(), Some(&summary), "{run:?}");
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"= posts/intro"), "{run:?}");
        assert!(run.lines().contains(&"^ publish posts/intro"), "{run:?}");
        assert_eq!(run.lines().last(), Some(&summary), "{run:?}");
        assert_eq!(
            live(&admin, "posts", "intro").await.unwrap()["title"],
            "Start"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_edited_in_a_field_the_file_doesnt_set_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        sample(dir.path());
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(
            &admin,
            "posts",
            "hello-world",
            json!({"summary": "Not in a file"}),
        )
        .await;
        put(
            dir.path(),
            "posts/hello-world.md",
            "---\ntitle: Hello again\nauthor: ann\n---\nThe *first* post.\n",
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines().contains(&"~ update posts/hello-world: title"),
            "{run:?}"
        );
        assert_eq!(
            run.stderr,
            "! posts/hello-world: not published; the draft and your files differ on summary\n",
            "{run:?}"
        );
        assert_eq!(
            run.lines().last(),
            Some(&"pushed 4: 0 created, 1 updated, 3 unchanged, 0 failed; 1 not published"),
            "{run:?}"
        );
        let post = live(&admin, "posts", "hello-world").await.unwrap();
        assert_eq!(
            (&post["title"], &post["summary"]),
            (&json!("Hello world"), &Value::Null)
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_edit_in_a_field_hidden_from_the_key_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "secret", "type": "text", "access": {"read": {"role": "admin"}}},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "notes", "a", json!({"secret": "s"})).await;
        put(dir.path(), "notes/a.md", "---\ntitle: B\n---\n");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! notes/a: not published; the draft has edits in fields this key can't read\n",
            "{run:?}"
        );
        let note = live(&admin, "notes", "a").await.unwrap();
        assert_eq!(
            (&note["title"], &note["secret"]),
            (&json!("A"), &Value::Null)
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_status_draft_file_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "posts/a.md",
            "---\ntitle: A\n_status: draft\n---\n",
        );
        put(
            dir.path(),
            "posts/b.md",
            "---\ntitle: B\n_status: published\n---\n",
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr, "! posts/a: not published; its file says `_status: draft`\n",
            "{run:?}"
        );
        assert!(run.lines().contains(&"^ publish posts/b"), "{run:?}");
        assert!(live(&admin, "posts", "a").await.is_none());
        assert!(live(&admin, "posts", "b").await.is_some());
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_scheduled_document_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        let id = by_slug(&admin, "posts", "a").await["id"].clone();
        let at = format!("/api/posts/{}/schedule", id.as_str().unwrap());
        let when = json!({"publishAt": "2030-01-01T09:00:00Z"});
        let (status, res) = admin.send(Method::PUT, &at, Some(when)).await;
        assert_eq!(status, 200, "{res}");
        let date = res["publishAt"].as_str().unwrap().to_owned();
        put(dir.path(), "posts/a.md", "---\ntitle: B\n---\n");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            format!("! posts/a: not published; scheduled for {date}\n"),
            "{run:?}"
        );
        assert!(live(&admin, "posts", "a").await.is_none());
        admin.close().await;
    }

    /// A schema default the draft holds isn't an edit (N3): neither for a new document nor
    /// for one never published.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_new_post_with_a_defaulted_field_is_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "featured", "type": "checkbox", "default": false},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/a.md", "---\ntitle: A\n---\n");
        put(dir.path(), "notes/b.md", "---\ntitle: B\n---\n");
        assert_eq!(
            push(
                port,
                &key,
                dir.path(),
                &["--publish", "--collection", "notes"]
            )
            .await
            .code,
            Some(0)
        );
        assert!(live(&admin, "notes", "a").await.is_some());

        // `b`, written as a draft, then published by a push that changes its title.
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/b.md", "---\ntitle: B\n---\n");
        put(dir.path(), "notes/c.md", "---\ntitle: C\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        put(dir.path(), "notes/c.md", "---\ntitle: C2\n---\n");
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(live(&admin, "notes", "c").await.unwrap()["title"], "C2");
        admin.close().await;
    }

    /// A field the schema gained after the draft was written isn't in the draft, so it
    /// never differs (s6).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_field_added_after_the_draft_doesnt_block(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        support::apply_schema(
            &admin,
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text", "maxLength": 40},
                {"name": "slug", "type": "slug"},
                {"name": "summary", "type": "text"},
                {"name": "author", "type": "relationship", "relationTo": "authors"},
                {"name": "content", "type": "richText", "relationTo": ["authors"]},
                {"name": "featured", "type": "checkbox", "default": true},
                {"name": "kicker", "type": "text"},
            ]}),
        )
        .await;
        put(dir.path(), "posts/a.md", "---\ntitle: B\n---\n");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert!(run.lines().contains(&"^ publish posts/a"), "{run:?}");
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "B");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_changed_between_write_and_publish_is_skipped(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        let id = by_slug(&admin, "posts", "a").await["id"].clone();
        let id = id.as_str().unwrap().to_owned();
        put(dir.path(), "posts/a.md", "---\ntitle: B\n---\n");

        // The publish waits, after push wrote the draft, while someone else edits it.
        let pause = tachyon_api::pause_next_publish(id.parse().unwrap());
        let path = dir.path().to_owned();
        let pushing = tokio::spawn(async move { push(port, &key, &path, &["--publish"]).await });
        pause.reached().await;
        let (status, res) = (admin.send(
            Method::PATCH,
            &format!("/api/posts/{id}"),
            Some(json!({"title": "C"})),
        ))
        .await;
        assert_eq!(status, 200, "{res}");
        pause.resume();
        let run = pushing.await.unwrap();

        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"~ update posts/a: title"), "{run:?}");
        assert_eq!(
            run.stderr, "! posts/a: not published; the draft changed while pushing\n",
            "{run:?}"
        );
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "A");
        admin.close().await;
    }

    /// A post linking a document with no published copy can't be published, and says why
    /// (n5): here, an author file that says `_status: draft`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_post_linking_a_draft_author_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "parts/a.md",
            "---\ntitle: A\n_status: draft\n---\n",
        );
        put(dir.path(), "parts/b.md", "---\ntitle: B\nnext: a\n---\n");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! parts/a: not published; its file says `_status: draft`\n\
             ! parts/b: not published; next links to a document that isn't published\n",
            "{run:?}"
        );
        assert!(live(&admin, "parts", "b").await.is_none());
        admin.close().await;
    }
    /// The dry run forecasts what the real run does with a link to a document that won't be
    /// published (n5): held, with the same line, whether that document is new or here
    /// already, and whether its file holds it back or it isn't in the folder at all.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_holds_a_post_linking_a_draft_as_the_real_run_does(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        // `c` is a draft here that no file pushes.
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/parts",
                Some(json!({"title": "C", "slug": "c"})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(d, "parts/a.md", "---\ntitle: A\n_status: draft\n---\n");
        put(d, "parts/b.md", "---\ntitle: B\nnext: a\n---\n");
        put(d, "parts/d.md", "---\ntitle: D\nnext: c\n---\n");
        put(d, "parts/e.md", "---\ntitle: E\n---\n");
        put(d, "parts/f.md", "---\ntitle: F\nnext: e\n---\n");
        let same = |dry: &Run, real: &Run| {
            assert_eq!(
                dry.stdout.replace(" (forecast)", ""),
                real.stdout,
                "{dry:?}{real:?}"
            );
            assert_eq!(dry.stderr, real.stderr, "{dry:?}{real:?}");
        };
        // New, then here already: the same lines both times.
        for _ in 0..2 {
            let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
            assert_eq!(dry.code, Some(0), "{dry:?}");
            let real = push(port, &key, d, &["--publish"]).await;
            assert_eq!(real.code, Some(0), "{real:?}");
            same(&dry, &real);
            assert!(
                real.stderr.contains(
                    "! parts/b: not published; next links to a document that isn't published"
                ),
                "{real:?}"
            );
            assert!(
                real.stderr.contains(
                    "! parts/d: not published; next links to a document that isn't published"
                ),
                "{real:?}"
            );
            assert!(!real.stderr.contains("parts/f"), "{real:?}");
            put(d, "parts/f.md", "---\ntitle: F2\nnext: e\n---\n");
        }
        admin.close().await;
    }

    /// A document whose file has `_published` goes live by its restore: the dry run counts
    /// it live as the real run makes it, so a post linking it is forecast published, whether
    /// it's here already as a draft or new (spec D11, n5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_counts_a_restored_document_live_as_the_real_run_does(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/parts",
                Some(json!({"title": "B", "slug": "b"})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for p in ["b", "c"] {
            let copy = json!({"title": p, "slug": p});
            let file = json!({"title": p, "slug": p, "_published": copy});
            put(d, &format!("parts/{p}.json"), &file.to_string());
        }
        put(d, "parts/a.md", "---\ntitle: A\nnext: b\n---\n");
        put(d, "parts/e.md", "---\ntitle: E\nnext: c\n---\n");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let real = push(port, &key, d, &["--publish"]).await;
        assert_eq!((real.code, real.stderr.as_str()), (Some(0), ""), "{real:?}");
        for l in ["^ publish parts/a", "^ publish parts/e"] {
            assert!(real.lines().contains(&l), "{l}: {real:?}");
        }
        assert_eq!(
            dry.stdout
                .replace(" (forecast)", "")
                .replace(", forecast)", ")"),
            real.stdout,
            "{dry:?}{real:?}"
        );
        assert_eq!(dry.stderr, real.stderr, "{dry:?}{real:?}");
        admin.close().await;
    }

    /// A `_published` linking a document with no published copy can't be restored: the dry
    /// run says so with the real run's line, for a new document and one here already
    /// (spec D11, n5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_holds_a_published_copy_linking_a_draft_as_the_real_run_does(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let mut ids = Vec::new();
        for p in ["c", "d"] {
            let (status, res) = admin
                .send(
                    Method::POST,
                    "/api/parts",
                    Some(json!({"title": p, "slug": p})),
                )
                .await;
            assert_eq!(status, 201, "{res}");
            ids.push(res["id"].as_str().unwrap().to_owned());
        }
        let dir = tempfile::tempdir().unwrap();
        // `b` is new, `d` a draft here; both copies link `c`, a draft.
        for p in ["b", "d"] {
            let copy = json!({"title": p, "slug": p, "next": ids[0]});
            let file = json!({"title": p, "slug": p, "_published": copy});
            put(dir.path(), &format!("parts/{p}.json"), &file.to_string());
        }
        let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        let real = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(real.code, Some(0), "{real:?}");
        for p in ["b", "d"] {
            let line = format!(
                "! parts/{p}: not published; next links to a document that isn't published"
            );
            assert!(real.stderr.contains(&line), "{line}: {real:?}");
        }
        assert_eq!(
            dry.stdout.replace(" (forecast)", ""),
            real.stdout,
            "{dry:?}{real:?}"
        );
        assert_eq!(dry.stderr, real.stderr, "{dry:?}{real:?}");
        admin.close().await;
    }

    /// A link inside a `hasMany` field the server names by its path (`related.0`, `related.1`):
    /// the line names the field, once.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_nested_link_to_a_draft_names_its_field_once(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "related", "type": "relationship", "relationTo": "parts", "hasMany": true},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        for p in ["a", "b"] {
            put(
                dir.path(),
                &format!("parts/{p}.md"),
                "---\ntitle: P\n_status: draft\n---\n",
            );
        }
        put(
            dir.path(),
            "notes/n.md",
            "---\ntitle: N\nrelated: [a, b]\n---\n",
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.stderr.ends_with(
                "! notes/n: not published; related links to a document that isn't published\n"
            ),
            "{run:?}"
        );
        assert_eq!(run.stderr.matches("related").count(), 1, "{run:?}");
        assert!(live(&admin, "notes", "n").await.is_none());
        admin.close().await;
    }

    /// `--dry-run --publish` reads each published copy and says what publishing would do,
    /// as a forecast, and writes nothing (spec D13).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn dry_run_publish_forecasts_and_writes_nothing(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        sample(dir.path());
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(
            &admin,
            "posts",
            "hello-world",
            json!({"summary": "Not in a file"}),
        )
        .await;
        put(
            dir.path(),
            "posts/intro.json",
            r#"{"title": "Start", "summary": "Where to start"}"#,
        );
        put(dir.path(), "posts/new.md", "---\ntitle: New\n---\n");
        put(
            dir.path(),
            "posts/later.md",
            "---\ntitle: Later\n_status: draft\n---\n",
        );
        // Written as a draft by an earlier push: publishing it is all that's left.
        put(dir.path(), "parts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--collection", "parts"])
                .await
                .code,
            Some(0)
        );

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(writes(&pool).await, before);
        let lines = run.lines();
        for l in [
            "~ update posts/intro: title",
            "^ publish posts/intro (forecast)",
            "^ publish posts/new (forecast)",
            "^ publish parts/a (forecast)",
        ] {
            assert!(lines.contains(&l), "{l}: {run:?}");
        }
        assert_eq!(lines.iter().filter(|l| l.starts_with("^ ")).count(), 3);
        assert_eq!(
            run.stderr,
            "! posts/hello-world: not published; the draft and your files differ on summary\n\
             ! posts/later: not published; its file says `_status: draft`\n",
            "{run:?}"
        );
        admin.close().await;
    }

    /// A `.json` file's `_published` is written to the draft and published, then the top
    /// level is written to the draft (spec D11): a new document, then one already there.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn published_is_restored_then_the_draft(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let file = |live: &str| {
            // Whole, as pull writes it: a field the live copy hasn't is null.
            format!(
                r#"{{"title": "Draft", "summary": "S",
                     "_published": {{"title": "{live}", "slug": "a", "summary": null}}}}"#
            )
        };
        put(dir.path(), "posts/a.json", &file("Live"));

        // Without `--publish`, the draft is written and `_published` is left, with a note.
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines()
                .contains(&"+ create posts/a                      (posts/a.json)"),
            "{run:?}"
        );
        assert_eq!(
            run.stderr, "! posts/a: _published not restored; push with --publish\n",
            "{run:?}"
        );
        assert!(live(&admin, "posts", "a").await.is_none());

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines().contains(&"^ publish posts/a (_published)"),
            "{run:?}"
        );
        assert!(run.stderr.is_empty(), "{run:?}");
        let post = live(&admin, "posts", "a").await.unwrap();
        assert_eq!(
            (&post["title"], &post["summary"]),
            (&json!("Live"), &Value::Null)
        );
        let draft = by_slug(&admin, "posts", "a").await;
        assert_eq!(
            (&draft["title"], &draft["summary"]),
            (&json!("Draft"), &json!("S"))
        );

        // Pushed again, nothing is written.
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.lines(),
            [
                "= posts/a",
                "pushed 1: 0 created, 0 updated, 1 unchanged, 0 failed"
            ],
            "{run:?}"
        );
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(writes(&pool).await, before);

        // A new published copy, and a dry run that forecasts it.
        put(dir.path(), "posts/a.json", &file("Live 2"));
        let run = push(port, &key, dir.path(), &["--publish", "--dry-run"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        // The same lines as the real run below.
        assert_eq!(
            run.lines(),
            [
                "^ publish posts/a (_published, forecast)",
                "~ update posts/a: summary, title",
                "pushed 1: 0 created, 1 updated, 0 unchanged, 0 failed; 1 published"
            ],
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        let id = by_slug(&admin, "posts", "a").await["id"].clone();
        let was = versions(&pool, &id).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.lines(),
            [
                // The draft held `_published` for the publish: the top level is written back.
                "^ publish posts/a (_published)",
                "~ update posts/a: summary, title",
                "pushed 1: 0 created, 1 updated, 0 unchanged, 0 failed; 1 published"
            ],
            "{run:?}"
        );
        // The draft with `_published`, its publish, the draft written back.
        assert_eq!(versions(&pool, &id).await - was, 3);
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "Live 2");
        assert_eq!(by_slug(&admin, "posts", "a").await["title"], "Draft");
        admin.close().await;
    }

    /// A `_published` equal to the server's published copy isn't restored (m9), with
    /// `--publish` or without: nothing is written and nothing is said.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_equal_published_copy_isnt_restored(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: Live\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "posts", "a", json!({"title": "Draft"})).await;
        std::fs::remove_file(dir.path().join("posts/a.md")).unwrap();
        put(
            dir.path(),
            "posts/a.json",
            r#"{"title": "Draft", "_published": {"title": "Live", "slug": "a"}}"#,
        );

        let before = writes(&pool).await;
        for extra in [&["--publish"][..], &[]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(
                run.lines(),
                [
                    "= posts/a",
                    "pushed 1: 0 created, 0 updated, 1 unchanged, 0 failed"
                ],
                "{run:?}"
            );
            assert!(run.stderr.is_empty(), "{run:?}");
        }
        assert_eq!(writes(&pool).await, before);
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "Live");
        admin.close().await;
    }

    /// The restore publishes only `_published`'s fields (amended q8): an editor's draft edit
    /// in a field the key can't read blocks it, and the top level is still written back.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_restore_doesnt_publish_a_hidden_draft_edit(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "secret", "type": "text", "access": {"read": {"role": "admin"}}},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let file = |live: &str| {
            format!(r#"{{"title": "Draft", "_published": {{"title": "{live}", "slug": "a"}}}}"#)
        };
        put(dir.path(), "notes/a.json", &file("Live"));
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(live(&admin, "notes", "a").await.unwrap()["title"], "Live");
        edit(&admin, "notes", "a", json!({"secret": "s"})).await;
        put(dir.path(), "notes/a.json", &file("Live 2"));

        // Only the server sees the hidden edit, so each push tries again (release notes).
        for _ in 0..2 {
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(
                run.stderr,
                "! notes/a: _published not restored; the draft differs from the published copy outside it (fields you can't read)\n",
                "{run:?}"
            );
            assert!(run.lines().contains(&"~ update notes/a: title"), "{run:?}");
        }
        let note = live(&admin, "notes", "a").await.unwrap();
        assert_eq!(
            (&note["title"], &note["secret"]),
            (&json!("Live"), &Value::Null)
        );
        assert_eq!(by_slug(&admin, "notes", "a").await["title"], "Draft");
        admin.close().await;
    }

    /// A draft edit the key can see outside `_published` blocks the restore before any
    /// write: nothing is written, this push or the next, and a dry run says the same.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_restore_blocked_by_a_visible_edit_writes_nothing(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "posts", "a", json!({"summary": "X"})).await;
        std::fs::remove_file(dir.path().join("posts/a.md")).unwrap();
        put(
            dir.path(),
            "posts/a.json",
            r#"{"title": "A", "_published": {"title": "Live", "slug": "a"}}"#,
        );

        let before = writes(&pool).await;
        for extra in [
            &["--publish", "--dry-run"][..],
            &["--publish"],
            &["--publish"],
        ] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(
                run.stderr,
                "! posts/a: _published not restored; the draft differs from the published copy outside it (summary)\n",
                "{run:?}"
            );
            assert!(run.lines().contains(&"= posts/a"), "{run:?}");
        }
        assert_eq!(writes(&pool).await, before);
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "A");
        admin.close().await;
    }

    /// A `_published` naming part of a group: the PATCH merges groups, so the subfield it
    /// leaves out would go live with the draft's value. An editor's edit there blocks it.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_partial_group_doesnt_publish_an_edit_it_leaves_out(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "cards", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "a", "type": "text"},
                    {"name": "b", "type": "text"},
                ]},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A", "b": "B"}}"#,
        );
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "cards", "x", json!({"meta": {"b": "B2"}})).await;
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A", "b": "B2"},
                "_published": {"title": "T2", "slug": "x", "meta": {"a": "A2"}}}"#,
        );

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! cards/x: _published not restored; the draft differs from the published copy outside it (meta.b)\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    /// The pre-check where nothing is live: a document pushed as a draft only, and a global
    /// saved but never published. A draft edit outside `_published` blocks the restore.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_never_published_draft_edit_blocks_the_restore(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "banner", "kind": "global", "versions": {"drafts": true}, "fields": [
                {"name": "text", "type": "text"},
                {"name": "note", "type": "text"},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        edit(&admin, "posts", "a", json!({"summary": "X"})).await;
        let (status, res) = admin
            .send(
                Method::PATCH,
                "/api/globals/banner",
                Some(json!({"text": "D", "note": "X"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        std::fs::remove_file(dir.path().join("posts/a.md")).unwrap();
        put(
            dir.path(),
            "posts/a.json",
            r#"{"title": "A", "_published": {"title": "Live", "slug": "a"}}"#,
        );
        put(
            dir.path(),
            "globals/banner.json",
            r#"{"text": "D", "_published": {"text": "Live"}}"#,
        );

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        for l in [
            "! globals/banner: _published not restored; the draft differs from the published copy outside it (note)",
            "! posts/a: _published not restored; the draft differs from the published copy outside it (summary)",
        ] {
            assert!(run.stderr.lines().any(|x| x == l), "{l}: {run:?}");
        }
        assert_eq!(run.stderr.lines().count(), 2, "{run:?}");
        assert_eq!(writes(&pool).await, before);
        assert!(live(&admin, "posts", "a").await.is_none());
        admin.close().await;
    }

    /// A restore the key can't write fails the same way in a dry run as in the real one.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_restore_fails_as_the_real_run_does(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "locked", "type": "text", "access": {"update": {"role": "admin"}}},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "notes/a.json",
            r#"{"title": "A", "_published": {"title": "A", "locked": "x"}}"#,
        );
        for extra in [&["--publish", "--dry-run"][..], &["--publish"]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            assert_eq!(
                run.stderr, "✗ notes/a.json: this key can't update `locked` in notes\n",
                "{run:?}"
            );
        }
        admin.close().await;
    }

    /// An editor's schedule wins over a restore too (m5); the top level is still written.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_scheduled_document_isnt_restored(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        let id = by_slug(&admin, "posts", "a").await["id"].clone();
        let at = format!("/api/posts/{}/schedule", id.as_str().unwrap());
        let when = json!({"publishAt": "2030-01-01T09:00:00Z"});
        let (status, res) = admin.send(Method::PUT, &at, Some(when)).await;
        assert_eq!(status, 200, "{res}");
        let date = res["publishAt"].as_str().unwrap().to_owned();
        std::fs::remove_file(dir.path().join("posts/a.md")).unwrap();
        put(
            dir.path(),
            "posts/a.json",
            r#"{"title": "B", "_published": {"title": "Live", "slug": "a"}}"#,
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            format!("! posts/a: not published; scheduled for {date}\n"),
            "{run:?}"
        );
        assert!(run.lines().contains(&"~ update posts/a: title"), "{run:?}");
        assert!(live(&admin, "posts", "a").await.is_none());
        assert_eq!(by_slug(&admin, "posts", "a").await["title"], "B");
        admin.close().await;
    }

    /// A global's `_published` is restored, from a global never saved (nothing live, so
    /// `draft=false` finds no published copy) and again from one that's live.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_global_is_restored(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "banner", "kind": "global", "versions": {"drafts": true}, "fields": [
                {"name": "text", "type": "text"},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let file =
            |live: &str| format!(r#"{{"text": "Draft", "_published": {{"text": "{live}"}}}}"#);
        put(dir.path(), "globals/banner.json", &file("Live"));
        let only = ["--publish", "--collection", "globals"];

        let run = push(port, &key, dir.path(), &only).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines()
                .contains(&"^ publish globals/banner (_published)"),
            "{run:?}"
        );
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(
            get(&admin, "/api/globals/banner?depth=0").await["text"],
            "Live"
        );
        assert_eq!(
            get(&admin, "/api/globals/banner?depth=0&draft=true").await["text"],
            "Draft"
        );

        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &only).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"= globals/banner"), "{run:?}");
        assert_eq!(writes(&pool).await, before);

        put(dir.path(), "globals/banner.json", &file("Live 2"));
        let run = push(port, &key, dir.path(), &only).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(
            get(&admin, "/api/globals/banner?depth=0").await["text"],
            "Live 2"
        );
        assert_eq!(
            get(&admin, "/api/globals/banner?depth=0&draft=true").await["text"],
            "Draft"
        );
        admin.close().await;
    }

    /// A file naming part of a group: `onlyFields` names the whole group, so push itself
    /// checks the subfields it leaves out, as an `=` file and a `~` file, in a real run and
    /// a dry run.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_partial_group_in_a_file_doesnt_publish_a_subfield_it_leaves_out(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "cards", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "a", "type": "text"},
                    {"name": "b", "type": "text"},
                ]},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A", "b": "B"}}"#,
        );
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "cards", "x", json!({"meta": {"b": "B2"}})).await;
        let line = "! cards/x: not published; the draft and your files differ on meta.b\n";

        for (file, said) in [
            (r#"{"title": "T", "meta": {"a": "A"}}"#, "= cards/x"),
            (
                r#"{"title": "T2", "meta": {"a": "A"}}"#,
                "~ update cards/x: title",
            ),
        ] {
            put(dir.path(), "cards/x.json", file);
            for extra in [&["--publish", "--dry-run"][..], &["--publish"]] {
                let run = push(port, &key, dir.path(), extra).await;
                assert_eq!(run.code, Some(0), "{run:?}");
                assert_eq!(run.stderr, line, "{run:?}");
                assert!(run.lines().contains(&said), "{run:?}");
            }
            let card = live(&admin, "cards", "x").await.unwrap();
            assert_eq!(
                (&card["title"], &card["meta"]),
                (&json!("T"), &json!({"a": "A", "b": "B"}))
            );
        }
        admin.close().await;
    }

    /// An editor who cleared a subfield a file's group leaves out: publishing would clear it
    /// live too, under the file's name.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_partial_group_doesnt_publish_a_cleared_subfield(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "cards", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "a", "type": "text"},
                    {"name": "b", "type": "text"},
                ]},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A", "b": "B"}}"#,
        );
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "cards", "x", json!({"meta": {"b": null}})).await;
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T2", "meta": {"a": "A"}}"#,
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr, "! cards/x: not published; the draft and your files differ on meta.b\n",
            "{run:?}"
        );
        let card = live(&admin, "cards", "x").await.unwrap();
        assert_eq!(card["meta"], json!({"a": "A", "b": "B"}));
        admin.close().await;
    }

    /// A restore with a link: the draft it leaves is read back unpopulated, so the link
    /// doesn't read as changed when the top level is written.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_restore_with_a_link_updates_only_what_changed(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        let ann =
            get(&admin, "/api/authors?where[slug][equals]=ann&depth=0").await["docs"][0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let file = |live: &str| {
            format!(
                r#"{{"title": "Draft", "author": "ann",
                     "_published": {{"title": "{live}", "slug": "a", "author": "{ann}"}}}}"#
            )
        };
        put(dir.path(), "posts/a.json", &file("Live"));
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        put(dir.path(), "posts/a.json", &file("Live 2"));

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines().contains(&"^ publish posts/a (_published)"),
            "{run:?}"
        );
        assert!(run.lines().contains(&"~ update posts/a: title"), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "Live 2");
        admin.close().await;
    }

    /// Never published, a left-out subfield holding `""` (as an admin form save leaves it)
    /// is untouched, as the server judges it: the first publish goes ahead.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_empty_left_out_subfield_doesnt_block_a_first_publish(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "cards", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "a", "type": "text"},
                    {"name": "b", "type": "text"},
                ]},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A", "b": ""}}"#,
        );
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        assert_eq!(by_slug(&admin, "cards", "x").await["meta"]["b"], "");
        put(
            dir.path(),
            "cards/x.json",
            r#"{"title": "T", "meta": {"a": "A"}}"#,
        );

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"^ publish cards/x"), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(live(&admin, "cards", "x").await.unwrap()["title"], "T");
        admin.close().await;
    }

    /// An editor's change, between push's read and its write, to a field the file sets but
    /// push didn't send (it was equal): publishing would ship it under the file's name.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_edit_between_read_and_write_isnt_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\nsummary: S\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        let id = by_slug(&admin, "posts", "a").await["id"].clone();
        let id = id.as_str().unwrap().to_owned();
        put(dir.path(), "posts/a.md", "---\ntitle: B\nsummary: S\n---\n");

        let pause = tachyon_api::pause_next_update(id.parse().unwrap());
        let path = dir.path().to_owned();
        let pushing = tokio::spawn(async move { push(port, &key, &path, &["--publish"]).await });
        pause.reached().await;
        let (status, res) = (admin.send(
            Method::PATCH,
            &format!("/api/posts/{id}"),
            Some(json!({"summary": "Editor"})),
        ))
        .await;
        assert_eq!(status, 200, "{res}");
        pause.resume();
        let run = pushing.await.unwrap();

        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"~ update posts/a: title"), "{run:?}");
        assert_eq!(
            run.stderr, "! posts/a: not published; the draft changed while pushing\n",
            "{run:?}"
        );
        let post = live(&admin, "posts", "a").await.unwrap();
        assert_eq!(
            (&post["title"], &post["summary"]),
            (&json!("A"), &json!("S"))
        );
        admin.close().await;
    }

    /// A new document's `_published` without a field the file's top level sets: that field
    /// goes live empty, and the draft keeps the file's value.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_created_restore_leaves_out_what_published_lacks(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "posts/a.json",
            r#"{"title": "Draft", "summary": "S", "_published": {"title": "Live", "slug": "a"}}"#,
        );
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let post = live(&admin, "posts", "a").await.unwrap();
        assert_eq!(
            (&post["title"], &post["summary"]),
            (&json!("Live"), &Value::Null)
        );
        let draft = by_slug(&admin, "posts", "a").await;
        assert_eq!(
            (&draft["title"], &draft["summary"]),
            (&json!("Draft"), &json!("S"))
        );
        admin.close().await;
    }

    /// A key that can create and publish but not update: a `_published` restore writes the
    /// draft, so the preflight asks for update, before any write.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_restore_needs_the_update_right(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true},
                   "access": {"update": {"role": "admin"}}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "notes/a.json",
            r#"{"title": "A", "_published": {"title": "L", "slug": "a"}}"#,
        );
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "notes: this key can't update: its role or the collection's access rules don't let it\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    /// A global never saved is published with `onlyFields` too (it's a match, not a create).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_global_never_saved_is_published(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "banner", "kind": "global", "versions": {"drafts": true}, "fields": [
                {"name": "text", "type": "text"},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "globals/banner.json", r#"{"text": "Hi"}"#);
        let run = push(
            port,
            &key,
            dir.path(),
            &["--publish", "--collection", "globals"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.lines().contains(&"^ publish globals/banner"), "{run:?}");
        assert_eq!(
            get(&admin, "/api/globals/banner?depth=0").await["text"],
            "Hi"
        );
        admin.close().await;
    }

    /// A draft edited and edited back is the published copy again: nothing to publish.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_edited_back_isnt_published_again(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        let published = live(&admin, "posts", "a").await.unwrap()["publishedAt"].clone();
        edit(&admin, "posts", "a", json!({"title": "B"})).await;
        edit(&admin, "posts", "a", json!({"title": "A"})).await;

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.lines(),
            [
                "= posts/a",
                "pushed 1: 0 created, 0 updated, 1 unchanged, 0 failed"
            ],
            "{run:?}"
        );
        assert!(run.stderr.is_empty(), "{run:?}");
        assert_eq!(
            live(&admin, "posts", "a").await.unwrap()["publishedAt"],
            published
        );
        admin.close().await;
    }

    /// Publishing judges the draft, so a key that can't read drafts can't publish: the
    /// preflight stops the run before any write.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_key_that_cant_read_drafts_says_it_cant_check_them(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "posts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(
            push(port, &key, dir.path(), &["--publish"]).await.code,
            Some(0)
        );
        edit(&admin, "posts", "a", json!({"summary": "Draft only"})).await;
        let reader = support::key(&admin, &["posts:read", "posts:publish"]).await;

        let before = writes(&pool).await;
        let run = push(port, &reader, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "posts: this key can't read drafts; give it posts:read:drafts (or *:read:drafts)\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    /// A publish rule refusing one document fails that one; the rest are published.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_rule_refusing_one_document_fails_only_it(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true},
                   "access": {"publish": {"title": "ok"}}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
            ]}),
        )
        .await;
        let key = publisher(&admin).await;
        // Live, so the key knows it: its draft is what the rule refuses.
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/notes",
                Some(json!({"title": "ok", "slug": "a"})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        let at = format!("/api/notes/{}/publish", res["id"].as_str().unwrap());
        let (status, res) = admin.send(Method::POST, &at, None).await;
        assert_eq!(status, 200, "{res}");
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/a.md", "---\ntitle: A\n---\n");
        put(dir.path(), "notes/b.md", "---\ntitle: ok\n---\n");

        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(
            run.stderr, "✗ notes/a.md: a rule refused publishing it\n",
            "{run:?}"
        );
        assert!(run.lines().contains(&"^ publish notes/b"), "{run:?}");
        assert_eq!(
            run.lines().last(),
            Some(
                &"pushed 2: 1 created, 1 updated, 0 unchanged, 0 failed; 1 published, 1 publish failed"
            ),
            "{run:?}"
        );
        assert_eq!(live(&admin, "notes", "a").await.unwrap()["title"], "ok");
        admin.close().await;
    }

    /// A key whose owner loses the right to publish mid-run: the rest is written, and
    /// nothing more is published (M14).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_publish_right_lost_mid_run_stops_publishing(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        for p in ["a", "b", "c"] {
            put(
                dir.path(),
                &format!("posts/{p}.md"),
                "---\ntitle: One\n---\n",
            );
        }
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        for p in ["a", "b", "c"] {
            put(
                dir.path(),
                &format!("posts/{p}.md"),
                "---\ntitle: Two\n---\n",
            );
        }
        let a = by_slug(&admin, "posts", "a").await["id"].clone();
        let users = get(&admin, "/api/users?limit=100").await;
        let users = users["docs"].as_array().unwrap();
        let editor = users.iter().find(|u| u["email"] == "editor@example.com");
        let user = editor.unwrap()["id"].as_str().unwrap().to_owned();

        // An Author writes their own documents, and publishes none.
        let pause = tachyon_api::pause_next_publish(a.as_str().unwrap().parse().unwrap());
        let path = dir.path().to_owned();
        let pushing = tokio::spawn(async move { push(port, &key, &path, &["--publish"]).await });
        pause.reached().await;
        let at = format!("/api/users/{user}");
        let (status, res) = admin
            .send(Method::PATCH, &at, Some(json!({"role": "author"})))
            .await;
        assert_eq!(status, 200, "{res}");
        pause.resume();
        let run = pushing.await.unwrap();

        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.lines().contains(&"^ publish posts/a"), "{run:?}");
        assert_eq!(
            run.stderr,
            "✗ posts/b.md: this key can't publish in posts any more; nothing more is published this run\n",
            "{run:?}"
        );
        assert_eq!(
            run.lines().last(),
            Some(
                &"pushed 3: 0 created, 3 updated, 0 unchanged, 0 failed; 1 published, 1 publish failed, 1 not published"
            ),
            "{run:?}"
        );
        assert_eq!(live(&admin, "posts", "a").await.unwrap()["title"], "Two");
        for p in ["b", "c"] {
            assert_eq!(by_slug(&admin, "posts", p).await["title"], "Two");
            assert!(live(&admin, "posts", p).await.is_none(), "{p}");
        }
        admin.close().await;
    }

    /// A dry run's stdout as the real run says it, sorted.
    fn forecast(dry: &Run) -> Vec<String> {
        let text = (dry.stdout.replace(", forecast)", ")")).replace(" (forecast)", "");
        sorted(&text).into_iter().map(str::to_owned).collect()
    }

    /// `pages` with drafts, two links each to pages (`next`, `also`), on `site`'s server.
    async fn pages(admin: &support::Admin) {
        support::apply_schema(
            admin,
            json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "next", "type": "relationship", "relationTo": "pages"},
                {"name": "also", "type": "relationship", "relationTo": "pages"},
            ]}),
        )
        .await;
    }

    /// `pages/<p>.md` linking `next` and `also`, either left out when `None`.
    fn page(dir: &Path, p: &str, next: Option<&str>, also: Option<&str>, more: &str) {
        let mut text = format!("---\ntitle: {p}\n{more}");
        for (field, to) in [("next", next), ("also", also)] {
            if let Some(to) = to {
                text.push_str(&format!("{field}: {to}\n"));
            }
        }
        put(dir, &format!("pages/{p}.md"), &format!("{text}---\n"));
    }

    /// Two new drafts that link each other go live together in one run, which the dry run
    /// forecasts; a second run finds them published (spec D5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_pair_that_links_each_other_goes_live_in_one_run(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "parts/a.md", "---\ntitle: A\nnext: b\n---\n");
        put(dir.path(), "parts/b.md", "---\ntitle: B\nnext: a\n---\n");

        let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let lines = run.lines();
        for l in [
            "^ publish parts/a (with 1 other)",
            "^ publish parts/b (with 1 other)",
        ] {
            assert!(lines.contains(&l), "{l}: {run:?}");
        }
        assert!(run.stdout.ends_with("; 2 published\n"), "{run:?}");
        // A dry run makes a loop's documents in another order: the same lines, sorted.
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(dry.stderr, "", "{dry:?}");
        let b = by_slug(&admin, "parts", "b").await["id"].clone();
        assert_eq!(live(&admin, "parts", "a").await.unwrap()["next"], b);

        let again = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(
            (again.code, again.stderr.as_str()),
            (Some(0), ""),
            "{again:?}"
        );
        assert!(!again.stdout.contains("^ publish"), "{again:?}");
        admin.close().await;
    }

    /// A loop member linking an outsider that isn't published keeps its line, and the rest
    /// of the loop goes live: `c` has a published copy already, so `b`'s link to it holds
    /// (a <-> b, b -> c, c -> a and o).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_loop_member_linking_a_draft_outsider_keeps_its_line(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        pages(&admin).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        page(d, "c", None, None, "");
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        page(d, "a", Some("b"), None, "");
        page(d, "b", Some("a"), Some("c"), "");
        page(d, "c", Some("a"), Some("o"), "");
        page(d, "o", None, None, "_status: draft\n");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! pages/o: not published; its file says `_status: draft`\n\
             ! pages/c: not published; also, next links to a document that isn't published\n",
            "{run:?}"
        );
        for l in [
            "^ publish pages/a (with 1 other)",
            "^ publish pages/b (with 1 other)",
        ] {
            assert!(run.lines().contains(&l), "{l}: {run:?}");
        }
        assert!(
            run.stdout.ends_with("; 2 published, 2 not published\n"),
            "{run:?}"
        );
        assert_eq!(dry.stderr, run.stderr, "{dry:?}{run:?}");
        // A dry run makes a loop's documents in another order: the same lines, sorted.
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        for p in ["a", "b"] {
            assert!(live(&admin, "pages", p).await.is_some(), "{p}");
        }
        assert!(live(&admin, "pages", "c").await.unwrap()["next"].is_null());
        admin.close().await;
    }

    /// A loop refused for a link out of it leaves every member a draft; once that link's
    /// document is published, a re-run finds the loop unchanged and publishes it anyway.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_rerun_after_a_refused_batch_publishes_the_loop(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        pages(&admin).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        page(d, "a", Some("b"), None, "");
        page(d, "b", Some("a"), Some("o"), "");
        page(d, "o", None, None, "_status: draft\n");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(sorted(&dry.stderr), sorted(&run.stderr), "{dry:?}{run:?}");
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! pages/o: not published; its file says `_status: draft`\n\
             ! pages/b: not published; also, next links to a document that isn't published\n\
             ! pages/a: not published; next links to a document that isn't published\n",
            "{run:?}"
        );
        for p in ["a", "b", "o"] {
            assert!(live(&admin, "pages", p).await.is_none(), "{p}");
        }

        page(d, "o", None, None, "");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(sorted(&dry.stderr), sorted(&run.stderr), "{dry:?}{run:?}");
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        for l in [
            "= pages/a",
            "= pages/b",
            "^ publish pages/o",
            "^ publish pages/a (with 1 other)",
            "^ publish pages/b (with 1 other)",
        ] {
            assert!(run.lines().contains(&l), "{l}: {run:?}");
        }
        admin.close().await;
    }

    /// 120 posts linking into a pair: the pair goes as one batch, then each post by its
    /// single publish (spec D5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn posts_linking_into_a_pair_go_live_after_it(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "parts/x.md", "---\ntitle: X\nnext: y\n---\n");
        put(dir.path(), "parts/y.md", "---\ntitle: Y\nnext: x\n---\n");
        for i in 0..120 {
            put(
                dir.path(),
                &format!("parts/p{i:03}.md"),
                "---\ntitle: P\nnext: x\n---\n",
            );
        }
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let lines = run.lines();
        let at = |l: &str| {
            let found = lines.iter().position(|x| *x == l);
            found.unwrap_or_else(|| panic!("no `{l}`: {run:?}"))
        };
        let pair =
            at("^ publish parts/x (with 1 other)").max(at("^ publish parts/y (with 1 other)"));
        for i in 0..120 {
            assert!(at(&format!("^ publish parts/p{i:03}")) > pair, "{run:?}");
        }
        assert!(run.stdout.ends_with("; 122 published\n"), "{run:?}");
        assert!(live(&admin, "parts", "p119").await.is_some());
        admin.close().await;
    }

    /// A loop that links a document which itself links into another loop (A<->B, D->A,
    /// E<->F with E->D): all five go live, the loops by batch and D on its own, in an order
    /// where what each links goes first (spec D5, S3).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn loops_chained_through_a_document_all_go_live(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        pages(&admin).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        page(d, "a", Some("b"), None, "");
        page(d, "b", Some("a"), None, "");
        page(d, "d", Some("a"), None, "");
        page(d, "e", Some("f"), Some("d"), "");
        page(d, "f", Some("e"), None, "");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let lines = run.lines();
        let at = |l: &str| {
            let found = lines.iter().position(|x| *x == l);
            found.unwrap_or_else(|| panic!("no `{l}`: {run:?}"))
        };
        let ab = at("^ publish pages/a (with 1 other)").max(at("^ publish pages/b (with 1 other)"));
        let d_at = at("^ publish pages/d");
        let ef = at("^ publish pages/e (with 1 other)").min(at("^ publish pages/f (with 1 other)"));
        assert!(ab < d_at && d_at < ef, "{run:?}");
        assert!(run.stdout.ends_with("; 5 published\n"), "{run:?}");
        assert_eq!(dry.stderr, "", "{dry:?}");
        // A dry run makes a loop's documents in another order: the same lines, sorted.
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        for p in ["a", "b", "d", "e", "f"] {
            assert!(live(&admin, "pages", p).await.is_some(), "{p}");
        }
        admin.close().await;
    }

    /// A never-published draft linking itself is refused by a single publish, which checks
    /// links before it writes: it goes as a batch of one, with the plain line (spec S2).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_linking_itself_goes_live_as_a_batch_of_one(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "parts/a.md", "---\ntitle: A\n---\n");
        assert_eq!(push(port, &key, dir.path(), &[]).await.code, Some(0));
        put(dir.path(), "parts/a.md", "---\ntitle: A\nnext: a\n---\n");

        let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(sorted(&dry.stderr), sorted(&run.stderr), "{dry:?}{run:?}");
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert!(run.lines().contains(&"^ publish parts/a"), "{run:?}");
        let a = by_slug(&admin, "parts", "a").await["id"].clone();
        assert_eq!(live(&admin, "parts", "a").await.unwrap()["next"], a);
        admin.close().await;
    }

    /// A loop of exactly 100 documents is sent, as one batch (spec D5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_loop_of_100_documents_goes_live(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        for i in 0..100 {
            let next = (i + 1) % 100;
            put(
                dir.path(),
                &format!("parts/r{i:03}.md"),
                &format!("---\ntitle: R\nnext: r{next:03}\n---\n"),
            );
        }
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        for i in 0..100 {
            let line = format!("^ publish parts/r{i:03} (with 99 others)");
            assert!(run.lines().contains(&line.as_str()), "{line}: {run:?}");
        }
        assert!(run.stdout.ends_with("; 100 published\n"), "{run:?}");
        admin.close().await;
    }

    /// A loop whose batch is refused for a link out of it publishes nothing, and a loop
    /// linking into it is held too: the dry run forecasts it so, though it tried the first
    /// loop's members as live (a <-> b, b -> o, p <-> q, p -> a).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_holds_a_loop_linking_a_refused_one(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        pages(&admin).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        page(d, "a", Some("b"), None, "");
        page(d, "b", Some("a"), Some("o"), "");
        page(d, "o", None, None, "_status: draft\n");
        page(d, "p", Some("q"), Some("a"), "");
        page(d, "q", Some("p"), None, "");
        let dry = push(port, &key, d, &["--dry-run", "--publish"]).await;
        let run = push(port, &key, d, &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(!run.stdout.contains("^ publish"), "{run:?}");
        assert!(run.stdout.ends_with("; 5 not published\n"), "{run:?}");
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(sorted(&dry.stderr), sorted(&run.stderr), "{dry:?}{run:?}");
        admin.close().await;
    }

    /// A loop through more than 100 documents isn't sent: each says so, and a post linking
    /// into it keeps its line (spec D5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_loop_through_more_than_100_documents_isnt_sent(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let key = publisher(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        for i in 0..101 {
            let next = (i + 1) % 101;
            put(
                dir.path(),
                &format!("parts/r{i:03}.md"),
                &format!("---\ntitle: R\nnext: r{next:03}\n---\n"),
            );
        }
        put(dir.path(), "parts/z.md", "---\ntitle: Z\nnext: r000\n---\n");
        let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        let run = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!(forecast(&dry), sorted(&run.stdout), "{dry:?}{run:?}");
        assert_eq!(sorted(&dry.stderr), sorted(&run.stderr), "{dry:?}{run:?}");
        assert_eq!(run.code, Some(0), "{run:?}");
        for i in 0..101 {
            let line = format!(
                "! parts/r{i:03}: not published; on a loop of links through more than 100 documents\n"
            );
            assert!(run.stderr.contains(&line), "{line}: {run:?}");
        }
        assert!(
            run.stderr.ends_with(
                "! parts/z: not published; next links to a document that isn't published\n"
            ),
            "{run:?}"
        );
        assert!(run.stdout.ends_with("; 102 not published\n"), "{run:?}");
        assert!(live(&admin, "parts", "r000").await.is_none());
        admin.close().await;
    }
}

/// `tachyon content pull`, JSON only (spec D10, D11, I2, I3).
mod pull_json {
    use super::*;

    /// Creates a document in `c` as the Admin: its id.
    async fn create(admin: &support::Admin, c: &str, body: Value) -> String {
        let (status, res) = admin
            .send(Method::POST, &format!("/api/{c}"), Some(body))
            .await;
        assert_eq!(status, 201, "{res}");
        res["id"].as_str().unwrap().to_owned()
    }

    /// Publishes `c`'s document `id` (or global `c` when `id` is empty) as the Admin.
    async fn publish(admin: &support::Admin, c: &str, id: &str) {
        let at = match id {
            "" => format!("/api/globals/{c}/publish"),
            id => format!("/api/{c}/{id}/publish"),
        };
        let (status, res) = admin.send(Method::POST, &at, None).await;
        assert_eq!(status, 200, "{res}");
    }

    async fn patch(admin: &support::Admin, at: &str, body: Value) {
        let (status, res) = admin.send(Method::PATCH, at, Some(body)).await;
        assert_eq!(status, 200, "{res}");
    }

    /// `notes`, with drafts an Editor reads only where the title is "open". Its one rich
    /// text field lets it be pulled as Markdown.
    async fn hiding_notes(admin: &support::Admin) {
        support::apply_schema(
            admin,
            json!({"slug": "notes", "versions": {"drafts": true},
                   "access": {"readDrafts": {"title": {"equals": "open"}}}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
    }

    /// A key reading only the drafts `hiding_notes` lets an Editor read.
    async fn editor_key(admin: &support::Admin) -> String {
        support::user_key(admin, "editor", &["notes:read:drafts"]).await
    }

    pub(super) fn read(dir: &Path, rel: &str) -> Value {
        let text = std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert!(text.ends_with("}\n"), "{rel}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Every file under `dir`, relative, sorted.
    pub(super) fn files(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push(p.strip_prefix(dir).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        out.sort();
        out
    }

    /// `site`, plus `pages` (drafts, with groups, arrays, blocks, links and rich text) and
    /// a `banner` global with drafts, seeded with drafts, published documents, documents
    /// whose draft differs from their published copy, and one named by its id.
    pub(super) async fn seeded(pool: PgPool) -> (u16, support::Admin, String, [String; 2]) {
        let (port, admin, key) = site(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText", "relationTo": ["authors"]},
                {"name": "people", "type": "relationship", "relationTo": "authors",
                    "hasMany": true},
                {"name": "seo", "type": "group", "fields": [
                    {"name": "robots", "type": "text", "default": "index"},
                    {"name": "title", "type": "text"},
                ]},
                {"name": "links", "type": "array", "fields": [
                    {"name": "label", "type": "text"},
                    {"name": "url", "type": "text"},
                ]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "hero", "fields": [
                        {"name": "heading", "type": "text"},
                        {"name": "size", "type": "number"},
                    ]},
                ]},
            ]}),
        )
        .await;
        support::apply_schema(
            &admin,
            json!({"slug": "banner", "kind": "global", "versions": {"drafts": true},
                "fields": [{"name": "text", "type": "text"}, {"name": "note", "type": "text"}]}),
        )
        .await;
        // A multi-word global: `_` is a global's word break, never `-`.
        support::apply_schema(
            &admin,
            json!({"slug": "site_settings", "kind": "global",
                "fields": [{"name": "motto", "type": "text"}]}),
        )
        .await;
        let ann = create(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        let bob = create(&admin, "authors", json!({"name": "Bob", "slug": "bob"})).await;
        create(
            &admin,
            "posts",
            json!({"title": "Draft", "slug": "draft-only"}),
        )
        .await;
        let live = json!({"title": "Live", "slug": "live", "author": ann,
            "content": {"format": "markdown", "value": "Hi *there*."}});
        let live = create(&admin, "posts", live).await;
        publish(&admin, "posts", &live).await;
        let edited = create(&admin, "posts", json!({"title": "Old", "slug": "edited"})).await;
        publish(&admin, "posts", &edited).await;
        patch(
            &admin,
            &format!("/api/posts/{edited}"),
            json!({"title": "New", "summary": "S"}),
        )
        .await;
        // A device name: written by its id.
        let con = create(&admin, "posts", json!({"title": "Con", "slug": "con"})).await;
        publish(&admin, "posts", &con).await;
        // No slug at all: written by its id too, and pushed back by it.
        let nameless = create(&admin, "posts", json!({"title": "Nameless", "slug": null})).await;
        publish(&admin, "posts", &nameless).await;
        let rich = json!({
            "title": "Rich", "slug": "rich", "people": [ann, bob],
            "body": {"format": "markdown", "value": "## Head\n\nSee [Ann](doc:authors/ann).\n\n- one\n- two\n"},
            "seo": {"title": "Hi"},
            "links": [{"label": "One", "url": "https://example.com/1"}],
            "layout": [{"blockType": "hero", "heading": "Big", "size": 2}],
        });
        let rich = create(&admin, "pages", rich).await;
        publish(&admin, "pages", &rich).await;
        patch(
            &admin,
            &format!("/api/pages/{rich}"),
            json!({"seo": {"title": "Changed"}, "links": [
                {"label": "One", "url": "https://example.com/1"},
                {"label": "Two", "url": "https://example.com/2"},
            ]}),
        )
        .await;
        patch(&admin, "/api/globals/settings", json!({"tagline": "Hi"})).await;
        patch(&admin, "/api/globals/site_settings", json!({"motto": "Go"})).await;
        patch(&admin, "/api/globals/banner", json!({"text": "Live"})).await;
        publish(&admin, "banner", "").await;
        patch(&admin, "/api/globals/banner", json!({"text": "Draft"})).await;
        (port, admin, key, [con, nameless])
    }

    /// A push of `dir` that writes nothing: every line `=`, no row or stamp changed.
    pub(super) async fn unchanged(pool: &PgPool, port: u16, key: &str, dir: &Path, extra: &[&str]) {
        let before = writes(pool).await;
        let run = push(port, key, dir, extra).await;
        assert_eq!(run.code, Some(0), "{extra:?} {run:?}");
        let lines = run.lines();
        let (summary, rest) = lines.split_last().unwrap();
        assert!(!rest.is_empty(), "{run:?}");
        assert!(
            rest.iter().all(|l| l.starts_with("= ")),
            "{extra:?} {run:?}"
        );
        assert!(
            summary.contains(" 0 created, 0 updated, ") && summary.contains(" 0 failed"),
            "{run:?}"
        );
        // The one draft stays a draft, and says so (spec I2).
        let held = match extra {
            ["--publish"] => "! posts/draft-only: not published; its file says `_status: draft`\n",
            _ => "",
        };
        assert_eq!(run.stderr, held, "{extra:?} {run:?}");
        assert_eq!(writes(pool).await, before, "{extra:?} {run:?}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_pulled_folder_pushed_again_writes_nothing(pool: PgPool) {
        let (port, admin, key, [con, nameless]) = seeded(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--globals"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        // A device name is saved by id, and says so; no slug at all says nothing.
        assert_eq!(
            run.stderr,
            format!("! posts/{con}.json: its slug con can't be a file name; saved by id\n"),
            "{run:?}"
        );
        let con_file = format!("posts/{con}.json");
        let nameless_file = format!("posts/{nameless}.json");
        let mut want = vec![
            "authors/ann.json",
            "authors/bob.json",
            "globals/banner.json",
            "globals/settings.json",
            "globals/site_settings.json",
            "pages/rich.json",
            "posts/draft-only.json",
            "posts/edited.json",
            "posts/live.json",
            &con_file,
            &nameless_file,
        ];
        want.sort();
        assert_eq!(files(dir.path()), want, "{run:?}");
        assert_eq!(
            run.lines().last(),
            Some(&"pulled 11: 11 written, 0 failed"),
            "{run:?}"
        );
        // The id fallback carries its slug, or push would read the id as one.
        assert_eq!(read(dir.path(), &con_file)["slug"], "con");
        let slug = read(dir.path(), &nameless_file).get("slug").cloned();
        assert!(slug.as_ref().is_none_or(Value::is_null), "{slug:?}");

        unchanged(&pool, port, &key, dir.path(), &[]).await;
        let publisher = support::user_key(&admin, "editor", &["*:write", "*:publish"]).await;
        unchanged(&pool, port, &publisher, dir.path(), &["--publish"]).await;

        // Pulled again, the folder is the same, byte for byte.
        let again = tempfile::tempdir().unwrap();
        assert_eq!(
            pull(port, &key, again.path(), &["--globals"]).await.code,
            Some(0)
        );
        for f in files(dir.path()) {
            assert_eq!(
                std::fs::read(dir.path().join(&f)).unwrap(),
                std::fs::read(again.path().join(&f)).unwrap(),
                "{f}"
            );
        }
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pull_writes_status_and_published_in_json(pool: PgPool) {
        let (port, admin, key, _) = seeded(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--globals"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let d = dir.path();
        assert_eq!(read(d, "posts/draft-only.json")["_status"], "draft");
        let live = read(d, "posts/live.json");
        assert_eq!(live["_status"], "published");
        assert!(live.get("_published").is_none(), "{live}");
        let edited = read(d, "posts/edited.json");
        assert_eq!(edited["_status"], "published");
        assert_eq!(edited["title"], "New");
        // Whole, nulls included, and no built-ins.
        assert_eq!(edited["_published"]["title"], "Old");
        assert_eq!(edited["_published"].get("summary"), Some(&Value::Null));
        for k in ["createdAt", "updatedAt", "publishedAt", "id", "_status"] {
            assert!(edited["_published"].get(k).is_none(), "{k}: {edited}");
        }
        for k in ["createdAt", "updatedAt", "publishedAt"] {
            assert!(edited.get(k).is_none(), "{k}: {edited}");
        }
        let rich = read(d, "pages/rich.json");
        assert_eq!(rich["_published"]["seo"]["title"], "Hi");
        assert_eq!(rich["_published"]["seo"]["robots"], "index");
        assert_eq!(rich["_published"]["links"].as_array().unwrap().len(), 1);
        // No drafts: no `_status`.
        assert!(read(d, "authors/ann.json").get("_status").is_none());
        let banner = read(d, "globals/banner.json");
        assert_eq!(banner["text"], "Draft");
        assert_eq!(banner["_published"]["text"], "Live");
        // Keys in schema order: `id`, `_status`, the fields, then `_published`.
        let text = std::fs::read_to_string(d.join("posts/edited.json")).unwrap();
        let at = |k: &str| text.find(&format!("\"{k}\"")).unwrap();
        assert!(at("id") < at("_status") && at("_status") < at("title"));
        assert!(at("title") < at("slug") && at("slug") < at("summary"));
        assert!(at("summary") < at("_published"), "{text}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn users_are_left_out_unless_named(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let reader = support::key(&admin, &["*:read:drafts", "admin"]).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &reader, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(!dir.path().join("users").exists(), "{run:?}");
        // Named, written as JSON.
        let run = pull(port, &reader, dir.path(), &["--collection", "users"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let users = files(dir.path());
        assert_eq!(users.len(), 1, "{users:?}");
        assert!(users[0].starts_with("users/") && users[0].ends_with(".json"));
        let user = read(dir.path(), &users[0]);
        // Its schema fields: no password, hash or session travels.
        assert_eq!(user["name"], "Ada", "{user}");
        assert_eq!(user["email"], "admin@example.com", "{user}");
        let text = std::fs::read_to_string(dir.path().join(&users[0])).unwrap();
        assert!(
            !text.contains("password") && !text.contains("hash"),
            "{text}"
        );
        // A name that's neither stops the run.
        let run = pull(port, &key, dir.path(), &["--collection", "nope"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "--collection nope: there's no collection or global nope this key can read\n"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_drafts_sharing_a_slug_both_survive(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let a = create(&admin, "posts", json!({"title": "A", "slug": "same"})).await;
        let b = create(&admin, "posts", json!({"title": "B", "slug": "same"})).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let got = files(dir.path());
        assert_eq!(got.len(), 2, "{got:?}");
        let by_id = got.iter().find(|f| *f != "posts/same.json").unwrap();
        let other = if by_id.contains(&a) { &b } else { &a };
        assert!(by_id == &format!("posts/{a}.json") || by_id == &format!("posts/{b}.json"));
        assert_eq!(read(dir.path(), "posts/same.json")["id"], *other);
        assert_eq!(read(dir.path(), by_id)["slug"], "same");
        assert_eq!(
            run.stderr,
            format!("! {by_id}: another document already took same\n"),
            "{run:?}"
        );
        admin.close().await;
    }

    /// Pull writes the second of two documents sharing a slug by its id; both push back
    /// as `=`, matched by id (spec D11).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_documents_sharing_a_slug_push_back_unchanged(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, "posts", json!({"title": "A", "slug": "same"})).await;
        create(&admin, "posts", json!({"title": "B", "slug": "same"})).await;
        for how in [&[][..], &["--markdown"][..]] {
            let dir = tempfile::tempdir().unwrap();
            let args = [&["--collection", "posts"][..], how].concat();
            let run = pull(port, &key, dir.path(), &args).await;
            assert_eq!(run.code, Some(0), "{how:?} {run:?}");
            assert_eq!(files(dir.path()).len(), 2, "{how:?} {run:?}");
            unchanged(&pool, port, &key, dir.path(), &[]).await;
        }
        admin.close().await;
    }

    /// A rename by id onto a slug another file keeps by id goes to the server, which
    /// decides, with a line naming both files.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_rename_onto_a_slug_another_file_keeps_says_so(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, "posts", json!({"title": "X", "slug": "x"})).await;
        create(&admin, "posts", json!({"title": "Y", "slug": "y"})).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let mut y = read(dir.path(), "posts/y.json");
        y["slug"] = json!("x");
        std::fs::write(dir.path().join("posts/y.json"), y.to_string()).unwrap();

        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! posts/y.json: takes the slug x, which posts/x.json keeps too; the server decides whether two documents may share it\n",
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_pulled_draft_pushed_with_publish_stays_a_draft(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, "posts", json!({"title": "Draft", "slug": "draft"})).await;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(pull(port, &key, dir.path(), &[]).await.code, Some(0));
        assert_eq!(read(dir.path(), "posts/draft.json")["_status"], "draft");

        // Pushed back to this server with `--publish`: unchanged, and not published.
        let publisher = support::user_key(&admin, "editor", &["*:write", "*:publish"]).await;
        let run = push(port, &publisher, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.lines()[0], "= posts/draft", "{run:?}");
        assert_eq!(
            run.stderr, "! posts/draft: not published; its file says `_status: draft`\n",
            "{run:?}"
        );
        assert!(!run.stdout.contains("^ "), "{run:?}");
        let res = get(&admin, "/api/posts?where[slug][equals]=draft&depth=0").await;
        assert_eq!(res["docs"], json!([]), "{res}");

        // Pushed to another server with `--publish`: created, and never published.
        let (_scratch, b) = second_db(&pool, "draft").await;
        let (port_b, admin_b, _) = site(b.clone()).await;
        let publisher = support::user_key(&admin_b, "editor", &["*:write", "*:publish"]).await;
        let run = push(port_b, &publisher, dir.path(), &["--publish"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines()[0].starts_with("+ create posts/draft "),
            "{run:?}"
        );
        assert!(!run.stdout.contains("^ "), "{run:?}");
        let res = get(&admin_b, "/api/posts?where[slug][equals]=draft&depth=0").await;
        assert_eq!(res["docs"], json!([]), "{res}");
        by_slug(&admin_b, "posts", "draft").await;
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }

    /// A skipped document keeps the name its file has: another document whose draft
    /// takes that slug is written by its id rather than over it (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_documents_slug_isnt_written_over(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        // Hidden: live as `a`, its draft renamed `b`.
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "a"})).await;
        publish(&admin, "notes", &hidden).await;
        patch(
            &admin,
            &format!("/api/notes/{hidden}"),
            json!({"slug": "b"}),
        )
        .await;
        // Readable: a draft that takes `a`.
        let open = create(&admin, "notes", json!({"title": "open", "slug": "a"})).await;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let old = format!("{{\"id\": \"{hidden}\", \"title\": \"mine\", \"slug\": \"a\"}}\n");
        put(d, "notes/a.json", &old);
        let key = support::user_key(&admin, "editor", &["notes:read:drafts"]).await;
        let run = pull(port, &key, d, &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            std::fs::read_to_string(d.join("notes/a.json")).unwrap(),
            old
        );
        let by_id = format!("notes/{open}.json");
        let mut want = ["notes/a.json".to_owned(), by_id.clone()];
        want.sort();
        assert_eq!(files(d), want, "{run:?}");
        assert_eq!(read(d, &by_id)["id"], open);
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let took = format!("! {by_id}: another document already took a");
        assert_eq!(
            errs,
            [
                took.as_str(),
                "! notes: 1 skipped; its draft is hidden from this key",
                "? notes/a.json: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// A skipped document's file under the name an earlier pull gave it, before its slug
    /// changed, is its file still: another document that takes that name is written by
    /// its id rather than over it (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_documents_file_under_an_old_name_isnt_written_over(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        // Hidden: live as `a`, pulled once as `old`.
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "a"})).await;
        publish(&admin, "notes", &hidden).await;
        // Readable: a draft that takes `old`.
        let open = create(&admin, "notes", json!({"title": "open", "slug": "old"})).await;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let old = format!("{{\"id\": \"{hidden}\", \"title\": \"mine\", \"slug\": \"old\"}}\n");
        put(d, "notes/old.json", &old);
        let key = support::user_key(&admin, "editor", &["notes:read:drafts"]).await;
        let run = pull(port, &key, d, &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            std::fs::read_to_string(d.join("notes/old.json")).unwrap(),
            old
        );
        let by_id = format!("notes/{open}.json");
        let mut want = ["notes/old.json".to_owned(), by_id.clone()];
        want.sort();
        assert_eq!(files(d), want, "{run:?}");
        assert_eq!(read(d, &by_id)["id"], open);
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let took = format!("! {by_id}: another document already took old");
        assert_eq!(
            errs,
            [
                took.as_str(),
                "! notes: 1 skipped; its draft is hidden from this key",
                "? notes/old.json: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// The name a skipped document has now is another document's where that one's file
    /// is there: it's written in place, rather than moved aside by the skipped one (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_readable_documents_file_keeps_its_name_beside_a_skipped_one(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        // Hidden: live as `a`, its draft renamed `b`.
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "a"})).await;
        publish(&admin, "notes", &hidden).await;
        patch(
            &admin,
            &format!("/api/notes/{hidden}"),
            json!({"slug": "b"}),
        )
        .await;
        // Readable: a draft that takes `a`.
        let open = create(&admin, "notes", json!({"title": "open", "slug": "a"})).await;

        // As a key reading every draft pulled them: the readable one as `a`.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mine = format!("{{\"id\": \"{hidden}\", \"title\": \"mine\", \"slug\": \"b\"}}\n");
        put(
            d,
            "notes/a.json",
            &format!("{{\"id\": \"{open}\", \"title\": \"old\"}}\n"),
        );
        put(d, "notes/b.json", &mine);
        let run = pull(
            port,
            &editor_key(&admin).await,
            d,
            &["--collection", "notes"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(files(d), ["notes/a.json", "notes/b.json"], "{run:?}");
        assert_eq!(read(d, "notes/a.json")["title"], "open", "{run:?}");
        assert_eq!(
            std::fs::read_to_string(d.join("notes/b.json")).unwrap(),
            mine
        );
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        assert_eq!(
            errs,
            [
                "! notes: 1 skipped; its draft is hidden from this key",
                "? notes/b.json: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// A skipped document's files are found by the id they hold however they read: a
    /// Markdown file push can't read, a file over the size push reads, one in a folder
    /// below, and the other format beside one. Nothing is written over any of them (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_documents_files_are_found_however_they_read(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "now"})).await;
        publish(&admin, "notes", &hidden).await;
        let mut open = std::collections::BTreeMap::new();
        for slug in ["broken", "big", "md"] {
            let id = create(&admin, "notes", json!({"title": "open", "slug": slug})).await;
            open.insert(slug, id);
        }

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let kept = [
            // Front matter push refuses, its id still on its own line.
            (
                "notes/broken.md",
                format!("---\nid: '{hidden}'\ntitle: [shut\n---\nmine\n"),
            ),
            (
                "notes/big.json",
                format!(
                    "{{\"title\": \"{}\", \"id\": \"{hidden}\"}}\n",
                    "x".repeat(3 << 20)
                ),
            ),
            // `md.json` is the name the readable `md` wants without --markdown.
            (
                "notes/md.md",
                format!("---\nid: {hidden}\ntitle: mine\n---\n"),
            ),
            ("notes/deep/now.json", format!("{{\"id\": \"{hidden}\"}}\n")),
        ];
        for (rel, text) in &kept {
            put(d, rel, text);
        }
        let key = editor_key(&admin).await;
        let run = pull(port, &key, d, &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        for (rel, text) in &kept {
            assert_eq!(
                &std::fs::read_to_string(d.join(rel)).unwrap(),
                text,
                "{rel}"
            );
        }
        let mut want: Vec<String> = kept.iter().map(|(rel, _)| rel.to_string()).collect();
        let mut lines = vec!["! notes: 1 skipped; its draft is hidden from this key".to_owned()];
        for (rel, _) in &kept {
            lines.push(format!(
                "? {rel}: its draft is hidden from this key; left as it is"
            ));
        }
        for (slug, id) in &open {
            let by_id = format!("notes/{id}.json");
            assert_eq!(read(d, &by_id)["slug"], *slug, "{run:?}");
            lines.push(format!("! {by_id}: another document already took {slug}"));
            want.push(by_id);
        }
        want.sort();
        lines.sort();
        assert_eq!(files(d), want, "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        assert_eq!(errs, lines, "{run:?}");

        // With --markdown, the readable `broken` and `md` want the Markdown names.
        let run = pull(port, &key, d, &["--markdown", "--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        for (rel, text) in &kept {
            assert_eq!(
                &std::fs::read_to_string(d.join(rel)).unwrap(),
                text,
                "{rel}"
            );
        }
        for slug in ["broken", "md"] {
            let took = format!(
                "! notes/{}.md: another document already took {slug}\n",
                open[slug]
            );
            assert!(run.stderr.contains(&took), "{run:?}");
        }
        admin.close().await;
    }

    /// A pulled folder that can't be read, where a document is skipped: its files can't
    /// all be found, so nothing of that collection is written; the run goes on (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_folder_that_cant_be_read_fails_a_collection_that_skips(pool: PgPool) {
        use std::os::unix::fs::PermissionsExt;
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "a"})).await;
        publish(&admin, "notes", &hidden).await;
        create(&admin, "notes", json!({"title": "open", "slug": "b"})).await;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let locked = d.join("notes/locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&locked).is_ok() {
            // Root reads it anyway.
            return;
        }
        let run = pull(
            port,
            &editor_key(&admin).await,
            d,
            &["--collection", "notes"],
        )
        .await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.starts_with(
                "✗ notes: couldn't look for the files of the documents it skips, so none was \
                 written: can't read notes/locked: "
            ),
            "{run:?}"
        );
        assert_eq!(run.stderr.lines().count(), 1, "{run:?}");
        assert_eq!(
            run.lines().last().copied(),
            Some("pulled 0: 0 written, 0 failed, 1 collection failed"),
            "{run:?}"
        );
        assert!(!d.join("notes/b.json").exists(), "{run:?}");
        admin.close().await;
    }

    /// A readable document whose name and id's name are both a skipped document's files
    /// isn't written, and says so: not that its id came twice (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_document_with_no_name_left_says_so(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        let hidden = create(&admin, "notes", json!({"title": "shut", "slug": "a"})).await;
        publish(&admin, "notes", &hidden).await;
        let open = create(&admin, "notes", json!({"title": "open", "slug": "a"})).await;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // The skipped document's file, renamed by hand to the readable one's id.
        let by_id = format!("notes/{open}.json");
        let mine = format!("{{\"id\": \"{hidden}\", \"title\": \"mine\"}}\n");
        put(d, &by_id, &mine);
        let run = pull(
            port,
            &editor_key(&admin).await,
            d,
            &["--collection", "notes"],
        )
        .await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(std::fs::read_to_string(d.join(&by_id)).unwrap(), mine);
        assert_eq!(files(d), [by_id.as_str()], "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let lost =
            format!("✗ {by_id}: another document already took a, and this name too; not written");
        let left = format!("? {by_id}: its draft is hidden from this key; left as it is");
        assert_eq!(
            errs,
            [
                "! notes: 1 skipped; its draft is hidden from this key",
                left.as_str(),
                lost.as_str(),
            ],
            "{run:?}"
        );
        assert_eq!(
            run.lines().last().copied(),
            Some("pulled 2: 0 written, 1 failed, 1 skipped"),
            "{run:?}"
        );
        admin.close().await;
    }

    /// A key that reads drafts only where a rule lets it skips the documents whose draft
    /// is hidden from it, rather than write their published copy as the working copy, and
    /// leaves their files alone (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn documents_whose_draft_the_key_cant_read_are_skipped(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        hiding_notes(&admin).await;
        // Readable: a draft never published, and a live note.
        create(&admin, "notes", json!({"title": "open", "slug": "fresh"})).await;
        let live = create(&admin, "notes", json!({"title": "open", "slug": "live"})).await;
        publish(&admin, "notes", &live).await;
        // Hidden: a live note with a newer draft, and a live note with none.
        let edited = create(&admin, "notes", json!({"title": "shut", "slug": "edited"})).await;
        publish(&admin, "notes", &edited).await;
        let at = format!("/api/notes/{edited}");
        patch(&admin, &at, json!({"title": "shut again"})).await;
        let still = create(&admin, "notes", json!({"title": "shut", "slug": "still"})).await;
        publish(&admin, "notes", &still).await;
        // Hidden and never published: not listed at all.
        create(&admin, "notes", json!({"title": "shut", "slug": "secret"})).await;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // A file from an earlier pull of a hidden note: never overwritten or removed.
        let old = format!("{{\"id\": \"{edited}\", \"title\": \"mine\", \"slug\": \"edited\"}}\n");
        put(d, "notes/edited.json", &old);

        let key = support::user_key(&admin, "editor", &["notes:read:drafts"]).await;
        let run = pull(port, &key, d, &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            files(d),
            ["notes/edited.json", "notes/fresh.json", "notes/live.json"],
            "{run:?}"
        );
        assert_eq!(
            std::fs::read_to_string(d.join("notes/edited.json")).unwrap(),
            old
        );
        assert_eq!(read(d, "notes/fresh.json")["_status"], "draft");
        assert_eq!(read(d, "notes/live.json")["_status"], "published");
        assert_eq!(
            run.lines().last().copied(),
            Some("pulled 4: 2 written, 0 failed, 2 skipped"),
            "{run:?}"
        );
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        assert_eq!(
            errs,
            [
                "! notes: 2 skipped; their drafts are hidden from this key",
                "? notes/edited.json: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );

        // One hidden: said in the singular.
        let (status, res) = admin
            .send(Method::DELETE, &format!("/api/notes/{still}"), None)
            .await;
        assert_eq!(status, 204, "{res}");
        let run = pull(port, &key, d, &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.stderr
                .contains("! notes: 1 skipped; its draft is hidden from this key\n"),
            "{run:?}"
        );
        assert_eq!(
            run.lines().last().copied(),
            Some("pulled 3: 2 written, 0 failed, 1 skipped"),
            "{run:?}"
        );

        // A key that reads every draft pulls every note as before.
        let reader = support::key(&admin, &["*:read:drafts"]).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &reader, dir.path(), &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        assert_eq!(
            run.lines().last().copied(),
            Some("pulled 4: 4 written, 0 failed")
        );
        assert_eq!(read(dir.path(), "notes/edited.json")["title"], "shut again");
        assert!(dir.path().join("notes/secret.json").is_file(), "{run:?}");
        admin.close().await;
    }
}

/// Pull beside files it didn't write: twins and leftovers (spec I4, N4, q7).
mod pull_twins {
    use super::*;

    async fn create(admin: &support::Admin, body: Value) -> String {
        let (status, res) = admin.send(Method::POST, "/api/posts", Some(body)).await;
        assert_eq!(status, 201, "{res}");
        res["id"].as_str().unwrap().to_owned()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hand_written_folder_keeps_every_md(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, json!({"title": "Live", "slug": "live"})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // Hand-written: no `id`, so none of them is a file pull wrote.
        put(d, "posts/live.md", "---\ntitle: Live\n---\nMine.\n");
        put(
            d,
            "posts/mine.md",
            "---\ntitle: Mine\n---\nNot pushed yet.\n",
        );
        put(d, "posts/2026/deep.md", "---\ntitle: Deep\n---\n");
        // An image a hand-written post points at: nothing pull writes does.
        put(d, "posts/img/boat.png", "not really a png");
        let run = pull(port, &key, d, &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        for f in [
            "posts/live.md",
            "posts/mine.md",
            "posts/2026/deep.md",
            "posts/img/boat.png",
        ] {
            assert!(d.join(f).is_file(), "{f}: {run:?}");
        }
        assert!(d.join("posts/live.json").is_file(), "{run:?}");
        let mut got: Vec<&str> = run.stderr.lines().collect();
        got.sort();
        assert_eq!(
            got,
            [
                "? posts/2026/deep.md: not written by this pull; left as it is",
                "? posts/img/boat.png: nothing this pull wrote points at it; left as it is",
                "? posts/live.md: also named live; not written by pull, left as it is",
                "? posts/mine.md: not written by this pull; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_with_another_documents_id_stays(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, json!({"title": "Intro", "slug": "intro"})).await;
        let welcome = create(&admin, json!({"title": "Welcome", "slug": "welcome"})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // `intro.md` is another document's file; `welcome.md` is welcome's own, which
        // pull replaces with `welcome.json`.
        let other = format!("---\nid: {welcome}\nslug: welcome\ntitle: Welcome\n---\n");
        put(d, "posts/intro.md", &other);
        put(d, "posts/welcome.md", &other);
        let run = pull(port, &key, d, &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            std::fs::read_to_string(d.join("posts/intro.md")).unwrap(),
            other
        );
        assert!(!d.join("posts/welcome.md").exists(), "{run:?}");
        assert!(d.join("posts/intro.json").is_file() && d.join("posts/welcome.json").is_file());
        // Kept, and pointed at where its document went.
        assert_eq!(
            run.stderr,
            "? posts/intro.md: now written as posts/welcome.json; delete the old file\n",
            "{run:?}"
        );
        // Linked, not removed: the link itself and what it points at both stay.
        let outside = tempfile::tempdir().unwrap();
        let theirs = outside.path().join("theirs.md");
        std::fs::write(&theirs, other.replace("welcome", "intro")).unwrap();
        std::os::unix::fs::symlink(&theirs, d.join("posts/welcome.md")).unwrap();
        let run = pull(port, &key, d, &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(std::fs::symlink_metadata(d.join("posts/welcome.md")).is_ok());
        assert!(theirs.is_file());
        assert!(
            run.stderr.contains(
                "? posts/welcome.md: also named welcome; not written by pull, left as it is\n"
            ),
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_renamed_slug_says_where_it_went(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let id = create(&admin, json!({"title": "Post", "slug": "old-slug"})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(pull(port, &key, d, &[]).await.code, Some(0));
        let (status, res) = admin
            .send(
                Method::PATCH,
                &format!("/api/posts/{id}"),
                Some(json!({"slug": "new-slug"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        let run = pull(port, &key, d, &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(d.join("posts/old-slug.json").is_file(), "{run:?}");
        assert!(d.join("posts/new-slug.json").is_file(), "{run:?}");
        assert_eq!(
            run.stderr,
            "? posts/old-slug.json: now written as posts/new-slug.json; delete the old file\n",
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_leftover_the_reader_refuses_isnt_called_missing(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        let reader = support::key(&admin, &["*:read:drafts", "admin"]).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(
            pull(port, &reader, d, &["--collection", "users"])
                .await
                .code,
            Some(0)
        );
        let pulled = std::fs::read_dir(d.join("users"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let pulled = pulled.file_name().into_string().unwrap();
        let id = pulled.strip_suffix(".json").unwrap();
        // Push refuses every users file, so neither can be judged by its reader.
        put(d, "users/old.json", &format!("{{\"id\": \"{id}\"}}\n"));
        put(d, "users/notes.md", "---\nname: Ada\n---\n");
        let run = pull(port, &reader, d, &["--collection", "users"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let mut got: Vec<&str> = run.stderr.lines().collect();
        got.sort();
        let moved = format!("? users/old.json: now written as users/{pulled}; delete the old file");
        assert_eq!(
            got,
            [
                "? users/notes.md: not written by this pull; left as it is",
                moved.as_str(),
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_leftover_whose_document_failed_says_so(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let id = create(&admin, json!({"title": "Live", "slug": "live"})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // A folder where `live.json` goes: its write fails.
        std::fs::create_dir_all(d.join("posts/live.json")).unwrap();
        put(
            d,
            "posts/old.md",
            &format!("---\nid: {id}\ntitle: Live\n---\n"),
        );
        let run = pull(port, &key, d, &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(d.join("posts/old.md").is_file());
        let lines: Vec<&str> = run.stderr.lines().filter(|l| l.starts_with("? ")).collect();
        assert_eq!(
            lines,
            ["? posts/old.md: its document failed to write this run; left as it is"],
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_twin_of_a_renamed_slug_says_where_it_went(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let x = create(&admin, json!({"title": "X", "slug": "old-slug"})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mine = format!("---\nid: {x}\nslug: old-slug\ntitle: X\n---\n");
        put(d, "posts/old-slug.md", &mine);
        // X moves to new-slug, and Y takes old-slug.
        let (status, res) = admin
            .send(
                Method::PATCH,
                &format!("/api/posts/{x}"),
                Some(json!({"slug": "new-slug"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        create(&admin, json!({"title": "Y", "slug": "old-slug"})).await;
        let run = pull(port, &key, d, &["--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            std::fs::read_to_string(d.join("posts/old-slug.md")).unwrap(),
            mine
        );
        assert_eq!(
            run.stderr,
            "? posts/old-slug.md: now written as posts/new-slug.json; delete the old file\n",
            "{run:?}"
        );
        admin.close().await;
    }
}

mod pull_files {
    use super::*;

    /// Uploads `bytes` as `name` to `c` with `data`, as `key`: the document. `at` is
    /// `POST api/<c>` or, with an id, `PATCH api/<c>/<id>`.
    pub(super) async fn upload(
        port: u16,
        key: &str,
        method: Method,
        at: &str,
        name: &str,
        bytes: &[u8],
        data: Value,
    ) -> Value {
        let file = reqwest::multipart::Part::bytes(bytes.to_vec()).file_name(name.to_owned());
        let form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("_data", data.to_string());
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let res = (http.request(method, format!("http://127.0.0.1:{port}{at}")))
            .bearer_auth(key)
            .multipart(form)
            .send()
            .await
            .unwrap();
        let status = res.status();
        let v: Value = res.json().await.unwrap();
        assert!(status.is_success(), "{at}: {status} {v}");
        v.get("doc").cloned().unwrap_or(v)
    }

    fn read(dir: &Path, rel: &str) -> Vec<u8> {
        std::fs::read(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn files_without_compound_index_send_no_id_and_with_it_send_id(pool: PgPool) {
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        // Filenames unique per `alt`: two documents may share one.
        support::apply_schema(
            &admin,
            json!({"slug": "album", "upload": {"filenameCompoundIndex": ["filename", "alt"]},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let post = |c: &str| format!("/api/{c}");
        for (name, bytes) in [("a.txt", "first"), ("b.txt", "second")] {
            let alt = json!({"alt": name});
            upload(
                port,
                &key,
                Method::POST,
                &post("media"),
                name,
                bytes.as_bytes(),
                alt,
            )
            .await;
        }
        let one = upload(
            port,
            &key,
            Method::POST,
            &post("album"),
            "card.txt",
            b"one",
            json!({"alt": "one"}),
        )
        .await;
        let two = upload(
            port,
            &key,
            Method::POST,
            &post("album"),
            "card.txt",
            b"two",
            json!({"alt": "two"}),
        )
        .await;
        assert_eq!(one["filename"], "card.txt", "{one}");
        assert_eq!(two["filename"], "card.txt", "{two}");

        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--files", "--collection", "media", "--collection", "album"],
        )
        .await;

        // `?id=` where there's no compound index is a 400: none was sent.
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(read(dir.path(), "media/a.txt"), b"first");
        assert_eq!(read(dir.path(), "media/b.txt"), b"second");
        // The name alone would pick one document's file for both: each came by its id.
        let (first, second) = (one["id"].as_str().unwrap(), two["id"].as_str().unwrap());
        let by_name = read(dir.path(), "album/card.txt");
        let by_id = |id: &str| read(dir.path(), &format!("album/{id}.txt"));
        match by_name.as_slice() {
            b"one" => assert_eq!(by_id(second), b"two"),
            b"two" => assert_eq!(by_id(first), b"one"),
            other => panic!("{}", String::from_utf8_lossy(other)),
        }
        admin.close().await;
    }

    /// `media`, filenames scoped by `alt`, with drafts an Editor reads only where `alt`
    /// is "open": a hidden upload live as `x.txt` and a readable draft named `x.txt` too.
    /// The port, the Admin, the Editor's key and the two ids.
    async fn scoped_media(pool: PgPool) -> (u16, support::Admin, String, String, String) {
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "versions": {"drafts": true},
                "upload": {"filenameCompoundIndex": ["filename", "alt"]},
                "access": {"readDrafts": {"alt": {"equals": "open"}}},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let mut ids = Vec::new();
        for (bytes, alt) in [(b"live", "shut"), (b"open", "open")] {
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "x.txt",
                bytes,
                json!({ "alt": alt }),
            )
            .await;
            assert_eq!(doc["filename"], "x.txt", "{doc}");
            ids.push(doc["id"].as_str().unwrap().to_owned());
        }
        let (status, res) = admin
            .send(
                Method::POST,
                &format!("/api/media/{}/publish", ids[0]),
                None,
            )
            .await;
        assert_eq!(status, 200, "{res}");
        let reader = support::user_key(&admin, "editor", &["media:read:drafts"]).await;
        let open = ids.pop().unwrap();
        (port, admin, reader, ids.pop().unwrap(), open)
    }

    /// A skipped upload keeps its file and sidecar: another upload of the same filename,
    /// which filenames scoped by `alt` allow, is written by its id rather than over them
    /// (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_uploads_file_isnt_written_over(pool: PgPool) {
        let (port, admin, reader, hidden, open) = scoped_media(pool).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let sidecar = format!("{{\"id\": \"{hidden}\", \"alt\": \"mine\"}}\n");
        put(d, "media/x.txt", "mine");
        put(d, "media/x.txt.json", &sidecar);
        let run = pull(port, &reader, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(read(d, "media/x.txt"), b"mine");
        assert_eq!(read(d, "media/x.txt.json"), sidecar.as_bytes());
        let by_id = format!("media/{open}.txt");
        assert_eq!(read(d, &by_id), b"open", "{run:?}");
        let mut want = vec![
            "media/x.txt".to_owned(),
            "media/x.txt.json".to_owned(),
            by_id.clone(),
            format!("{by_id}.json"),
        ];
        want.sort();
        assert_eq!(pull_json::files(d), want, "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let took = format!("! {by_id}: another document already took x.txt");
        assert_eq!(
            errs,
            [
                took.as_str(),
                "! media: 1 skipped; its draft is hidden from this key",
                "? media/x.txt: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// A skipped upload's name, held by a file with no sidecar to say whose it is, is
    /// taken for it all the same: another upload is written by its id beside it, and the
    /// file is listed (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_uploads_name_is_taken_with_no_sidecar_there(pool: PgPool) {
        let (port, admin, reader, _, open) = scoped_media(pool).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(d, "media/x.txt", "mine");
        let run = pull(port, &reader, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(read(d, "media/x.txt"), b"mine");
        let by_id = format!("media/{open}.txt");
        assert_eq!(read(d, &by_id), b"open", "{run:?}");
        let mut want = vec![
            "media/x.txt".to_owned(),
            by_id.clone(),
            format!("{by_id}.json"),
        ];
        want.sort();
        assert_eq!(pull_json::files(d), want, "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let took = format!("! {by_id}: another document already took x.txt");
        assert_eq!(
            errs,
            [
                took.as_str(),
                "! media: 1 skipped; its draft is hidden from this key",
                "? media/x.txt: not written by this pull; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// A skipped upload's name is a readable upload's where that one's file and sidecar
    /// are there: it's written in place, and the skipped one's file under its id is left
    /// as it is (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_readable_uploads_file_keeps_its_name_beside_a_skipped_one(pool: PgPool) {
        let (port, admin, reader, hidden, open) = scoped_media(pool).await;
        // As a key reading every draft pulled them: the hidden one by its id.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let theirs = format!("{{\"id\": \"{open}\", \"alt\": \"old\"}}\n");
        put(d, "media/x.txt", "old");
        put(d, "media/x.txt.json", &theirs);
        let hidden_at = format!("media/{hidden}.txt");
        let sidecar = format!("{{\"id\": \"{hidden}\", \"alt\": \"mine\"}}\n");
        put(d, &hidden_at, "mine");
        put(d, &format!("{hidden_at}.json"), &sidecar);
        let run = pull(port, &reader, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(read(d, "media/x.txt"), b"open", "{run:?}");
        assert_eq!(read(d, &hidden_at), b"mine");
        assert_eq!(read(d, &format!("{hidden_at}.json")), sidecar.as_bytes());
        let mut want = vec![
            "media/x.txt".to_owned(),
            "media/x.txt.json".to_owned(),
            hidden_at.clone(),
            format!("{hidden_at}.json"),
        ];
        want.sort();
        assert_eq!(pull_json::files(d), want, "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let left = format!("? {hidden_at}: its draft is hidden from this key; left as it is");
        assert_eq!(
            errs,
            [
                "! media: 1 skipped; its draft is hidden from this key",
                left.as_str(),
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    /// A skipped upload's file and sidecar under the name an earlier pull gave them,
    /// before its filename changed, are its files still: another upload that takes that
    /// name is written by its id rather than over them (#523).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_uploads_file_under_an_old_name_isnt_written_over(pool: PgPool) {
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "versions": {"drafts": true},
                "access": {"readDrafts": {"alt": {"equals": "open"}}},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        // Hidden: live as `x.txt`, pulled once as `old.txt`.
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "x.txt",
            b"live",
            json!({"alt": "shut"}),
        )
        .await;
        let hidden = doc["id"].as_str().unwrap().to_owned();
        let (status, res) = admin
            .send(Method::POST, &format!("/api/media/{hidden}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        // Readable: a draft that takes `old.txt`.
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "old.txt",
            b"open",
            json!({"alt": "open"}),
        )
        .await;
        assert_eq!(doc["filename"], "old.txt", "{doc}");
        let open = doc["id"].as_str().unwrap().to_owned();

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let sidecar = format!("{{\"id\": \"{hidden}\", \"alt\": \"mine\"}}\n");
        put(d, "media/old.txt", "mine");
        put(d, "media/old.txt.json", &sidecar);
        let reader = support::user_key(&admin, "editor", &["media:read:drafts"]).await;
        let run = pull(port, &reader, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(read(d, "media/old.txt"), b"mine");
        assert_eq!(read(d, "media/old.txt.json"), sidecar.as_bytes());
        let by_id = format!("media/{open}.txt");
        assert_eq!(read(d, &by_id), b"open", "{run:?}");
        let mut want = vec![
            "media/old.txt".to_owned(),
            "media/old.txt.json".to_owned(),
            by_id.clone(),
            format!("{by_id}.json"),
        ];
        want.sort();
        assert_eq!(pull_json::files(d), want, "{run:?}");
        let mut errs: Vec<&str> = run.stderr.lines().collect();
        errs.sort();
        let took = format!("! {by_id}: another document already took old.txt");
        assert_eq!(
            errs,
            [
                took.as_str(),
                "! media: 1 skipped; its draft is hidden from this key",
                "? media/old.txt: its draft is hidden from this key; left as it is",
            ],
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_replaced_unpublished_image_pulls_the_drafts_bytes(pool: PgPool) {
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "versions": {"drafts": true},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let (old, new) = (
            tachyon_media::fixtures::gif(2, 2, 1),
            tachyon_media::fixtures::gif(3, 3, 1),
        );
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "card.gif",
            &old,
            json!({"alt": "A card"}),
        )
        .await;
        let id = doc["id"].as_str().unwrap().to_owned();
        let (status, res) = admin
            .send(Method::POST, &format!("/api/media/{id}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        // An editor replaces the file and doesn't publish.
        let draft = upload(
            port,
            &key,
            Method::PATCH,
            &format!("/api/media/{id}"),
            "card.gif",
            &new,
            json!({}),
        )
        .await;
        let name = draft["filename"].as_str().unwrap().to_owned();

        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--files", "--collection", "media"],
        )
        .await;

        assert_eq!(run.code, Some(0), "{run:?}");
        // The bytes as stored, which the server may have cleaned: the draft's, not the
        // published copy's.
        let pulled = tachyon_media::sha256_hex(&read(dir.path(), &format!("media/{name}")));
        assert_eq!(pulled, draft["storedSha256"].as_str().unwrap());
        assert_ne!(draft["storedSha256"], doc["storedSha256"]);
        assert_eq!(
            run.stderr,
            format!(
                "! media/{name}: its published file differs from the draft's and isn't pulled; \
                 _published can't restore it on another server\n"
            )
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_stale_upload_differing_only_in_case_is_listed(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(d, "probe", "");
        if d.join("PROBE").exists() {
            eprintln!("skipped: this filesystem ignores case, so Card.txt is card.txt");
            return;
        }
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "card.txt",
            b"new",
            json!({}),
        )
        .await;
        let id = doc["id"].as_str().unwrap();
        put(d, "media/Card.txt", "old");
        put(d, "media/Card.txt.json", &json!({ "id": id }).to_string());
        let run = pull(port, &key, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr, "? media/Card.txt: now written as media/card.txt; delete the old file\n",
            "{run:?}"
        );
        assert!(d.join("media/Card.txt").is_file(), "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_stale_upload_is_listed_and_kept(pool: PgPool) {
        let (port, admin) = support::serve(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "new.txt",
            b"new",
            json!({}),
        )
        .await;
        let id = doc["id"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // Its old name, with its sidecar; one gone from the server; one with no sidecar.
        put(d, "media/old.txt", "old");
        put(d, "media/old.txt.json", &json!({ "id": id }).to_string());
        let gone = "0193a000-0000-7000-8000-000000000001";
        put(d, "media/gone.txt", "gone");
        put(d, "media/gone.txt.json", &json!({ "id": gone }).to_string());
        put(d, "media/loose.txt", "loose");
        let run = pull(port, &key, d, &["--files", "--collection", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let mut got: Vec<&str> = run.stderr.lines().collect();
        got.sort();
        assert_eq!(
            got,
            [
                "? media/gone.txt: not on the server (or not readable with this key)",
                "? media/loose.txt: not written by this pull; left as it is",
                "? media/old.txt: now written as media/new.txt; delete the old file",
            ],
            "{run:?}"
        );
        for f in [
            "media/old.txt",
            "media/old.txt.json",
            "media/gone.txt",
            "media/gone.txt.json",
            "media/loose.txt",
        ] {
            assert!(d.join(f).is_file(), "{f}: {run:?}");
        }
        admin.close().await;
    }
}

mod pull_markdown {
    use super::*;

    async fn create(admin: &support::Admin, c: &str, body: Value) -> String {
        let (status, res) = admin
            .send(Method::POST, &format!("/api/{c}"), Some(body))
            .await;
        assert_eq!(status, 201, "{res}");
        res["id"].as_str().unwrap().to_owned()
    }

    async fn send(admin: &support::Admin, method: Method, at: &str, body: Option<Value>) {
        let (status, res) = admin.send(method, at, body).await;
        assert_eq!(status, 200, "{at}: {res}");
    }

    fn text(dir: &Path, rel: &str) -> String {
        std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_superscript_moves_md_to_json_and_removes_the_md(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let id = create(
            &admin,
            "posts",
            json!({"title": "Hi", "slug": "hi",
                "content": {"format": "markdown", "value": "Plain *text*."}}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let args = ["--markdown", "--collection", "posts"];
        let run = pull(port, &key, d, &args).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        assert!(!d.join("posts/hi.json").exists(), "{run:?}");
        let md = text(d, "posts/hi.md");
        assert!(
            md.starts_with(&format!(
                "---\nid: {id}\n_status: draft\ntitle: Hi\nslug: hi\n"
            )),
            "{md}"
        );
        assert!(md.ends_with("---\nPlain *text*.\n"), "{md}");

        // A superscript Markdown can't say: the next pull writes JSON and removes the `.md`.
        let sup = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "x"},
            {"type": "text", "text": "2", "marks": [{"type": "superscript"}]},
        ]}]});
        let at = format!("/api/posts/{id}");
        send(&admin, Method::PATCH, &at, Some(json!({"content": sup}))).await;
        let run = pull(port, &key, d, &args).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(!d.join("posts/hi.md").exists(), "{run:?}");
        assert!(d.join("posts/hi.json").is_file(), "{run:?}");
        assert!(run.lines().contains(&"- posts/hi.md"), "{run:?}");
        assert_eq!(
            run.stderr,
            "! posts/hi.json: written as JSON; Markdown would lose a superscript at \
             content.0.content.1 in content\n",
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn relationships_are_written_as_slugs(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "who", "type": "relationship", "relationTo": ["authors", "parts"]},
                {"name": "body", "type": "richText", "relationTo": ["authors"]},
            ]}),
        )
        .await;
        let ann = create(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        let nobody = create(&admin, "authors", json!({"name": "No slug", "slug": null})).await;
        create(
            &admin,
            "posts",
            json!({"title": "By Ann", "slug": "by-ann", "author": ann,
                "content": {"format": "markdown", "value": "See [Ann](doc:authors/ann)."}}),
        )
        .await;
        create(
            &admin,
            "posts",
            json!({"title": "By nobody", "slug": "by-nobody", "author": nobody}),
        )
        .await;
        create(
            &admin,
            "notes",
            json!({"slug": "n", "who": {"relationTo": "authors", "value": ann},
                "body": {"format": "markdown", "value": "Hi."}}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let by_ann = text(d, "posts/by-ann.md");
        assert!(by_ann.contains("\nauthor: ann\n"), "{by_ann}");
        assert!(
            by_ann.ends_with("---\nSee [Ann](doc:authors/ann).\n"),
            "{by_ann}"
        );
        let by_nobody = text(d, "posts/by-nobody.md");
        assert!(
            by_nobody.contains(&format!("\nauthor:\n  id: {nobody}\n")),
            "{by_nobody}"
        );
        let note = text(d, "notes/n.md");
        assert!(note.contains("\nwho: authors/ann\n"), "{note}");
        // No rich text field: JSON, and nothing said.
        assert!(d.join("authors/ann.json").is_file(), "{run:?}");

        // Read back by push, every slug finds its document again: nothing is written.
        let before = writes(&pool).await;
        let run = push(port, &key, d, &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.lines()
                .split_last()
                .unwrap()
                .1
                .iter()
                .all(|l| l.starts_with("= ")),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_differing_from_published_is_written_as_json(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let id = create(&admin, "posts", json!({"title": "Old", "slug": "edited"})).await;
        send(
            &admin,
            Method::POST,
            &format!("/api/posts/{id}/publish"),
            None,
        )
        .await;
        let same = create(&admin, "posts", json!({"title": "Same", "slug": "same"})).await;
        send(
            &admin,
            Method::POST,
            &format!("/api/posts/{same}/publish"),
            None,
        )
        .await;
        send(
            &admin,
            Method::PATCH,
            &format!("/api/posts/{id}"),
            Some(json!({"title": "New"})),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(!d.join("posts/edited.md").exists(), "{run:?}");
        let v: Value = serde_json::from_str(&text(d, "posts/edited.json")).unwrap();
        assert_eq!(v["title"], "New");
        assert_eq!(v["_published"]["title"], "Old");
        assert_eq!(
            run.stderr,
            "! posts/edited.json: written as JSON; Markdown would lose the published copy, \
             which differs from the draft\n",
            "{run:?}"
        );
        // Published and unchanged: Markdown, `_status: published`.
        assert!(
            text(d, "posts/same.md").contains("\n_status: published\n"),
            "{run:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_slug_that_would_read_back_as_an_id_is_written_as_json(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        // A valid slug that push reads as an id: the whole-file check catches it.
        let odd = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70";
        let ann = create(&admin, "authors", json!({"name": "Ann", "slug": odd})).await;
        create(
            &admin,
            "posts",
            json!({"title": "T", "slug": "t", "author": ann}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "posts"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(d.join("posts/t.json").is_file(), "{run:?}");
        assert_eq!(
            run.stderr,
            "! posts/t.json: written as JSON; Markdown would lose a difference at author\n",
            "{run:?}"
        );
        admin.close().await;
    }

    /// Every line of a push of `dir` with `extra` is `=`, and nothing changed.
    async fn pushes_nothing(pool: &PgPool, port: u16, key: &str, dir: &Path, extra: &[&str]) {
        let before = writes(pool).await;
        let run = push(port, key, dir, extra).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let lines = run.lines();
        let (_, rest) = lines.split_last().unwrap();
        assert!(
            !rest.is_empty() && rest.iter().all(|l| l.starts_with("= ")),
            "{run:?}"
        );
        assert_eq!(writes(pool).await, before, "{run:?}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_slug_push_finds_on_another_document_is_written_by_id(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        // Only drafts titled "open" are readable to the editor.
        support::apply_schema(
            &admin,
            json!({"slug": "people", "versions": {"drafts": true},
                "access": {"readDrafts": {"title": {"equals": "open"}}}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
            ]}),
        )
        .await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "who", "type": "relationship", "relationTo": "people"},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
        // A: published as `ann`, its hidden draft renamed. B: a visible draft named `ann`.
        let a = create(&admin, "people", json!({"title": "closed", "slug": "ann"})).await;
        send(
            &admin,
            Method::POST,
            &format!("/api/people/{a}/publish"),
            None,
        )
        .await;
        let at = format!("/api/people/{a}");
        send(&admin, Method::PATCH, &at, Some(json!({"slug": "ann-old"}))).await;
        create(&admin, "people", json!({"title": "open", "slug": "ann"})).await;
        create(&admin, "notes", json!({"slug": "n", "who": a})).await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let note = text(d, "notes/n.md");
        // Push would link `ann` to B: A is linked by its id.
        assert!(note.contains(&format!("\nwho:\n  id: {a}\n")), "{note}");
        pushes_nothing(&pool, port, &key, d, &["--collection", "notes"]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_slug_another_document_shares_is_written_by_id(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "post", "type": "relationship", "relationTo": "posts"},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
        // Two drafts named `same`; the note links only one, so pull never looks at the other.
        let a = create(&admin, "posts", json!({"title": "A", "slug": "same"})).await;
        send(
            &admin,
            Method::POST,
            &format!("/api/posts/{a}/publish"),
            None,
        )
        .await;
        create(&admin, "posts", json!({"title": "B", "slug": "same"})).await;
        create(&admin, "notes", json!({"slug": "n", "post": a})).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let note = text(d, "notes/n.md");
        assert!(note.contains(&format!("\npost:\n  id: {a}\n")), "{note}");
        pushes_nothing(&pool, port, &key, d, &["--collection", "notes"]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_global_is_written_as_md(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "about", "kind": "global", "fields": [
                {"name": "tagline", "type": "text"},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
        let body = json!({"tagline": "Hi", "body": {"format": "markdown", "value": "We *write*."}});
        send(&admin, Method::PATCH, "/api/globals/about", Some(body)).await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "about"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let md = text(d, "globals/about.md");
        assert!(md.contains("\ntagline: Hi\n---\nWe *write*.\n"), "{md}");
        pushes_nothing(&pool, port, &key, d, &[]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn nested_rich_text_is_written_as_block_scalars(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        // A second top-level rich text field would leave no body: nested ones only.
        support::apply_schema(
            &admin,
            json!({"slug": "guides", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText"},
                {"name": "seo", "type": "group", "fields": [{"name": "note", "type": "richText"}]},
                {"name": "steps", "type": "array", "fields": [{"name": "text", "type": "richText"}]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "callout", "fields": [{"name": "text", "type": "richText"}]},
                ]},
            ]}),
        )
        .await;
        let md = |s: &str| json!({"format": "markdown", "value": s});
        let two = "Line *one*.\n\n- a\n- b\n\n---\n\nLast.";
        create(
            &admin,
            "guides",
            json!({"slug": "g", "body": md("Top."), "seo": {"note": md(two)},
                "steps": [{"text": md(two)}],
                "layout": [{"blockType": "callout", "text": md(two)}]}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "guides"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let file = text(d, "guides/g.md");
        // Each a block scalar: `|` then the Markdown, indented.
        for at in ["\n  note: |", "\n- text: |", "\n  text: |"] {
            assert!(file.contains(at), "{at}: {file}");
        }
        assert!(file.contains("\n    Line *one*.\n"), "{file}");
        assert!(file.ends_with("---\nTop.\n"), "{file}");
        pushes_nothing(&pool, port, &key, d, &[]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn hostile_values_read_back_or_fall_back_to_json(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        // Slugs YAML reads as something else.
        let mut authors = Vec::new();
        for slug in ["null", "true", "yes", "1e3", "010"] {
            authors.push(create(&admin, "authors", json!({"name": slug, "slug": slug})).await);
        }
        let titles = [
            "---",
            "true",
            "null",
            "key: v\n_published: {}",
            "# not a comment",
            "- not a list",
            "\"quoted\"",
            "  padded  ",
        ];
        for (i, title) in titles.iter().enumerate() {
            let body = json!({"title": title, "slug": format!("p{i}"),
                "summary": "1e3", "author": authors[i % authors.len()],
                "content": {"format": "markdown", "value": "a\n\n---\n\nb\n\n---\nid: x\n---"}});
            create(&admin, "posts", body).await;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        for i in 0..titles.len() {
            let (md, json) = (format!("posts/p{i}.md"), format!("posts/p{i}.json"));
            assert!(
                d.join(&md).is_file() != d.join(&json).is_file(),
                "p{i}: {run:?}"
            );
        }
        // Whatever form each took, push reads back every field as stored.
        pushes_nothing(&pool, port, &key, d, &[]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_upload_field_is_written_as_media(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        support::apply_schema(
            &admin,
            json!({"slug": "shots", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": "media"},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        )
        .await;
        let file = super::pull_files::upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "a.txt",
            b"bytes",
            json!({"alt": "An A"}),
        )
        .await;
        let id = file["id"].as_str().unwrap();
        let body = format!("See:\n\n![x](media:media/{id})");
        create(
            &admin,
            "shots",
            json!({"slug": "s", "cover": id, "body": {"format": "markdown", "value": body}}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--collection", "shots"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let md = text(d, "shots/s.md");
        assert!(md.contains(&format!("\ncover: media:media/{id}\n")), "{md}");
        assert!(
            md.ends_with(&format!("![An A](media:media/{id})\n")),
            "{md}"
        );
        pushes_nothing(&pool, port, &key, d, &[]).await;
        admin.close().await;
    }

    /// `media`, and `shots` linking it in a field and in its body.
    async fn shots(admin: &support::Admin) {
        support::apply_schema(
            admin,
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        support::apply_schema(
            admin,
            json!({"slug": "shots", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": "media"},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        )
        .await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_gallery_and_a_nested_rich_text_image_are_paths(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        shots(&admin).await;
        support::apply_schema(
            &admin,
            json!({"slug": "albums", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "gallery", "type": "upload", "relationTo": "media", "hasMany": true},
                {"name": "extra", "type": "group", "fields": [
                    {"name": "note", "type": "richText", "relationTo": ["media"],
                        "upload": {"collections": {"media": {}}}},
                ]},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        )
        .await;
        let mut ids = Vec::new();
        for (name, bytes) in [("a.txt", b"aaa"), ("b.txt", b"bbb")] {
            let file = super::pull_files::upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                name,
                bytes,
                json!({"alt": name}),
            )
            .await;
            ids.push(file["id"].as_str().unwrap().to_owned());
        }
        let markdown = |v: String| json!({"format": "markdown", "value": v});
        create(
            &admin,
            "albums",
            json!({"slug": "al", "gallery": ids,
                "extra": {"note": markdown(format!("![](media:media/{})", ids[1]))},
                "body": markdown("Hello.".into())}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = pull(port, &key, d, &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let md = text(d, "albums/al.md");
        assert!(
            md.contains("gallery:\n- ../media/a.txt\n- ../media/b.txt\n"),
            "{md}"
        );
        assert!(md.contains("](../media/b.txt)"), "{md}");
        assert!(!md.contains("media:media/"), "{md}");
        pushes_nothing(&pool, port, &key, d, &[]).await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn with_files_an_upload_is_a_path_that_moves_servers(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        shots(&admin).await;
        let file = super::pull_files::upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "a.txt",
            b"bytes",
            json!({"alt": "An A"}),
        )
        .await;
        let id = file["id"].as_str().unwrap();
        let body = format!("See:\n\n![x](media:media/{id})");
        create(
            &admin,
            "shots",
            json!({"slug": "s", "cover": id, "body": {"format": "markdown", "value": body}}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // `shots` named first: its uploads are pulled before it all the same.
        let only = [
            "--markdown",
            "--files",
            "--collection",
            "shots",
            "--collection",
            "media",
        ];
        let run = pull(port, &key, d, &only).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let md = text(d, "shots/s.md");
        assert!(md.contains("\ncover: ../media/a.txt\n"), "{md}");
        assert!(md.ends_with("![An A](../media/a.txt)\n"), "{md}");
        pushes_nothing(&pool, port, &key, d, &[]).await;

        // To another server: the file goes up once, and both links name it there.
        let (_scratch, b) = second_db(&pool, "paths").await;
        let (port_b, admin_b, key_b) = site(b.clone()).await;
        shots(&admin_b).await;
        let run = push(port_b, &key_b, d, &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let media_b = get(&admin_b, "/api/media?depth=0").await["docs"].clone();
        assert_eq!(media_b.as_array().unwrap().len(), 1, "{media_b}");
        let id_b = media_b[0]["id"].clone();
        let shot = get(&admin_b, "/api/shots?depth=0").await["docs"][0].clone();
        assert_eq!(shot["cover"], id_b, "{shot}");
        let nodes = shot["body"]["content"].as_array().unwrap();
        assert!(
            nodes.contains(&json!({"type": "upload",
                "attrs": {"relationTo": "media", "value": id_b}})),
            "{shot}"
        );
        // Again: nothing, the file matched by its hash.
        let before = writes(&b).await;
        let run = push(port_b, &key_b, d, &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&b).await, before, "{run:?}");
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }
}

/// Pull, then push: to the same server nothing is written, and to another server each
/// document is made once (spec D11, D16: C1, m9, N6, P3, I5).
mod round_trip {
    use super::*;
    use pull_files::upload;
    use tachyon_media::fixtures;

    async fn create(admin: &support::Admin, c: &str, body: Value) -> String {
        let (status, res) = admin
            .send(Method::POST, &format!("/api/{c}"), Some(body))
            .await;
        assert_eq!(status, 201, "{res}");
        res["id"].as_str().unwrap().to_owned()
    }

    /// The ids of `c`'s documents, drafts too where `drafts`, sorted.
    async fn ids(admin: &support::Admin, c: &str, drafts: bool) -> Vec<String> {
        let draft = if drafts { "&draft=true" } else { "" };
        let res = get(admin, &format!("/api/{c}?depth=0&limit=100{draft}")).await;
        let mut ids: Vec<String> = (res["docs"].as_array().unwrap().iter())
            .map(|d| d["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    }

    /// A push of `dir` that writes nothing to `pool`, says nothing on stderr, and reports
    /// every document `=`: after a `~` line naming a match by slug or hash, where the
    /// file's id isn't this server's.
    pub(super) async fn nothing(pool: &PgPool, port: u16, key: &str, dir: &Path) -> Run {
        let before = writes(pool).await;
        let run = push(port, key, dir, &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(run.stderr, "", "{run:?}");
        let lines = run.lines();
        let (summary, rest) = lines.split_last().unwrap();
        assert!(
            !rest.is_empty()
                && rest
                    .iter()
                    .all(|l| l.starts_with("= ")
                        || (l.starts_with("~ ") && l.contains(": matched by "))),
            "{run:?}"
        );
        assert!(
            summary.contains(" 0 created, 0 updated, ") && summary.contains(" 0 failed"),
            "{run:?}"
        );
        assert_eq!(writes(pool).await, before, "{run:?}");
        run
    }

    /// The schemas a site with files has, besides `site`'s: `media`, whose originals are
    /// stored as WebP; `photos`, which keeps them but strips a JPEG's EXIF; and `stories`
    /// (one rich text body) linking one of each.
    async fn file_schemas(admin: &support::Admin) {
        for schema in [
            json!({"slug": "media", "upload": {"formatOptions": {"format": "webp"}},
                "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "photos", "upload": true,
                "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "stories", "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "author", "type": "relationship", "relationTo": "authors"},
                {"name": "cover", "type": "upload", "relationTo": "media"},
                {"name": "photo", "type": "upload", "relationTo": "photos"},
                {"name": "body", "type": "richText", "relationTo": ["authors"]},
            ]}),
        ] {
            support::apply_schema(admin, schema).await;
        }
    }

    /// `site` with [`file_schemas`], holding a PNG the server turned into WebP, a JPEG
    /// carrying EXIF, an author and a story linking all three.
    async fn with_files(pool: PgPool) -> (u16, support::Admin, String) {
        let (port, admin, key) = site(pool).await;
        file_schemas(&admin).await;
        let png = fixtures::encoded(&fixtures::gradient(16, 8), ::image::ImageFormat::Png);
        let jpeg = fixtures::with_exif(
            fixtures::encoded(&fixtures::gradient(8, 8), ::image::ImageFormat::Jpeg),
            fixtures::exif(Some(6), true),
        );
        let (cover, photo) = (
            upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "card.png",
                &png,
                json!({"alt": "A card"}),
            )
            .await,
            upload(
                port,
                &key,
                Method::POST,
                "/api/photos",
                "shot.jpg",
                &jpeg,
                json!({"alt": "A shot"}),
            )
            .await,
        );
        // The server rewrote both: what it stores isn't what was sent.
        for doc in [&cover, &photo] {
            assert_ne!(doc["sha256"], doc["storedSha256"], "{doc}");
        }
        assert!(
            cover["filename"].as_str().unwrap().ends_with(".webp"),
            "{cover}"
        );
        let ann = create(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        create(
            &admin,
            "stories",
            json!({"title": "A story", "slug": "a-story", "author": ann,
                "cover": cover["id"], "photo": photo["id"],
                "body": {"format": "markdown", "value": "See [Ann](doc:authors/ann)."}}),
        )
        .await;
        (port, admin, key)
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn same_server_json_pull_then_push_writes_nothing(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert!(dir.path().join("stories/a-story.json").is_file(), "{run:?}");
        let run = nothing(&pool, port, &key, dir.path()).await;
        // The files were matched, not left out.
        for c in ["media", "photos"] {
            assert!(run.stdout.contains(&format!("= {c}/")), "{run:?}");
        }
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn same_server_markdown_files_pull_then_push_writes_nothing(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert!(dir.path().join("stories/a-story.md").is_file(), "{run:?}");
        // Zero uploads: `nothing` counts the `files` rows too.
        let run = nothing(&pool, port, &key, dir.path()).await;
        for c in ["media", "photos"] {
            assert!(run.stdout.contains(&format!("= {c}/")), "{run:?}");
        }
        admin.close().await;
    }

    /// A collection with several rich text fields pulls as Markdown too: the body names its
    /// field with `_body`, the rest are Markdown in front matter, and it pushes back as is.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn several_rich_text_fields_pull_as_markdown_and_push_back_unchanged(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "intro", "type": "richText"},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let md = |v: &str| json!({"format": "markdown", "value": v});
        create(
            &admin,
            "notes",
            json!({"slug": "both", "intro": md("A *short* intro."), "body": md("The long part.")}),
        )
        .await;
        create(
            &admin,
            "notes",
            json!({"slug": "later", "body": md("Only the body.")}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--markdown"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let both = std::fs::read_to_string(dir.path().join("notes/both.md")).unwrap();
        assert!(both.contains("\n_body: intro\n"), "{both}");
        assert!(both.contains("The long part."), "{both}");
        assert!(both.ends_with("A *short* intro.\n"), "{both}");
        let later = std::fs::read_to_string(dir.path().join("notes/later.md")).unwrap();
        assert!(later.contains("\n_body: body\n"), "{later}");
        nothing(&pool, port, &key, dir.path()).await;
        admin.close().await;
    }

    /// A group field named `id` and an array row field named `blockType` are fields, not a
    /// row's own keys: each is written once, in JSON and Markdown, and reads back.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn nested_fields_named_like_row_keys_are_written_once(pool: PgPool) {
        let (port, admin, _) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "specs", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "meta", "type": "group", "fields": [
                    {"name": "z", "type": "text"}, {"name": "id", "type": "text"},
                ]},
                {"name": "rows", "type": "array", "fields": [
                    {"name": "label", "type": "text"}, {"name": "blockType", "type": "text"},
                ]},
                {"name": "body", "type": "richText"},
            ]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let body = json!({"slug": "s", "meta": {"z": "z1", "id": "i1"},
            "rows": [{"label": "l1", "blockType": "kq1"}]});
        create(&admin, "specs", body).await;
        for extra in [&[][..], &["--markdown"]] {
            let dir = tempfile::tempdir().unwrap();
            let run = pull(port, &key, dir.path(), extra).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let file = match extra.is_empty() {
                true => "specs/s.json",
                false => "specs/s.md",
            };
            let src = std::fs::read_to_string(dir.path().join(file)).unwrap();
            // Neither value can appear inside a hex id.
            for once in ["i1", "kq1"] {
                assert_eq!(src.matches(once).count(), 1, "{src}");
            }
            // In schema order: `z` before `id`, `label` before `blockType`.
            assert!(src.find("z1") < src.find("i1"), "{src}");
            assert!(src.find("l1") < src.find("kq1"), "{src}");
            nothing(&pool, port, &key, dir.path()).await;
        }
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_json_draft_differing_from_published_writes_nothing(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let id = create(&admin, "posts", json!({"title": "Old", "slug": "edited"})).await;
        let (status, res) = admin
            .send(Method::POST, &format!("/api/posts/{id}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let (status, res) = admin
            .send(
                Method::PATCH,
                &format!("/api/posts/{id}"),
                Some(json!({"title": "New"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let text = std::fs::read_to_string(dir.path().join("posts/edited.json")).unwrap();
        assert!(text.contains("\"_published\""), "{text}");
        nothing(&pool, port, &key, dir.path()).await;
        // With `--publish`, the restore is skipped: the published copy already is the
        // file's (m9).
        let publisher = support::user_key(&admin, "editor", &["*:write", "*:publish"]).await;
        let before = writes(&pool).await;
        let run = push(port, &publisher, dir.path(), &["--publish"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(run.lines()[0], "= posts/edited", "{run:?}");
        assert!(!run.stdout.contains("^ "), "{run:?}");
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    /// Forgets every file's hashes, as before the server stored them: none in the `files`
    /// row, and no `sha256` or `storedSha256` key in any document copy or version, which
    /// is where lookups read them (spec P1) and where the backfill writes them back.
    async fn forget_hashes(pool: &PgPool) {
        for sql in [
            "UPDATE files SET sha256 = NULL, stored_sha256 = NULL",
            "UPDATE documents SET draft = draft - 'sha256' - 'storedSha256', \
                published = published - 'sha256' - 'storedSha256'",
            "UPDATE versions SET data = data - 'sha256' - 'storedSha256'",
        ] {
            sqlx::query(sql).execute(pool).await.unwrap();
        }
        assert!(tachyon_db::files::unhashed(pool).await.unwrap() > 0);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pre_hash_files_are_replaced_once_then_nothing(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        let story = get(&admin, "/api/stories?depth=0").await["docs"].clone();
        forget_hashes(&pool).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        // The first push replaces each file in place, on its own document.
        let (docs, ..) = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&pool).await.0, docs, "no new document: {run:?}");
        assert_eq!(
            get(&admin, "/api/stories?depth=0").await["docs"],
            story,
            "{run:?}"
        );
        assert_eq!(tachyon_db::files::unhashed(&pool).await.unwrap(), 0);
        // Then nothing.
        nothing(&pool, port, &key, dir.path()).await;

        // After the backfill, the first push writes nothing at all.
        forget_hashes(&pool).await;
        let worker = tachyon_api::Options {
            jobs: tachyon_api::JobsConfig {
                workers: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let _workers = tachyon_api::router_with(pool.clone(), worker)
            .await
            .unwrap();
        tachyon_api::requeue_hashes(&pool).await.unwrap();
        for _ in 0..200 {
            if tachyon_db::files::unhashed(&pool).await.unwrap() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(tachyon_db::files::unhashed(&pool).await.unwrap(), 0);
        let again = tempfile::tempdir().unwrap();
        let run = pull(port, &key, again.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        nothing(&pool, port, &key, again.path()).await;
        admin.close().await;
    }

    /// Before the backfill has hashed every file, a file named by path that the lookup
    /// can't find by hash may be one already there: it isn't uploaded, which would make a
    /// second copy and re-point the post, in the dry run too. Once hashed, it's matched.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_new_file_waits_for_the_hash_backfill(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        // Kept as sent, so its hash after the backfill is the local file's.
        let png = fixtures::encoded(&fixtures::gradient(4, 4), ::image::ImageFormat::Png);
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/photos",
            "dot.png",
            &png,
            json!({}),
        )
        .await;
        forget_hashes(&pool).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("stories")).unwrap();
        std::fs::write(dir.path().join("stories/dot.png"), &png).unwrap();
        put(
            dir.path(),
            "stories/new.md",
            "---\ntitle: New\nphoto: ./dot.png\n---\n",
        );
        let line = "✗ stories/new.md: photo: `./dot.png`: photos still has files the server \
                    hasn't hashed; push again once it has, or this would upload a second copy\n";
        let before = writes(&pool).await;
        for extra in [&["--dry-run"][..], &[]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(1), line), "{run:?}");
        }
        assert_eq!(writes(&pool).await, before);

        let worker = tachyon_api::Options {
            jobs: tachyon_api::JobsConfig {
                workers: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let _workers = tachyon_api::router_with(pool.clone(), worker)
            .await
            .unwrap();
        tachyon_api::requeue_hashes(&pool).await.unwrap();
        for _ in 0..200 {
            if tachyon_db::files::unhashed(&pool).await.unwrap() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(tachyon_db::files::unhashed(&pool).await.unwrap(), 0);
        let files = writes(&pool).await.2;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&pool).await.2, files, "nothing uploaded: {run:?}");
        let res = get(&admin, "/api/stories?where[slug][equals]=new&depth=0").await;
        assert_eq!(res["docs"][0]["photo"], doc["id"], "{run:?}");
        admin.close().await;
    }

    /// A file the hash walk gave up on, its object unreadable, never gets a hash: it
    /// doesn't hold back every new file of its collection for good. It's no copy to match.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_the_hash_walk_gave_up_on_doesnt_block_a_new_one(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        forget_hashes(&pool).await;
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM files")
            .fetch_all(&pool)
            .await
            .unwrap();
        for id in ids {
            tachyon_db::files::skip_hash(&pool, id).await.unwrap();
        }
        assert_eq!(tachyon_db::files::unhashed(&pool).await.unwrap(), 0);
        let png = fixtures::encoded(&fixtures::gradient(5, 5), ::image::ImageFormat::Png);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("stories")).unwrap();
        std::fs::write(dir.path().join("stories/dot.png"), &png).unwrap();
        put(
            dir.path(),
            "stories/new.md",
            "---\ntitle: New\nphoto: ./dot.png\n---\n",
        );
        let files = writes(&pool).await.2;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&pool).await.2, files + 1, "uploaded: {run:?}");
        let res = get(&admin, "/api/stories?where[slug][equals]=new&depth=0").await;
        assert!(res["docs"][0]["photo"].is_string(), "{res}");
        admin.close().await;
    }

    /// The server on `port` as one that predates `hashSkipped`: a query naming it is a
    /// 400, everything else passes through. The query strings it was asked.
    async fn without_hash_skipped(
        port: u16,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::{body::Body, extract::Request, http::StatusCode, response::IntoResponse};
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let client = reqwest::Client::new();
        let app = axum::Router::new().fallback(move |req: Request<Body>| {
            let (seen, client) = (seen.clone(), client.clone());
            async move {
                let query = req.uri().query().unwrap_or("").to_owned();
                let decoded = query.replace("%5B", "[").replace("%5D", "]");
                if decoded.contains("where[sha256]") {
                    seen.lock().unwrap().push(decoded.clone());
                }
                if decoded.contains("hashSkipped") {
                    let unknown = json!({"status": 400, "title": "Bad request",
                        "detail": "unknown field: hashSkipped"});
                    return (StatusCode::BAD_REQUEST, axum::Json(unknown)).into_response();
                }
                let url = format!("http://127.0.0.1:{port}{}", req.uri());
                let mut out = client.request(req.method().clone(), url);
                for (k, v) in req.headers() {
                    if k != "host" {
                        out = out.header(k, v);
                    }
                }
                let body = axum::body::to_bytes(req.into_body(), 64 << 20)
                    .await
                    .unwrap();
                let res = out.body(body).send().await.unwrap();
                let mut back = axum::http::Response::builder().status(res.status());
                for (k, v) in res.headers() {
                    back = back.header(k, v);
                }
                back.body(Body::from(res.bytes().await.unwrap())).unwrap()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let front = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (front, asked)
    }

    /// Against a server without `hashSkipped`, push asks the question it asked before: a
    /// file not yet hashed still holds a new one back, and isn't mistaken for a key that
    /// can't read hashes.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_server_without_hash_skipped_is_asked_the_old_question(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        forget_hashes(&pool).await;
        let (front, asked) = without_hash_skipped(port).await;
        let png = fixtures::encoded(&fixtures::gradient(5, 5), ::image::ImageFormat::Png);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("stories")).unwrap();
        std::fs::write(dir.path().join("stories/dot.png"), &png).unwrap();
        put(
            dir.path(),
            "stories/new.md",
            "---\ntitle: New\nphoto: ./dot.png\n---\n",
        );
        let run = push(front, &key, dir.path(), &[]).await;
        let line = "✗ stories/new.md: photo: `./dot.png`: photos still has files the server \
                    hasn't hashed; push again once it has, or this would upload a second copy\n";
        assert_eq!((run.code, run.stderr.as_str()), (Some(1), line), "{run:?}");
        let asked = asked.lock().unwrap().clone();
        let unhashed: Vec<&String> = asked
            .iter()
            .filter(|q| q.contains("[exists]=false"))
            .collect();
        assert_eq!(unhashed.len(), 2, "{asked:#?}");
        assert!(
            unhashed[0].contains("where[hashSkipped][exists]=false"),
            "{asked:#?}"
        );
        assert!(!unhashed[1].contains("hashSkipped"), "{asked:#?}");
        admin.close().await;
    }

    /// A document with no file, in an upload collection that doesn't need one, never gets a
    /// hash: it doesn't hold back every new file of its collection for good either.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_document_without_a_file_doesnt_block_a_new_one(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "photos", "upload": {"filesRequiredOnCreate": false},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        create(&admin, "photos", json!({"alt": "No file yet"})).await;
        let png = fixtures::encoded(&fixtures::gradient(5, 5), ::image::ImageFormat::Png);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("stories")).unwrap();
        std::fs::write(dir.path().join("stories/dot.png"), &png).unwrap();
        put(
            dir.path(),
            "stories/new.md",
            "---\ntitle: New\nphoto: ./dot.png\n---\n",
        );
        let files = writes(&pool).await.2;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&pool).await.2, files + 1, "uploaded: {run:?}");
        admin.close().await;
    }

    /// `media` (drafts) and `notes`, whose cover and body take `media` uploads.
    async fn notes_with_media(admin: &support::Admin) {
        for schema in [
            json!({"slug": "media", "upload": true, "versions": {"drafts": true},
                "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "notes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": "media"},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        ] {
            support::apply_schema(admin, schema).await;
        }
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_identical_media_documents_keep_their_own_notes(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        notes_with_media(&admin).await;
        let bytes = fixtures::encoded(&fixtures::gradient(16, 8), ::image::ImageFormat::Png);
        let mut ids = Vec::new();
        for (name, note) in [("a.png", "a"), ("b.png", "b")] {
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                name,
                &bytes,
                json!({}),
            )
            .await;
            let id = doc["id"].as_str().unwrap().to_owned();
            let (status, res) = admin
                .send(Method::POST, &format!("/api/media/{id}/publish"), None)
                .await;
            assert_eq!(status, 200, "{res}");
            create(
                &admin,
                "notes",
                json!({"slug": note, "cover": id, "body": {"format": "markdown",
                    "value": format!("![](media:media/{id})")}}),
            )
            .await;
            ids.push(id);
        }
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        for note in ["a", "b"] {
            let md = std::fs::read_to_string(dir.path().join(format!("notes/{note}.md"))).unwrap();
            assert!(
                md.contains(&format!("cover: ../media/{note}.png\n")),
                "{md}"
            );
            assert!(md.ends_with(&format!("](../media/{note}.png)\n")), "{md}");
        }
        // Each note still links its own: nothing is written at all.
        let run = nothing(&pool, port, &key, dir.path()).await;
        for id in &ids {
            assert!(run.stdout.contains(&format!("= media/{id} (")), "{run:?}");
        }
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_replaced_unpublished_image_pulled_then_pushed_writes_nothing(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        notes_with_media(&admin).await;
        let (old, new) = (
            tachyon_media::fixtures::gif(2, 2, 1),
            tachyon_media::fixtures::gif(3, 3, 1),
        );
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "card.gif",
            &old,
            json!({"alt": "A card"}),
        )
        .await;
        let id = doc["id"].as_str().unwrap().to_owned();
        let (status, res) = admin
            .send(Method::POST, &format!("/api/media/{id}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        create(
            &admin,
            "notes",
            json!({"slug": "n", "cover": id, "body": {"format": "markdown",
                "value": format!("![](media:media/{id})")}}),
        )
        .await;
        // An editor replaces the file and doesn't publish.
        upload(
            port,
            &key,
            Method::PATCH,
            &format!("/api/media/{id}"),
            "card.gif",
            &new,
            json!({}),
        )
        .await;
        for flags in [&["--files"][..], &["--markdown", "--files"]] {
            let dir = tempfile::tempdir().unwrap();
            let run = pull(port, &key, dir.path(), flags).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert!(
                run.stderr
                    .contains("its published file differs from the draft's"),
                "{run:?}"
            );
            let run = nothing(&pool, port, &key, dir.path()).await;
            assert!(
                run.stdout
                    .contains(&format!("= media/{id} (media/card.gif)\n")),
                "{run:?}"
            );
        }
        admin.close().await;
    }

    /// How many documents each of `cs` holds on `admin`'s server, drafts too.
    async fn counts(admin: &support::Admin, cs: &[&str]) -> Vec<usize> {
        let mut out = Vec::new();
        for c in cs {
            out.push(ids(admin, c, false).await.len());
        }
        out
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn cross_server_creates_once_uploads_once_then_nothing(pool: PgPool) {
        let (port, admin, key) = with_files(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        let (_scratch, b) = second_db(&pool, "files").await;
        let (port_b, admin_b, key_b) = site(b.clone()).await;
        file_schemas(&admin_b).await;
        let before = writes(&b).await;
        let run = push(port_b, &key_b, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let cs = ["authors", "media", "photos", "stories"];
        assert_eq!(counts(&admin_b, &cs).await, counts(&admin, &cs).await);
        // Each distinct file uploaded once.
        assert_eq!(writes(&b).await.2 - before.2, 2, "{run:?}");

        // Again: nothing.
        nothing(&b, port_b, &key_b, dir.path()).await;
        // Pulled from B into a new folder and pushed back: nothing.
        let from_b = tempfile::tempdir().unwrap();
        let run = pull(port_b, &key_b, from_b.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        nothing(&b, port_b, &key_b, from_b.path()).await;
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn cross_server_markdown_without_files_creates_once_then_nothing(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        create(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        let ann = by_slug(&admin, "authors", "ann").await["id"].clone();
        create(
            &admin,
            "posts",
            json!({"title": "Hi", "slug": "hi", "author": ann,
                "content": {"format": "markdown", "value": "See [Ann](doc:authors/ann)."}}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let only = [
            "--markdown",
            "--collection",
            "authors",
            "--collection",
            "posts",
        ];
        let run = pull(port, &key, dir.path(), &only).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert!(dir.path().join("posts/hi.md").is_file(), "{run:?}");

        let (_scratch, b) = second_db(&pool, "md").await;
        let (port_b, admin_b, key_b) = site(b.clone()).await;
        let run = push(port_b, &key_b, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let cs = ["authors", "posts"];
        assert_eq!(counts(&admin_b, &cs).await, counts(&admin, &cs).await);
        let post = by_slug(&admin_b, "posts", "hi").await;
        let ann_b = by_slug(&admin_b, "authors", "ann").await;
        assert_eq!(post["author"], ann_b["id"], "{post}");

        nothing(&b, port_b, &key_b, dir.path()).await;
        let from_b = tempfile::tempdir().unwrap();
        let run = pull(port_b, &key_b, from_b.path(), &only).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        nothing(&b, port_b, &key_b, from_b.path()).await;
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }

    /// A link by id named twice in a file (its draft and its `_published`, say) is one line,
    /// in the order the file first names it.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_missing_link_by_id_named_twice_is_one_line(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "duos", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "a", "type": "relationship", "relationTo": "authors"},
                {"name": "b", "type": "relationship", "relationTo": "authors"},
            ]}),
        )
        .await;
        let (x, z) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f91",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f92",
        );
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"slug": "d", "a": x, "b": z, "_published": {"slug": "d", "a": x}});
        put(dir.path(), "duos/d.json", &file.to_string());
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(
            run.stderr,
            format!(
                "✗ duos/d.json: a: no document {x} in authors here\n\
                 ✗ duos/d.json: b: no document {z} in authors here\n"
            ),
            "{run:?}"
        );
        admin.close().await;
    }

    /// A link by id to a document whose file failed before any write (here, matching: an
    /// id-only collection on a server that doesn't take ids) says so, not that the
    /// document isn't here.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_to_a_file_that_failed_first_says_so(pool: PgPool) {
        let (port, admin) = with_tags(pool.clone(), Default::default()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "boxes", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "tag", "type": "relationship", "relationTo": "tags"},
            ]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let tag = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f94";
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            &format!("tags/{tag}.json"),
            &json!({"id": tag, "label": "red"}).to_string(),
        );
        put(
            dir.path(),
            "boxes/a.json",
            &json!({"slug": "a", "tag": tag}).to_string(),
        );
        for extra in [&["--dry-run"][..], &[]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            let line =
                format!("✗ boxes/a.json: tag: `tags/{tag}.json` wasn't written: its file failed");
            assert!(run.stderr.contains(&line), "{line}: {run:?}");
        }
        admin.close().await;
    }

    /// A create the server refuses (here, a value taken by another document): a file
    /// linking it by id fails, saying so, and isn't sent (spec D6).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_to_a_create_the_server_refuses_says_so(pool: PgPool) {
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port, admin) = support::serve_with(pool.clone(), on).await;
        support::apply_schema(
            &admin,
            json!({"slug": "tickets", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "code", "type": "text", "unique": true},
                {"name": "next", "type": "relationship", "relationTo": "tickets"},
            ]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        create(&admin, "tickets", json!({"slug": "old", "code": "x"})).await;
        let (a, b) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f95",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f96",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "tickets/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        put(
            dir.path(),
            "tickets/b.json",
            &json!({"id": b, "slug": "b", "code": "x"}).to_string(),
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.stderr.contains("✗ tickets/b.json: "), "{run:?}");
        assert!(
            run.stderr
                .contains("✗ tickets/a.json: next: `tickets/b` wasn't written: its file failed"),
            "{run:?}"
        );
        admin.close().await;
    }

    /// Where the key reads a collection by a rule, a lookup can't tell a document it can't
    /// see from one that isn't there: the server judges a link by id there (here, it
    /// refuses the hidden one with its own line).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_into_a_collection_read_by_a_rule_is_the_servers_to_judge(pool: PgPool) {
        let (port, admin) = support::serve(pool.clone()).await;
        for schema in [
            json!({"slug": "people", "access": {"read": {"name": {"equals": "open"}}},
                "fields": [{"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}]}),
            json!({"slug": "memos", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "who", "type": "relationship", "relationTo": "people"},
            ]}),
        ] {
            support::apply_schema(&admin, schema).await;
        }
        let hidden = create(
            &admin,
            "people",
            json!({"name": "closed", "slug": "hidden"}),
        )
        .await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "memos/m.json",
            &json!({"slug": "m", "who": hidden}).to_string(),
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert_eq!(
            run.stderr,
            "✗ memos/m.json: who: doesn't match any document in the related collection\n",
            "{run:?}"
        );
        admin.close().await;
    }

    /// A JSON pull links by id. Pushed to a server that doesn't take ids, a link naming a
    /// document that isn't there fails its file before any write, with the same line in
    /// the dry run as in the real run (spec D5, I5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_to_no_document_here_fails_alike_in_the_dry_run(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        let ann = create(&admin, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        for slug in ["hi", "new"] {
            create(
                &admin,
                "posts",
                json!({"title": slug, "slug": slug, "author": ann}),
            )
            .await;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--collection", "posts"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        let (_scratch, b) = second_db(&pool, "noid").await;
        let (port_b, admin_b, key_b) = site(b.clone()).await;
        // Here already, matched by slug: its update would link Ann's id from the other server.
        create(&admin_b, "posts", json!({"title": "hi", "slug": "hi"})).await;
        let before = writes(&b).await;
        let dry = push(port_b, &key_b, dir.path(), &["--dry-run"]).await;
        let real = push(port_b, &key_b, dir.path(), &[]).await;
        assert_eq!(real.code, Some(1), "{real:?}");
        for f in ["hi", "new"] {
            let line = format!("✗ posts/{f}.json: author: no document {ann} in authors here");
            assert!(real.stderr.contains(&line), "{line}: {real:?}");
        }
        assert_eq!(dry.code, real.code, "{dry:?}{real:?}");
        assert_eq!(dry.stdout, real.stdout, "{dry:?}{real:?}");
        assert_eq!(dry.stderr, real.stderr, "{dry:?}{real:?}");
        assert_eq!(writes(&b).await, before, "{real:?}");
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }

    /// `pages` (drafts, rich text linking pages) and `parts`, with a `*:write` key.
    async fn linked_pages(
        pool: PgPool,
        options: tachyon_api::Options,
    ) -> (u16, support::Admin, String) {
        let (port, admin) = support::serve_with(pool, options).await;
        for schema in [
            json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText", "relationTo": ["pages"]},
            ]}),
            json!({"slug": "parts", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "next", "type": "relationship", "relationTo": "parts"},
            ]}),
        ] {
            support::apply_schema(&admin, schema).await;
        }
        let key = support::key(&admin, &["*:write"]).await;
        (port, admin, key)
    }

    /// With `--publish`, a file linking by id a document the run makes with its file's id:
    /// the dry run forecasts what the real run does, which publishes both (spec D13, n5).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dry_run_forecasts_a_link_by_id_to_a_new_document_as_the_real_run_does(pool: PgPool) {
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port, admin, _) = linked_pages(pool.clone(), on).await;
        let key = support::key(&admin, &["*:write", "*:publish"]).await;
        let (a, b) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f81",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f82",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "parts/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        put(
            dir.path(),
            "parts/b.json",
            &json!({"id": b, "slug": "b"}).to_string(),
        );
        let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
        let real = push(port, &key, dir.path(), &["--publish"]).await;
        assert_eq!((real.code, real.stderr.as_str()), (Some(0), ""), "{real:?}");
        assert!(real.lines().contains(&"^ publish parts/a"), "{real:?}");
        assert_eq!(
            dry.stdout.replace(" (forecast)", ""),
            real.stdout,
            "{dry:?}{real:?}"
        );
        assert_eq!(dry.stderr, real.stderr, "{dry:?}{real:?}");
        admin.close().await;
    }

    /// A file linking by id a document whose file failed fails too, saying so, as a link by
    /// slug does (spec D6).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_to_a_document_whose_file_failed_says_so(pool: PgPool) {
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port, admin, key) = linked_pages(pool.clone(), on).await;
        let (a, b, nowhere) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f83",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f84",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f85",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "parts/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        // The server refuses it: its link names nothing.
        put(
            dir.path(),
            "parts/b.json",
            &json!({"id": b, "slug": "b", "next": nowhere}).to_string(),
        );
        // Two steps away, and first: `0z` links `a`, which links `b`.
        put(
            dir.path(),
            "parts/0z.json",
            &json!({"id": "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f88", "slug": "0z", "next": a})
                .to_string(),
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr
                .contains("✗ parts/a.json: next: `parts/b` wasn't written: its file failed"),
            "{run:?}"
        );
        assert!(
            run.stderr
                .contains("✗ parts/0z.json: next: `parts/a` wasn't written: its file failed"),
            "{run:?}"
        );
        assert_eq!(
            ids(&admin, "parts", true).await,
            Vec::<String>::new(),
            "{run:?}"
        );
        admin.close().await;
    }

    /// A chain of new files linking by id, with no loop, is made in order, each with its
    /// links: a key that can create but not update needs nothing more (spec D6, D13).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_chain_by_id_needs_no_update_right(pool: PgPool) {
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port, admin) = support::serve_with(pool.clone(), on).await;
        support::apply_schema(
            &admin,
            json!({"slug": "loops", "access": {"read": true, "create": true, "update": false},
            "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "next", "type": "relationship", "relationTo": "loops"},
            ]}),
        )
        .await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let (a, b) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f97",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f98",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "loops/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        put(
            dir.path(),
            "loops/b.json",
            &json!({"id": b, "slug": "b"}).to_string(),
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let res = get(&admin, "/api/loops?where[slug][equals]=a&depth=0").await;
        assert_eq!(res["docs"][0]["next"], b, "{run:?}");
        admin.close().await;
    }

    /// A link by id to a file that fails the same check (its own link names nothing here)
    /// says that file failed, not that the document isn't here.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_link_by_id_to_a_file_failing_the_same_check_says_so(pool: PgPool) {
        let (port, admin, key) = linked_pages(pool.clone(), Default::default()).await;
        let (a, b, nowhere) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f99",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f9a",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f9b",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "parts/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        put(
            dir.path(),
            "parts/b.json",
            &json!({"id": b, "slug": "b", "next": nowhere}).to_string(),
        );
        for extra in [&["--dry-run"][..], &[]] {
            let run = push(port, &key, dir.path(), extra).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            assert_eq!(
                run.stderr,
                format!(
                    "✗ parts/a.json: next: `parts/b.json` wasn't written: its file failed\n\
                     ✗ parts/b.json: next: no document {nowhere} in parts here\n"
                ),
                "{run:?}"
            );
        }
        admin.close().await;
    }

    /// A cycle by id is made without its links, which are PATCHed after: a key that can
    /// create but not update stops before any write (spec D13).
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_cycle_by_id_needs_the_update_right_before_any_write(pool: PgPool) {
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port, admin) = support::serve_with(pool.clone(), on).await;
        support::apply_schema(
            &admin,
            json!({"slug": "loops", "access": {"read": true, "create": true, "update": false},
            "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "next", "type": "relationship", "relationTo": "loops"},
            ]}),
        )
        .await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let (a, b) = (
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f86",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f87",
        );
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "loops/a.json",
            &json!({"id": a, "slug": "a", "next": b}).to_string(),
        );
        put(
            dir.path(),
            "loops/b.json",
            &json!({"id": b, "slug": "b", "next": a}).to_string(),
        );
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "loops: this key can't update: its role or the collection's access rules don't let it\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    /// A JSON pull links by id, in rich text and in link fields: pushed to a server that
    /// takes ids, each file waits for the document it links, as a link by slug does
    /// (spec D6, D11, I5). One run makes them all.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_json_pull_whose_files_link_by_id_moves_in_one_run(pool: PgPool) {
        let (port, admin, key) = linked_pages(pool.clone(), Default::default()).await;
        // `a` sorts first and links `b`, made after it would be in file order.
        create(
            &admin,
            "pages",
            json!({"slug": "b", "body": {"format": "markdown", "value": "B."}}),
        )
        .await;
        create(
            &admin,
            "pages",
            json!({"slug": "a", "body": {"format": "markdown", "value": "See [B](doc:pages/b)."}}),
        )
        .await;
        let b = create(&admin, "parts", json!({"slug": "b"})).await;
        create(&admin, "parts", json!({"slug": "a", "next": b})).await;
        // A cycle by id: each is made without its link, which is PATCHed after.
        let pc = create(&admin, "parts", json!({"slug": "c"})).await;
        let pd = create(&admin, "parts", json!({"slug": "d", "next": pc})).await;
        let (status, res) = admin
            .send(
                Method::PATCH,
                &format!("/api/parts/{pc}"),
                Some(json!({"next": pd})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        let dir = tempfile::tempdir().unwrap();
        let only = ["--collection", "pages", "--collection", "parts"];
        let run = pull(port, &key, dir.path(), &only).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert!(dir.path().join("pages/a.json").is_file(), "{run:?}");

        let (_scratch, c) = second_db(&pool, "byid").await;
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port_c, admin_c, key_c) = linked_pages(c.clone(), on).await;
        let run = push(port_c, &key_c, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        for cs in ["pages", "parts"] {
            assert_eq!(
                ids(&admin_c, cs, true).await,
                ids(&admin, cs, true).await,
                "{run:?}"
            );
        }
        assert_eq!(by_slug(&admin_c, "parts", "c").await["next"], pd, "{run:?}");
        nothing(&c, port_c, &key_c, dir.path()).await;
        admin_c.close().await;
        c.close().await;
        admin.close().await;
    }

    /// `site`, plus `tags`, which has no slug field: only an id names a tag.
    async fn with_tags(pool: PgPool, options: tachyon_api::Options) -> (u16, support::Admin) {
        let (port, admin) = support::serve_with(pool, options).await;
        support::apply_schema(
            &admin,
            json!({"slug": "tags", "fields": [{"name": "label", "type": "text"}]}),
        )
        .await;
        (port, admin)
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn cross_server_id_only_collection_fails_before_any_write_when_off_and_keeps_ids_when_on(
        pool: PgPool,
    ) {
        let (port, admin) = with_tags(pool.clone(), Default::default()).await;
        let key = support::key(&admin, &["*:write"]).await;
        for label in ["red", "blue"] {
            create(&admin, "tags", json!({"label": label})).await;
        }
        let on_a = ids(&admin, "tags", false).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--collection", "tags"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        // Off: every file fails before any write, both runs.
        let (_off, b) = second_db(&pool, "off").await;
        let (port_b, admin_b) = with_tags(b.clone(), Default::default()).await;
        let key_b = support::key(&admin_b, &["*:write"]).await;
        for _ in 0..2 {
            let before = writes(&b).await;
            let run = push(port_b, &key_b, dir.path(), &[]).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            for id in &on_a {
                assert!(
                    run.stderr.contains(&format!(
                        "✗ tags/{id}.json: this server doesn't take ids on create and tags has \
                         no slug field; turn on allow_id_on_create, or add a slug field"
                    )),
                    "{run:?}"
                );
            }
            assert_eq!(writes(&b).await, before, "{run:?}");
        }
        assert_eq!(ids(&admin_b, "tags", false).await, Vec::<String>::new());
        admin_b.close().await;
        b.close().await;

        // On: created once with the files' ids, then nothing.
        let (_on, c) = second_db(&pool, "on").await;
        let on = tachyon_api::Options {
            allow_id_on_create: true,
            ..Default::default()
        };
        let (port_c, admin_c) = with_tags(c.clone(), on).await;
        let key_c = support::key(&admin_c, &["*:write"]).await;
        let run = push(port_c, &key_c, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(ids(&admin_c, "tags", false).await, on_a, "{run:?}");
        nothing(&c, port_c, &key_c, dir.path()).await;

        // A file whose id is in the trash here fails; it isn't created a second time.
        let (status, res) = admin_c
            .send(Method::DELETE, &format!("/api/tags/{}", on_a[0]), None)
            .await;
        assert_eq!(status, 204, "{res}");
        let before = writes(&c).await;
        let run = push(port_c, &key_c, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(&format!(
                "✗ tags/{}.json: that id is taken here (in use, trashed or deleted); give the \
                 file a new id or remove it",
                on_a[0]
            )),
            "{run:?}"
        );
        assert_eq!(writes(&c).await, before, "{run:?}");
        assert_eq!(ids(&admin_c, "tags", false).await, on_a[1..], "{run:?}");
        admin_c.close().await;
        c.close().await;
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_pulled_json_to_a_server_with_ids_off_matches_by_slug_and_names_the_new_id(
        pool: PgPool,
    ) {
        let (port, admin, key) = site(pool.clone()).await;
        for (name, slug) in [("Ann", "ann"), ("Bob", "bob")] {
            create(&admin, "authors", json!({"name": name, "slug": slug})).await;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--collection", "authors"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

        let (_scratch, b) = second_db(&pool, "i5").await;
        let (port_b, admin_b, key_b) = site(b.clone()).await;
        let ann_b = create(&admin_b, "authors", json!({"name": "Ann", "slug": "ann"})).await;
        let run = push(port_b, &key_b, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let bob_b = by_slug(&admin_b, "authors", "bob").await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let bob_a = by_slug(&admin, "authors", "bob").await["id"].clone();
        assert_ne!(bob_a, bob_b.as_str(), "the server picked the id");
        let lines = run.lines();
        assert_eq!(
            lines[..3],
            [
                format!("~ authors/ann: matched by slug; its id here is {ann_b}").as_str(),
                "= authors/ann",
                format!(
                    "+ create authors/bob (new id {bob_b}; this server doesn't take ids on create)"
                )
                .as_str(),
            ],
            "{run:?}"
        );
        // Next run, the slug finds the new one: nothing.
        nothing(&b, port_b, &key_b, dir.path()).await;
        admin_b.close().await;
        b.close().await;
        admin.close().await;
    }
}

/// Local images in a post: uploaded once, by hash, from inside the folder only (spec D7, D8,
/// D14, M5, m8, N6).
mod image {
    use super::*;
    use pull_files::upload;
    use round_trip::nothing;
    use tachyon_media::fixtures;

    fn png() -> Vec<u8> {
        fixtures::encoded(&fixtures::gradient(16, 8), ::image::ImageFormat::Png)
    }

    fn put_bytes(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// `site` with `media` and `photos` (uploads, with `alt`), and `notes`, whose body
    /// takes images from `media` and whose `cover` is a `media` upload; its port, an
    /// Admin, and a `*:write` key. `photos` holds `extra` as its upload fields' schema.
    async fn images(pool: PgPool) -> (u16, support::Admin, String) {
        let (port, admin, key) = site(pool).await;
        for schema in [
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "photos", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": "media"},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        ] {
            support::apply_schema(&admin, schema).await;
        }
        (port, admin, key)
    }

    async fn files(pool: &PgPool) -> i64 {
        writes(pool).await.2
    }

    /// The note `slug`'s body's first node.
    async fn first_node(admin: &support::Admin, slug: &str) -> Value {
        by_slug(admin, "notes", slug).await["body"]["content"][0].clone()
    }

    /// `media` with drafts, whose `blurb` links authors and whose `credit` is one.
    async fn media_with_links(admin: &support::Admin) {
        support::apply_schema(
            admin,
            json!({"slug": "media", "upload": true, "versions": {"drafts": true}, "fields": [
                {"name": "alt", "type": "text"},
                {"name": "credit", "type": "relationship", "relationTo": "authors"},
                {"name": "blurb", "type": "richText", "relationTo": ["authors"]},
            ]}),
        )
        .await;
    }

    /// A new upload folder file whose sidecar's rich text links a document the same run
    /// creates is made without that link, then given it once the document exists, as a
    /// link field is.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_new_uploads_rich_text_link_to_a_new_document_waits_for_it(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        media_with_links(&admin).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
        put_bytes(dir.path(), "media/x.png", &png());
        put(
            dir.path(),
            "media/x.png.json",
            r#"{"alt": "A", "blurb": {"format": "markdown", "value": "By [Ann](doc:authors/ann)."}}"#,
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let ann = by_slug(&admin, "authors", "ann").await["id"].clone();
        let media = all(&admin, "media").await;
        assert_eq!(media.len(), 1, "{run:?}");
        assert_eq!(media[0]["alt"], "A");
        let link = &media[0]["blurb"]["content"][0]["content"][1]["marks"][0]["attrs"];
        assert_eq!(link["doc"]["value"], ann, "{}", media[0]["blurb"]);
        // Again: nothing.
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    /// A path in front matter is a file's name as it is: only a Markdown destination is
    /// percent-encoded, so `50%25-off.png` names that file, not `50%-off.png`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_front_matter_path_is_never_percent_decoded(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/50%25-off.png", &png());
        put_bytes(dir.path(), "notes/50%-off.png", &other_png());
        put(dir.path(), "notes/a.md", "---\ncover: 50%25-off.png\n---\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let media = all(&admin, "media").await;
        assert_eq!(media.len(), 1, "{run:?}");
        assert_eq!(media[0]["filename"], "50%25-off.png", "{run:?}");
        assert_eq!(by_slug(&admin, "notes", "a").await["cover"], media[0]["id"]);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_image_is_uploaded_once_across_two_runs_and_two_posts(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/img/a.png", &png());
        put(
            dir.path(),
            "notes/one.md",
            "Hello.\n\n![A cat](img/a.png)\n",
        );
        put(
            dir.path(),
            "notes/two.md",
            "---\ncover: img/a.png\n---\n![](./img/%61.png)\n",
        );

        let run = push(port, &key, dir.path(), &["--dry-run"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let ups: Vec<&str> = (run.lines().into_iter())
            .filter(|l| l.starts_with("+ upload"))
            .collect();
        assert_eq!(ups.len(), 1, "{run:?}");
        let size = format!("{} bytes", png().len());
        assert_eq!(
            ups,
            [format!("+ upload notes/img/a.png → media ({size})")],
            "{run:?}"
        );
        assert_eq!(files(&pool).await, 0, "{run:?}");

        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(files(&pool).await, 1, "{run:?}");
        let media = get(&admin, "/api/media?depth=0").await;
        let id = media["docs"][0]["id"].clone();
        assert_eq!(media["docs"][0]["alt"], "A cat", "{media}");
        let node =
            |id: &Value| json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}});
        assert_eq!(
            first_node(&admin, "one").await,
            json!({"type": "paragraph",
            "content": [{"type": "text", "text": "Hello."}]})
        );
        assert_eq!(
            by_slug(&admin, "notes", "one").await["body"]["content"][1],
            node(&id)
        );
        assert_eq!(first_node(&admin, "two").await, node(&id));
        assert_eq!(by_slug(&admin, "notes", "two").await["cover"], id);

        // The second run finds it by its hash: nothing is written.
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.stdout.contains(&format!(
                "= media/{} (notes/img/a.png)\n",
                id.as_str().unwrap()
            )),
            "{run:?}"
        );
        assert!(!run.stdout.contains("+ upload"), "{run:?}");
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_post_that_fails_uploads_nothing_and_needs_no_upload_rights(pool: PgPool) {
        let (port, admin, _) = images(pool.clone()).await;
        // It may read media, but not upload to it.
        let key = support::key(&admin, &["notes:write", "media:read"]).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/a.png", &png());
        // Two files naming one document: both fail matching.
        put(dir.path(), "notes/a.md", "![](a.png)\n");
        put(dir.path(), "notes/a.json", "{}");
        for dry in [true, false] {
            let args: &[&str] = if dry { &["--dry-run"] } else { &[] };
            let run = push(port, &key, dir.path(), args).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            assert!(run.stderr.contains("✗ notes/a.md: "), "{run:?}");
            assert!(!run.stdout.contains("+ upload"), "{run:?}");
        }
        assert_eq!(files(&pool).await, 0);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_preflight_that_stops_uploads_nothing(pool: PgPool) {
        let (port, admin, _) = images(pool.clone()).await;
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/notes",
                Some(json!({"slug": "a", "body": {"format": "markdown", "value": "Old."}})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        // It may upload to media, but not change notes.
        let key = support::key(&admin, &["media:write", "notes:read:drafts"]).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/a.png", &png());
        put(dir.path(), "notes/a.md", "![](a.png)\n");
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(run.stderr.contains("notes"), "{run:?}");
        assert!(!run.stdout.contains("+ upload"), "{run:?}");
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_upload_the_server_refuses_fails_its_post_and_those_linking_it(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": {"mimeTypes": ["image/png"]},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        support::apply_schema(
            &admin,
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "next", "type": "relationship", "relationTo": "notes"},
                {"name": "body", "type": "richText", "relationTo": ["media"],
                    "upload": {"collections": {"media": {}}}},
            ]}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/a.txt", "not an image at all\n");
        put(dir.path(), "notes/a.md", "![](a.txt)\n");
        put(dir.path(), "notes/b.md", "---\nnext: a\n---\n");
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr
                .contains("✗ notes/a.md: body: line 1: `a.txt`: POST /api/media answered 4"),
            "{run:?}"
        );
        assert!(
            run.stderr
                .contains("✗ notes/b.md: next: `notes/a` wasn't written: its file failed"),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hostile_file_name_is_sent_as_its_name(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        // Quotes and a semicolon go as they are.
        let name = "a\"b; d=\"e\".png";
        put_bytes(dir.path(), &format!("notes/{name}"), &png());
        put(dir.path(), "notes/a.md", "![](<a%22b; d=%22e%22.png>)\n");
        // A line break would end the part's header line: refused before any request.
        let other = fixtures::encoded(&fixtures::gradient(8, 8), ::image::ImageFormat::Png);
        put_bytes(dir.path(), "notes/x\r\nX-Injected: 1.png", &other);
        put(
            dir.path(),
            "notes/x.md",
            "![](<x%0D%0AX-Injected: 1.png>)\n",
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(
                "✗ notes/x.md: body: line 1: `x%0D%0AX-Injected: 1.png`: its name has a control character, which an upload can't carry; rename the file"
            ),
            "{run:?}"
        );
        let media = get(&admin, "/api/media?depth=0").await;
        let docs = media["docs"].as_array().unwrap();
        assert_eq!(docs.len(), 1, "{media}");
        // The whole name arrived, not cut at a quote or `;`: the server keeps it without
        // its quotes, as it keeps any name.
        assert_eq!(docs[0]["filename"], name.replace('"', ""), "{media}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_published_upload_wins_a_hash_tie_over_an_older_draft(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        for schema in [
            json!({"slug": "pics", "upload": true, "versions": {"drafts": true},
                "fields": [{"name": "alt", "type": "text"}]}),
            json!({"slug": "cards", "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": "pics"},
            ]}),
        ] {
            support::apply_schema(&admin, schema).await;
        }
        let bytes = png();
        let mut ids = Vec::new();
        for name in ["old.png", "new.png"] {
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/pics",
                name,
                &bytes,
                json!({}),
            )
            .await;
            ids.push(doc["id"].as_str().unwrap().to_owned());
        }
        let (status, res) = admin
            .send(Method::POST, &format!("/api/pics/{}/publish", ids[1]), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let old = get(&admin, &format!("/api/pics/{}?depth=0&draft=true", ids[0])).await;
        assert!(old["publishedAt"].is_null(), "{old}");

        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "cards/a.png", &bytes);
        put(dir.path(), "cards/x.md", "---\ncover: a.png\n---\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let card = get(&admin, "/api/cards?where[slug][equals]=x&depth=0").await;
        assert_eq!(card["docs"][0]["cover"], ids[1], "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_control_character_name_matched_by_hash_is_never_sent(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let bytes = png();
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "ok.png",
            &bytes,
            json!({}),
        )
        .await;
        let id = doc["id"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/x\r\n.png", &bytes);
        put(dir.path(), "notes/x.md", "![](<x%0D%0A.png>)\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        // The line names the file it found, escaped as every name is.
        let line = format!("= media/{id} (notes/x\\r\\n.png)\n");
        assert!(run.stdout.contains(&line), "{run:?}");
        assert_eq!(first_node(&admin, "x").await["attrs"]["value"], id);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn dot_env_and_git_config_images_fail(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), ".env", "SECRET=1\n");
        put(dir.path(), ".git/config", "[core]\n");
        put(dir.path(), "notes/env.md", "![x](../.env)\n");
        put(dir.path(), "notes/git.md", "![x](../.git/config)\n");
        put(dir.path(), "notes/field.md", "---\ncover: ../.env\n---\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        for (file, at, name) in [
            ("env", "body: line 1", ".env"),
            ("git", "body: line 1", ".git"),
            ("field", "cover", ".env"),
        ] {
            let line = format!(
                "✗ notes/{file}.md: {at}: `{name}` is hidden from content push; images can't come from dot-files or folders"
            );
            assert!(run.stderr.contains(&line), "{line}\n{run:?}");
        }
        assert_eq!(files(&pool).await, 0, "{run:?}");
        assert_eq!(
            get(&admin, "/api/notes?draft=true").await["docs"],
            json!([])
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn climbing_out_fails(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("site");
        put_bytes(root.path(), "secret.png", &png());
        put(&dir, "notes/up.md", "![x](../../secret.png)\n");
        put(&dir, "notes/abs.md", "![x](/etc/hosts)\n");
        put(&dir, "notes/dots.md", "![x](%2e%2e/%2e%2e/secret.png)\n");
        std::os::unix::fs::symlink(root.path().join("secret.png"), dir.join("notes/link.png"))
            .unwrap();
        put(&dir, "notes/link.md", "![x](link.png)\n");
        let run = push(port, &key, &dir, &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        for file in ["up", "abs", "dots"] {
            let line = format!("✗ notes/{file}.md: body: line 1: ");
            let failed = run.stderr.lines().find(|l| l.starts_with(&line));
            assert!(
                failed.is_some_and(|l| l.contains(" is outside ")),
                "{file}: {run:?}"
            );
        }
        assert!(
            run.stderr
                .contains("✗ notes/link.md: body: line 1: link.png is a symlink"),
            "{run:?}"
        );
        assert_eq!(files(&pool).await, 0, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_local_file_link_fails(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "notes/file.pdf", "%PDF-1.4\n");
        put(
            dir.path(),
            "notes/linked.md",
            "See [the file](./file.pdf).\n",
        );
        // A relative link naming no local file is refused as the server refuses it.
        put(dir.path(), "notes/missing.md", "See [x](./missing.pdf).\n");
        put(dir.path(), "notes/other.md", "See [top](#top).\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(
                "✗ notes/linked.md: body: line 1: `./file.pdf`: links to local files aren't uploaded yet; upload it and link media:<id>, or use an upload field"
            ),
            "{run:?}"
        );
        assert!(
            run.stderr.contains(
                "✗ notes/missing.md: body: line 1: `./missing.pdf`: links must start with http://, https://, mailto:, tel:, / or #"
            ),
            "{run:?}"
        );
        assert!(run.stdout.contains("+ create notes/other"), "{run:?}");
        assert_eq!(files(&pool).await, 0, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_identical_media_documents_keep_their_own_posts(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let bytes = png();
        let mut ids = Vec::new();
        for name in ["a.png", "b.png"] {
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                name,
                &bytes,
                json!({}),
            )
            .await;
            ids.push(doc["id"].as_str().unwrap().to_owned());
        }
        let dir = tempfile::tempdir().unwrap();
        for (name, id) in ["a.png", "b.png"].iter().zip(&ids) {
            put_bytes(dir.path(), &format!("media/{name}"), &bytes);
            put(
                dir.path(),
                &format!("media/{name}.json"),
                &json!({ "id": id }).to_string(),
            );
        }
        put(dir.path(), "notes/a.md", "![](../media/a.png)\n");
        put(
            dir.path(),
            "notes/b.md",
            "---\ncover: ../media/b.png\n---\n![](../media/b.png)\n",
        );
        let run = push(port, &key, dir.path(), &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(files(&pool).await, 2, "no upload: {run:?}");
        let node =
            |id: &str| json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}});
        assert_eq!(first_node(&admin, "a").await, node(&ids[0]));
        assert_eq!(first_node(&admin, "b").await, node(&ids[1]));
        assert_eq!(by_slug(&admin, "notes", "b").await["cover"], ids[1]);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_id_matched_upload_with_null_hashes_is_replaced_in_place(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        let bytes = png();
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "a.png",
            &bytes,
            json!({"alt": "A"}),
        )
        .await;
        let id = doc["id"].as_str().unwrap().to_owned();
        let (status, res) = admin
            .send(
                Method::POST,
                "/api/notes",
                Some(json!({"slug": "a", "body": {"format": "markdown",
                    "value": format!("![](media:media/{id})")}})),
            )
            .await;
        assert_eq!(status, 201, "{res}");
        // As a file stored before hashes were kept, before the backfill reached it.
        for sql in [
            "UPDATE files SET sha256 = NULL, stored_sha256 = NULL",
            r#"UPDATE documents SET published = published || '{"sha256": null, "storedSha256": null}'
                WHERE published ? 'sha256'"#,
            r#"UPDATE documents SET draft = draft || '{"sha256": null, "storedSha256": null}'
                WHERE draft ? 'sha256'"#,
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        let note = by_slug(&admin, "notes", "a").await;

        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "media/a.png", &bytes);
        put(
            dir.path(),
            "media/a.png.json",
            &json!({ "id": id }).to_string(),
        );
        put(dir.path(), "notes/a.md", "![](../media/a.png)\n");
        let (docs, ..) = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.stdout
                .contains(&format!("~ replace media/a.png → media/{id} (")),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await.0, docs, "no new document: {run:?}");
        let hash = tachyon_media::sha256_hex(&bytes);
        let media = get(&admin, &format!("/api/media/{id}?depth=0")).await;
        assert_eq!(media["sha256"], hash, "{media}");
        assert_eq!(media["alt"], "A", "{media}");
        assert_eq!(by_slug(&admin, "notes", "a").await, note, "{run:?}");

        // Then it's matched.
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--collection", "notes"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(
            run.stdout
                .contains(&format!("= media/{id} (media/a.png)\n")),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_key_that_cant_read_hashes_stops_before_uploading(pool: PgPool) {
        let (port, admin, _) = images(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [
                {"name": "alt", "type": "text"},
                {"name": "sha256", "type": "text", "access": {"read": {"role": "admin"}}},
            ]}),
        )
        .await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/a.png", &png());
        put(dir.path(), "notes/a.md", "![](a.png)\n");
        put(dir.path(), "notes/b.md", "Text.\n");
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(
            run.stderr.contains(
                "this key can't read the file hashes in media; give it read on media's filename, sha256 and storedSha256, or every push would upload again"
            ),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    /// Push asks which files have a hash by `filename` too: a key that can't read it
    /// stops before uploading, told so.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_key_that_cant_read_filenames_stops_before_uploading(pool: PgPool) {
        let (port, admin, _) = images(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": true, "fields": [
                {"name": "alt", "type": "text"},
                {"name": "filename", "type": "text", "access": {"read": {"role": "admin"}}},
            ]}),
        )
        .await;
        let key = support::user_key(&admin, "editor", &["*:write"]).await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "notes/a.png", &png());
        put(dir.path(), "notes/a.md", "![](a.png)\n");
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(
            run.stderr.contains(
                "this key can't read the file hashes in media; give it read on media's filename, sha256 and storedSha256, or every push would upload again"
            ),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before, "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn several_targets_need_upload_to(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        // `photos` images need a caption, which a local image can't give.
        support::apply_schema(
            &admin,
            json!({"slug": "boards", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText", "relationTo": ["media", "photos"],
                    "upload": {"collections": {"media": {}, "photos": {"fields": [
                        {"name": "caption", "type": "text", "required": true}
                    ]}}}},
            ]}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "boards/a.png", &png());
        put(dir.path(), "boards/x.md", "Intro.\n\n![](a.png)\n");

        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(
                "✗ boards/x.md: body: line 3: `a.png` could go to media or photos; choose one with --upload-to, or put it in that collection's folder"
            ),
            "{run:?}"
        );
        let run = push(port, &key, dir.path(), &["--upload-to", "notes"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_eq!(
            run.stderr,
            "--upload-to notes: there's no upload collection notes this key can see\n"
        );
        let run = push(port, &key, dir.path(), &["--upload-to", "photos"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr
                .contains("✗ boards/x.md: body: line 3: caption: is required"),
            "{run:?}"
        );
        assert_eq!(files(&pool).await, 0, "{run:?}");

        let run = push(port, &key, dir.path(), &["--upload-to", "media"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let media = get(&admin, "/api/media?depth=0").await;
        assert_eq!(media["docs"].as_array().unwrap().len(), 1, "{run:?}");
        let board = by_slug(&admin, "boards", "x").await;
        assert_eq!(
            board["body"]["content"][1]["attrs"],
            json!({"relationTo": "media", "value": media["docs"][0]["id"]})
        );

        // In one target's folder, as pull writes uploads, a file goes there unasked.
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "media/b.png", &png());
        put(dir.path(), "boards/y.md", "![](../media/b.png)\n");
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let board = by_slug(&admin, "boards", "y").await;
        assert_eq!(
            board["body"]["content"][0]["attrs"]["relationTo"], "media",
            "{board}"
        );
        admin.close().await;
    }

    /// Uploads in a field or body taking several collections pull as paths in their own
    /// collection's folder, which push reads back to the same collection.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn uploads_from_several_collections_pull_as_paths(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "boards", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "cover", "type": "upload", "relationTo": ["media", "photos"]},
                {"name": "body", "type": "richText", "relationTo": ["media", "photos"],
                    "upload": {"collections": {"media": {}, "photos": {}}}},
            ]}),
        )
        .await;
        let wide = fixtures::encoded(&fixtures::gradient(8, 16), ::image::ImageFormat::Png);
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "media/a.png", &png());
        put_bytes(dir.path(), "photos/b.png", &wide);
        put(
            dir.path(),
            "boards/z.md",
            "---\ncover: ../photos/b.png\n---\n![](../media/a.png)\n\n![](../photos/b.png)\n",
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let board = by_slug(&admin, "boards", "z").await;
        assert_eq!(board["cover"]["relationTo"], "photos", "{board}");

        let out = tempfile::tempdir().unwrap();
        let run = pull(port, &key, out.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let md = std::fs::read_to_string(out.path().join("boards/z.md")).unwrap();
        assert!(!md.contains("media:"), "{md}");
        assert!(md.contains("../photos/"), "{md}");
        assert!(md.contains("../media/"), "{md}");
        nothing(&pool, port, &key, out.path()).await;
        admin.close().await;
    }

    /// An upload node with fields, a `::media:` directive, names a local file by its path
    /// too: push uploads it and keeps the fields, and pull writes it back as that path.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_media_directive_naming_a_path_pushes_and_pulls_as_one(pool: PgPool) {
        let (port, admin, key) = images(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "boards", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "body", "type": "richText", "relationTo": ["media", "photos"],
                    "upload": {"collections": {
                        "media": {"fields": [{"name": "caption", "type": "text"}]},
                        "photos": {"fields": [{"name": "caption", "type": "text"}]}
                    }}},
            ]}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        put_bytes(dir.path(), "photos/b.png", &png());
        put(
            dir.path(),
            "boards/d.md",
            "Intro.\n\n::media:../photos/b.png{caption=\"The harbour\"}\n",
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let board = by_slug(&admin, "boards", "d").await;
        let node = &board["body"]["content"][1];
        assert_eq!(node["type"], "upload", "{board}");
        assert_eq!(node["attrs"]["relationTo"], "photos", "{board}");
        assert_eq!(node["attrs"]["fields"]["caption"], "The harbour", "{board}");

        let out = tempfile::tempdir().unwrap();
        let run = pull(port, &key, out.path(), &["--markdown", "--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let md = std::fs::read_to_string(out.path().join("boards/d.md")).unwrap();
        assert!(md.contains("::media:../photos/"), "{md}");
        assert!(md.contains("{caption=\"The harbour\"}"), "{md}");
        assert!(!md.contains("media:photos/"), "{md}");
        nothing(&pool, port, &key, out.path()).await;
        admin.close().await;
    }

    /// `media` with drafts, holding an `alt` and a `caption`.
    async fn media_with_drafts(admin: &support::Admin) {
        support::apply_schema(
            admin,
            json!({"slug": "media", "upload": true, "versions": {"drafts": true}, "fields": [
                {"name": "alt", "type": "text"},
                {"name": "caption", "type": "text"},
            ]}),
        )
        .await;
    }

    /// Another PNG than [`png`].
    fn other_png() -> Vec<u8> {
        fixtures::encoded(&fixtures::gradient(8, 4), ::image::ImageFormat::Png)
    }

    /// `c`'s documents, drafts too where it has them.
    async fn all(admin: &support::Admin, c: &str) -> Vec<Value> {
        let at = format!("/api/{c}?depth=0&limit=100");
        let (status, mut res) = admin
            .send(Method::GET, &format!("{at}&draft=true"), None)
            .await;
        // `draft` is refused where there are no drafts.
        if status == 400 {
            res = get(admin, &at).await;
        }
        res["docs"].as_array().unwrap().clone()
    }

    /// The published copy of upload `id` in `media`, if it has one.
    async fn live(admin: &support::Admin, id: &str) -> Option<Value> {
        let (status, res) = admin
            .send(Method::GET, &format!("/api/media/{id}?depth=0"), None)
            .await;
        (status == 200).then_some(res)
    }

    /// Where `line` is in `run`'s stdout.
    fn at_line(run: &Run, line: &str) -> usize {
        let lines = run.lines();
        let found = lines.iter().position(|l| *l == line);
        found.unwrap_or_else(|| panic!("no `{line}`: {run:?}"))
    }

    /// A third PNG.
    fn third_png() -> Vec<u8> {
        fixtures::encoded(&fixtures::gradient(6, 6), ::image::ImageFormat::Png)
    }

    /// `media` with drafts as [`media_with_drafts`] has it, plus `credit`, a link to
    /// `authors`, and `access` as given.
    async fn media_with_credit(admin: &support::Admin, drafts: bool, access: Value) {
        let mut schema = json!({"slug": "media", "upload": true, "access": access, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "credit", "type": "relationship", "relationTo": "authors"},
        ]});
        if drafts {
            schema["versions"] = json!({"drafts": true});
        }
        support::apply_schema(admin, schema).await;
    }

    mod upload_folder {
        use super::*;

        /// A JSON pull with `--files` links its uploads by id: on a server that takes ids,
        /// each new upload keeps its sidecar's id, so the links find it, in one run; the dry
        /// run says the same (spec D5, D7, I5).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_json_files_pull_linking_new_uploads_by_id_moves_in_one_run(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "x.png",
                &png(),
                json!({}),
            )
            .await;
            let id = doc["id"].as_str().unwrap().to_owned();
            let node = json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}});
            let note =
                json!({"slug": "n", "cover": id, "body": {"type": "doc", "content": [node]}});
            let (status, res) = admin.send(Method::POST, "/api/notes", Some(note)).await;
            assert_eq!(status, 201, "{res}");
            let dir = tempfile::tempdir().unwrap();
            let only = ["--files", "--collection", "media", "--collection", "notes"];
            let run = pull(port, &key, dir.path(), &only).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(dir.path().join("notes/n.json").is_file(), "{run:?}");

            let (_scratch, c) = second_db(&pool, "files").await;
            let on = tachyon_api::Options {
                allow_id_on_create: true,
                ..Default::default()
            };
            let (port_c, admin_c) = support::serve_with(c.clone(), on).await;
            for schema in [
                json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
                json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "cover", "type": "upload", "relationTo": "media"},
                    {"name": "body", "type": "richText", "relationTo": ["media"],
                        "upload": {"collections": {"media": {}}}},
                ]}),
            ] {
                support::apply_schema(&admin_c, schema).await;
            }
            let key_c = support::key(&admin_c, &["*:write"]).await;
            let dry = push(port_c, &key_c, dir.path(), &["--dry-run"]).await;
            let real = push(port_c, &key_c, dir.path(), &[]).await;
            assert_eq!((real.code, real.stderr.as_str()), (Some(0), ""), "{real:?}");
            assert_eq!(
                (dry.stdout, dry.stderr),
                (real.stdout.clone(), real.stderr.clone())
            );
            let note = by_slug(&admin_c, "notes", "n").await;
            assert_eq!(note["cover"], id.as_str(), "{note}");
            assert_eq!(
                note["body"],
                by_slug(&admin, "notes", "n").await["body"],
                "{note}"
            );
            let before = writes(&c).await;
            let run = push(port_c, &key_c, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(writes(&c).await, before, "{run:?}");
            admin_c.close().await;
            c.close().await;
            admin.close().await;
        }

        /// A JSON pull's sidecar links by id: on a server that takes ids, the new upload's
        /// link is written once what it names is made, in one run (spec D6, I5).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_linking_by_id_a_new_document_moves_in_one_run(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            media_with_credit(&admin, false, json!({})).await;
            let ann = json!({"name": "Ann", "slug": "ann"});
            let (status, ann) = admin.send(Method::POST, "/api/authors", Some(ann)).await;
            assert_eq!(status, 201, "{ann}");
            let ann = ann["id"].clone();
            assert!(ann.is_string(), "{ann}");
            let credit = json!({"alt": "X", "credit": ann});
            upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "x.png",
                &png(),
                credit,
            )
            .await;
            let dir = tempfile::tempdir().unwrap();
            let only = [
                "--files",
                "--collection",
                "authors",
                "--collection",
                "media",
            ];
            let run = pull(port, &key, dir.path(), &only).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");

            let (_scratch, c) = second_db(&pool, "credit").await;
            let on = tachyon_api::Options {
                allow_id_on_create: true,
                ..Default::default()
            };
            let (port_c, admin_c) = support::serve_with(c.clone(), on).await;
            support::apply_schema(
                &admin_c,
                json!({"slug": "authors", "fields": [
                    {"name": "name", "type": "text"}, {"name": "slug", "type": "slug"},
                ]}),
            )
            .await;
            media_with_credit(&admin_c, false, json!({})).await;
            let key_c = support::key(&admin_c, &["*:write"]).await;
            let run = push(port_c, &key_c, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let media = all(&admin_c, "media").await;
            assert_eq!(media[0]["credit"], ann, "{run:?}");
            let before = writes(&c).await;
            let run = push(port_c, &key_c, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(writes(&c).await, before, "{run:?}");
            admin_c.close().await;
            c.close().await;
            admin.close().await;
        }

        /// A file whose sidecar id isn't here, found by its bytes: the line is named by the
        /// id here already, so it doesn't name it again (spec D5).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_match_by_hash_names_the_id_here_once(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            let doc = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "x.png",
                &png(),
                json!({}),
            )
            .await;
            let id = doc["id"].as_str().unwrap().to_owned();
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            let elsewhere = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f7a";
            put(
                dir.path(),
                "media/x.png.json",
                &format!(r#"{{"id": "{elsewhere}"}}"#),
            );
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(
                run.lines()[..2],
                [
                    format!("~ media/{id}: matched by hash").as_str(),
                    format!("= media/{id} (media/x.png)").as_str()
                ],
                "{run:?}"
            );
            admin.close().await;
        }

        /// A new upload whose sidecar has an id this server won't take says so, as a new
        /// document does (spec D5 step 3).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_new_upload_says_the_server_gave_it_a_new_id(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            let was = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f7b";
            put(
                dir.path(),
                "media/x.png.json",
                &format!(r#"{{"id": "{was}", "alt": "X"}}"#),
            );
            let size = format!("{} bytes", png().len());
            let run = push(port, &key, dir.path(), &["--dry-run"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(
                run.lines()[0],
                format!(
                    "+ upload media/x.png → media ({size}; this server doesn't take ids on create)"
                ),
                "{run:?}"
            );
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_ne!(id, was);
            assert_eq!(
                run.lines()[0],
                format!(
                    "+ upload media/x.png → media ({size}; new id {id}; this server doesn't take ids on create)"
                ),
                "{run:?}"
            );
            admin.close().await;
        }

        /// An upload folder's new file that a note also names by path: the dry run says
        /// its upload, and counts it, as the real run does, whichever the walk reads first.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_dry_run_says_an_upload_a_note_also_names(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            // Read before `media`, as a blog is.
            support::apply_schema(
                &admin,
                json!({"slug": "blog", "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "cover", "type": "upload", "relationTo": "media"},
                ]}),
            )
            .await;
            let key = support::key(&admin, &["*:write"]).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"alt": "x"}"#);
            put(dir.path(), "blog/a.md", "---\ncover: ../media/x.png\n---\n");
            let size = format!("{} bytes", png().len());
            let dry = push(port, &key, dir.path(), &["--dry-run"]).await;
            assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""), "{dry:?}");
            let real = push(port, &key, dir.path(), &[]).await;
            assert_eq!((real.code, real.stderr.as_str()), (Some(0), ""), "{real:?}");
            for run in [&dry, &real] {
                let upload = format!("+ upload media/x.png → media ({size})");
                assert_eq!(run.lines()[0], upload, "{run:?}");
                let last = *run.lines().last().unwrap();
                assert!(last.ends_with("; 1 upload"), "{run:?}");
            }
            admin.close().await;
        }

        /// A new upload folder file whose sidecar sets a field the key can't create is
        /// refused before it's sent, though a post naming it is read first.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_field_the_key_cant_create_is_refused_unsent(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            support::apply_schema(
                &admin,
                json!({"slug": "media", "upload": true, "fields": [
                    {"name": "alt", "type": "text", "access": {"create": {"role": "admin"}}},
                ]}),
            )
            .await;
            support::apply_schema(
                &admin,
                json!({"slug": "blog", "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "cover", "type": "upload", "relationTo": "media"},
                ]}),
            )
            .await;
            let key = support::user_key(&admin, "editor", &["*:write"]).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"alt": "x"}"#);
            put(dir.path(), "blog/a.md", "---\ncover: ../media/x.png\n---\n");
            let before = files(&pool).await;
            // The post naming it fails with it, rather than upload it without its sidecar;
            // the dry run says so too.
            let post = "✗ blog/a.md: cover: `../media/x.png`: `media/x.png` wasn't uploaded: its file failed";
            for extra in [&["--dry-run"][..], &[]] {
                let run = push(port, &key, dir.path(), extra).await;
                assert_eq!(run.code, Some(1), "{run:?}");
                assert!(
                    run.stderr
                        .contains("✗ media/x.png: this key can't create `alt` in media"),
                    "{run:?}"
                );
                assert!(run.stderr.contains(post), "{run:?}");
                assert!(!run.stdout.contains("+ "), "{run:?}");
            }
            assert_eq!(files(&pool).await, before);
            assert!(all(&admin, "media").await.is_empty());
            admin.close().await;
        }

        /// A new image a post names, whose alt text would be set from the post, is
        /// refused before it's sent where the key can't create `alt`, dry run too.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn an_images_alt_the_key_cant_create_is_refused_unsent(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            support::apply_schema(
                &admin,
                json!({"slug": "media", "upload": true, "fields": [
                    {"name": "alt", "type": "text", "access": {"create": {"role": "admin"}}},
                ]}),
            )
            .await;
            let key = support::user_key(&admin, "editor", &["*:write"]).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/a.md", "![A](a.png)\n");
            let before = files(&pool).await;
            for extra in [&["--dry-run"][..], &[]] {
                let run = push(port, &key, dir.path(), extra).await;
                assert_eq!(run.code, Some(1), "{run:?}");
                let why =
                    "✗ notes/a.md: body: line 1: `a.png`: this key can't create `alt` in media";
                assert!(run.stderr.contains(why), "{run:?}");
                assert!(!run.stdout.contains("+ "), "{run:?}");
            }
            assert_eq!(files(&pool).await, before);
            assert!(all(&admin, "media").await.is_empty());
            admin.close().await;
        }

        /// A sidecar's link is written once what it names is (spec D6): after the upload.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_linking_a_new_document_links_it_after_the_upload(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            media_with_credit(&admin, false, json!({})).await;
            let dir = tempfile::tempdir().unwrap();
            put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
            put_bytes(dir.path(), "media/x.png", &png());
            put(
                dir.path(),
                "media/x.png.json",
                r#"{"alt": "X", "credit": "ann"}"#,
            );
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let ann = by_slug(&admin, "authors", "ann").await["id"].clone();
            let media = all(&admin, "media").await;
            assert_eq!((&media[0]["alt"], &media[0]["credit"]), (&json!("X"), &ann));
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }

        /// A new upload whose sidecar links a document is PATCHed after its POST: a key
        /// that can't update there stops before anything is uploaded (spec D13).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_key_that_cant_update_media_uploads_no_file_with_links(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_credit(&admin, false, json!({"update": false})).await;
            let key = support::user_key(&admin, "editor", &["*:write"]).await;
            let ann = json!({"name": "Ann", "slug": "ann"});
            let (status, res) = admin.send(Method::POST, "/api/authors", Some(ann)).await;
            assert_eq!(status, 201, "{res}");
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"credit": "ann"}"#);
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!(run.code, Some(2), "{run:?}");
            let line = "media: this key can't update: its role or the collection's access rules don't let it";
            assert!(run.stderr.contains(line), "{run:?}");
            assert!(!run.stdout.contains("+ upload"), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }

        /// The server sets the file's own fields; a sidecar naming one fails before
        /// anything is sent.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_naming_a_server_set_field_fails(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(
                dir.path(),
                "media/x.png.json",
                r#"{"alt": "X", "filename": "y.png"}"#,
            );
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            let line = "✗ media/x.png: `filename` is set by the server from the file; remove it from media/x.png.json";
            assert!(run.stderr.contains(line), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }

        /// Where the server takes ids on create, a new upload keeps its sidecar's (spec D5
        /// step 3); one taken here fails its file, never uploaded without it.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn an_upload_keeps_its_sidecar_id_where_the_server_takes_ids(pool: PgPool) {
            let options = tachyon_api::Options {
                allow_id_on_create: true,
                ..Default::default()
            };
            let (port, admin) = support::serve_with(pool.clone(), options).await;
            support::apply_schema(
                &admin,
                json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
            )
            .await;
            let key = support::key(&admin, &["*:write"]).await;
            let dir = tempfile::tempdir().unwrap();
            let id = "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f79";
            put_bytes(dir.path(), "media/x.png", &png());
            put(
                dir.path(),
                "media/x.png.json",
                &format!(r#"{{"id": "{id}", "alt": "X"}}"#),
            );
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(all(&admin, "media").await[0]["id"], id, "{run:?}");

            // An id deleted here is taken.
            let gone = upload(
                port,
                &key,
                Method::POST,
                "/api/media",
                "g.png",
                &other_png(),
                json!({}),
            )
            .await;
            let gone = gone["id"].as_str().unwrap().to_owned();
            let (status, res) = admin
                .send(Method::DELETE, &format!("/api/media/{gone}"), None)
                .await;
            assert!((200..300).contains(&status), "{status} {res}");
            put_bytes(dir.path(), "media/z.png", &third_png());
            put(
                dir.path(),
                "media/z.png.json",
                &format!(r#"{{"id": "{gone}"}}"#),
            );
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            let line = "✗ media/z.png: that id is taken here (in use, trashed or deleted); give the file a new id or remove it";
            assert!(run.stderr.contains(line), "{run:?}");
            assert_eq!(writes(&pool).await.0, before.0, "{run:?}");
            admin.close().await;
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn media_card_png_alone_and_dot_slash_card_png_are_one_document(pool: PgPool) {
            let (port, admin, key) = images(pool.clone()).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/card.png", &png());
            put(dir.path(), "media/card.png.json", r#"{"alt": "A card"}"#);

            // Pushed alone, the file is its document, made with its sidecar's fields.
            let size = format!("{} bytes", png().len());
            let run = push(port, &key, dir.path(), &["--dry-run"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(
                run.lines()[0],
                format!("+ upload media/card.png → media ({size})")
            );
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(
                run.lines(),
                [
                    format!("+ upload media/card.png → media ({size})").as_str(),
                    "pushed 1: 1 created, 0 updated, 0 unchanged, 0 failed; 1 upload"
                ],
                "{run:?}"
            );
            let media = all(&admin, "media").await;
            assert_eq!(media.len(), 1, "{media:?}");
            assert_eq!(media[0]["alt"], "A card");
            let id = media[0]["id"].as_str().unwrap().to_owned();

            // A post bringing the same bytes as `./card.png` gets that document.
            put_bytes(dir.path(), "notes/card.png", &png());
            put(dir.path(), "notes/a.md", "![A cat](./card.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(files(&pool).await, 1, "{run:?}");
            assert_eq!(all(&admin, "media").await.len(), 1, "{run:?}");
            let node = json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}});
            assert_eq!(first_node(&admin, "a").await, node, "{run:?}");
            // Its alt text is the sidecar's: a post never changes it.
            assert_eq!(all(&admin, "media").await[0]["alt"], "A card");
            assert!(
                run.lines()
                    .contains(&format!("= media/{id} (media/card.png)").as_str()),
                "{run:?}"
            );

            // Again: nothing.
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");

            // In one run, a new file in media and a post linking it by `../media/two.png`
            // are one upload: the sidecar's alt text, not the post's.
            put_bytes(dir.path(), "media/two.png", &other_png());
            put(dir.path(), "media/two.png.json", r#"{"alt": "Two"}"#);
            put(dir.path(), "notes/b.md", "![Bee](../media/two.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(files(&pool).await, 2, "{run:?}");
            let media = all(&admin, "media").await;
            assert_eq!(media.len(), 2, "{run:?}");
            let two = media.iter().find(|m| m["id"] != id.as_str()).unwrap();
            assert_eq!(two["alt"], "Two", "{run:?}");
            let node =
                json!({"type": "upload", "attrs": {"relationTo": "media", "value": two["id"]}});
            assert_eq!(first_node(&admin, "b").await, node, "{run:?}");

            // Two files with the same new bytes would be one document twice: both fail.
            let same = fixtures::encoded(&fixtures::gradient(4, 4), ::image::ImageFormat::Png);
            put_bytes(dir.path(), "media/x.png", &same);
            put_bytes(dir.path(), "media/y.png", &same);
            put_bytes(dir.path(), "media/z.png", &same);
            // A document with no file in an upload folder fails too.
            put(dir.path(), "media/notes.json", "{}");
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            // One line each, naming the first file, which names the second.
            for (file, other) in [("x", "y"), ("y", "x"), ("z", "x")] {
                let line =
                    format!("✗ media/{file}.png: `media/{other}.png` names the same document");
                assert!(run.stderr.contains(&line), "{line}: {run:?}");
                let mine = format!("✗ media/{file}.png: ");
                assert_eq!(run.stderr.matches(&mine).count(), 1, "{file}: {run:?}");
            }
            let line = "✗ media/notes.json: an upload needs its file; put it beside this";
            assert!(run.stderr.contains(line), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }

        /// A draft-only upload a run made is found by the next (spec D7, carried from 10.2),
        /// and a key that couldn't find it is stopped before it uploads anything.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_second_run_with_drafts_on_media_doesnt_upload_again(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = support::user_key(&admin, "editor", &["*:write"]).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/a.md", "![A cat](a.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let media = all(&admin, "media").await;
            assert!(media[0]["publishedAt"].is_null(), "{media:?}");
            let id = media[0]["id"].as_str().unwrap().to_owned();
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(
                run.lines()
                    .contains(&format!("= media/{id} (notes/a.png)").as_str()),
                "{run:?}"
            );
            assert_eq!(writes(&pool).await, before, "{run:?}");

            // A key that can't read media's drafts wouldn't find a new one.
            support::apply_schema(
                &admin,
                json!({"slug": "media", "upload": true, "versions": {"drafts": true},
                    "access": {"readDrafts": false}, "fields": [{"name": "alt", "type": "text"}]}),
            )
            .await;
            put_bytes(dir.path(), "notes/b.png", &other_png());
            put(dir.path(), "notes/b.md", "![Bee](b.png)\n");
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!(run.code, Some(2), "{run:?}");
            assert!(
                run.stderr.contains(
                    "media: this key can't read drafts; give it media:read:drafts (or *:read:drafts)"
                ),
                "{run:?}"
            );
            assert!(!run.stdout.contains("+ upload"), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }
    }

    mod publish_image {
        use super::*;

        /// An image a post links, with a sidecar this run doesn't push: the sidecar's
        /// fields aren't the run's to publish unless the draft holds them (spec P2).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_beside_an_image_doesnt_publish_an_editors_draft(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"caption": "Ours"}"#);
            put(dir.path(), "notes/a.md", "![A cat](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let caption = |c: &str| Some(json!({"caption": c}));
            let at = format!("/api/media/{id}");
            let (status, res) = admin.send(Method::PATCH, &at, caption("An editor's")).await;
            assert_eq!(status, 200, "{res}");

            let run = push(
                port,
                &key,
                dir.path(),
                &["--collection", "notes", "--publish"],
            )
            .await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(
                run.stderr,
                format!(
                    "! media/{id}: not published; the draft and your files differ on caption\n\
                     ! notes/a: not published; its image media/{id} isn't published\n"
                ),
                "{run:?}"
            );
            assert!(live(&admin, &id).await.is_none());

            // The draft holds the sidecar's again: both go live.
            let (status, res) = admin.send(Method::PATCH, &at, caption("Ours")).await;
            assert_eq!(status, 200, "{res}");
            let run = push(
                port,
                &key,
                dir.path(),
                &["--collection", "notes", "--publish"],
            )
            .await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(
                at_line(&run, &format!("^ publish media/{id}"))
                    < at_line(&run, "^ publish notes/a")
            );
            assert_eq!(live(&admin, &id).await.unwrap()["caption"], "Ours");
            admin.close().await;
        }

        /// A draft linking an upload by plain id is refused while that upload is a draft. A
        /// note whose `_published` is what's live links the upload by its path: it's never
        /// published itself, so no gate publishes its image, and the run's last upload pass
        /// does. The draft then gets its single publish again and goes live, as the dry run
        /// forecasts (spec D5).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_draft_linking_an_upload_by_id_goes_live_after_it(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            support::apply_schema(
                &admin,
                json!({"slug": "posters", "versions": {"drafts": true}, "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "pick", "type": "relationship", "relationTo": "media"},
                ]}),
            )
            .await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put(dir.path(), "notes/n.md", "---\n---\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            std::fs::remove_file(dir.path().join("notes/n.md")).unwrap();
            put_bytes(dir.path(), "img/x.png", &png());
            let note = json!({"cover": "../img/x.png", "_published": {"slug": "n"}});
            put(dir.path(), "notes/n.json", &note.to_string());
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(live(&admin, &id).await.is_none());

            put(
                dir.path(),
                "posters/p.md",
                &format!("---\npick: {id}\n---\n"),
            );
            let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(
                at_line(&run, &format!("^ publish media/{id}"))
                    < at_line(&run, "^ publish posters/p"),
                "{run:?}"
            );
            // The dry run leaves links to uploads to the real run, so it forecasts the
            // draft before its upload: the same lines, sorted.
            let mut forecast: Vec<String> = (dry.stdout.lines())
                .map(|l| l.replace(" (forecast)", ""))
                .collect();
            forecast.sort();
            let mut lines = run.lines();
            lines.sort();
            assert_eq!(
                (forecast, dry.stderr.as_str()),
                (lines.iter().map(|l| l.to_string()).collect(), ""),
                "{dry:?}{run:?}"
            );
            let (status, res) = admin.send(Method::GET, "/api/posters?depth=0", None).await;
            assert_eq!(status, 200, "{res}");
            assert_eq!(res["docs"][0]["pick"], json!(id), "{res}");
            admin.close().await;
        }

        /// After a pull, a sidecar holds an editor's unpublished draft and, as `_published`,
        /// what's live: pushing only the posts never publishes the image on its say-so,
        /// focal point included (spec P2). The post goes live: its image has a live copy.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_pulled_sidecar_doesnt_publish_an_editors_draft(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"caption": "Ours"}"#);
            put(dir.path(), "notes/a.md", "![A cat](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let was = live(&admin, &id).await.unwrap();
            assert_eq!(was["caption"], "Ours");
            let edit = json!({"caption": "An editor's unfinished", "focalX": 10, "focalY": 90});
            let at = format!("/api/media/{id}");
            let (status, res) = admin.send(Method::PATCH, &at, Some(edit)).await;
            assert_eq!(status, 200, "{res}");
            assert_eq!(live(&admin, &id).await.unwrap()["caption"], "Ours");

            let pulled = tempfile::tempdir().unwrap();
            let run = pull(port, &key, pulled.path(), &["--markdown", "--files"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let side = std::fs::read_to_string(pulled.path().join("media/x.png.json")).unwrap();
            assert!(side.contains("\"_published\""), "{side}");
            for flags in [&["--dry-run", "--publish"][..], &["--publish"]] {
                let mut args = vec!["--collection", "notes"];
                args.extend(flags);
                let run = push(port, &key, pulled.path(), &args).await;
                assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
                assert!(!run.stdout.contains("^ publish media/"), "{run:?}");
            }
            let now = live(&admin, &id).await.unwrap();
            for k in ["caption", "focalX", "focalY", "updatedAt"] {
                assert_eq!(now[k], was[k], "{k}");
            }
            admin.close().await;
        }

        /// A sidecar saying `_status: draft` keeps its image a draft when only the posts
        /// linking it are pushed, as it does pushed whole; a post is held only while the
        /// image has no live copy.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_saying_draft_keeps_its_image_a_draft(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"caption": "Ours"}"#);
            put(dir.path(), "notes/a.md", "![A cat](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            put(
                dir.path(),
                "media/x.png.json",
                r#"{"_status": "draft", "caption": "Ours"}"#,
            );
            let draft = format!("! media/{id}: not published; its file says `_status: draft`\n");
            let held = format!("! notes/a: not published; its image media/{id} isn't published\n");
            let args = ["--collection", "notes", "--publish"];
            let run = push(port, &key, dir.path(), &args).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(run.stderr, format!("{draft}{held}"), "{run:?}");
            assert!(live(&admin, &id).await.is_none());

            // With a live copy, the post goes live; the image's draft still doesn't.
            let (status, res) = admin
                .send(Method::POST, &format!("/api/media/{id}/publish"), None)
                .await;
            assert_eq!(status, 200, "{res}");
            let at = format!("/api/media/{id}");
            let edit = Some(json!({"caption": "Ours, edited"}));
            let (status, res) = admin.send(Method::PATCH, &at, edit).await;
            assert_eq!(status, 200, "{res}");
            put(
                dir.path(),
                "media/x.png.json",
                r#"{"_status": "draft", "caption": "Ours, edited"}"#,
            );
            let run = push(port, &key, dir.path(), &args).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(run.stderr, draft, "{run:?}");
            assert!(run.lines().contains(&"^ publish notes/a"), "{run:?}");
            assert_eq!(live(&admin, &id).await.unwrap()["caption"], "Ours");
            admin.close().await;
        }

        /// A hand-written sidecar is compared as the server stores it: a link by slug,
        /// rich text as Markdown and `3.0` for `3` aren't an editor's edits.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_hand_written_sidecar_is_compared_as_stored(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            support::apply_schema(
                &admin,
                json!({"slug": "media", "upload": true, "versions": {"drafts": true}, "fields": [
                    {"name": "alt", "type": "text"},
                    {"name": "credit", "type": "relationship", "relationTo": "authors"},
                    {"name": "rating", "type": "number"},
                    {"name": "blurb", "type": "richText", "relationTo": ["authors"]},
                ]}),
            )
            .await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            let ann = Some(json!({"name": "Ann", "slug": "ann"}));
            let (status, res) = admin.send(Method::POST, "/api/authors", ann).await;
            assert_eq!(status, 201, "{res}");
            put_bytes(dir.path(), "media/x.png", &png());
            let side = |rating: &str| {
                format!(
                    r#"{{"credit": "ann", "rating": {rating},
                    "blurb": {{"format": "markdown", "value": "By [Ann](doc:authors/ann)."}}}}"#
                )
            };
            put(dir.path(), "media/x.png.json", &side("3"));
            put(dir.path(), "notes/a.md", "![A cat](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            put(dir.path(), "media/x.png.json", &side("3.0"));
            // Ann isn't in the run: her slug is looked up, never pushed.
            for args in [
                &["--collection", "notes", "--publish", "--dry-run"][..],
                &["--collection", "notes", "--publish"],
            ] {
                let run = push(port, &key, dir.path(), args).await;
                assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
                let how = if args.len() == 4 { " (forecast)" } else { "" };
                assert!(
                    at_line(&run, &format!("^ publish media/{id}{how}"))
                        < at_line(&run, &format!("^ publish notes/a{how}")),
                    "{run:?}"
                );
            }
            assert_eq!(live(&admin, &id).await.unwrap()["rating"], 3);
            admin.close().await;
        }

        /// A sidecar the run doesn't push, linking by slug a document the run creates: a
        /// dry run forecasts what the real run does, not a failed lookup.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_sidecar_link_to_a_new_document_is_forecast_as_pushed(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_links(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"alt": "A"}"#);
            put(dir.path(), "notes/a.md", "![A cat](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
            put(
                dir.path(),
                "media/x.png.json",
                r#"{"alt": "A", "credit": "ann",
                    "blurb": {"format": "markdown", "value": "By [Ann](doc:authors/ann)."}}"#,
            );
            let args = [
                "--collection",
                "authors",
                "--collection",
                "notes",
                "--publish",
            ];
            let dry = push(
                port,
                &key,
                dir.path(),
                &[&args[..], &["--dry-run"]].concat(),
            )
            .await;
            let real = push(port, &key, dir.path(), &args).await;
            assert_eq!(real.code, Some(0), "{real:?}");
            assert_eq!(
                (dry.code, &dry.stderr),
                (real.code, &real.stderr),
                "{dry:?}\n{real:?}"
            );
            let held = format!(
                "! media/{id}: not published; the draft and your files differ on blurb, credit\n\
                 ! notes/a: not published; its image media/{id} isn't published\n"
            );
            assert_eq!(real.stderr, held, "{real:?}");
            admin.close().await;
        }

        /// A new upload folder file waiting for a document its sidecar links isn't live
        /// when a post linking it is published: the dry run holds the post as the real
        /// run does.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_post_held_for_a_waiting_upload_is_forecast_held(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_links(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
            put_bytes(dir.path(), "media/ann.png", &png());
            put(dir.path(), "media/ann.png.json", r#"{"credit": "ann"}"#);
            put(dir.path(), "notes/nann.md", "![Ann](../media/ann.png)\n");
            let dry = push(port, &key, dir.path(), &["--publish", "--dry-run"]).await;
            let real = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(real.code, Some(0), "{real:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let held = |image: &str| {
                format!("! notes/nann: not published; its image {image} isn't published\n")
            };
            assert_eq!(real.stderr, held(&format!("media/{id}")), "{real:?}");
            assert_eq!(
                (dry.code, dry.stderr.as_str()),
                (Some(0), held("media/ann.png").as_str()),
                "{dry:?}"
            );
            assert!(!dry.stdout.contains("^ publish notes/nann"), "{dry:?}");
            admin.close().await;
        }

        /// Two paths to one new image: whichever post publishes first, the upload is this
        /// run's, so it's published outright (spec D13).
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn two_paths_to_one_new_image_publish_it_as_created(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            support::apply_schema(
                &admin,
                json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "body", "type": "richText", "relationTo": ["authors", "media"],
                        "upload": {"collections": {"media": {}}}},
                ]}),
            )
            .await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put(dir.path(), "authors/ann.md", "---\nname: Ann\n---\n");
            // `a` waits a round for Ann; `b`, holding the same bytes, doesn't.
            put_bytes(dir.path(), "pages/a.png", &png());
            put_bytes(dir.path(), "pages/b.png", &png());
            put(
                dir.path(),
                "pages/a.md",
                "![A](a.png)\n\nBy [Ann](doc:authors/ann).\n",
            );
            put(dir.path(), "pages/b.md", "![B](b.png)\n");
            // Forecast first: the two paths are one new upload there too.
            let run = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(
                at_line(&run, "^ publish pages/a.png (forecast)")
                    < at_line(&run, "^ publish pages/b (forecast)"),
                "{run:?}"
            );
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(
                at_line(&run, &format!("^ publish media/{id}"))
                    < at_line(&run, "^ publish pages/b")
            );
            assert_eq!(live(&admin, &id).await.unwrap()["alt"], "A");
            admin.close().await;
        }

        /// Only the files this run wrote give an image its alt text for publishing (spec
        /// P2): a post that failed doesn't, so an alt only it gave holds the image back.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_failed_posts_alt_text_isnt_published(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            support::apply_schema(
                &admin,
                json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                    {"name": "slug", "type": "slug"},
                    {"name": "title", "type": "text", "maxLength": 5},
                    {"name": "body", "type": "richText", "relationTo": ["media"],
                        "upload": {"collections": {"media": {}}}},
                ]}),
            )
            .await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/b.md", "![B](a.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            // `b` now fails at the server, before `a` is written and published.
            put(
                dir.path(),
                "notes/b.md",
                "---\ntitle: far too long\n---\n![B](a.png)\n",
            );
            put(dir.path(), "notes/a.md", "![A](a.png)\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(run.code, Some(1), "{run:?}");
            assert!(run.stderr.contains("✗ notes/b.md: "), "{run:?}");
            for line in [
                format!("! media/{id}: not published; the draft and your files differ on alt"),
                format!("! notes/a: not published; its image media/{id} isn't published"),
            ] {
                assert!(run.stderr.contains(&line), "{line}: {run:?}");
            }
            assert!(live(&admin, &id).await.is_none(), "{run:?}");
            admin.close().await;
        }

        /// The lines of `run` but its summary, a dry run's ` (forecast)` taken off.
        fn said(run: &Run) -> Vec<String> {
            let lines = run.lines();
            let (_, rest) = lines.split_last().unwrap();
            rest.iter().map(|l| l.replace(" (forecast)", "")).collect()
        }

        /// An image a post links, found by its sidecar's id with other bytes here: a dry
        /// run forecasts what the run then does.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_dry_run_forecasts_a_linked_image_it_would_replace(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/x.png", &png());
            put(dir.path(), "media/x.png.json", r#"{"alt": "X"}"#);
            put(dir.path(), "notes/a.md", "![X](../media/x.png)\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            put(
                dir.path(),
                "media/x.png.json",
                &format!(r#"{{"id": "{id}", "alt": "X"}}"#),
            );
            put_bytes(dir.path(), "media/x.png", &other_png());
            let args = ["--collection", "notes", "--publish"];
            let dry = push(
                port,
                &key,
                dir.path(),
                &[&args[..], &["--dry-run"]].concat(),
            )
            .await;
            assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""), "{dry:?}");
            let run = push(port, &key, dir.path(), &args).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            at_line(&run, &format!("^ publish media/{id}"));
            assert_eq!(said(&dry), said(&run), "{dry:?}\n{run:?}");
            admin.close().await;
        }

        /// A photo the server strips: its local copy is the live one, the draft holds an
        /// editor's file. The forecast agrees with the run that puts the photo back.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_dry_run_and_the_run_agree_on_a_stripped_photo_put_back(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let jpeg = fixtures::with_exif(
                fixtures::encoded(&fixtures::gradient(8, 8), ::image::ImageFormat::Jpeg),
                fixtures::exif(Some(6), true),
            );
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/shot.jpg", &jpeg);
            put(dir.path(), "media/shot.jpg.json", r#"{"alt": "S"}"#);
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let doc = live(
                &admin,
                all(&admin, "media").await[0]["id"].as_str().unwrap(),
            )
            .await;
            let doc = doc.unwrap();
            assert_ne!(doc["sha256"], doc["storedSha256"], "{doc}");
            let id = doc["id"].as_str().unwrap().to_owned();
            let at = format!("/api/media/{id}");
            upload(
                port,
                &key,
                Method::PATCH,
                &at,
                "other.png",
                &other_png(),
                json!({}),
            )
            .await;
            put(
                dir.path(),
                "media/shot.jpg.json",
                &format!(r#"{{"id": "{id}", "alt": "S"}}"#),
            );
            let dry = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
            assert_eq!((dry.code, dry.stderr.as_str()), (Some(0), ""), "{dry:?}");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(said(&dry), said(&run), "{dry:?}\n{run:?}");
            admin.close().await;
        }

        /// A dry run judges a file it would replace by the local bytes, as the run will.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_dry_run_forecasts_a_replaced_file_as_the_run_publishes_it(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/card.png", &png());
            put(dir.path(), "media/card.png.json", r#"{"alt": "A card"}"#);
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            put(
                dir.path(),
                "media/card.png.json",
                &format!(r#"{{"id": "{id}", "alt": "A card"}}"#),
            );
            put_bytes(dir.path(), "media/card.png", &other_png());
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            at_line(&run, &format!("^ publish media/{id} (forecast)"));
            assert_eq!(writes(&pool).await, before, "{run:?}");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            at_line(&run, &format!("^ publish media/{id}"));
            admin.close().await;
        }

        /// `![](a.png)` gives no alt text: an editor who emptied the draft's isn't the post's
        /// to publish.
        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn an_image_without_alt_text_doesnt_publish_an_emptied_alt(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/a.md", "![A cat](a.png)\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let at = format!("/api/media/{id}");
            let (status, res) = admin
                .send(Method::PATCH, &at, Some(json!({"alt": ""})))
                .await;
            assert_eq!(status, 200, "{res}");
            put(dir.path(), "notes/a.md", "![](a.png)\n");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            let line =
                format!("! media/{id}: not published; the draft and your files differ on alt");
            assert!(run.stderr.contains(&line), "{run:?}");
            assert_eq!(live(&admin, &id).await.unwrap()["alt"], "A cat");
            admin.close().await;
        }

        async fn publisher(admin: &support::Admin) -> String {
            support::user_key(admin, "editor", &["*:write", "*:publish"]).await
        }

        /// The published copy of the note `slug`, if it has one.
        async fn live_note(admin: &support::Admin, slug: &str) -> Option<Value> {
            let res = get(
                admin,
                &format!("/api/notes?where[slug][equals]={slug}&depth=0"),
            )
            .await;
            res["docs"].as_array().unwrap().first().cloned()
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn image_and_post_publish_image_first(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/a.md", "![A cat](a.png)\n");
            // Drafts only: the image and the post.
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let a = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(live(&admin, &a).await.is_none());

            // With `--publish`: the image this run matched, its alt text the post's, then the
            // post; and a new image, then its post.
            put_bytes(dir.path(), "notes/c.png", &other_png());
            put(dir.path(), "notes/c.md", "![Sea](c.png)\n");
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &["--dry-run", "--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let forecast = |s: &str| format!("^ publish {s} (forecast)");
            assert!(
                at_line(&run, &forecast(&format!("media/{a}")))
                    < at_line(&run, &forecast("notes/a")),
                "{run:?}"
            );
            assert!(
                at_line(&run, &forecast("notes/c.png")) < at_line(&run, &forecast("notes/c")),
                "{run:?}"
            );
            assert_eq!(writes(&pool).await, before, "{run:?}");
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let c = all(&admin, "media").await;
            let c = c.iter().find(|m| m["id"] != a.as_str()).unwrap()["id"].clone();
            let c = c.as_str().unwrap();
            assert!(
                at_line(&run, &format!("^ publish media/{a}")) < at_line(&run, "^ publish notes/a"),
                "{run:?}"
            );
            assert!(
                at_line(&run, &format!("^ publish media/{c}")) < at_line(&run, "^ publish notes/c"),
                "{run:?}"
            );
            assert_eq!(live(&admin, &a).await.unwrap()["alt"], "A cat");
            assert_eq!(live(&admin, c).await.unwrap()["alt"], "Sea");
            for slug in ["a", "c"] {
                assert!(live_note(&admin, slug).await.is_some(), "{slug}: {run:?}");
            }

            // Again: nothing to publish, nothing written.
            let before = writes(&pool).await;
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert!(!run.stdout.contains("^ "), "{run:?}");
            assert_eq!(writes(&pool).await, before, "{run:?}");
            admin.close().await;
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn an_editors_changed_alt_blocks_image_and_post(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "notes/a.png", &png());
            put(dir.path(), "notes/a.md", "![A cat](a.png)\n");
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let (status, res) = admin
                .send(
                    Method::PATCH,
                    &format!("/api/media/{id}"),
                    Some(json!({"alt": "An editor's cat"})),
                )
                .await;
            assert_eq!(status, 200, "{res}");

            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert_eq!(
                run.stderr,
                format!(
                    "! media/{id}: not published; the draft and your files differ on alt\n\
                     ! notes/a: not published; its image media/{id} isn't published\n"
                ),
                "{run:?}"
            );
            assert!(!run.stdout.contains("^ "), "{run:?}");
            assert!(live(&admin, &id).await.is_none());
            assert!(live_note(&admin, "a").await.is_none());
            admin.close().await;
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn an_upload_drafted_by_one_run_publishes_with_only_its_sidecar_alt(pool: PgPool) {
            let (port, admin, _) = images(pool.clone()).await;
            media_with_drafts(&admin).await;
            let key = publisher(&admin).await;
            let dir = tempfile::tempdir().unwrap();
            put_bytes(dir.path(), "media/card.png", &png());
            put(dir.path(), "media/card.png.json", r#"{"alt": "A card"}"#);
            let run = push(port, &key, dir.path(), &[]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            let id = all(&admin, "media").await[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(live(&admin, &id).await.is_none());

            // The server set its file's fields; the sidecar names only `alt`. Those bytes are
            // the file's, so they go live with it.
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
            assert_eq!(
                run.lines(),
                [
                    format!("= media/{id} (media/card.png)").as_str(),
                    &format!("^ publish media/{id}"),
                    "pushed 1: 0 created, 0 updated, 1 unchanged, 0 failed; 1 published"
                ],
                "{run:?}"
            );
            let copy = live(&admin, &id).await.unwrap();
            assert_eq!(copy["alt"], "A card");
            assert_eq!(copy["filename"], "card.png");

            // An editor's caption isn't the sidecar's to publish.
            let (status, res) = admin
                .send(
                    Method::PATCH,
                    &format!("/api/media/{id}"),
                    Some(json!({"caption": "An editor's"})),
                )
                .await;
            assert_eq!(status, 200, "{res}");
            put(
                dir.path(),
                "media/card.png.json",
                r#"{"alt": "A new card"}"#,
            );
            let run = push(port, &key, dir.path(), &["--publish"]).await;
            assert_eq!(run.code, Some(0), "{run:?}");
            assert!(
                run.lines()
                    .contains(&format!("~ update media/{id}: alt").as_str()),
                "{run:?}"
            );
            assert_eq!(
                run.stderr,
                format!(
                    "! media/{id}: not published; the draft and your files differ on caption\n"
                ),
                "{run:?}"
            );
            assert_eq!(live(&admin, &id).await.unwrap()["alt"], "A card");
            admin.close().await;
        }
    }
}

/// `pull --files` against a server whose uploads live in a real S3-compatible bucket.
mod bucket {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use pull_files::upload;
    use tachyon_media::fixtures;
    use tachyon_media::storage::{Adapter, SignedDownloads, StorageConfig, Storages};

    /// The file route answers with a 302 to a signed bucket link, and pull follows it to
    /// the bytes that were uploaded. CI's storage job runs RustFS for it:
    /// `TACHYON_TEST_S3_ENDPOINT=http://127.0.0.1:9000`, a bucket named by
    /// `TACHYON_TEST_S3_BUCKET` (default `tachyon`), credentials in
    /// `TACHYON_STORAGE__S3TEST__ACCESS_KEY_ID` and `..._SECRET_ACCESS_KEY`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    #[ignore = "needs TACHYON_TEST_S3_ENDPOINT (an S3-compatible store)"]
    async fn pull_files_follows_a_signed_bucket_link(pool: PgPool) {
        let endpoint = std::env::var("TACHYON_TEST_S3_ENDPOINT").expect("TACHYON_TEST_S3_ENDPOINT");
        let config = StorageConfig {
            adapter: Adapter::S3 {
                bucket: std::env::var("TACHYON_TEST_S3_BUCKET")
                    .unwrap_or_else(|_| "tachyon".into()),
                endpoint: Some(endpoint),
                region: Some("us-east-1".into()),
            },
            // Its own corner of the bucket, so runs never meet.
            prefix: Some(format!("pull-{}", uuid::Uuid::now_v7())),
            signed_downloads: SignedDownloads::On {
                mime_types: Vec::new(),
                expires_in: Duration::from_secs(300),
            },
            ..StorageConfig::local("unused")
        };
        let storages = Storages::open(&BTreeMap::from([("s3test".to_owned(), config)])).unwrap();
        let options = tachyon_api::Options {
            uploads: tachyon_api::UploadsConfig {
                storages: Arc::new(storages),
                ..Default::default()
            },
            ..Default::default()
        };
        let (port, admin) = support::serve_with(pool.clone(), options).await;
        support::apply_schema(
            &admin,
            json!({"slug": "media", "upload": {"storage": "s3test"},
                "fields": [{"name": "alt", "type": "text"}]}),
        )
        .await;
        let key = support::key(&admin, &["*:write"]).await;
        let png = fixtures::encoded(&fixtures::gradient(16, 8), ::image::ImageFormat::Png);
        let doc = upload(
            port,
            &key,
            Method::POST,
            "/api/media",
            "a.png",
            &png,
            json!({"alt": "A"}),
        )
        .await;
        let filename = doc["filename"].as_str().unwrap().to_owned();

        // The server answers with the bucket's link, not the bytes.
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let res = http
            .get(format!("http://127.0.0.1:{port}/api/media/file/{filename}"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 302, "{res:?}");

        let dir = tempfile::tempdir().unwrap();
        let run = pull(port, &key, dir.path(), &["--files"]).await;
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""), "{run:?}");
        let pulled = std::fs::read(dir.path().join("media").join(&filename)).unwrap();
        // What pull wrote is what the bucket holds, fetched through the same link.
        let follows = reqwest::Client::builder().no_proxy().build().unwrap();
        let held = follows
            .get(format!("http://127.0.0.1:{port}/api/media/file/{filename}"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert!(!held.is_empty(), "{run:?}");
        assert_eq!(pulled, held.to_vec(), "{run:?}");
        admin.close().await;
    }
}

/// #390's flags: `content push --match-field --mode`, `content pull --where --fields --sort
/// --limit`.
mod match_and_filter {
    use super::*;

    /// `site`, plus `products`: a unique `sku` and a `colour` that isn't unique, holding
    /// one product, `old-name` with sku A1; its id.
    async fn products(pool: PgPool) -> (u16, support::Admin, String, String) {
        let (port, admin, key) = site(pool).await;
        support::apply_schema(
            &admin,
            json!({"slug": "products", "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug"},
                {"name": "sku", "type": "text", "unique": true},
                {"name": "colour", "type": "text"},
            ]}),
        )
        .await;
        let body = json!({"title": "Old", "slug": "old-name", "sku": "A1", "colour": "red"});
        let (status, res) = admin.send(Method::POST, "/api/products", Some(body)).await;
        assert_eq!(status, 201, "{res}");
        (port, admin, key, res["id"].as_str().unwrap().to_owned())
    }

    async fn all_products(admin: &support::Admin) -> Vec<Value> {
        let res = get(admin, "/api/products?depth=0&sort=title").await;
        res["docs"].as_array().unwrap().clone()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn push_matches_on_a_unique_field(pool: PgPool) {
        let (port, admin, key, old) = products(pool).await;
        let dir = tempfile::tempdir().unwrap();
        // Named by another slug: only the sku can find the product.
        put(
            dir.path(),
            "products/renamed.json",
            r#"{"sku": "A1", "title": "New"}"#,
        );
        put(
            dir.path(),
            "products/fresh.json",
            r#"{"sku": "B2", "title": "Fresh"}"#,
        );
        put(dir.path(), "products/bare.json", r#"{"title": "Bare"}"#);
        let run = push(port, &key, dir.path(), &["--match-field", "sku"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr
                .contains("✗ products/bare.json: the file has no sku to match by"),
            "{run:?}"
        );
        assert_eq!(
            run.lines().last(),
            Some(&"pushed 3: 1 created, 1 updated, 0 unchanged, 1 failed"),
            "{run:?}"
        );
        let docs = all_products(&admin).await;
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert_eq!(
            (docs[1]["id"].as_str(), &docs[1]["title"]),
            (Some(old.as_str()), &json!("New"))
        );
        assert_eq!(docs[1]["sku"], "A1");
        // What the file leaves out stays, the slug too: the file's name didn't find it.
        assert_eq!(docs[1]["colour"], "red");
        assert_eq!(docs[1]["slug"], "old-name", "{docs:?}");
        assert_eq!(
            (&docs[0]["title"], &docs[0]["sku"]),
            (&json!("Fresh"), &json!("B2"))
        );

        // Pushed again, matched by sku, nothing changes.
        std::fs::remove_file(dir.path().join("products/bare.json")).unwrap();
        let again = push(port, &key, dir.path(), &["--match-field", "sku"]).await;
        assert_eq!(again.code, Some(0), "{again:?}");
        assert_eq!(
            again.lines().last(),
            Some(&"pushed 2: 0 created, 0 updated, 2 unchanged, 0 failed"),
            "{again:?}"
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn push_refuses_a_non_unique_match_field(pool: PgPool) {
        let (port, admin, key, _) = products(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "products/old-name.json",
            r#"{"sku": "A1", "colour": "blue"}"#,
        );
        let before = writes(&pool).await;
        for (field, why) in [
            (
                "colour",
                "--match-field colour: colour isn't a unique field of products; match on a field the schema marks unique, such as sku",
            ),
            (
                "weight",
                "--match-field weight: products has no field weight; match on a field the schema marks unique, such as sku",
            ),
        ] {
            let run = push(port, &key, dir.path(), &["--match-field", field]).await;
            assert_eq!(run.code, Some(2), "{run:?}");
            assert_eq!(run.stderr, format!("{why}\n"), "{run:?}");
            assert!(run.stdout.is_empty(), "{run:?}");
        }
        // `authors` has no sku: naming the folder of a collection without it is refused too.
        put(dir.path(), "authors/ann.json", r#"{"name": "Ann"}"#);
        let run = push(port, &key, dir.path(), &["--match-field", "sku"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(
            run.stderr
                .starts_with("--match-field sku: authors has no field sku;"),
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn push_mode_update_skips_new_files_with_a_line(pool: PgPool) {
        let (port, admin, key, old) = products(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "products/old-name.json",
            r#"{"title": "Changed"}"#,
        );
        put(dir.path(), "products/new-one.json", r#"{"title": "New"}"#);
        let run = push(port, &key, dir.path(), &["--mode", "update"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! products/new-one.json: skipped; it's not here, and --mode update only changes what is\n",
            "{run:?}"
        );
        assert_eq!(
            run.lines().last(),
            Some(&"pushed 1: 0 created, 1 updated, 0 unchanged, 0 failed; 1 skipped"),
            "{run:?}"
        );
        let docs = all_products(&admin).await;
        assert_eq!(docs.len(), 1, "{docs:?}");
        assert_eq!(
            (docs[0]["id"].as_str(), &docs[0]["title"]),
            (Some(old.as_str()), &json!("Changed"))
        );

        // `create` is the other way round: what's here already is left as it is.
        put(
            dir.path(),
            "products/old-name.json",
            r#"{"title": "Again"}"#,
        );
        let run = push(port, &key, dir.path(), &["--mode", "create"]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! products/old-name.json: skipped; it's here already, and --mode create only makes what isn't\n",
            "{run:?}"
        );
        let docs = all_products(&admin).await;
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert_eq!(docs[0]["title"], "Changed", "{docs:?}");
        assert_eq!(docs[1]["title"], "New", "{docs:?}");

        // A typo in the mode stops the run before anything is read.
        let run = push(port, &key, dir.path(), &["--mode", "upsertt"]).await;
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(run.stderr.contains("upsertt"), "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn push_without_flags_still_matches_by_slug(pool: PgPool) {
        let (port, admin, key, old) = products(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        // Another sku, the same slug: without --match-field the slug decides.
        put(
            dir.path(),
            "products/old-name.json",
            r#"{"sku": "Z9", "title": "Same doc"}"#,
        );
        let run = push(port, &key, dir.path(), &[]).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.lines().last(),
            Some(&"pushed 1: 0 created, 1 updated, 0 unchanged, 0 failed"),
            "{run:?}"
        );
        let docs = all_products(&admin).await;
        assert_eq!(docs.len(), 1, "{docs:?}");
        assert_eq!(
            (docs[0]["id"].as_str(), &docs[0]["sku"]),
            (Some(old.as_str()), &json!("Z9"))
        );
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pull_filters_sorts_and_limits(pool: PgPool) {
        use super::pull_json::{files, read, seeded};
        let (port, admin, key, [con, _]) = seeded(pool).await;
        let dir = tempfile::tempdir().unwrap();
        // A file of a document the filter leaves out: not a leftover, so no `?` line.
        let stray = "posts/stray.json";
        put(
            dir.path(),
            stray,
            r#"{"id": "0190c5c8-7b5e-7000-8000-000000000001"}"#,
        );
        let filter = [
            "--collection",
            "posts",
            "--where",
            "title[not_equals]=Draft",
            "--sort",
            "title",
            "--limit",
            "2",
        ];
        let run = pull(port, &key, dir.path(), &filter).await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            format!("! posts/{con}.json: its slug con can't be a file name; saved by id\n"),
            "{run:?}"
        );
        assert_eq!(
            run.lines().last(),
            Some(&"pulled 2: 2 written, 0 failed"),
            "{run:?}"
        );
        // Con and Live, the first two titles after Draft is left out.
        let con_file = format!("posts/{con}.json");
        let mut want = vec![con_file.as_str(), "posts/live.json", stray];
        want.sort();
        assert_eq!(files(dir.path()), want, "{run:?}");

        // A draft the filter finds keeps its published copy, which the filter doesn't
        // judge: the file says it's published, and what was published.
        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &[
                "--collection",
                "posts",
                "--where",
                "where[title][equals]=New",
            ],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(files(dir.path()), ["posts/edited.json"], "{run:?}");
        let edited = read(dir.path(), "posts/edited.json");
        assert_eq!(edited["_status"], "published", "{edited}");
        assert_eq!(edited["title"], "New", "{edited}");
        assert_eq!(edited["_published"]["title"], "Old", "{edited}");

        // The server's words for a filter it refuses fail the collection.
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--collection", "posts", "--where", "colour[equals]=red"],
        )
        .await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.stderr.contains("colour"), "{run:?}");

        // Refused before anything is sent.
        for (args, why) in [
            (
                &["--where", "title=New"][..],
                "--where title=New: write it as field[operator]=value, like status[equals]=published",
            ),
            (
                &["--collection", "posts", "--where", "title[equals]"][..],
                "--where title[equals]: write it as field[operator]=value, like status[equals]=published",
            ),
            (
                &["--limit", "2"][..],
                "--limit filters one collection: name it with --collection",
            ),
            (
                &[
                    "--collection",
                    "posts",
                    "--collection",
                    "pages",
                    "--sort",
                    "title",
                ][..],
                "--sort filters one collection: name it with --collection",
            ),
            (
                &["--collection", "settings", "--fields", "tagline"][..],
                "--fields filters one collection: settings is a global",
            ),
            (
                &[
                    "--collection",
                    "posts",
                    "--globals",
                    "--where",
                    "title[equals]=x",
                ][..],
                "--where filters one collection and can't apply to globals; pull them without it",
            ),
            (
                &["--collection", "posts", "--sort", "-_publishAt"][..],
                "--sort -_publishAt: the server pages that order by number only, and pull pages by cursor; sort by another field",
            ),
            (
                &["--collection", "posts", "--fields", "title,,slug"][..],
                "--fields title,,slug: name fields with commas between, like title,summary or seo.title",
            ),
        ] {
            let empty = tempfile::tempdir().unwrap();
            let run = pull(port, &key, empty.path(), args).await;
            assert_eq!(run.code, Some(2), "{args:?} {run:?}");
            assert_eq!(run.stderr, format!("{why}\n"), "{args:?} {run:?}");
            assert!(files(empty.path()).is_empty(), "{args:?} {run:?}");
        }
        // The form is checked before the server is asked anything.
        let empty = tempfile::tempdir().unwrap();
        let run = pull(1, &key, empty.path(), &["--where", "title"]).await;
        assert_eq!(
            (run.code, run.stderr.as_str()),
            (
                Some(2),
                "--where title: write it as field[operator]=value, like status[equals]=published\n"
            ),
            "{run:?}"
        );
        admin.close().await;
    }

    /// Creates and publishes a post as the Admin: its id.
    async fn published_post(admin: &support::Admin, body: Value) -> String {
        let (status, res) = admin.send(Method::POST, "/api/posts", Some(body)).await;
        assert_eq!(status, 201, "{res}");
        let id = res["id"].as_str().unwrap().to_owned();
        let at = format!("/api/posts/{id}/publish");
        let (status, res) = admin.send(Method::POST, &at, None).await;
        assert_eq!(status, 200, "{res}");
        id
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_filtered_pull_joins_published_copies_past_one_batch(pool: PgPool) {
        use super::pull_json::read;
        let (port, admin, key) = site(pool).await;
        for n in 0..60 {
            published_post(
                &admin,
                json!({"title": format!("Bulk {n}"), "slug": format!("bulk-{n}")}),
            )
            .await;
        }
        published_post(&admin, json!({"title": "Other", "slug": "other"})).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--collection", "posts", "--where", "title[like]=Bulk"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.lines().last(),
            Some(&"pulled 60: 60 written, 0 failed"),
            "{run:?}"
        );
        for n in 0..60 {
            let doc = read(dir.path(), &format!("posts/bulk-{n}.json"));
            assert_eq!(doc["_status"], "published", "{n}: {doc}");
        }
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_where_value_is_sent_as_one_value(pool: PgPool) {
        use super::pull_json::files;
        let (port, admin, key) = site(pool).await;
        published_post(&admin, json!({"title": "a&limit=1#b", "slug": "odd"})).await;
        published_post(&admin, json!({"title": "a", "slug": "plain"})).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &[
                "--collection",
                "posts",
                "--where",
                "title[equals]=a&limit=1#b",
            ],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(files(dir.path()), ["posts/odd.json"], "{run:?}");
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn two_files_sharing_a_match_value_both_fail(pool: PgPool) {
        let (port, admin, key, _) = products(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            "products/one.json",
            r#"{"sku": "C3", "title": "One"}"#,
        );
        put(
            dir.path(),
            "products/two.json",
            r#"{"sku": "C3", "title": "Two"}"#,
        );
        // Both matching the one product by its sku fail too.
        put(
            dir.path(),
            "products/three.json",
            r#"{"sku": "A1", "title": "Three"}"#,
        );
        put(
            dir.path(),
            "products/four.json",
            r#"{"sku": "A1", "title": "Four"}"#,
        );
        let before = writes(&pool).await;
        let run = push(port, &key, dir.path(), &["--match-field", "sku"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        for (file, other) in [
            ("one", "two"),
            ("two", "one"),
            ("three", "four"),
            ("four", "three"),
        ] {
            let line =
                format!("✗ products/{file}.json: `products/{other}.json` names the same document");
            assert!(run.stderr.contains(&line), "{line}: {run:?}");
        }
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn mode_create_skips_a_document_only_its_published_copy_finds(pool: PgPool) {
        let (port, admin, key) = site(pool.clone()).await;
        support::apply_schema(
            &admin,
            json!({"slug": "stock", "versions": {"drafts": true}, "fields": [
                {"name": "slug", "type": "slug"},
                {"name": "sku", "type": "text", "unique": true},
            ]}),
        )
        .await;
        let body = json!({"slug": "thing", "sku": "S1"});
        let (status, res) = admin.send(Method::POST, "/api/stock", Some(body)).await;
        assert_eq!(status, 201, "{res}");
        let id = res["id"].as_str().unwrap().to_owned();
        let (status, res) = admin
            .send(Method::POST, &format!("/api/stock/{id}/publish"), None)
            .await;
        assert_eq!(status, 200, "{res}");
        let (status, res) = admin
            .send(
                Method::PATCH,
                &format!("/api/stock/{id}"),
                Some(json!({"sku": "S2"})),
            )
            .await;
        assert_eq!(status, 200, "{res}");
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "stock/thing.json", r#"{"sku": "S1"}"#);
        let before = writes(&pool).await;

        let run = push(port, &key, dir.path(), &["--match-field", "sku"]).await;
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.contains(&format!(
                "published with sku S1 on {id}, whose draft has sku S2; push with `id:` to pick it"
            )),
            "{run:?}"
        );
        let run = push(
            port,
            &key,
            dir.path(),
            &["--match-field", "sku", "--mode", "create"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        assert_eq!(
            run.stderr,
            "! stock/thing.json: skipped; it's here already, and --mode create only makes what isn't\n",
            "{run:?}"
        );
        assert_eq!(writes(&pool).await, before);
        admin.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pull_fields_writes_only_those_fields(pool: PgPool) {
        use super::pull_json::{read, seeded, unchanged};
        let (port, admin, key, _) = seeded(pool.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--collection", "posts", "--fields", "title"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        // The slug comes too: it names the file.
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let live = read(dir.path(), "posts/live.json");
        assert_eq!(keys(&live), ["_status", "id", "slug", "title"], "{live}");
        let edited = read(dir.path(), "posts/edited.json");
        assert_eq!(edited["title"], "New", "{edited}");
        assert_eq!(edited["_published"]["title"], "Old", "{edited}");
        assert!(edited["_published"].get("summary").is_none(), "{edited}");

        // Inside an array or blocks, a field can't be pulled alone: push writes those
        // back whole, so the rows' other fields would go.
        for (path, field) in [("links.label", "links"), ("layout.heading", "layout")] {
            let empty = tempfile::tempdir().unwrap();
            let run = pull(
                port,
                &key,
                empty.path(),
                &["--collection", "pages", "--fields", path],
            )
            .await;
            assert_eq!(run.code, Some(2), "{run:?}");
            assert_eq!(
                run.stderr,
                format!(
                    "--fields {path}: {field} is a list of rows, which push writes back whole; pull all of {field}, or leave it out\n"
                ),
                "{run:?}"
            );
        }

        // A nested field, by its dotted path.
        let run = pull(
            port,
            &key,
            dir.path(),
            &["--collection", "pages", "--fields", "seo.title"],
        )
        .await;
        assert_eq!(run.code, Some(0), "{run:?}");
        let rich = read(dir.path(), "pages/rich.json");
        assert_eq!(rich["seo"], json!({"title": "Changed"}), "{rich}");
        assert!(rich.get("links").is_none(), "{rich}");

        // Pushed back, the fields it leaves out stay as they are.
        unchanged(&pool, port, &key, dir.path(), &[]).await;
        admin.close().await;
    }
}
