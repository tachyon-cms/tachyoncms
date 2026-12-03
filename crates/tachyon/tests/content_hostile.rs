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

/// A stand-in answering every request with `answer(path and query)`; its port.
async fn stub<F>(answer: F) -> u16
where
    F: Fn(&str) -> Response + Clone + Send + Sync + 'static,
{
    let app = axum::Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        async move {
            let uri = req.uri();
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
    let logs = tempfile::tempdir().unwrap();
    let (out, err) = (logs.path().join("out"), logs.path().join("err"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("TACHYON_") || name.ends_with("_PROXY") {
            cmd.env_remove(k);
        }
    }
    cmd.args(["content", "pull"])
        .arg(dir)
        .args(args)
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .env("TACHYON_API_KEY", "tcy_x")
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
                panic!("pull was still running after 60 s");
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
