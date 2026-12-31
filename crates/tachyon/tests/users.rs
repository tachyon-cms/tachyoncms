//! `tachyon users` as a process, against a server's database: the host's way back in.

mod support;

use std::io::Write;
use std::process::{Command, Stdio};

use reqwest::Method;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Admin, PASSWORD};
use uuid::Uuid;

const NEW: &str = "a brand new passphrase";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// `tachyon users <args>` on `pool`'s database, in an empty directory (kept until the
/// command ends), with no inherited TACHYON_* settings and stdout and stderr piped.
fn command(pool: &PgPool, args: &[&str]) -> (Command, tempfile::TempDir) {
    let db = pool.connect_options().get_database().unwrap().to_owned();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(&db);
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tachyon"));
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("TACHYON_") {
            cmd.env_remove(k);
        }
    }
    cmd.arg("users")
        .args(args)
        .current_dir(dir.path())
        .env("TACHYON_DATABASE_URL", url.as_str())
        .env("TACHYON_AUTH__BREACH_CHECK", "false")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    (cmd, dir)
}

/// [`command`] with `stdin` piped in (so never a terminal) and `env` on top.
async fn tachyon(pool: &PgPool, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Run {
    let (mut cmd, _dir) = command(pool, args);
    cmd.envs(env.iter().copied()).stdin(Stdio::piped());
    let stdin = stdin.to_owned();
    // Off the test's runtime, which serves the API and the breach stub meanwhile.
    let out = tokio::task::spawn_blocking(move || {
        let mut child = cmd.spawn().unwrap();
        // A command that refuses before reading may have closed its end already.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// A sign-in from nobody's session: its status.
async fn login(admin: &Admin, email: &str, password: &str) -> u16 {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/api/auth/login", admin.base))
        .json(&json!({"email": email, "password": password, "bearer": true}))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn user_id(pool: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A failure count of `user` (nil for a client on every account) from `client` (empty for
/// everywhere), locked for the next 15 minutes when `locked`.
async fn failures(pool: &PgPool, user: Uuid, client: &str, locked: bool) {
    sqlx::query(
        "INSERT INTO login_failures (user_id, client, failures, locked_until)
         VALUES ($1, $2, 50, CASE WHEN $3 THEN now() + interval '15 minutes' END)
         ON CONFLICT (user_id, client) DO UPDATE
           SET failures = 50, locked_until = excluded.locked_until",
    )
    .bind(user)
    .bind(client)
    .bind(locked)
    .execute(pool)
    .await
    .unwrap();
}

async fn sessions(pool: &PgPool, user: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn password_in() -> String {
    format!("{NEW}\n")
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_changes_it_and_the_old_one_fails(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    // Failures counted but nothing locked: the command clears them, and doesn't claim a
    // lockout.
    let id = user_id(&pool, "admin@example.com").await;
    failures(&pool, id, "192.0.2.9", false).await;
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(!run.stdout.contains("lockout"), "{}", run.stdout);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM login_failures WHERE user_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(login(&admin, "admin@example.com", NEW).await, 200);
    assert_eq!(login(&admin, "admin@example.com", PASSWORD).await, 401);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_ends_every_session(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let id = user_id(&pool, "admin@example.com").await;
    assert_eq!(login(&admin, "admin@example.com", PASSWORD).await, 200);
    let before = sessions(&pool, id).await;
    assert!(before >= 2);
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.starts_with(&format!(
            "Password set for admin@example.com. Ended {before} sessions."
        )),
        "{}",
        run.stdout
    );
    assert_eq!(sessions(&pool, id).await, 0);
    assert_eq!(admin.send(Method::GET, "/api/auth/me", None).await.0, 401);
    admin.close().await;
}

/// The exit criterion: the only Admin, locked from two clients and for everyone, signs in
/// again after one command on the host.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_clears_both_kinds_of_lock(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let id = user_id(&pool, "admin@example.com").await;
    for client in ["127.0.0.1", "192.0.2.1", ""] {
        failures(&pool, id, client, true).await;
    }
    assert_ne!(login(&admin, "admin@example.com", PASSWORD).await, 200);
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.contains("Cleared the lockout."),
        "{}",
        run.stdout
    );
    // The command ended the session that let 127.0.0.1 past the lock for everyone, so this
    // passes only if that lock went too.
    assert_eq!(login(&admin, "admin@example.com", NEW).await, 200);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_nil_user_client_rows_stay(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let id = user_id(&pool, "admin@example.com").await;
    failures(&pool, Uuid::nil(), "192.0.2.1", false).await;
    failures(&pool, id, "192.0.2.1", true).await;
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    // Signing in leaves the setup's client a nil-user row too; every row left is one.
    let rows: Vec<(Uuid, String, i32)> =
        sqlx::query_as("SELECT user_id, client, failures FROM login_failures ORDER BY 1, 2")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(rows.iter().all(|r| r.0.is_nil()), "{rows:?}");
    assert!(
        rows.contains(&(Uuid::nil(), "192.0.2.1".to_owned(), 50)),
        "{rows:?}"
    );
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_writes_one_host_audit_row(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let id = user_id(&pool, "admin@example.com").await;
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let rows: Vec<(String, Option<Uuid>, String, String, Uuid, Value)> = sqlx::query_as(
        "SELECT actor_type, actor_id, action, subject_type, subject_id, detail FROM audit_log",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (actor, actor_id, action, subject, subject_id, detail) = &rows[0];
    assert_eq!(
        (actor.as_str(), *actor_id, action.as_str(), subject.as_str()),
        ("host", None, "user.password_set", "user")
    );
    assert_eq!(*subject_id, id);
    assert!(detail["host"].is_string(), "{detail}");
    assert!(detail.get("os_user").is_some(), "{detail}");
    let text = detail.to_string();
    for secret in ["password", "$argon2", NEW] {
        assert!(!text.contains(secret), "{text}");
    }
    for out in [&run.stdout, &run.stderr] {
        assert!(!out.contains(NEW) && !out.contains("$argon2"), "{out}");
    }
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_applies_the_api_rules(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        "elevenchars\n",
        &[],
    )
    .await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(
        run.stderr
            .contains("a password needs at least 12 characters"),
        "{}",
        run.stderr
    );
    assert_eq!(login(&admin, "admin@example.com", PASSWORD).await, 200);
    admin.close().await;
}

/// A stand-in for the breach service that knows one password.
async fn breach_stub(known: &'static str) -> String {
    use axum::extract::Path;
    use sha1::Digest;
    let hash = hex::encode_upper(sha1::Sha1::digest(known.as_bytes()));
    let (prefix, suffix) = (hash[..5].to_owned(), hash[5..].to_owned());
    let app = axum::Router::new().route(
        "/range/{prefix}",
        axum::routing::get(move |Path(p): Path<String>| {
            let body = if p == prefix {
                format!("{suffix}:7\r\n")
            } else {
                String::new()
            };
            async move { body }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_honours_the_breach_check(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let url = breach_stub(NEW).await;
    let env = [
        ("TACHYON_AUTH__BREACH_CHECK", "true"),
        ("TACHYON_AUTH__BREACH_CHECK_URL", url.as_str()),
    ];
    let args = ["set-password", "admin@example.com"];
    let run = tachyon(&pool, &args, &password_in(), &env).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(
        run.stderr
            .contains("This password has appeared in a data breach. Choose another."),
        "{}",
        run.stderr
    );
    // One the stub doesn't know goes through the same check.
    let run = tachyon(&pool, &args, "another fine passphrase\n", &env).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_password_flag_is_rejected(pool: PgPool) {
    let args = ["set-password", "a@b.co", "--password", "x"];
    let run = tachyon(&pool, &args, "", &[]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert!(run.stderr.contains("--password"), "{}", run.stderr);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn mismatched_migrations_are_refused_and_nothing_migrates(pool: PgPool) {
    let newest: i64 = sqlx::query_scalar(
        "DELETE FROM _sqlx_migrations
         WHERE version = (SELECT max(version) FROM _sqlx_migrations) RETURNING version",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for args in [&["list"][..], &["set-password", "admin@example.com"]] {
        let run = tachyon(&pool, args, &password_in(), &[]).await;
        assert_eq!(run.code, 1, "{}", run.stderr);
        assert!(
            run.stderr.contains(
                "the database's migrations don't match this binary; run the same version as the server"
            ),
            "{}",
            run.stderr
        );
    }
    let back: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version = $1")
        .bind(newest)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(back, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unknown_email_says_so(pool: PgPool) {
    for command in ["set-password", "make-admin"] {
        let run = tachyon(&pool, &[command, "x@example.com"], &password_in(), &[]).await;
        assert_eq!(run.code, 1, "{}", run.stderr);
        assert!(
            run.stderr
                .contains("no account has the email x@example.com"),
            "{}",
            run.stderr
        );
    }
}

async fn viewer(admin: &Admin) {
    let user = json!({"email": "viewer@example.com", "name": "Vi", "password": PASSWORD, "role": "viewer"});
    let (status, res) = admin.send(Method::POST, "/api/users", Some(user)).await;
    assert_eq!(status, 201, "{res}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn make_admin_promotes_a_viewer(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    viewer(&admin).await;
    let run = tachyon(&pool, &["make-admin", "viewer@example.com"], "", &[]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let role: String = sqlx::query_scalar("SELECT role FROM accounts WHERE email = $1")
        .bind("viewer@example.com")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "admin");
    let (action, detail): (String, Value) =
        sqlx::query_as("SELECT action, detail FROM audit_log WHERE actor_type = 'host'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(action, "user.role_set");
    assert_eq!(
        (&detail["from"], &detail["to"]),
        (&json!("viewer"), &json!("admin"))
    );
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn list_shows_roles_and_lockout_state(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    viewer(&admin).await;
    let id = user_id(&pool, "admin@example.com").await;
    for client in ["", "192.0.2.1", "192.0.2.2"] {
        failures(&pool, id, client, true).await;
    }
    // Counted but not locked: not a lock.
    failures(&pool, id, "192.0.2.3", false).await;
    let run = tachyon(&pool, &["list", "--json"], "", &[]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let list: Value = serde_json::from_str(&run.stdout).unwrap();
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["email"], "admin@example.com");
    assert_eq!(list[0]["role"], "admin");
    let lock = list[0]["lockout"].as_str().unwrap();
    assert!(lock.contains("locked for everyone until "), "{lock}");
    assert!(lock.contains("locked from 2 addresses"), "{lock}");
    assert_eq!(list[1]["role"], "viewer");
    assert!(list[1]["lockout"].is_null());
    let run = tachyon(&pool, &["list", "--json", "--role", "viewer"], "", &[]).await;
    let list: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["email"], "viewer@example.com");
    admin.close().await;
}

/// How many of the account's API keys still work.
async fn live_keys(pool: &PgPool, email: &str) -> i64 {
    let id = user_id(pool, email).await;
    sqlx::query_scalar("SELECT count(*) FROM api_keys WHERE user_id = $1 AND revoked_at IS NULL")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// As a password change in the admin does: a key made by whoever had the account
/// mustn't outlive the password.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_revokes_the_keys(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    for _ in 0..2 {
        support::key(&admin, &["*:read:drafts"]).await;
    }
    let run = tachyon(
        &pool,
        &["set-password", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("Revoked 2 API keys."), "{}", run.stdout);
    assert_eq!(live_keys(&pool, "admin@example.com").await, 0);
    let detail: Value = sqlx::query_scalar("SELECT detail FROM audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(detail["keys_revoked"], 2, "{detail}");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn set_password_keep_keys_leaves_them_working(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    for _ in 0..2 {
        support::key(&admin, &["*:read:drafts"]).await;
    }
    let run = tachyon(
        &pool,
        &["set-password", "--keep-keys", "admin@example.com"],
        &password_in(),
        &[],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("This account has 2 live API keys; they still work."),
        "{}",
        run.stdout
    );
    assert_eq!(live_keys(&pool, "admin@example.com").await, 2);
    let detail: Value = sqlx::query_scalar("SELECT detail FROM audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(detail["keys_revoked"], 0, "{detail}");
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_changed_migration_is_refused(pool: PgPool) {
    sqlx::query(
        "UPDATE _sqlx_migrations SET checksum = decode('00', 'hex')
         WHERE version = (SELECT max(version) FROM _sqlx_migrations)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let run = tachyon(&pool, &["list"], "", &[]).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(
        run.stderr
            .contains("the database's migrations don't match this binary"),
        "{}",
        run.stderr
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unknown_role_names_the_roles(pool: PgPool) {
    let run = tachyon(&pool, &["list", "--role", "admn"], "", &[]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert!(
        run.stderr.contains("'admn'") && run.stderr.contains("admin, author, editor, viewer"),
        "{}",
        run.stderr
    );
}

/// What `set-password` did on a terminal: its exit code, what the terminal echoed, what it
/// said on stderr, and whether echo was on again after it ended.
struct OnTerminal {
    code: i32,
    echoed: String,
    stderr: String,
    echo_after: bool,
}

/// `cmd` with a pseudo-terminal as stdin. At the first prompt it sends SIGINT when
/// `interrupt`, else types `lines`.
fn on_terminal(mut cmd: Command, interrupt: bool, lines: &str) -> OnTerminal {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{LocalModes, tcgetattr};
    use std::io::Read;
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let terminal = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    // Kept open here, so its settings can be read after the command ends.
    let kept = terminal.try_clone().unwrap();
    let mut child = cmd.stdin(Stdio::from(terminal)).spawn().unwrap();
    // Every read and wait below blocks, so a hung command would stall the run until the CI
    // job's own timeout. Past a minute it's killed, which ends them, and the test fails.
    let pid = rustix::process::Pid::from_child(&child);
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let hung = finished.recv_timeout(std::time::Duration::from_secs(60))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if hung {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        hung
    });
    let hung = |said: &[u8]| -> ! {
        panic!(
            "set-password on a terminal didn't finish within 60 s; it said: {}",
            String::from_utf8_lossy(said)
        )
    };
    let mut stderr = child.stderr.take().unwrap();
    let mut said = Vec::new();
    while !said.ends_with(b"New password: ") {
        let mut byte = [0];
        if stderr.read(&mut byte).unwrap() == 0 {
            let _ = done.send(());
            if watchdog.join().unwrap() {
                hung(&said);
            }
            panic!(
                "ended before the prompt: {}",
                String::from_utf8_lossy(&said)
            );
        }
        said.push(byte[0]);
    }
    // Echo is off by now: the prompt comes after it's turned off.
    let mut master = std::fs::File::from(master);
    if interrupt {
        rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    } else {
        master.write_all(lines.as_bytes()).unwrap();
    }
    stderr.read_to_end(&mut said).unwrap();
    let status = child.wait().unwrap();
    let _ = done.send(());
    if watchdog.join().unwrap() {
        hung(&said);
    }
    // Whatever the terminal echoed is waiting on the master; nothing more is coming.
    rustix::fs::fcntl_setfl(&master, rustix::fs::OFlags::NONBLOCK).unwrap();
    let mut echoed = Vec::new();
    let _ = master.read_to_end(&mut echoed);
    OnTerminal {
        code: status.code().unwrap_or(-1),
        echoed: String::from_utf8_lossy(&echoed).into_owned(),
        stderr: String::from_utf8_lossy(&said).into_owned(),
        echo_after: tcgetattr(&kept)
            .unwrap()
            .local_modes
            .contains(LocalModes::ECHO),
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_terminal_hides_the_password_and_asks_again_on_a_mismatch(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let (cmd, _dir) = command(&pool, &["set-password", "admin@example.com"]);
    let lines = format!("one passphrase typed\nanother one typed\n{NEW}\n{NEW}\n");
    let run = tokio::task::spawn_blocking(move || on_terminal(cmd, false, &lines))
        .await
        .unwrap();
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stderr.contains("Those don't match. Try again."),
        "{}",
        run.stderr
    );
    assert!(run.echoed.trim().is_empty(), "echoed {:?}", run.echoed);
    assert!(run.echo_after);
    assert_eq!(login(&admin, "admin@example.com", NEW).await, 200);
    admin.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ctrl_c_at_the_prompt_leaves_echo_on(pool: PgPool) {
    let (_, admin) = support::serve(pool.clone()).await;
    let (cmd, _dir) = command(&pool, &["set-password", "admin@example.com"]);
    let run = tokio::task::spawn_blocking(move || on_terminal(cmd, true, ""))
        .await
        .unwrap();
    assert_eq!(run.code, 130, "{}", run.stderr);
    assert!(run.echo_after);
    assert_eq!(login(&admin, "admin@example.com", PASSWORD).await, 200);
    admin.close().await;
}
