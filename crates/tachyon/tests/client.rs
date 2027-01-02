//! The client commands as a process: they never read `tachyon.toml` or touch the database,
//! and a run that stops says why on stderr and exits 2.

use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Json;
use serde_json::json;

/// `tachyon` with no inherited TACHYON_* or proxy settings, run in `dir`.
fn tachyon(dir: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("TACHYON_") || name.ends_with("_PROXY") {
            cmd.env_remove(k);
        }
    }
    cmd.current_dir(dir);
    cmd
}

fn stopped(out: &Output, message: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains(message), "{stderr}");
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// A folder whose `tachyon.toml` the server itself would refuse.
fn broken_config_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tachyon.toml"), "storage = 1\n").unwrap();
    dir
}

/// A TachyonCMS stand-in on 127.0.0.1 answering `GET /api/access`: its port and hit count.
async fn access_stub() -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = axum::Router::new()
        .route(
            "/api/access",
            axum::routing::get(move || {
                h.fetch_add(1, Ordering::SeqCst);
                async { Json(json!({"collections": {}, "globals": {}})) }
            }),
        )
        .route(
            "/api/admin/collections",
            axum::routing::get(|| async { Json(json!({"docs": []})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, hits)
}

#[tokio::test(flavor = "multi_thread")]
async fn content_push_needs_no_database() {
    let (port, hits) = access_stub().await;
    let dir = broken_config_dir();
    let mut cmd = tachyon(dir.path());
    cmd.args(["content", "push"])
        .arg(dir.path())
        .arg("--dry-run")
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .env("TACHYON_API_KEY", "tcy_x");
    let out = tokio::task::spawn_blocking(move || cmd.output().unwrap())
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("Postgres"), "{stderr}");
    assert!(!stderr.contains("database_url"), "{stderr}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "GET /api/access once");
}

/// A proxy must never see a request to this machine: it would read the key in clear.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_server_is_reached_without_the_proxy() {
    let (port, hits) = access_stub().await;
    // Counts every connection and drops it, so a proxied request fails the run too.
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let proxied = Arc::new(AtomicUsize::new(0));
    let p = proxied.clone();
    tokio::spawn(async move {
        while proxy.accept().await.is_ok() {
            p.fetch_add(1, Ordering::SeqCst);
        }
    });

    let dir = broken_config_dir();
    let mut cmd = tachyon(dir.path());
    cmd.args(["content", "push", "."])
        .env("TACHYON_SERVER", format!("http://localhost:{port}"))
        .env("TACHYON_API_KEY", "tcy_x");
    for var in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        cmd.env(var, &proxy_url);
    }
    let out = tokio::task::spawn_blocking(move || cmd.output().unwrap())
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(proxied.load(Ordering::SeqCst), 0, "the proxy saw a request");
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "GET /api/access once");
}

/// Help shows neither the address's password nor a promise that `tachyon.toml` is read.
#[test]
fn client_help_hides_the_server_address() {
    let dir = tempfile::tempdir().unwrap();
    let out = tachyon(dir.path())
        .args(["content", "push", "--help"])
        .env("TACHYON_SERVER", "https://u:hunter2@cms.example.com")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("TACHYON_SERVER"), "{stdout}");
    assert!(!stdout.contains("hunter2"), "{stdout}");
    assert!(
        stdout.contains("Config file for serve, migrate, schema and users"),
        "{stdout}"
    );
}

/// `--upload-to` is offered, saying what it's for.
#[test]
fn upload_to_is_offered() {
    let dir = broken_config_dir();
    let help = tachyon(dir.path())
        .args(["content", "push", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--upload-to <UPLOAD_TO>"), "{help}");
}

/// `--match-field` and `--mode` are offered, with the modes and the default.
#[test]
fn match_field_and_mode_are_offered() {
    let dir = broken_config_dir();
    let help = tachyon(dir.path())
        .args(["content", "push", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--match-field <FIELD>"), "{help}");
    assert!(
        help.contains("[default: upsert] [possible values: create, update, upsert]"),
        "{help}"
    );
}

/// `content pull`'s filters are offered, each saying what it takes.
#[test]
fn pull_filters_are_offered() {
    let dir = broken_config_dir();
    let help = tachyon(dir.path())
        .args(["content", "pull", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    for flag in [
        "--where <FILTER>",
        "--fields <FIELDS>",
        "--sort <FIELD>",
        "--limit <N>",
    ] {
        assert!(help.contains(flag), "{flag}: {help}");
    }
}

/// `--collection` names one collection folder: a path, or a name the walk hides, is
/// refused before anything is sent. One trailing slash, as a shell completes it, is fine.
#[test]
fn a_collection_that_isnt_one_folder_name_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["posts/sub", ".hidden", "_drafts"] {
        std::fs::create_dir_all(dir.path().join(folder)).unwrap();
    }
    let push = |c: &str| {
        tachyon(dir.path())
            .args(["content", "push", ".", "--collection", c])
            .env("TACHYON_SERVER", "http://127.0.0.1:1")
            .env("TACHYON_API_KEY", "tcy_x")
            .output()
            .unwrap()
    };
    for c in [
        "..",
        ".",
        "posts/sub",
        "posts//",
        "/posts",
        ".hidden",
        "_drafts",
        "",
    ] {
        stopped(
            &push(c),
            &format!("--collection {c}: name one collection folder, like posts"),
        );
    }
    // Past the check, it stops at the server it can't reach.
    let out = push("posts/");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("--collection"), "{stderr}");
}

#[test]
fn config_is_refused_for_client_commands() {
    let dir = broken_config_dir();
    let out = tachyon(dir.path())
        .args(["--config", "x.toml", "content", "push", "."])
        .output()
        .unwrap();
    stopped(&out, "--config is for the server's own commands");
}

// The server is checked before the key, so it's set here.
#[test]
fn missing_key_stops_with_2() {
    let dir = broken_config_dir();
    let out = tachyon(dir.path())
        .args(["content", "push", "."])
        .env("TACHYON_SERVER", "http://127.0.0.1:1")
        .output()
        .unwrap();
    stopped(
        &out,
        "set TACHYON_API_KEY to an API key (Settings > API keys)",
    );
}

#[test]
fn a_server_nobody_answers_stops_with_2() {
    // Nothing listens on port 1 (tcpmux) on a dev or CI machine, and tests bind port 0, so
    // no other test takes it.
    let dir = broken_config_dir();
    let out = tachyon(dir.path())
        .args(["content", "push", "."])
        .env("TACHYON_SERVER", "http://127.0.0.1:1")
        .env("TACHYON_API_KEY", "tcy_secret")
        .output()
        .unwrap();
    stopped(&out, "couldn't reach http://127.0.0.1:1: ");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("tcy_secret"));
}

#[test]
fn a_file_for_a_folder_stops_with_2() {
    let dir = broken_config_dir();
    let out = tachyon(dir.path())
        .args(["content", "push", "tachyon.toml"])
        .output()
        .unwrap();
    stopped(&out, "tachyon.toml isn't a folder");
}

/// `content` pushes now, so help offers it, as a command line of its own.
#[test]
fn help_lists_the_content_command() {
    let dir = tempfile::tempdir().unwrap();
    let out = tachyon(dir.path()).arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(
        stdout.lines().any(|l| l.starts_with("  migrate")),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|l| l.starts_with("  content ")),
        "{stdout}"
    );
}
