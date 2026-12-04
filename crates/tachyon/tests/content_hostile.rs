//! `tachyon content pull` against a server that lies: hostile names, cursors that never
//! end, a page too big to read, and links planted in the folder while the run is going.
//! Whatever it answers, nothing is written outside the folder and the run ends.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

const A: &str = "0193aaaa-0000-7000-8000-000000000001";
const B: &str = "0193aaaa-0000-7000-8000-000000000002";
const C: &str = "0193aaaa-0000-7000-8000-000000000003";
const D: &str = "0193aaaa-0000-7000-8000-000000000004";
const E: &str = "0193aaaa-0000-7000-8000-000000000005";
const F: &str = "0193aaaa-0000-7000-8000-000000000006";
const G: &str = "0193aaaa-0000-7000-8000-000000000007";
const H: &str = "0193aaaa-0000-7000-8000-000000000008";

/// A stand-in answering every request with `answer(path and query)` once it has read
/// the body, as a server does: answered unread, an upload's connection may close while
/// it's still being sent. Its port.
async fn stub<F>(answer: F) -> u16
where
    F: Fn(&str) -> Response + Clone + Send + Sync + 'static,
{
    let app = axum::Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        async move {
            let uri = req.uri().clone();
            let _ = axum::body::to_bytes(req.into_body(), 64 << 20).await;
            answer(uri.path_and_query().map_or(uri.path(), |p| p.as_str()))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

fn ok(v: Value) -> Response {
    axum::Json(v).into_response()
}

/// `/api/access` and `/api/admin/collections` for `schemas`, every one readable.
fn site(path: &str, schemas: &Value) -> Option<Response> {
    let mut access = json!({"collections": {}, "globals": {}});
    for s in schemas.as_array().unwrap() {
        let kind = if s["kind"] == "global" {
            "globals"
        } else {
            "collections"
        };
        access[kind][s["slug"].as_str().unwrap()] = json!({"read": true, "readDrafts": true});
    }
    match path {
        "/api/access" => Some(ok(access)),
        "/api/admin/collections" => {
            let docs: Vec<Value> = (schemas.as_array().unwrap().iter())
                .map(|s| json!({"schema": s}))
                .collect();
            Some(ok(json!({"docs": docs})))
        }
        _ => None,
    }
}

fn page(docs: Value) -> Response {
    ok(json!({"docs": docs, "hasNextPage": false}))
}

/// Every entry under `root`, except `skip`: what it is, and its bytes or link target.
fn tree(root: &Path, skip: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            if path == skip {
                continue;
            }
            let m = fs::symlink_metadata(&path).unwrap();
            let what = if m.file_type().is_symlink() {
                format!("link {}", fs::read_link(&path).unwrap().display())
            } else if m.is_dir() {
                todo.push(path.clone());
                "dir".to_owned()
            } else {
                format!(
                    "file {:?}",
                    String::from_utf8_lossy(&fs::read(&path).unwrap())
                )
            };
            out.insert(path.strip_prefix(root).unwrap().to_path_buf(), what);
        }
    }
    out
}

struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `tachyon content pull <dir> <args>` against the stub on `port`, killed after 60 s.
async fn pull(dir: &Path, port: u16, args: &[&str]) -> Ran {
    pull_with(dir, port, args, &[]).await
}

/// [`pull`] with `env` set too.
async fn pull_with(dir: &Path, port: u16, args: &[&str], env: &[(&str, String)]) -> Ran {
    content("pull", dir, port, args, env).await
}

/// `tachyon content <command> <dir> <args>` against the stub on `port`, with `env`.
async fn content(
    command: &str,
    dir: &Path,
    port: u16,
    args: &[&str],
    env: &[(&str, String)],
) -> Ran {
    let logs = tempfile::tempdir().unwrap();
    let (out, err) = (logs.path().join("out"), logs.path().join("err"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("TACHYON_") || name.ends_with("_PROXY") {
            cmd.env_remove(k);
        }
    }
    cmd.args(["content", command])
        .arg(dir)
        .args(args)
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .env("TACHYON_API_KEY", "tcy_x")
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdout(Stdio::from(fs::File::create(&out).unwrap()))
        .stderr(Stdio::from(fs::File::create(&err).unwrap()));
    let code = tokio::task::spawn_blocking(move || {
        let mut child = cmd.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status.code();
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the run was still going after 60 s");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })
    .await
    .unwrap();
    let ran = Ran {
        code,
        stdout: fs::read_to_string(out).unwrap(),
        stderr: fs::read_to_string(err).unwrap(),
    };
    // Every printed line went through `shown`: no control character but the line ends.
    for text in [&ran.stdout, &ran.stderr] {
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{text:?}"
        );
    }
    ran
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_slugs_and_cursors_write_nothing_outside() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    fs::write(root.path().join("sentinel"), "untouched\n").unwrap();
    fs::create_dir(root.path().join("x")).unwrap();
    fs::write(root.path().join("x/keep"), "untouched\n").unwrap();
    let before = tree(root.path(), &out);

    let text = |slug: &str| json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]});
    let schemas = json!([
        {"slug": "posts", "fields": [
            {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"},
        ]},
        text("loop"),
        text("endless"),
        text("big"),
        {"slug": "con", "kind": "global", "fields": [{"name": "title", "type": "text"}]},
    ]);
    // A page past the client's 16 MiB cap, whatever limit is asked for.
    let big = Arc::new(format!(
        r#"{{"docs":[{{"id":"{A}","title":"{}"}}],"hasNextPage":false}}"#,
        "a".repeat(17 << 20)
    ));
    let endless = Arc::new(AtomicUsize::new(0));
    let (n, big2) = (endless.clone(), big.clone());
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        let collection = path.split('?').next().unwrap();
        match collection {
            "/api/posts" => page(json!([
                {"id": A, "slug": "../../x", "title": "up"},
                {"id": B, "slug": "con", "title": "device"},
                {"id": C, "slug": "a/b", "title": "nested"},
                {"id": D, "slug": "nul\0x", "title": "nul"},
                {"id": E, "slug": "\u{1b}]0;pwned\u{7}", "title": "escape"},
                {"id": "../../x", "slug": "fine", "title": "bad id"},
                {"slug": "fine", "title": "\u{1b}[2Jno id"},
            ])),
            // The same cursor, every time.
            "/api/loop" => ok(json!({
                "docs": [{"id": F, "title": "loop"}],
                "hasNextPage": true,
                "nextCursor": "\u{1b}[31m../../x",
            })),
            // A new cursor every time, and never a document.
            "/api/endless" => {
                let i = n.fetch_add(1, Ordering::SeqCst);
                ok(json!({"docs": [], "hasNextPage": true, "nextCursor": format!("c{i}")}))
            }
            "/api/big" => {
                ([("content-type", "application/json")], big2.to_string()).into_response()
            }
            "/api/globals/con" => ok(json!({"id": G, "title": "device"})),
            _ => (axum::http::StatusCode::NOT_FOUND, "{}").into_response(),
        }
    })
    .await;

    let ran = pull(&out, port, &["--globals"]).await;

    assert_eq!(tree(root.path(), &out), before, "{}", ran.stderr);
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let mut wrote: Vec<&str> = ran.stdout.lines().filter(|l| l.starts_with("+ ")).collect();
    wrote.sort();
    let want: Vec<String> = [A, B, C, D, E]
        .iter()
        .map(|id| format!("+ posts/{id}.json"))
        .collect();
    assert_eq!(wrote, want, "{}", ran.stdout);
    // Only those files, as regular files, in the folder pull made.
    let inside: Vec<_> = tree(&out, Path::new("")).into_iter().collect();
    let names: Vec<String> = inside
        .iter()
        .map(|(p, what)| format!("{} {}", p.display(), what.split(' ').next().unwrap()))
        .collect();
    let mut expected = vec!["posts dir".to_owned()];
    expected.extend(
        [A, B, C, D, E]
            .iter()
            .map(|id| format!("posts/{id}.json file")),
    );
    assert_eq!(names, expected);
    for (rel, slug) in [(A, "../../x"), (B, "con"), (C, "a/b"), (D, "nul\0x")] {
        let v: Value =
            serde_json::from_slice(&fs::read(out.join(format!("posts/{rel}.json"))).unwrap())
                .unwrap();
        assert_eq!(v["slug"], slug);
    }
    for line in [
        "✗ posts: the server sent a document without an id",
        "✗ GET /api/loop answered the same nextCursor twice",
        "! globals/con: that name can't be a file; not pulled",
    ] {
        assert!(
            ran.stderr.lines().any(|l| l == line),
            "{line}\n{}",
            ran.stderr
        );
    }
    // Each slug that can't be a file name says its file is named by id (spec D14).
    let line = format!("! posts/{B}.json: its slug con can't be a file name; saved by id");
    assert!(ran.stderr.lines().any(|l| l == line), "{}", ran.stderr);
    assert_eq!(
        ran.stderr
            .matches("can't be a file name; saved by id")
            .count(),
        5,
        "{}",
        ran.stderr
    );
    assert_eq!(
        ran.stderr
            .matches("the server sent a document without an id")
            .count(),
        2,
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr
            .contains("✗ GET /api/endless answered an empty page with a next page"),
        "{}",
        ran.stderr
    );
    assert!(ran.stderr.contains("✗ GET /api/big"), "{}", ran.stderr);
    assert!(ran.stderr.contains("16 MiB"), "{}", ran.stderr);
    assert!(
        ran.stdout
            .ends_with("pulled 7: 5 written, 2 failed, 3 collections failed\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn symlinks_planted_mid_run_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let outside = root.path().join("outside");
    fs::create_dir_all(outside.join("beta")).unwrap();
    fs::create_dir_all(outside.join("globals")).unwrap();
    fs::write(outside.join("beta/b.json"), "outside\n").unwrap();
    fs::write(outside.join("g.json"), "outside\n").unwrap();
    // A twin push would read back as H, were it followed.
    fs::write(outside.join("h.md"), format!("---\nid: {H}\n---\n")).unwrap();
    fs::write(
        outside.join("secret.json"),
        format!("{{\"id\": \"{A}\"}}\n"),
    )
    .unwrap();

    let text = |slug: &str| json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]});
    let schemas = json!([
        text("alpha"),
        text("beta"),
        text("gamma"),
        {"slug": "site", "kind": "global", "fields": [{"name": "title", "type": "text"}]},
    ]);
    // Each link is planted as the request after the run's first write comes in.
    let (o, x) = (out.clone(), outside.clone());
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.split('?').next().unwrap() {
            "/api/alpha" => page(json!([{"id": A, "title": "a"}])),
            "/api/beta" => {
                assert!(o.join("alpha").join(format!("{A}.json")).is_file());
                // A folder swapped for a link, and a link planted beside a pulled file.
                if !o.join("beta").exists() {
                    symlink(x.join("beta"), o.join("beta")).unwrap();
                    symlink(x.join("secret.json"), o.join("alpha/planted.json")).unwrap();
                }
                page(json!([{"id": B, "title": "b"}]))
            }
            "/api/gamma" => {
                let g = o.join("gamma");
                if !g.exists() {
                    fs::create_dir(&g).unwrap();
                    symlink(x.join("g.json"), g.join(format!("{G}.json"))).unwrap();
                    symlink(x.join("h.md"), g.join(format!("{H}.md"))).unwrap();
                }
                page(json!([{"id": G, "title": "g"}, {"id": H, "title": "h"}]))
            }
            "/api/globals/site" => {
                if !o.join("globals").exists() {
                    symlink(x.join("globals"), o.join("globals")).unwrap();
                }
                ok(json!({"id": E, "title": "site"}))
            }
            _ => (axum::http::StatusCode::NOT_FOUND, "{}").into_response(),
        }
    })
    .await;

    let before = tree(root.path(), &out);
    let ran = pull(&out, port, &["--globals"]).await;

    assert_eq!(tree(root.path(), &out), before, "{}", ran.stderr);
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let mut wrote: Vec<&str> = ran.stdout.lines().filter(|l| l.starts_with("+ ")).collect();
    wrote.sort();
    assert_eq!(
        wrote,
        [format!("+ alpha/{A}.json"), format!("+ gamma/{H}.json")],
        "{}",
        ran.stdout
    );
    let fails: Vec<&str> = ran.stderr.lines().filter(|l| l.starts_with("✗ ")).collect();
    assert_eq!(fails.len(), 3, "{}", ran.stderr);
    assert!(
        fails
            .iter()
            .any(|l| l.starts_with(&format!("✗ beta/{B}.json: "))),
        "{}",
        ran.stderr
    );
    assert!(
        fails.contains(
            &format!("✗ gamma/{G}.json: a link is there; pull doesn't follow links").as_str()
        ),
        "{}",
        ran.stderr
    );
    assert!(
        fails.iter().any(|l| l.starts_with("✗ globals/site.json: ")),
        "{}",
        ran.stderr
    );
    // The planted links are still links, left as they were.
    for link in [
        "beta".to_owned(),
        "alpha/planted.json".to_owned(),
        format!("gamma/{G}.json"),
        format!("gamma/{H}.md"),
        "globals".to_owned(),
    ] {
        let m = fs::symlink_metadata(out.join(&link)).unwrap();
        assert!(m.file_type().is_symlink(), "{link}");
    }
    assert!(
        ran.stderr.contains(&format!(
            "? gamma/{H}.md: also named {H}; not written by pull"
        )),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout.ends_with("pulled 5: 2 written, 3 failed\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_is_written_once() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([
        {"slug": "posts", "fields": [
            {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"},
        ]},
    ]);
    // A listing naming A twice.
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        page(json!([
            {"id": A, "slug": "a", "title": "one"},
            {"id": A, "slug": "a", "title": "again"},
        ]))
    })
    .await;
    let ran = pull(&out, port, &["--collection", "posts"]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        "+ posts/a.json\npulled 2: 1 written, 1 failed\n"
    );
    assert_eq!(ran.stderr, format!("✗ posts: the server sent {A} twice\n"));

    // One collection named twice is pulled once.
    let out = root.path().join("again");
    let schemas = json!([{"slug": "pages", "fields": [{"name": "title", "type": "text"}]}]);
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        page(json!([{"id": B, "title": "b"}]))
    })
    .await;
    let ran = pull(
        &out,
        port,
        &["--collection", "pages", "--collection", "pages/"],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        format!("+ pages/{B}.json\npulled 1: 1 written, 0 failed\n")
    );
    assert_eq!(ran.stderr, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_of_the_wrong_shape_fail_their_collection() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([
        {"slug": "posts", "fields": [{"name": "title", "type": "text"}]},
        {"slug": "site", "kind": "global", "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}]},
    ]);
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.split('?').next().unwrap() {
            // A listing that isn't an object.
            "/api/posts" => ok(json!([1, 2])),
            // A draft without an id, its published copy with one.
            "/api/globals/site" if path.contains("draft=false") => {
                ok(json!({"id": G, "title": "live"}))
            }
            "/api/globals/site" => ok(json!({"title": "draft"})),
            _ => (axum::http::StatusCode::NOT_FOUND, "{}").into_response(),
        }
    })
    .await;
    let ran = pull(&out, port, &["--globals"]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let mut fails: Vec<&str> = ran.stderr.lines().collect();
    fails.sort();
    assert_eq!(
        fails,
        [
            "✗ GET /api/globals/site answered a draft without an id",
            "✗ GET /api/posts answered without docs",
        ],
        "{}",
        ran.stderr
    );
    // The global is a document; the listing, a collection.
    assert_eq!(
        ran.stdout,
        "pulled 1: 0 written, 1 failed, 1 collection failed\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_too_big_for_push_says_so() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([{"slug": "posts", "fields": [
        {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"},
    ]}]);
    // Just past push's 2 MiB once written.
    let title = "a".repeat(2 << 20);
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        page(json!([
            {"id": A, "slug": "big", "title": title},
            {"id": B, "slug": "small", "title": "s"},
        ]))
    })
    .await;
    let ran = pull(&out, port, &["--collection", "posts"]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "! posts/big.json: over 2 MiB, so content push won't read it back\n"
    );
    assert!(out.join("posts/big.json").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_echoing_the_key_never_prints_it() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([{"slug": "posts", "fields": [{"name": "title", "type": "text"}]}]);
    // Every request's Authorization header, echoed in a 500's text, padded past 1 KiB.
    let app = axum::Router::new().fallback(move |req: Request| {
        let schemas = schemas.clone();
        async move {
            let uri = req.uri().clone();
            let path = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
            if let Some(r) = site(path, &schemas) {
                return r;
            }
            let auth = req.headers()["authorization"].to_str().unwrap().to_owned();
            let body = format!("bad request with header {auth}{}", "x".repeat(20_000));
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, body).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let ran = pull(&out, port, &["--collection", "posts"]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(!ran.stderr.contains("tcy_x"), "{}", ran.stderr);
    let line = ran.stderr.lines().next().unwrap();
    assert!(
        line.starts_with(
            "✗ GET /api/posts answered 500: bad request with header Bearer [API key]xxx"
        ),
        "{line}"
    );
    assert!(line.ends_with("x … (cut)") && line.len() < 1100, "{line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_named_like_a_built_in_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([
        {"slug": "odd", "fields": [{"name": "_status", "type": "text"}]},
        {"slug": "named", "kind": "global", "fields": [{"name": "id", "type": "text"}]},
    ]);
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.split('?').next().unwrap() {
            "/api/odd" => page(json!([{"id": A, "_status": "x"}])),
            "/api/globals/named" => ok(json!({"id": B})),
            _ => (axum::http::StatusCode::NOT_FOUND, "{}").into_response(),
        }
    })
    .await;
    let ran = pull(&out, port, &["--globals"]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ odd: it has a field named _status, which pull writes itself; not pulled\n\
         ✗ globals/named: it has a field named id, which pull writes itself; not pulled\n"
    );
    assert_eq!(
        ran.stdout,
        "pulled 1: 0 written, 1 failed, 1 collection failed\n"
    );
    assert!(!out.join("odd").exists() && !out.join("globals/named.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slug_saved_by_id_is_quoted_safely() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([{"slug": "posts", "fields": [
        {"name": "title", "type": "text"}, {"name": "slug", "type": "slug"},
    ]}]);
    // A slug carrying the key and running past 1 KiB, and an empty one.
    let long = format!("tcy_x{}", "_".repeat(3000));
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        page(json!([
            {"id": A, "slug": long, "title": "long"},
            {"id": B, "slug": "", "title": "empty"},
        ]))
    })
    .await;
    let ran = pull(&out, port, &["--collection", "posts"]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let lines: Vec<&str> = ran.stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{}", ran.stderr);
    assert!(!ran.stderr.contains("tcy_x"), "{}", ran.stderr);
    let long = format!("! posts/{A}.json: its slug [API key]___");
    assert!(lines[0].starts_with(&long), "{}", lines[0]);
    assert!(
        lines[0].ends_with(" … (cut) can't be a file name; saved by id") && lines[0].len() < 1200,
        "{}",
        lines[0]
    );
    assert_eq!(
        lines[1],
        format!("! posts/{B}.json: its slug is empty; saved by id")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_that_cant_be_read_is_quoted_safely() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    // A field type carrying the key and running past 1 KiB: serde quotes it back.
    let kind = format!("tcy_x{}", "y".repeat(3000));
    let schemas = json!([{"slug": "posts", "fields": [{"name": "title", "type": kind}]}]);
    let port = stub(move |path| site(path, &schemas).unwrap_or_else(|| page(json!([])))).await;
    let ran = pull(&out, port, &["--collection", "posts"]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(!ran.stderr.contains("tcy_x"), "{}", ran.stderr);
    assert!(
        ran.stderr
            .starts_with("couldn't read the schema of posts: ")
            && ran.stderr.contains("[API key]")
            && ran.stderr.ends_with(" … (cut)\n")
            && ran.stderr.len() < 1200,
        "{}",
        ran.stderr
    );
}

/// What a stub saw of one request: its path and query, and the headers that carry
/// credentials.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    path: String,
    auth: Option<String>,
    cookie: Option<String>,
}

/// [`stub`], recording every request it's sent.
async fn stub_seen<F>(answer: F) -> (u16, Arc<std::sync::Mutex<Vec<Seen>>>)
where
    F: Fn(&str) -> Response + Clone + Send + Sync + 'static,
{
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        let (answer, log) = (answer.clone(), log.clone());
        async move {
            let uri = req.uri();
            let path = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
            let header =
                |name: &str| (req.headers().get(name)).map(|v| v.to_str().unwrap().to_owned());
            log.lock().unwrap().push(Seen {
                path: path.to_owned(),
                auth: header("authorization"),
                cookie: header("cookie"),
            });
            answer(path)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, seen)
}

/// One upload collection, `media`, without drafts.
fn media() -> Value {
    json!([{"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}])
}

/// A `media` document whose file is `bytes`, as the listing shows it.
fn upload_doc(id: &str, filename: &str, bytes: &[u8]) -> Value {
    let hash = tachyon_media::sha256_hex(bytes);
    json!({"id": id, "filename": filename, "filesize": bytes.len(), "mimeType": "image/png",
        "sha256": hash, "storedSha256": hash, "url": format!("/api/media/file/{filename}"),
        "alt": "a card"})
}

fn redirect(status: u16, location: &str) -> Response {
    let status = axum::http::StatusCode::from_u16(status).unwrap();
    (status, [("location", location)]).into_response()
}

/// Every regular file or link under `root`: a download that failed leaves none behind,
/// not even its temp file.
fn files_under(root: &Path) -> Vec<String> {
    let all = tree(root, Path::new(""));
    let files = all.into_iter().filter(|(_, what)| what != "dir");
    files.map(|(p, _)| p.display().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_302_to_metadata_or_private_is_refused_and_never_requested() {
    // A request for a refused target would have to go out, and through this proxy, since
    // only the loopback server bypasses it.
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_at = format!("http://127.0.0.1:{}", proxy.local_addr().unwrap().port());
    let reached = Arc::new(AtomicUsize::new(0));
    let r = reached.clone();
    tokio::spawn(async move {
        loop {
            let _ = proxy.accept().await;
            r.fetch_add(1, Ordering::SeqCst);
        }
    });
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let targets = [
        (A, "card.png", "https://169.254.169.254/latest/meta-data/"),
        (
            B,
            "b.png",
            "http://10.0.0.1:9000/x?X-Amz-Signature=deadbeef",
        ),
        (C, "c.png", "https://[::ffff:10.0.0.5]/x"),
        (D, "d.png", "https://[64:ff9b::a00:1]/x"),
        (E, "e.png", "/bucket/e.png?X-Amz-Signature=deadbeef"),
    ];
    let docs: Vec<Value> = (targets.iter())
        .map(|(id, name, _)| upload_doc(id, name, b"png"))
        .collect();
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.strip_prefix("/api/media/file/") {
            Some(name) => {
                let (_, _, to) = targets.iter().find(|(_, n, _)| *n == name).unwrap();
                redirect(302, to)
            }
            None => page(json!(docs)),
        }
    })
    .await;

    let env = [
        ("HTTPS_PROXY", proxy_at.clone()),
        ("HTTP_PROXY", proxy_at.clone()),
        ("ALL_PROXY", proxy_at),
    ];
    let ran = pull_with(&out, port, &["--files"], &env).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let mut lines: Vec<&str> = ran.stderr.lines().collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "✗ media/b.png: the server sent the download elsewhere (http://10.0.0.1:9000/…); refused",
            "✗ media/c.png: the server sent the download elsewhere (https://[::ffff:a00:5]/…); refused",
            "✗ media/card.png: the server sent the download elsewhere (https://169.254.169.254/…); refused",
            "✗ media/d.png: the server sent the download elsewhere (https://[64:ff9b::a00:1]/…); refused",
            "✗ media/e.png: the server sent the download to an address it can't read; refused",
        ],
        "{}",
        ran.stderr
    );
    assert_eq!(reached.load(Ordering::SeqCst), 0);
    assert_eq!(files_under(&out), Vec::<String>::new());
    assert_eq!(ran.stdout, "pulled 5: 0 written, 5 failed\n");
    assert!(!ran.stderr.contains("deadbeef"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_hop_isnt_followed() {
    // The bucket's stand-in, which sends the download on again.
    let own = Arc::new(AtomicUsize::new(0));
    let o = own.clone();
    let (bucket, seen) = stub_seen(move |_| {
        let at = o.load(Ordering::SeqCst);
        redirect(302, &format!("http://127.0.0.1:{at}/final"))
    })
    .await;
    own.store(bucket.into(), Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => redirect(302, &format!("http://127.0.0.1:{bucket}/hop")),
            // Only a 302 is the file route's own.
            "/api/media/file/b.png" => redirect(301, &format!("http://127.0.0.1:{bucket}/moved")),
            "/api/media/file/c.png" => axum::http::StatusCode::FOUND.into_response(),
            _ => page(json!([
                upload_doc(A, "card.png", b"png"),
                upload_doc(B, "b.png", b"png"),
                upload_doc(C, "c.png", b"png")
            ])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let mut lines: Vec<&str> = ran.stderr.lines().collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "✗ media/b.png: GET /api/media/file/b.png answered 301; only a 302 is followed",
            "✗ media/c.png: the server sent a redirect with no Location; refused",
            "✗ media/card.png: the download link sent it elsewhere again; not followed",
        ],
        "{}",
        ran.stderr
    );
    let paths: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert_eq!(paths, ["/hop"]);
    assert_eq!(files_under(&out), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_loopback_port_never_sees_authorization() {
    let bytes = b"\x89PNG not really".to_vec();
    let served = bytes.clone();
    let (bucket, at_bucket) = stub_seen(move |_| served.clone().into_response()).await;
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let doc = upload_doc(A, "card.png", &bytes);
    let (port, at_server) = stub_seen(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => (
                axum::http::StatusCode::FOUND,
                [
                    ("location", format!("http://127.0.0.1:{bucket}/signed?x=1")),
                    ("set-cookie", "session=s; Path=/".to_owned()),
                ],
            )
                .into_response(),
            _ => page(json!([doc])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stderr, "");
    assert_eq!(fs::read(out.join("media/card.png")).unwrap(), bytes);
    assert_eq!(
        fs::read_to_string(out.join("media/card.png.json")).unwrap(),
        format!("{{\n  \"id\": \"{A}\",\n  \"alt\": \"a card\"\n}}\n")
    );
    let server = at_server.lock().unwrap().clone();
    let file = server.iter().find(|s| s.path == "/api/media/file/card.png");
    assert_eq!(file.unwrap().auth.as_deref(), Some("Bearer tcy_x"));
    assert_eq!(
        *at_bucket.lock().unwrap(),
        [Seen {
            path: "/signed?x=1".into(),
            auth: None,
            cookie: None
        }]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn other_bytes_than_the_sidecar_says_fail_the_file() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            // As many bytes as the document says, but not its bytes.
            "/api/media/file/card.png" => "PNG".into_response(),
            _ => page(json!([upload_doc(A, "card.png", b"png")])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/card.png: the server sent a different file than the document describes\n"
    );
    assert_eq!(files_under(&out), Vec::<String>::new());
    assert_eq!(ran.stdout, "pulled 1: 0 written, 1 failed\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_upload_of_a_document_that_failed_says_so() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    // The last pull's file of A under an old name, with its sidecar.
    fs::create_dir_all(out.join("media")).unwrap();
    fs::write(out.join("media/old.png"), "old").unwrap();
    fs::write(out.join("media/old.png.json"), json!({"id": A}).to_string()).unwrap();
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => "PNG".into_response(),
            _ => page(json!([upload_doc(A, "card.png", b"png")])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/card.png: the server sent a different file than the document describes\n\
         ? media/old.png: its document failed to write this run; left as it is\n"
    );
    assert_eq!(files_under(&out), ["media/old.png", "media/old.png.json"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_past_its_filesize_is_cut_and_deleted() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let mut huge = upload_doc(B, "huge.png", b"png");
    huge["filesize"] = json!((1u64 << 30) + 1);
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => "a".repeat(4 << 20).into_response(),
            "/api/media/file/huge.png" => {
                n.fetch_add(1, Ordering::SeqCst);
                "png".into_response()
            }
            _ => page(json!([upload_doc(A, "card.png", b"png"), huge])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/card.png: the server sent more than the 3 bytes its document gives as its filesize\n\
         ✗ media/huge.png: its file is over 1 GiB, more than pull downloads\n"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(files_under(&out), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_download_with_no_hash_fails_the_file() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    // Stored before the server kept hashes: only `filesize` says what came.
    let unhashed = |id: &str, name: &str, size: usize| {
        let mut doc = upload_doc(id, name, b"");
        doc["filesize"] = json!(size);
        doc["sha256"] = Value::Null;
        doc["storedSha256"] = Value::Null;
        doc
    };
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/short.png" | "/api/media/file/whole.png" => "bytes".into_response(),
            _ => page(json!([
                unhashed(A, "short.png", 500),
                unhashed(B, "whole.png", 5)
            ])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/short.png: the server sent 5 bytes, not the 500 its document gives as its filesize\n"
    );
    assert_eq!(
        files_under(&out),
        ["media/whole.png", "media/whole.png.json"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_filename_two_documents_share_is_downloaded_by_id() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    // No compound index shown (a key may have it pruned), yet two documents share a name.
    let (port, seen) = stub_seen(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.split('?').next().unwrap() {
            "/api/media/file/card.png" if path.ends_with(A) => "one".into_response(),
            "/api/media/file/card.png" => "two".into_response(),
            "/api/media/file/solo.png" => "png".into_response(),
            _ => page(json!([
                upload_doc(A, "card.png", b"one"),
                upload_doc(B, "card.png", b"two"),
                upload_doc(C, "solo.png", b"png"),
            ])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        format!("! media/{B}.png: another document already took card.png\n")
    );
    assert_eq!(fs::read(out.join("media/card.png")).unwrap(), b"one");
    assert_eq!(
        fs::read(out.join(format!("media/{B}.png"))).unwrap(),
        b"two"
    );
    let mut files: Vec<String> = (seen.lock().unwrap().iter())
        .map(|s| s.path.clone())
        .filter(|p| p.contains("/file/"))
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            format!("/api/media/file/card.png?id={A}"),
            format!("/api/media/file/card.png?id={B}"),
            "/api/media/file/solo.png".to_owned(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_refused_on_a_download_stops_the_run() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let (port, seen) = stub_seen(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path.split('?').next().unwrap() {
            p if p.starts_with("/api/media/file/") => (
                axum::http::StatusCode::UNAUTHORIZED,
                axum::Json(json!({"status": 401, "title": "Unauthorized"})),
            )
                .into_response(),
            _ => page(json!([
                upload_doc(A, "card.png", b"png"),
                upload_doc(B, "b.png", b"png")
            ])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        format!("http://127.0.0.1:{port} refused the key (401); check TACHYON_API_KEY\n")
    );
    let files = (seen.lock().unwrap().iter())
        .filter(|s| s.path.contains("/file/"))
        .count();
    assert_eq!(files, 1);
    assert_eq!(files_under(&out), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_file_route_is_asked_again() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = media();
    let tries = Arc::new(AtomicUsize::new(0));
    let n = tries.clone();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => match n.fetch_add(1, Ordering::SeqCst) {
                0 => (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "0")],
                )
                    .into_response(),
                1 => axum::http::StatusCode::BAD_GATEWAY.into_response(),
                _ => "png".into_response(),
            },
            _ => page(json!([upload_doc(A, "card.png", b"png")])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(tries.load(Ordering::SeqCst), 3);
    assert_eq!(fs::read(out.join("media/card.png")).unwrap(), b"png");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sidecar_that_cant_be_written_keeps_the_old_file() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    // The last pull's file, and a folder where its sidecar goes.
    fs::create_dir_all(out.join("media/card.png.json")).unwrap();
    fs::write(out.join("media/card.png"), "old").unwrap();
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => "png".into_response(),
            _ => page(json!([upload_doc(A, "card.png", b"png")])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/card.png.json: something other than a file is there\n"
    );
    assert_eq!(fs::read(out.join("media/card.png")).unwrap(), b"old");
    assert_eq!(files_under(&out), ["media/card.png"]);
    assert_eq!(ran.stdout, "pulled 1: 0 written, 1 failed\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_at_the_sidecar_path_means_no_download() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let outside = root.path().join("outside.json");
    fs::write(&outside, "outside\n").unwrap();
    fs::create_dir_all(out.join("media")).unwrap();
    std::os::unix::fs::symlink(&outside, out.join("media/card.png.json")).unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    let schemas = media();
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        match path {
            "/api/media/file/card.png" => {
                n.fetch_add(1, Ordering::SeqCst);
                "png".into_response()
            }
            _ => page(json!([upload_doc(A, "card.png", b"png")])),
        }
    })
    .await;

    let ran = pull(&out, port, &["--files"]).await;

    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "✗ media/card.png.json: a link is there; pull doesn't follow links\n"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
    assert_eq!(files_under(&out), ["media/card.png.json"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn users_with_one_rich_text_field_are_json_without_a_word() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("site");
    let schemas = json!([{"slug": "users", "fields": [
        {"name": "name", "type": "text"},
        {"name": "bio", "type": "richText"},
    ]}]);
    let port = stub(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        page(json!([{"id": A, "name": "Ada", "bio": null}]))
    })
    .await;

    let ran = pull(&out, port, &["--collection", "users", "--markdown"]).await;

    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stderr, "");
    assert_eq!(files_under(&out), [format!("users/{A}.json")]);
}

/// A server refusing the hash filter (a 400) stops a push before any upload: exit 2.
#[tokio::test(flavor = "multi_thread")]
async fn a_hash_lookup_answering_400_stops_before_uploading() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("notes")).unwrap();
    fs::write(dir.path().join("notes/a.png"), b"an image").unwrap();
    fs::write(dir.path().join("notes/a.md"), "![](a.png)\n").unwrap();
    let mut schemas = media();
    schemas
        .as_array_mut()
        .unwrap()
        .push(json!({"slug": "notes", "fields": [
            {"name": "slug", "type": "slug"},
            {"name": "body", "type": "richText", "relationTo": ["media"],
                "upload": {"collections": {"media": {}}}},
        ]}));
    let (port, seen) = stub_seen(move |path| {
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        if path.starts_with("/api/media?") {
            let status = axum::http::StatusCode::BAD_REQUEST;
            return (
                status,
                axum::Json(json!({"status": 400, "title": "Bad Request"})),
            )
                .into_response();
        }
        page(json!([]))
    })
    .await;
    let ran = content("push", dir.path(), port, &[], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert_eq!(
        ran.stderr,
        "this key can't read the file hashes in media; give it read on media's filename, sha256 and storedSha256, or every push would upload again\n"
    );
    let seen = seen.lock().unwrap();
    assert!(
        seen.iter().any(|s| s.path.starts_with("/api/media?where")),
        "{seen:?}"
    );
    // Nothing went to the collection itself or to notes: no upload, no document.
    assert!(
        !seen
            .iter()
            .any(|s| s.path == "/api/media" || s.path.starts_with("/api/notes")),
        "{seen:?}"
    );
}

/// A 409 on an upload sent with its sidecar's id that isn't the server's "id taken" is
/// said in the server's words, not as a taken id.
#[tokio::test]
async fn a_conflict_that_isnt_a_taken_id_is_said_as_the_server_says_it() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("media")).unwrap();
    fs::write(dir.path().join("media/x.png"), b"an image").unwrap();
    fs::write(
        dir.path().join("media/x.png.json"),
        format!(r#"{{"id": "{A}"}}"#),
    )
    .unwrap();
    let schemas = media();
    let port = stub(move |path| {
        if path == "/api/access" {
            let right = json!({"read": true, "readDrafts": true, "create": true, "update": true});
            return ok(
                json!({"allowIDOnCreate": true, "collections": {"media": right},
                "globals": {}}),
            );
        }
        if let Some(r) = site(path, &schemas) {
            return r;
        }
        let status = |s: u16| axum::http::StatusCode::from_u16(s).unwrap();
        if path.starts_with(&format!("/api/media/{A}")) {
            return (status(404), axum::Json(json!({"status": 404}))).into_response();
        }
        if path == "/api/media" {
            let body =
                json!({"status": 409, "detail": "the spooled file went away; send it again"});
            return (status(409), axum::Json(body)).into_response();
        }
        page(json!([]))
    })
    .await;
    let ran = content("push", dir.path(), port, &[], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "✗ media/x.png: POST /api/media answered 409: the spooled file went away; send it again"
        ),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("taken"), "{}", ran.stderr);
}

/// A server (or a proxy before it) that refuses an upload before reading it fails that
/// file, whether it closes the connection with no answer or answers and closes while the
/// file is still being sent: it was reached, so the run goes on to the next (exit 1).
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_refused_unread_fails_its_file_and_the_run_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("media")).unwrap();
    for name in ["a.png", "b.png"] {
        let mut bytes = vec![0u8; 8 << 20];
        bytes[0] = name.as_bytes()[0];
        fs::write(dir.path().join("media").join(name), bytes).unwrap();
    }
    let schemas = media();
    let posts = Arc::new(AtomicUsize::new(0));
    let sent = posts.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        let (schemas, sent) = (schemas.clone(), sent.clone());
        async move {
            let path = req.uri().path_and_query().unwrap().as_str().to_owned();
            if path == "/api/access" {
                let right = json!({"read": true, "readDrafts": true, "create": true});
                return ok(json!({"collections": {"media": right}, "globals": {}}));
            }
            if let Some(r) = site(&path, &schemas) {
                return r;
            }
            if path == "/api/media" {
                // Not a byte of the body read: the first connection dropped with no
                // answer (a silent unwind, no panic message), the second answered.
                if sent.fetch_add(1, Ordering::SeqCst) == 0 {
                    std::panic::resume_unwind(Box::new(()));
                }
                let status = axum::http::StatusCode::PAYLOAD_TOO_LARGE;
                return (
                    status,
                    axum::Json(json!({"status": 413, "detail": "too big"})),
                )
                    .into_response();
            }
            page(json!([]))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ran = content("push", dir.path(), port, &[], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert_eq!(posts.load(Ordering::SeqCst), 2, "{}", ran.stderr);
    let closed = |f: &str| {
        format!(
            "✗ {f}: POST /api/media broke off: the server closed the connection while {f} was being sent"
        )
    };
    let lines: Vec<&str> = ran.stderr.lines().collect();
    // The first file's connection closed unanswered; the second's answer may or may not
    // have come back before its connection closed.
    assert_eq!(lines[0], closed("media/a.png"), "{}", ran.stderr);
    let answered = "✗ media/b.png: POST /api/media answered 413: too big";
    assert!(
        [answered.to_owned(), closed("media/b.png")].contains(&lines[1].to_owned()),
        "{}",
        ran.stderr
    );
}

/// An editor's edit to a field the sidecar names, made between push's read and its
/// replacing the file, is never published under the file's name: the draft is read
/// again before the publish, and the edit holds it back (spec D13a).
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_while_a_file_is_replaced_isnt_published() {
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("media")).unwrap();
    let ours = b"the new image".to_vec();
    fs::write(dir.path().join("media/x.png"), &ours).unwrap();
    fs::write(
        dir.path().join("media/x.png.json"),
        format!(r#"{{"id": "{A}", "alt": "Ours"}}"#),
    )
    .unwrap();
    let schemas = json!([{"slug": "media", "upload": true, "versions": {"drafts": true},
        "fields": [{"name": "alt", "type": "text"}]}]);
    let (old, new) = (
        tachyon_media::sha256_hex(b"the old image"),
        tachyon_media::sha256_hex(&ours),
    );
    let replaced = Arc::new(AtomicBool::new(false));
    let published = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (r, p, log) = (replaced.clone(), published.clone(), seen.clone());
    let app = axum::Router::new().fallback(move |req: Request| {
        let (schemas, r, p, log) = (schemas.clone(), r.clone(), p.clone(), log.clone());
        let (old, new) = (old.clone(), new.clone());
        async move {
            let method = req.method().as_str().to_owned();
            let path = req.uri().path_and_query().unwrap().as_str().to_owned();
            let _ = axum::body::to_bytes(req.into_body(), 64 << 20).await;
            log.lock().unwrap().push(format!("{method} {path}"));
            // The draft: an editor changes `alt` once push has read it, before the file
            // is replaced.
            let draft = |now: bool| match now {
                false => json!({"id": A, "alt": "Ours", "filename": "x.png", "sha256": old,
                    "storedSha256": old, "updatedAt": "2026-01-01T00:00:00.000Z",
                    "publishedAt": "2025-01-01T00:00:00.000Z"}),
                true => json!({"id": A, "alt": "An editor's", "filename": "x.png",
                    "sha256": new, "storedSha256": new,
                    "updatedAt": "2026-01-03T00:00:00.000Z",
                    "publishedAt": "2025-01-01T00:00:00.000Z"}),
            };
            let live = json!({"id": A, "alt": "Ours", "filename": "x.png", "sha256": old,
                "storedSha256": old, "updatedAt": "2025-01-01T00:00:00.000Z",
                "publishedAt": "2025-01-01T00:00:00.000Z"});
            if path == "/api/access" {
                let right = json!({"read": true, "readDrafts": true, "create": true,
                    "update": true, "publish": true});
                return ok(json!({"collections": {"media": right}, "globals": {}}));
            }
            if let Some(res) = site(&path, &schemas) {
                return res;
            }
            let at = format!("/api/media/{A}");
            match method.as_str() {
                "PATCH" if path.starts_with(&at) => {
                    r.store(true, Ordering::SeqCst);
                    ok(json!({"doc": draft(true)}))
                }
                "POST" if path.starts_with(&format!("{at}/publish")) => {
                    p.fetch_add(1, Ordering::SeqCst);
                    ok(json!({"doc": draft(true)}))
                }
                "GET" if path.starts_with(&format!("{at}/schedule")) => {
                    let status = axum::http::StatusCode::NOT_FOUND;
                    (status, axum::Json(json!({"status": 404}))).into_response()
                }
                "GET" if path.starts_with(&at) && path.contains("draft=false") => ok(live),
                "GET" if path.starts_with(&at) => ok(draft(r.load(Ordering::SeqCst))),
                "GET" if path.contains(A) => page(json!([draft(r.load(Ordering::SeqCst))])),
                _ => page(json!([])),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ran = content("push", dir.path(), port, &["--publish"], &[]).await;
    let log = seen.lock().unwrap().join("\n");
    assert!(
        replaced.load(Ordering::SeqCst),
        "{}\n{}\n{log}",
        ran.stdout,
        ran.stderr
    );
    assert_eq!(ran.code, Some(0), "{}\n{log}", ran.stderr);
    assert_eq!(
        ran.stderr,
        format!("! media/{A}: not published; the draft changed while pushing\n"),
        "{}\n{log}",
        ran.stdout
    );
    assert_eq!(published.load(Ordering::SeqCst), 0, "{log}");
}
