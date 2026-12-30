//! `tachyon users`: the host's way back in when nobody can sign in as an Admin. It runs
//! where the database's credentials already are, so it gives nothing that access to the
//! host doesn't, and every change it makes lands in the audit log as the host's.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, bail};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::AuthState;
use tachyon_db::audit::{self, Actor, Entry};
use tachyon_db::auth::{self, LockState};
use tachyon_db::{End, in_tx};
use time::format_description::well_known::Rfc3339;

/// The account with `email`, or the refusal that names it.
/// The account `email` names: its ID and stored email, and never its password hash, which
/// no command here needs.
struct Named {
    user_id: uuid::Uuid,
    email: String,
}

async fn account(pool: &PgPool, email: &str) -> anyhow::Result<Named> {
    let a = auth::account_by_email(pool, email)
        .await?
        .with_context(|| format!("no account has the email {email}"))?;
    Ok(Named {
        user_id: a.user_id,
        email: a.email,
    })
}

/// Who ran the command, for the audit log: the OS user and the machine.
fn host_detail() -> serde_json::Map<String, Value> {
    let os_user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok();
    let host = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    let mut detail = serde_json::Map::new();
    detail.insert("os_user".into(), os_user.into());
    detail.insert("host".into(), host.into());
    detail
}

fn plural(n: impl Into<i64>, one: &str, many: &str) -> String {
    let n = n.into();
    format!("{n} {}", if n == 1 { one } else { many })
}

/// How `lock` reads in a list, or `None` when the account isn't locked.
fn lock_text(lock: &LockState) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(until) = lock.everyone_until {
        let until = until.format(&Rfc3339).unwrap_or_else(|_| until.to_string());
        parts.push(format!("locked for everyone until {until}"));
    }
    if lock.addresses > 0 {
        parts.push(format!(
            "locked from {}",
            plural(lock.addresses, "address", "addresses")
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

pub async fn list(pool: &PgPool, role: Option<&str>, as_json: bool) -> anyhow::Result<()> {
    let rows: Vec<_> = auth::list_accounts(pool, role)
        .await?
        .into_iter()
        .map(|a| {
            let lock = lock_text(&a.lock);
            (a, lock)
        })
        .collect();
    if as_json {
        let list: Vec<Value> = rows
            .iter()
            .map(|(a, lock)| json!({"email": a.email, "role": a.role, "lockout": lock}))
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    let width = rows.iter().map(|(a, _)| a.email.len()).max().unwrap_or(0);
    for (a, lock) in &rows {
        let lock = lock.as_deref().unwrap_or("");
        println!("{:width$}  {:10}  {lock}", a.email, a.role);
    }
    Ok(())
}

pub async fn set_password(
    pool: &PgPool,
    auth: &AuthState,
    email: &str,
    keep_keys: bool,
) -> anyhow::Result<()> {
    let account = account(pool, email).await?;
    let password = read_password().await?;
    let hash = auth
        .checked_hash(&password, &account.email)
        .await
        .map_err(anyhow::Error::msg)?;
    drop(password);
    let id = account.user_id;
    let (sessions, was_locked, keys) = in_tx::<_, anyhow::Error>(pool, async |tx| {
        auth::lock_live_user(tx, id).await?;
        auth::set_password(&mut *tx, id, &hash).await?;
        let was_locked = auth::clear_account_failures(&mut *tx, id).await?;
        let sessions = auth::revoke_all_sessions(&mut *tx, id).await?;
        let keys = auth::live_key_count(&mut *tx, id).await?;
        if !keep_keys {
            auth::revoke_api_keys(&mut *tx, id).await?;
        }
        let mut detail = host_detail();
        detail.insert(
            "keys_revoked".into(),
            (if keep_keys { 0 } else { keys }).into(),
        );
        let entry = Entry {
            actor: Actor::Host,
            action: "user.password_set",
            subject: Some(("user", id)),
            client: None,
            detail: Value::Object(detail),
        };
        audit::write(tx, &entry).await?;
        Ok(End::Commit((sessions, was_locked, keys)))
    })
    .await?;
    let ended = plural(i64::try_from(sessions)?, "session", "sessions");
    let mut said = format!("Password set for {}. Ended {ended}.", account.email);
    if was_locked {
        said.push_str(" Cleared the lockout.");
    }
    println!("{said}");
    if keys > 0 && keep_keys {
        let says = if keys == 1 {
            "live API key; it still works"
        } else {
            "live API keys; they still work"
        };
        println!("This account has {keys} {says}.");
    } else if keys > 0 {
        println!("Revoked {}.", plural(keys, "API key", "API keys"));
    }
    Ok(())
}

pub async fn make_admin(pool: &PgPool, email: &str) -> anyhow::Result<()> {
    let account = account(pool, email).await?;
    let id = account.user_id;
    let from = in_tx::<_, anyhow::Error>(pool, async |tx| {
        auth::lock_live_user(tx, id).await?;
        let from = auth::role_locked(tx, id).await?;
        if from == "admin" {
            return Ok(End::Rollback(from));
        }
        auth::set_role(tx, id, "admin").await?;
        let mut detail = host_detail();
        detail.insert("from".into(), from.clone().into());
        detail.insert("to".into(), "admin".into());
        let entry = Entry {
            actor: Actor::Host,
            action: "user.role_set",
            subject: Some(("user", id)),
            client: None,
            detail: Value::Object(detail),
        };
        audit::write(tx, &entry).await?;
        Ok(End::Commit(from))
    })
    .await?;
    if from == "admin" {
        println!("{} is already an Admin.", account.email);
    } else {
        println!("{} is now an Admin (was {from}).", account.email);
    }
    Ok(())
}

/// The new password: from a terminal, typed twice without echo until both match; otherwise
/// the first line of stdin. Never from a flag or the environment, where other users of the
/// host or the shell's history could read it.
async fn read_password() -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        return Ok(strip_newline(line));
    }
    // Ctrl+C is caught from before echo goes off until the command ends, so it can never
    // leave the terminal silent: at the prompt, the terminal is put back (by `echo`'s drop)
    // first. Later, during the hash or the transaction, it ends the process as it would
    // have anyway; the transaction, uncommitted, rolls back with the connection.
    let mut ctrl_c = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let echo = NoEcho::start()?;
    let read = tokio::select! {
        read = tokio::task::spawn_blocking(prompt_twice) => read,
        _ = ctrl_c.recv() => {
            drop(echo);
            eprintln!();
            std::process::exit(130);
        }
    };
    drop(echo);
    tokio::spawn(async move {
        ctrl_c.recv().await;
        std::process::exit(130);
    });
    read?
}

fn prompt_twice() -> anyhow::Result<String> {
    loop {
        let first = prompt("New password: ")?;
        let again = prompt("Again: ")?;
        if first == again {
            return Ok(first);
        }
        eprintln!("Those don't match. Try again.");
    }
}

fn prompt(label: &str) -> anyhow::Result<String> {
    let mut err = std::io::stderr();
    err.write_all(label.as_bytes())?;
    err.flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("no password given");
    }
    Ok(strip_newline(line))
}

fn strip_newline(mut line: String) -> String {
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    line
}

/// Echo turned off on the terminal on stdin until dropped, which puts back what was there.
/// The newline after each answer is still echoed, so prompts don't run together.
struct NoEcho(rustix::termios::Termios);

impl NoEcho {
    fn start() -> anyhow::Result<Self> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let stdin = std::io::stdin();
        let saved = tcgetattr(&stdin).context("reading the terminal's settings")?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        quiet.local_modes.insert(LocalModes::ECHONL);
        tcsetattr(&stdin, OptionalActions::Flush, &quiet).context("turning echo off")?;
        Ok(Self(saved))
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &self.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_text_names_each_kind_of_lock() {
        assert_eq!(lock_text(&LockState::default()), None);
        let until = time::macros::datetime!(2027-01-05 10:00 UTC);
        let lock = LockState {
            everyone_until: Some(until),
            addresses: 1,
        };
        assert_eq!(
            lock_text(&lock).unwrap(),
            "locked for everyone until 2027-01-05T10:00:00Z; locked from 1 address"
        );
    }

    #[test]
    fn only_the_line_ending_is_stripped() {
        assert_eq!(strip_newline(" a b \r\n".into()), " a b ");
        assert_eq!(strip_newline("a\n".into()), "a");
        assert_eq!(strip_newline("a".into()), "a");
    }
}
