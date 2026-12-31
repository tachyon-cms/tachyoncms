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
    try_http(port, request).unwrap()
}

/// `http`, or the error if nothing listens or the answer is cut off.
fn try_http(port: u16, request: &str) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.write_all(request.as_bytes())?;
    let mut out = String::new();
    stream.read_to_string(&mut out)?;
    Ok(out)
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

/// `tachyon serve` on `port` against the test database `pool` names, with `envs` too,
/// logging at `trace` to `log`, and whether it came up ready.
fn serve(
    pool: &sqlx::PgPool,
    port: u16,
    log: &std::path::Path,
    envs: &[(&str, &str)],
) -> (Server, bool) {
    let server = spawn(pool, port, log, envs);
    // It listens before it migrates, so a connect isn't enough: wait until it's ready.
    let up = poll(port, "/readyz", |res| res.starts_with("HTTP/1.1 200"));
    (server, up)
}

/// `GET path` on `port`, every 100 ms for up to 30 s, until an answer passes `done`.
fn poll(port: u16, path: &str, done: impl Fn(&str) -> bool) -> bool {
    (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        try_get(port, path).is_some_and(|res| done(&res))
    })
}

/// `serve` without waiting.
fn spawn(pool: &sqlx::PgPool, port: u16, log: &std::path::Path, envs: &[(&str, &str)]) -> Server {
    let db = pool.connect_options().get_database().unwrap().to_owned();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(&db);
    let dir = log.parent().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    // To a file rather than a pipe, so a chatty server never blocks on a full one.
    Server(
        cmd.arg("serve")
            .current_dir(dir)
            .env("TACHYON_DATABASE_URL", url.as_str())
            .env("TACHYON_LISTEN", format!("127.0.0.1:{port}"))
            .env("TACHYON_JOBS__WORKERS", "0")
            .env("TACHYON_AUTH__BREACH_CHECK", "false")
            .env("RUST_LOG", "trace")
            .env("TACHYON_LIVE_PREVIEW__SITE_URL", "https://site.example")
            .envs(envs.iter().copied())
            .stderr(std::fs::File::create(log).unwrap())
            .spawn()
            .unwrap(),
    )
}

/// A port for a server a test starts, free when asked. Not one the OS picks: those come from
/// the ephemeral range (32768 up on Linux, 49152 up on macOS), which every client connection
/// the suite opens draws from too, so one could take it before the server binds. Below that,
/// spread by process ID so two runs on one machine rarely meet.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 20_000 + (std::process::id() % 1000) as u16 * 10;
    loop {
        let port = base + NEXT.fetch_add(1, Ordering::Relaxed) % 2000;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Sent as `?token=` on the setup page; it must never reach the log.
const QUERY_CANARY: &str = "QUERYLEAKCANARY7311";

/// The setup token from the `setup needed` line `tachyon serve` logs to `log`, waiting for it
/// a while, since the server listens before it logs it.
fn logged_setup_token(log: &std::path::Path) -> String {
    for _ in 0..100 {
        let stderr = std::fs::read_to_string(log).unwrap_or_default();
        if let Some(token) = stderr
            .split("/admin/setup#token=")
            .nth(1)
            .and_then(|t| t.split(' ').next())
        {
            return token.to_owned();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("no setup link in the log");
}

/// `{"key":"value"}`'s value in a JSON answer, or empty.
fn field(res: &str, key: &str) -> String {
    let after = res.split(&format!("\"{key}\":\"")).nth(1);
    after
        .and_then(|t| t.split('"').next())
        .unwrap_or_default()
        .to_owned()
}

/// The server as it runs, so a serve path that loses the peer's address is caught: without
/// it, every client would share one wrong-password limit, and sessions would record
/// `0.0.0.0`.
#[sqlx::test(migrations = false)]
async fn serve_knows_each_clients_address(pool: sqlx::PgPool) {
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let (server, up) = serve(&pool, port, &log, &[]);
    let mut session_token = String::new();
    let mut setup_token = String::new();
    let mut shared = None;
    let sessions = up.then(|| {
        setup_token = logged_setup_token(&log);
        let password = "a long enough passphrase";
        let setup = post(
            port,
            "/api/setup",
            &format!(
                r#"{{"email":"a@example.com","name":"Ada","password":"{password}","token":"{setup_token}"}}"#
            ),
        );
        assert!(setup.starts_with("HTTP/1.1 201"), "{setup}");
        // The old link's form, with the real token and with a canary: the query string is
        // never logged, so neither is.
        for token in [setup_token.as_str(), QUERY_CANARY] {
            http(
                port,
                &format!(
                    "GET /admin/setup?token={token} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                ),
            );
        }
        let login = post(
            port,
            "/api/auth/login",
            &format!(r#"{{"email":"a@example.com","password":"{password}","bearer":true}}"#),
        );
        session_token = field(&login, "token");
        let sessions = http(
            port,
            &format!(
                "GET /api/auth/sessions HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                 Authorization: Bearer {session_token}\r\n\r\n"
            ),
        );
        // The real share path: a draft, a minted link, then read with the token in the
        // header and again in the query. None of those secrets may reach the log.
        let authed = |method: &str, path: &str, token: &str, extra: &str, body: &str| {
            let len = body.len();
            http(
                port,
                &format!(
                    "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                     Authorization: Bearer {token}\r\n{extra}\
                     Content-Type: application/json\r\nContent-Length: {len}\r\n\r\n{body}"
                ),
            )
        };
        let schema = r#"{"slug":"posts","versions":{"drafts":true},
            "admin":{"preview":{"url":"/p/{path}","shareUrl":"/blog/{path}#token={token}"}},
            "fields":[{"name":"path","type":"text"}]}"#;
        authed("POST", "/api/admin/collections", &session_token, "", schema);
        let doc = authed("POST", "/api/posts", &session_token, "", r#"{"path":"a"}"#);
        let id = field(&doc, "id");
        let mint = format!("/api/posts/{id}/share");
        let share = field(&authed("POST", &mint, &session_token, "", "{}"), "token");
        let header = "Tachyon-Share: 1\r\n";
        let read = format!("/api/posts/{id}?draft=true");
        let by_header = authed("GET", &read, &share, header, "");
        // `?token=` is no credential: this read proves only that its URL isn't logged.
        let by_query = authed("GET", &format!("{read}&token={share}"), "", header, "");
        shared = Some((id, share, by_header, by_query));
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
    let (id, share, by_header, by_query) = shared.unwrap();
    assert!(share.starts_with("tcl_"), "no share token minted\n{stderr}");
    assert!(
        by_header.starts_with("HTTP/1.1 200"),
        "{by_header}\n{stderr}"
    );
    assert!(by_query.starts_with("HTTP/1.1 4"), "{by_query}\n{stderr}");
    // The reads were logged, so a secret missing from the log was left out, not unlogged.
    assert!(
        stderr.contains(&format!(r#""method":"GET","path":"/api/posts/{id}""#)),
        "no request was logged:\n{stderr}"
    );
    let secret_part = share.splitn(3, '_').nth(2).unwrap();
    // The base64url secret can hold `_`, so take everything after the second one.
    assert_eq!(
        secret_part.len(),
        43,
        "the share secret isn't 43 characters"
    );
    // The setup token is logged once, in the setup line, and nowhere else: not with the
    // request that sent it, even at `trace`.
    assert_eq!(setup_token.len(), 43, "no setup token logged");
    assert_eq!(
        stderr.matches(&setup_token).count(),
        1,
        "the setup token was logged outside its setup line"
    );
    assert!(
        stderr.contains(r#""path":"/admin/setup""#),
        "the setup page request wasn't logged:\n{stderr}"
    );
    assert!(
        !stderr.contains(QUERY_CANARY),
        "a setup URL's query reached the log"
    );
    for (what, secret) in [
        ("the share secret", secret_part),
        ("the share token", share.as_str()),
        ("the session token", session_token.as_str()),
    ] {
        // Name the leak, never print the secret itself.
        assert!(!stderr.contains(secret), "{what} reached stderr");
    }
}

/// A schema saved with `{token}` in `admin.preview.url`, before that was refused, still
/// loads, and the server says so once as it starts.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stored_token_in_a_preview_url_is_warned_of_at_startup(pool: sqlx::PgPool) {
    let schema = serde_json::json!({"slug": "posts", "versions": {"drafts": true},
        "admin": {"preview": {"url": "/p?token={token}"}},
        "fields": [{"name": "path", "type": "text"}]});
    tachyon_db::collections::create(&pool, &serde_json::from_value(schema).unwrap())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let (server, up) = serve(&pool, free_port(), &log, &[]);
    drop(server);
    let stderr = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(up, "the server never started listening:\n{stderr}");
    let warning = "`posts`: admin.preview.url has {token}, which no longer fills; \
                   Preview hands its token by postMessage";
    assert_eq!(stderr.matches(warning).count(), 1, "{stderr}");
}

fn get(port: u16, path: &str) -> String {
    try_get(port, path).unwrap()
}

fn try_get(port: u16, path: &str) -> Option<String> {
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    try_http(port, &request).ok()
}

/// A transaction holding `_sqlx_migrations` so a migrator waits until it ends.
#[allow(
    clippy::disallowed_methods,
    reason = "the lock is held open on purpose"
)]
async fn lock_migrations(pool: &sqlx::PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE _sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    lock
}

/// The server listens and answers its probes while a migration waits on a lock, and takes
/// traffic once the migration is through: a liveness probe mustn't kill it mid-migration.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_server_answers_while_its_migration_waits(pool: sqlx::PgPool) {
    let lock = lock_migrations(&pool).await;
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let server = spawn(&pool, port, &log, &[]);
    let stderr = || std::fs::read_to_string(&log).unwrap_or_default();
    let live = poll(port, "/healthz", |res| res.starts_with("HTTP/1.1 200"));
    assert!(live, "never answered /healthz:\n{}", stderr());
    let starting = poll(port, "/readyz", |res| {
        res.starts_with("HTTP/1.1 503") && res.contains(r#""starting":"starting""#)
    });
    assert!(starting, "/readyz never said starting:\n{}", stderr());
    let setup = get(port, "/api/setup");
    assert!(setup.starts_with("HTTP/1.1 503"), "{setup}\n{}", stderr());
    assert!(setup.contains("The server is starting up."), "{setup}");
    assert!(
        setup.to_ascii_lowercase().contains("retry-after: 5"),
        "{setup}"
    );
    lock.commit().await.unwrap();
    let ready = poll(port, "/readyz", |res| res.starts_with("HTTP/1.1 200"));
    assert!(ready, "never became ready:\n{}", stderr());
    let setup = get(port, "/api/setup");
    assert!(setup.starts_with("HTTP/1.1 200"), "{setup}\n{}", stderr());
    drop(server);
}

/// Sends `tachyon` SIGTERM.
#[cfg(unix)]
fn terminate(server: &Server) {
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &server.0.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

/// Polls `/readyz` until it answers 503, for up to 3 s: that answer, and when it came.
#[cfg(unix)]
fn draining(port: u16) -> (String, std::time::Instant) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let res = get(port, "/readyz");
        if res.starts_with("HTTP/1.1 503") || Instant::now() > deadline {
            return (res, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Polls until the server exits, for up to `within`: its exit, if it came.
#[cfg(unix)]
fn exited(server: &mut Server, within: std::time::Duration) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + within;
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            return Some(status);
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// On SIGTERM the server fails readiness at once and keeps serving for `shutdown_delay`, so
/// a load balancer stops sending it requests before it stops answering them.
#[cfg(unix)]
#[sqlx::test(migrations = false)]
async fn sigterm_turns_readyz_draining_before_the_server_stops(pool: sqlx::PgPool) {
    use std::time::Duration;
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let (mut server, up) = serve(
        &pool,
        port,
        &log,
        &[("TACHYON_SERVER__SHUTDOWN_DELAY", "3s")],
    );
    let stderr = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(up, "the server never started listening:\n{}", stderr());
    let ready = get(port, "/readyz");
    assert!(ready.starts_with("HTTP/1.1 200"), "{ready}\n{}", stderr());
    terminate(&server);
    // Draining isn't cached, so the first answer after the signal lands says so.
    let (first, at) = draining(port);
    assert!(first.starts_with("HTTP/1.1 503"), "{first}\n{}", stderr());
    // For the next second, well inside the 3 s delay, it keeps running and keeps saying so.
    while at.elapsed() < Duration::from_secs(1) {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "stopped early:\n{}",
            stderr()
        );
        let res = get(port, "/readyz");
        assert!(res.starts_with("HTTP/1.1 503"), "{res}");
        assert!(res.contains(r#""draining":"draining""#), "{res}");
        let live = get(port, "/healthz");
        assert!(live.starts_with("HTTP/1.1 200"), "{live}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = exited(&mut server, Duration::from_secs(15))
        .unwrap_or_else(|| panic!("the server never stopped:\n{}", stderr()));
    assert!(status.success(), "{status}\n{}", stderr());
}

/// A second SIGTERM during the delay stops the server at once, not when the delay ends.
#[cfg(unix)]
#[sqlx::test(migrations = false)]
async fn a_second_sigterm_skips_the_rest_of_the_delay(pool: sqlx::PgPool) {
    use std::time::Duration;
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let (mut server, up) = serve(
        &pool,
        port,
        &log,
        &[("TACHYON_SERVER__SHUTDOWN_DELAY", "5m")],
    );
    let stderr = || std::fs::read_to_string(&log).unwrap_or_default();
    assert!(up, "the server never started listening:\n{}", stderr());
    terminate(&server);
    let (first, _) = draining(port);
    assert!(first.starts_with("HTTP/1.1 503"), "{first}\n{}", stderr());
    terminate(&server);
    let status = exited(&mut server, Duration::from_secs(15))
        .unwrap_or_else(|| panic!("the second signal didn't stop it:\n{}", stderr()));
    assert!(status.success(), "{status}\n{}", stderr());
    assert!(stderr().contains("a second stop signal"), "{}", stderr());
}

/// Two servers started at once on an empty database both come up, with every migration
/// applied and startup heal's time indexes built. Each start runs the migrations under
/// sqlx's blocking lock, so a migration that waits on other sessions, such as a
/// `CREATE INDEX CONCURRENTLY`, would deadlock here (#584, #652).
#[sqlx::test(migrations = false)]
async fn two_servers_started_together_both_come_up(pool: sqlx::PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("a.log"), dir.path().join("b.log")];
    // Two calls never give the same port: each takes the next one.
    let ports = [free_port(), free_port()];
    let pool_ref = &pool;
    let started: Vec<(Server, bool)> = std::thread::scope(|s| {
        let both: Vec<_> = (0..2)
            .map(|i| {
                let (port, log) = (ports[i], &logs[i]);
                s.spawn(move || serve(pool_ref, port, log, &[]))
            })
            .collect();
        both.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let stderr = || {
        logs.each_ref()
            .map(|l| std::fs::read_to_string(l).unwrap_or_default())
    };
    for (i, (_, up)) in started.iter().enumerate() {
        assert!(up, "server {i} never started listening:\n{}", stderr()[i]);
    }
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied as usize, tachyon_db::MIGRATOR.iter().count());
    // Heal runs in the background after listening; it's done once all four are valid.
    let built = "SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
                 WHERE i.indisvalid AND c.relname IN \
                 ('documents_updated', 'documents_published_updated', 'documents_created', \
                  'jobs_failed')";
    let mut seen = 0_i64;
    for _ in 0..300 {
        seen = sqlx::query_scalar(built).fetch_one(&pool).await.unwrap();
        if seen == 4 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    drop(started);
    let logs = stderr();
    assert_eq!(seen, 4, "heal never built its indexes:\n{logs:?}");
    for log in &logs {
        assert!(!log.contains("couldn't drop indexes"), "{log}");
        assert!(!log.contains("couldn't build the indexes"), "{log}");
        assert!(!log.contains("deadlock"), "{log}");
    }
}

/// `tachyon <args>` against the test database `pool` names, run in `dir`, with no
/// `RUST_LOG`: its exit, stdout and stderr.
fn tachyon(pool: &sqlx::PgPool, dir: &std::path::Path, args: &[&str]) -> (bool, String, String) {
    let db = pool.connect_options().get_database().unwrap().to_owned();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(&db);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") || k == "RUST_LOG" {
            cmd.env_remove(k);
        }
    }
    let out = cmd
        .args(args)
        .current_dir(dir)
        .env("TACHYON_DATABASE_URL", url.as_str())
        .output()
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

/// Postgres's notices (`relation "_sqlx_migrations" already exists, skipping`) are the
/// database talking to itself: a schema command run again prints only its own output.
/// A real error still says so.
#[sqlx::test(migrations = false)]
async fn schema_apply_prints_no_postgres_notices(pool: sqlx::PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let schema =
        r#"{"collections": [{"slug": "posts", "fields": [{"name": "title", "type": "text"}]}]}"#;
    std::fs::write(dir.path().join("schema.json"), schema).unwrap();
    let apply = ["schema", "apply", "schema.json", "--yes"];
    let (ok, _, stderr) = tachyon(&pool, dir.path(), &apply);
    assert!(ok, "{stderr}");
    let (ok, stdout, stderr) = tachyon(&pool, dir.path(), &apply);
    assert!(ok, "{stdout}{stderr}");
    assert_eq!(stderr, "", "{stdout}");
    std::fs::write(dir.path().join("schema.json"), "{").unwrap();
    let (ok, _, stderr) = tachyon(&pool, dir.path(), &apply);
    assert!(!ok && !stderr.is_empty(), "{stderr}");
}

/// The second line says whether this binary carries the admin, so a release can check it
/// without a database.
#[test]
fn version_reports_the_admin_on_line_two() {
    let out = Command::new(env!("CARGO_BIN_EXE_tachyon"))
        .arg("--version")
        .env_remove("TACHYON_DATABASE_URL")
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(lines[0], concat!("tachyon ", env!("CARGO_PKG_VERSION")));
    assert!(
        ["admin: built", "admin: not built"].contains(&lines[1]),
        "{stdout}"
    );
}

/// A stop signal while a migration waits stops the server cleanly, without waiting for it.
#[cfg(unix)]
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_sigterm_while_migrating_stops_cleanly(pool: sqlx::PgPool) {
    let lock = lock_migrations(&pool).await;
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let mut server = spawn(&pool, port, &log, &[]);
    let stderr = || std::fs::read_to_string(&log).unwrap_or_default();
    let live = poll(port, "/healthz", |res| res.starts_with("HTTP/1.1 200"));
    assert!(live, "never answered /healthz:\n{}", stderr());
    terminate(&server);
    let status = exited(&mut server, std::time::Duration::from_secs(15))
        .unwrap_or_else(|| panic!("the server never stopped:\n{}", stderr()));
    assert!(status.success(), "{status}\n{}", stderr());
    assert!(
        stderr().contains("stopped before startup finished"),
        "{}",
        stderr()
    );
    lock.rollback().await.unwrap();
}

/// A migration that fails after the server listens still ends it with an error, rather
/// than leaving it up answering 503s.
#[cfg(unix)]
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_migration_after_listening_exits_non_zero(pool: sqlx::PgPool) {
    // A row left dirty by an earlier failed run: the migrator refuses to go on.
    sqlx::query(
        "UPDATE _sqlx_migrations SET success = false \
         WHERE version = (SELECT max(version) FROM _sqlx_migrations)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let mut server = spawn(&pool, free_port(), &log, &[]);
    let stderr = || std::fs::read_to_string(&log).unwrap_or_default();
    let status = exited(&mut server, std::time::Duration::from_secs(30))
        .unwrap_or_else(|| panic!("the server never stopped:\n{}", stderr()));
    assert!(!status.success(), "{status}\n{}", stderr());
    assert!(
        stderr().contains(r#""message":"listening""#),
        "{}",
        stderr()
    );
}

/// `tachyon health args` with no inherited `TACHYON_*` settings, run in `dir`.
fn health(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    cmd.arg("health")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn tachyon_health_exits_zero_when_ready_and_one_when_not(pool: sqlx::PgPool) {
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let (_server, up) = serve(&pool, port, &log, &[]);
    assert!(
        up,
        "the server never started:\n{}",
        std::fs::read_to_string(&log).unwrap_or_default()
    );
    let live_url = format!("http://127.0.0.1:{port}");
    let out = health(dir.path(), &["--url", &live_url]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ready");
    let out = health(dir.path(), &["--url", &live_url, "--live"]);
    assert!(out.status.success(), "{out:?}");
    // No --url: the address comes from TACHYON_LISTEN.
    let out = health_at(dir.path(), port, &[]);
    assert!(out.status.success(), "{out:?}");
    let closed = format!("http://127.0.0.1:{}", free_port());
    let out = health(dir.path(), &["--url", &closed]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn tachyon_health_names_what_is_not_ready(pool: sqlx::PgPool) {
    let lock = lock_migrations(&pool).await;
    let port = free_port();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("stderr.log");
    let _server = spawn(&pool, port, &log, &[]);
    let starting = poll(port, "/readyz", |res| res.starts_with("HTTP/1.1 503"));
    assert!(
        starting,
        "never answered 503:\n{}",
        std::fs::read_to_string(&log).unwrap_or_default()
    );
    let out = health_at(dir.path(), port, &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.starts_with("not ready: ") && said.contains("starting"),
        "{said}"
    );
    let out = health_at(dir.path(), port, &["--live"]);
    assert!(out.status.success(), "{out:?}");
    lock.commit().await.unwrap();
}

#[test]
fn tachyon_health_reports_a_missing_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = health(dir.path(), &["--config", "missing.toml"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing.toml"));
}

#[test]
fn tachyon_health_never_reads_the_database_settings() {
    let dir = tempfile::tempdir().unwrap();
    let out = health_at(dir.path(), free_port(), &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("database_url"));
}

/// `health` with no --url, finding the server through `TACHYON_LISTEN`.
fn health_at(dir: &std::path::Path, port: u16, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    cmd.arg("health")
        .args(args)
        .env("TACHYON_LISTEN", format!("127.0.0.1:{port}"))
        .current_dir(dir)
        .output()
        .unwrap()
}

/// `tachyon setup-token` prints a new link each time, each replacing the last, and refuses
/// once setup is done.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_token_cli_replaces_it_and_refuses_after_setup(pool: sqlx::PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let token = |out: &str| {
        let link = out.trim();
        let token = link
            .strip_prefix("http://localhost:3000/admin/setup#token=")
            .unwrap_or_else(|| panic!("not a setup link: {link}"));
        assert_eq!(token.len(), 43, "{link}");
        token.to_owned()
    };
    let hash = |token: &str| -> Vec<u8> {
        use sha2::Digest;
        sha2::Sha256::digest(token.as_bytes()).to_vec()
    };
    let (ok, first, stderr) = tachyon(&pool, dir.path(), &["setup-token"]);
    assert!(ok, "{stderr}");
    let first = token(&first);
    let (ok, second, stderr) = tachyon(&pool, dir.path(), &["setup-token"]);
    assert!(ok, "{stderr}");
    let second = token(&second);
    assert_ne!(first, second);
    // Only the hash is kept, and only the newest.
    let stored = tachyon_db::auth::setup_token_hash(&pool).await.unwrap();
    assert_eq!(stored, Some(hash(&second)));

    let users = tachyon_db::auth::ensure_users_collection(&pool)
        .await
        .unwrap();
    let new = tachyon_db::auth::NewAccount {
        email: "a@example.com",
        name: "Ada",
        password_hash: "h",
        role: "admin",
    };
    let stale = tachyon_db::auth::create_account(&pool, &users, &new, Some(&hash(&first))).await;
    assert!(matches!(stale, Err(tachyon_db::DbError::SetupToken)));
    tachyon_db::auth::create_account(&pool, &users, &new, Some(&hash(&second)))
        .await
        .unwrap();

    let (ok, out, stderr) = tachyon(&pool, dir.path(), &["setup-token"]);
    assert!(!ok, "{out}");
    assert!(out.is_empty(), "{out}");
    assert!(stderr.contains("setup is done already"), "{stderr}");
    assert_eq!(
        tachyon_db::auth::setup_token_hash(&pool).await.unwrap(),
        None
    );
}
