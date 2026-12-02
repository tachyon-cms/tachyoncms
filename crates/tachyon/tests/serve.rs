//! `tachyon serve` as a process: what it refuses before it touches the database.

use std::process::Command;

/// More workers than the pool can hold is refused from the config alone, before any
/// connection or migration: the database here doesn't exist, and it's never asked.
#[test]
fn too_many_workers_for_the_pool_refuse_before_connecting() {
    // A fresh, empty directory and no inherited TACHYON_* settings, so only these count.
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    let out = cmd
        .arg("serve")
        .current_dir(dir.path())
        .env(
            "TACHYON_DATABASE_URL",
            "postgres://tachyon:tachyon@127.0.0.1:1/nowhere",
        )
        .env("TACHYON_DATABASE_POOL", "10")
        .env("TACHYON_JOBS__WORKERS", "5")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("jobs.workers is 5, but the database pool has 10 connections"),
        "{stderr}"
    );
    assert!(!stderr.contains("couldn't connect"), "{stderr}");
}

/// One HTTP/1.1 request to `port`, answered whole: the status line and headers, then the
/// body.
fn http(port: u16, request: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

fn post(port: u16, path: &str, body: &str) -> String {
    http(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
}

/// A running server, stopped when dropped, so a failing test never leaves one behind.
struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The server as it runs, so a serve path that loses the peer's address is caught: without
/// it, every client would share one wrong-password limit, and sessions would record
/// `0.0.0.0`.
#[sqlx::test(migrations = false)]
async fn serve_knows_each_clients_address(pool: sqlx::PgPool) {
    let db = pool.connect_options().get_database().unwrap().to_owned();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(&db);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    // To a file rather than a pipe, so a chatty server never blocks on a full one.
    let log = dir.path().join("stderr.log");
    let server = Server(
        cmd.arg("serve")
            .current_dir(dir.path())
            .env("TACHYON_DATABASE_URL", url.as_str())
            .env("TACHYON_LISTEN", format!("127.0.0.1:{port}"))
            .env("TACHYON_JOBS__WORKERS", "0")
            .env("TACHYON_AUTH__BREACH_CHECK", "false")
            .env("RUST_LOG", "trace")
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let up = (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    let mut session_token = String::new();
    let sessions = up.then(|| {
        let password = "a long enough passphrase";
        post(
            port,
            "/api/setup",
            &format!(r#"{{"email":"a@example.com","name":"Ada","password":"{password}"}}"#),
        );
        let login = post(
            port,
            "/api/auth/login",
            &format!(r#"{{"email":"a@example.com","password":"{password}","bearer":true}}"#),
        );
        let token = login.split("\"token\":\"").nth(1).map(|t| t.split('"').next());
        session_token = token.flatten().unwrap_or_default().to_owned();
        let sessions = http(
            port,
            &format!(
                "GET /api/auth/sessions HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer {session_token}\r\n\r\n"
            ),
        );
        // A share token travels in the query and the header; neither may reach the log.
        http(
            port,
            "GET /api/posts/00000000-0000-0000-0000-000000000000?draft=true&token=tcl_abcdefgh_secretinquery HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer tcl_abcdefgh_secretinheader\r\nTachyon-Share: 1\r\n\r\n",
        );
        sessions
    });
    drop(server);
    let stderr = std::fs::read_to_string(&log).unwrap_or_default();
    let Some(sessions) = sessions else {
        panic!("the server never started listening:\n{stderr}");
    };
    assert!(
        sessions.contains(r#""ip":"127.0.0.1""#),
        "{sessions}\n{stderr}"
    );
    assert!(!session_token.is_empty(), "{sessions}");
    for secret in ["secretinquery", "secretinheader", session_token.as_str()] {
        assert!(
            !stderr.contains(secret),
            "{secret} reached stderr:\n{stderr}"
        );
    }
}
