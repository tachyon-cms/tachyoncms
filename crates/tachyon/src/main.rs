//! The `tachyon` binary.

mod client;
mod config;
mod content;
mod health_cmd;
mod schema_cmd;
mod users_cmd;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing_subscriber::EnvFilter;

use config::Config;

#[derive(Parser)]
#[command(name = "tachyon", version, about = "TachyonCMS server")]
struct Cli {
    /// Config file for serve, migrate, schema and users. Without it, they read tachyon.toml if it
    /// exists. Every setting can also come from a TACHYON_* environment variable.
    #[arg(long, global = true)]
    config: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run pending migrations, then serve the API.
    Serve,
    /// Run pending migrations and exit.
    Migrate,
    /// Keep collection schemas in a JSON file: export, compare, apply.
    Schema {
        #[command(subcommand)]
        command: SchemaCommand,
    },
    /// Ask a running server if it is ready (or, with --live, alive). Exits 0 if so. Never
    /// touches the database.
    Health {
        /// The server's address. Default: listen from TACHYON_LISTEN or the config file.
        #[arg(long)]
        url: Option<String>,
        /// Check /healthz instead of /readyz.
        #[arg(long)]
        live: bool,
    },
    /// Print a new link to the admin's setup. Only before setup.
    ///
    /// Running it again retires any link already printed or logged: use it when setup waits,
    /// so the link in the server's log stops working. During a rolling upgrade of an install
    /// that was never set up, replicas older than the setup token still accept setup without
    /// one until they're replaced.
    SetupToken,
    /// Keep a server's content as a folder of Markdown and JSON files. Uses TACHYON_API_KEY.
    Content {
        #[command(subcommand)]
        command: ContentCommand,
    },
    /// See, recover and promote accounts from the host, such as an Admin locked out. Never
    /// migrates: the database must be at this binary's version.
    Users {
        #[command(subcommand)]
        command: UsersCommand,
    },
}

#[derive(Subcommand)]
enum UsersCommand {
    /// Every account, with its role and whether it's locked out.
    List {
        /// Only accounts with this role, such as admin.
        #[arg(long)]
        role: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Set an account's password, end its sessions, revoke its API keys and clear its
    /// lockout. Asks for the password on a terminal, or reads one line from stdin.
    SetPassword {
        email: String,
        /// Leave the account's API keys working. Without it they're revoked, as a password
        /// change in the admin revokes them: a key made by whoever had the account outlives
        /// the password otherwise.
        #[arg(long)]
        keep_keys: bool,
    },
    /// Make an account an Admin.
    MakeAdmin { email: String },
}

#[derive(Subcommand)]
enum ContentCommand {
    /// Create and update documents from the files in a folder.
    Push(content::PushArgs),
    /// Write a server's documents to a folder as files push reads back.
    Pull(content::PullArgs),
}

#[derive(Subcommand)]
enum SchemaCommand {
    /// Write every collection's schema as JSON.
    Export {
        /// File to write. Prints to stdout when omitted.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Show what applying a schema file would change, without changing anything.
    Diff {
        file: PathBuf,
        /// Rename a field instead of removing it and adding a new one: collection:field=new_name
        #[arg(long = "rename")]
        renames: Vec<String>,
    },
    /// Apply a schema file. Changes that delete or retype data need --yes.
    Apply {
        file: PathBuf,
        /// Rename a field instead of removing it and adding a new one: collection:field=new_name
        #[arg(long = "rename")]
        renames: Vec<String>,
        /// Go ahead with changes that delete or retype data.
        #[arg(long)]
        yes: bool,
    },
}

/// What `--version` prints after the name: a release checks the second line, since a binary
/// built without `admin/build` serves only a placeholder at `/admin/`.
fn version_text(built: bool) -> String {
    let admin = if built { "built" } else { "not built" };
    format!("{}\nadmin: {admin}", env!("CARGO_PKG_VERSION"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            // Postgres's NOTICEs (`... already exists, skipping`) are the database talking
            // to itself: shown with RUST_LOG, never by default. Its warnings and errors are.
            EnvFilter::new("info,sqlx::postgres::notice=warn")
        }))
        .init();

    let cli = Cli::from_arg_matches(
        &Cli::command()
            // Leaked once at startup: clap takes a `String` only with its `string` feature.
            .version(&*version_text(tachyon_admin::built()).leak())
            .get_matches(),
    )
    .unwrap_or_else(|e| e.exit());
    // Client commands talk to a server over HTTP: they never read tachyon.toml or connect to
    // the database, so a laptop's broken local config can't block them.
    if let Command::Content { command } = cli.command {
        if cli.config.is_some() {
            eprintln!("--config is for the server's own commands");
            std::process::exit(client::Exit::Stopped as i32);
        }
        let exit = match command {
            ContentCommand::Push(args) => content::push(args).await,
            ContentCommand::Pull(args) => content::pull(args).await,
        };
        std::process::exit(exit as i32);
    }
    if let Command::Health { url, live } = &cli.command {
        let url = match url {
            Some(u) => u.clone(),
            None => match health_cmd::default_url(
                std::env::var("TACHYON_LISTEN").ok().as_deref(),
                cli.config.as_deref(),
                Path::new("tachyon.toml"),
            ) {
                Ok(u) => u,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            },
        };
        std::process::exit(health_cmd::run(&url, *live).await);
    }
    let config = Config::load(cli.config.as_deref())?;
    // A missing schema file or a bad --rename should say so at once, not after the database
    // answers.
    let schema_input = match &cli.command {
        Command::Schema {
            command:
                SchemaCommand::Diff { file, renames } | SchemaCommand::Apply { file, renames, .. },
        } => Some((read_schema(file)?, schema_cmd::parse_renames(renames)?)),
        _ => None,
    };
    // What `serve` can judge from the config alone is refused before anything connects or
    // migrates. The pool is built from `database_pool`, so the workers are measured by it.
    let jobs = match cli.command {
        Command::Serve => {
            config.check_serve().map_err(anyhow::Error::msg)?;
            let jobs = config.jobs_config(config.database_pool);
            let rows = config.schema_inline_rows();
            Some((
                jobs.map_err(anyhow::Error::msg)?,
                rows.map_err(anyhow::Error::msg)?,
            ))
        }
        _ => None,
    };
    let connect: PgConnectOptions = config.database_url.parse().with_context(|| {
        format!(
            "database_url isn't a Postgres URL: {}",
            database_location(&config.database_url)
        )
    })?;
    if let Command::Serve = cli.command {
        let (jobs, inline_rows) = jobs.expect("checked before connecting");
        return serve(&config, connect, jobs, inline_rows).await;
    }
    let pool = connect_pool(&config, PgPoolOptions::new(), connect).await?;
    if matches!(cli.command, Command::Users { .. }) {
        // A recovery tool mustn't change the schema under a server of another version.
        if !tachyon_db::migrations_match(&pool).await? {
            anyhow::bail!(
                "the database's migrations don't match this binary; run the same version as the server"
            );
        }
    } else {
        migrate(&pool).await?;
    }

    match cli.command {
        Command::Serve => unreachable!("served above"),
        Command::Migrate => {}
        Command::Health { .. } => unreachable!("health returns before Config::load"),
        Command::Users { command } => match command {
            UsersCommand::List { role, json } => {
                // A typo mustn't read as "nobody has this role". Custom roles live in the
                // database, so the check waits for it.
                if let Some(role) = &role {
                    let known: Vec<String> = tachyon_db::auth::roles_list(&pool)
                        .await?
                        .into_iter()
                        .map(|r| r.slug)
                        .collect();
                    if !known.contains(role) {
                        Cli::command()
                            .error(
                                clap::error::ErrorKind::InvalidValue,
                                format!(
                                    "invalid value '{role}' for '--role <ROLE>'; the roles are {}",
                                    known.join(", ")
                                ),
                            )
                            .exit();
                    }
                }
                users_cmd::list(&pool, role.as_deref(), json).await?;
            }
            UsersCommand::SetPassword { email, keep_keys } => {
                let auth = config.auth_config().map_err(anyhow::Error::msg)?;
                let auth = tachyon_api::AuthState::new(auth).map_err(anyhow::Error::msg)?;
                users_cmd::set_password(&pool, &auth, &email, keep_keys).await?;
            }
            UsersCommand::MakeAdmin { email } => users_cmd::make_admin(&pool, &email).await?,
        },
        Command::SetupToken => match tachyon_api::auth::setup_token::replace(&pool).await {
            Ok(token) => println!("{}", config::setup_link(&config.cms_url(), &token)),
            Err(tachyon_db::DbError::Conflict(_)) => {
                anyhow::bail!("setup is done already: sign in, or ask an Admin for an account")
            }
            Err(e) => return Err(e.into()),
        },
        Command::Content { .. } => unreachable!("client commands return before Config::load"),
        Command::Schema { command } => match command {
            SchemaCommand::Export { out } => {
                let json = schema_cmd::export(&pool).await?;
                match out {
                    Some(path) => std::fs::write(&path, json)
                        .with_context(|| format!("writing {}", path.display()))?,
                    None => print!("{json}"),
                }
            }
            SchemaCommand::Diff { .. } => {
                let (text, renames) = schema_input.expect("read before connecting");
                let uploads = config.upload_limits().map_err(anyhow::Error::msg)?;
                println!(
                    "{}",
                    schema_cmd::run(&pool, &uploads, &text, &renames, None).await?
                );
            }
            SchemaCommand::Apply { yes, .. } => {
                let (text, renames) = schema_input.expect("read before connecting");
                let uploads = config.upload_limits().map_err(anyhow::Error::msg)?;
                println!(
                    "{}",
                    schema_cmd::run(&pool, &uploads, &text, &renames, Some(yes)).await?
                );
            }
        },
    }
    Ok(())
}

/// Connects to the database and runs pending migrations.
async fn connect_and_migrate(
    config: &Config,
    base: PgPoolOptions,
    connect: PgConnectOptions,
) -> anyhow::Result<PgPool> {
    let pool = connect_pool(config, base, connect).await?;
    migrate(&pool).await?;
    Ok(pool)
}

/// Connects to the database without touching its schema.
async fn connect_pool(
    config: &Config,
    base: PgPoolOptions,
    connect: PgConnectOptions,
) -> anyhow::Result<PgPool> {
    config
        .pool_options(base)
        .connect_with(connect)
        .await
        .with_context(|| {
            format!(
                "couldn't connect to Postgres at {}; for local development, start it with `docker compose up -d`",
                database_location(&config.database_url)
            )
        })
}

/// Runs pending migrations.
async fn migrate(pool: &PgPool) -> anyhow::Result<()> {
    // A migration may rewrite a big table; the connection, unlimited, ends after it.
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    sqlx::query("SET statement_timeout = 0")
        .execute(&mut *conn)
        .await?;
    tachyon_db::MIGRATOR.run(&mut *conn).await?;
    Ok(())
}

/// Listens first, answering the probes and a 503 elsewhere, then connects, migrates and
/// swaps the app in: a liveness probe mustn't kill a server that is still migrating. A
/// startup that fails still exits non-zero; a stop signal during it stops cleanly.
async fn serve(
    config: &Config,
    connect: PgConnectOptions,
    jobs: tachyon_api::JobsConfig,
    inline_rows: i64,
) -> anyhow::Result<()> {
    let running = jobs.running.clone();
    let auth = config.auth_config().map_err(anyhow::Error::msg)?;
    let public_url = auth.public_url.clone();
    let delay = config.shutdown_delay().map_err(anyhow::Error::msg)?;
    let uploads = config.uploads_config().map_err(anyhow::Error::msg)?;
    let live_preview = config.live_preview_config().map_err(anyhow::Error::msg)?;
    let limits = config.limits_config().map_err(anyhow::Error::msg)?;
    let trash_empty_after_days = config
        .trash_empty_after_days()
        .map_err(anyhow::Error::msg)?;
    let import = config.import_config().map_err(anyhow::Error::msg)?;
    let export = config.export_config().map_err(anyhow::Error::msg)?;
    let health = tachyon_api::health::Health::new(connect.clone());
    let switch = tachyon_api::startup::Switch::new(
        health.clone(),
        public_url.starts_with("https://"),
        &live_preview,
    );
    // Before the port opens: a stop sent once it takes connections waits for the drain
    // rather than killing the process mid-start.
    let signals = StopSignals::new();
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!(addr = %config.listen, "listening");
    if let Some(warning) = config::database_tls_warning(&config.database_url) {
        tracing::warn!("{warning}");
    }
    // With the peer's address, which wrong passwords are counted against, and a cut-off
    // for a client that stalls reading an answer.
    let server = tachyon_api::serve(
        listener,
        switch.router(),
        limits.send_timeout,
        shutdown(health.clone(), delay, signals),
    );
    tokio::pin!(server);
    // Set once the job workers run, so a stop before `ready` still gives them their grace.
    let mut workers_pool = None;
    let startup = async {
        // Serving, Postgres cancels a statement a little after its request has given up on it.
        let base = tachyon_db::serving_pool(tachyon_api::REQUEST_TIMEOUT + Duration::from_secs(5));
        let pool = connect_and_migrate(config, base, connect).await?;
        let options = tachyon_api::Options {
            auth,
            jobs,
            schema_inline_rows: Some(inline_rows),
            request_timeout: None,
            uploads,
            live_preview,
            allow_id_on_create: config.allow_id_on_create,
            admin: tachyon_api::AdminFiles::default(),
            trash_empty_after_days,
            health: Some(health.clone()),
            limits,
            import,
            export,
        };
        let app = tachyon_api::router_with(pool.clone(), options).await?;
        workers_pool = Some(pool.clone());
        let count = tachyon_db::auth::wipe_deleted_logins(&pool).await?;
        if count > 0 {
            tracing::info!(count, "wiped the logins of users an older server deleted");
        }
        let has_accounts = tachyon_db::auth::has_accounts(&pool).await?;
        // Minted before the app is swapped in, so a setup sent once it serves finds it.
        let token = if has_accounts {
            None
        } else {
            tachyon_api::auth::setup_token::on_start(&pool).await?
        };
        // The only place the token is logged, and only by the server that stored it.
        if let Some(warning) = config::setup_warning(has_accounts, &public_url, token.as_deref()) {
            tracing::warn!("{warning}");
        }
        switch.ready(app);
        anyhow::Ok(pool)
    };
    let pool = tokio::select! {
        pool = startup => pool?,
        served = &mut server => {
            // Dropping the startup closes its connection, and Postgres rolls back a
            // migration it was in the middle of.
            served?;
            tracing::info!("stopped before startup finished");
            if let Some(pool) = workers_pool {
                close(pool, &running).await;
            }
            return Ok(());
        }
    };
    server.await?;
    close(pool, &running).await;
    Ok(())
}

/// Gives the job workers a while to finish what they're running; they stop with the
/// pool. Cutting one off is safe: its transaction rolls back, its lease runs out, and the
/// run that takes it over is the only one that can complete it.
async fn close(pool: PgPool, running: &tachyon_api::RunningJobs) {
    if tokio::time::timeout(Duration::from_secs(30), pool.close())
        .await
        .is_err()
    {
        tracing::warn!(
            jobs = ?running.ids(),
            "stopped with jobs still running; they run again once their lease runs out"
        );
    }
}

fn read_schema(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// Where `database_url` points, without the user or password: `postgres://u:secret@h:5432/db`
/// is `h:5432/db`. It goes into error messages, so it must never carry the password.
fn database_location(database_url: &str) -> String {
    // Anything else, such as `u:secret@h/db`, may parse as some other kind of URL with the
    // password in it, so it's described rather than shown.
    let Some(url) = url::Url::parse(database_url)
        .ok()
        .filter(|u| matches!(u.scheme(), "postgres" | "postgresql"))
    else {
        return "database_url, which isn't a postgres:// URL".into();
    };
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .unwrap_or("localhost");
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{host}{port}{}", url.path().trim_end_matches('/'))
}

/// Waits for SIGTERM or Ctrl+C, then fails readiness and keeps serving for `delay`, so a
/// load balancer stops sending requests before graceful shutdown stops taking them. A
/// second signal ends the delay at once.
async fn shutdown(
    health: std::sync::Arc<tachyon_api::health::Health>,
    delay: Duration,
    mut signals: StopSignals,
) {
    signals.next().await;
    health.drain();
    if delay.is_zero() {
        return;
    }
    tracing::info!(
        ?delay,
        "draining: readiness fails; still serving until the delay ends"
    );
    tokio::select! {
        () = tokio::time::sleep(delay) => {}
        () = signals.next() => {
            tracing::info!("a second stop signal: stopping now, without the rest of the delay");
        }
    }
}

/// SIGTERM and Ctrl+C, listened for once, so a second one sent straight after the first
/// isn't lost between two waits.
struct StopSignals {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn new() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Self {
                term: signal(SignalKind::terminate()).expect("install SIGTERM handler"),
                int: signal(SignalKind::interrupt()).expect("install Ctrl+C handler"),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }

    async fn next(&mut self) {
        #[cfg(unix)]
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c()
            .await
            .expect("install Ctrl+C handler");
    }
}

#[cfg(test)]
mod tests {
    use super::{database_location, read_schema};

    #[test]
    fn database_location_leaves_out_the_user_and_password() {
        for (url, location) in [
            ("postgres://u:secret@h:5432/db", "h:5432/db"),
            (
                "postgres://tachyon:tachyon@127.0.0.1:54329/tachyon",
                "127.0.0.1:54329/tachyon",
            ),
            ("postgres://u:secret@h/db", "h/db"),
            ("postgres://u:secret@h:5432", "h:5432"),
            (
                "postgresql://u@[::1]:5432/db?sslmode=require",
                "[::1]:5432/db",
            ),
            ("postgres:///db", "localhost/db"),
            (
                "u:secret@h/db",
                "database_url, which isn't a postgres:// URL",
            ),
            (
                "not a url secret",
                "database_url, which isn't a postgres:// URL",
            ),
        ] {
            let got = database_location(url);
            assert_eq!(got, location, "{url}");
            assert!(!got.contains("secret"), "{url}");
        }
    }

    #[test]
    fn a_missing_schema_file_is_named() {
        let err = read_schema("nope.json".as_ref()).unwrap_err();
        assert!(
            format!("{err:#}").starts_with("reading nope.json: "),
            "{err:#}"
        );
    }
}
