//! The client commands as a process: they never read `tachyon.toml` or touch the database,
//! and a run that stops says why on stderr and exits 2.

use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Json;
use serde_json::json;

/// `tachyon` with no inherited TACHYON_* settings, run in `dir`.
fn tachyon(dir: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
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

#[tokio::test(flavor = "multi_thread")]
async fn content_push_needs_no_database() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = axum::Router::new().route(
        "/api/access",
        axum::routing::get(move || {
            h.fetch_add(1, Ordering::SeqCst);
            async { Json(json!({"collections": {}, "globals": {}})) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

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
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = broken_config_dir();
    let out = tachyon(dir.path())
        .args(["content", "push", "."])
        .env("TACHYON_SERVER", format!("http://127.0.0.1:{port}"))
        .env("TACHYON_API_KEY", "tcy_secret")
        .output()
        .unwrap();
    stopped(&out, &format!("couldn't reach http://127.0.0.1:{port}: "));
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

/// The stub pushes nothing yet, so help doesn't offer it.
#[test]
fn help_leaves_out_the_stub_content_command() {
    let dir = tempfile::tempdir().unwrap();
    let out = tachyon(dir.path()).arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("migrate"), "{stdout}");
    assert!(!stdout.contains("content"), "{stdout}");
}
