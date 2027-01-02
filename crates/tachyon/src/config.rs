use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::Deserialize;
use sqlx::postgres::PgPoolOptions;
use tachyon_api::auth::AuthConfig;
use tachyon_api::auth::client::{ClientIpHeader, IpNet};
use tachyon_api::{
    ImportConfig, JobsConfig, LimitsConfig, LivePreviewConfig, UploadLimits, UploadsConfig,
};
use tachyon_db::files::PENDING_GRACE;
use tachyon_db::jobs::Retention;
use tachyon_media::storage::{Adapter, SignedDownloads, StorageConfig, Storages, credential_var};

#[derive(Debug, Deserialize)]
pub struct Config {
    pub database_url: String,
    /// The most connections in the server's pool. The schema listener takes one more,
    /// outside it.
    #[serde(default = "default_pool")]
    pub database_pool: u32,
    pub listen: SocketAddr,
    /// Where the admin and API are reached from browsers, such as `https://cms.example.com`.
    #[serde(default)]
    pub public_url: Option<String>,
    /// Proxies in front of the server, as addresses or CIDR ranges, whose
    /// `client_ip_header` names the client. Without any, the connecting address is the
    /// client and those headers are ignored.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// `x-forwarded-for`, `forwarded`, `x-real-ip`, `cf-connecting-ip`, `true-client-ip` or
    /// `fly-client-ip`. Only this one is read.
    #[serde(default = "default_client_ip_header")]
    pub client_ip_header: String,
    /// A create that sends `id` keeps it, so content moves between servers with the same
    /// ids. Off: a sent `id` is ignored.
    #[serde(default)]
    pub allow_id_on_create: bool,
    #[serde(default)]
    pub auth: AuthSettings,
    #[serde(default)]
    pub jobs: JobsSettings,
    #[serde(default)]
    pub uploads: UploadsSettings,
    #[serde(default)]
    pub trash: TrashSettings,
    /// `[storage.<name>]`; `default` is local `./uploads` unless set here.
    #[serde(default)]
    pub storage: BTreeMap<String, StorageSettings>,
    /// `[live_preview]` (or `TACHYON_LIVE_PREVIEW__*` in the environment).
    #[serde(default)]
    pub live_preview: LivePreviewConfig,
    #[serde(default)]
    pub limits: LimitsSettings,
    #[serde(default)]
    pub server: ServerSettings,
    #[serde(default)]
    pub import: ImportSettings,
    #[serde(default)]
    pub export: ExportSettings,
}

/// `[server]` in the config file (or `TACHYON_SERVER__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerSettings {
    /// How long a stopping server keeps serving after `/readyz` turns 503, so a load
    /// balancer stops sending it requests first. `0s` stops at once.
    pub shutdown_delay: String,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            shutdown_delay: "0s".into(),
        }
    }
}

/// `[auth]` in the config file (or `TACHYON_AUTH__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthSettings {
    pub session_idle: String,
    pub session_absolute: String,
    pub lockout_attempts: i32,
    pub lockout_window: String,
    pub lockout_duration: String,
    pub argon2_memory_kib: u32,
    pub breach_check: bool,
    pub breach_check_url: String,
    pub allowed_origins: Vec<String>,
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            session_idle: "7d".into(),
            session_absolute: "30d".into(),
            lockout_attempts: 5,
            lockout_window: "15m".into(),
            lockout_duration: "15m".into(),
            argon2_memory_kib: 19_456,
            breach_check: true,
            breach_check_url: "https://api.pwnedpasswords.com".into(),
            allowed_origins: Vec::new(),
        }
    }
}

/// `[jobs]` in the config file (or `TACHYON_JOBS__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobsSettings {
    /// Workers running scheduled work on this server; 0 leaves it to other servers.
    pub workers: usize,
    /// Rows a schema change scans inside its request; a bigger one runs as a job. A very large
    /// value keeps every change inline, so big changes hold the request open.
    pub schema_inline_rows: i64,
    /// Days a done or cancelled job is kept before it's swept away, 1 to 3650.
    pub keep_finished_days: i32,
    /// Days a failed job is kept, 1 to 3650; longer, as it's the trace of what went wrong.
    pub keep_failed_days: i32,
}

impl Default for JobsSettings {
    fn default() -> Self {
        Self {
            workers: 2,
            schema_inline_rows: 2000,
            keep_finished_days: 30,
            keep_failed_days: 90,
        }
    }
}

/// `[trash]` in the config file (or `TACHYON_TRASH__*` in the environment).
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrashSettings {
    /// Days a document stays in the trash before the hourly sweep purges it for good, up
    /// to 36500; 0 keeps it until someone empties the trash.
    pub empty_after_days: u32,
}

/// `[limits]` in the config file (or `TACHYON_LIMITS__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsSettings {
    /// Writes per client from callers who aren't signed in: `N/min`, `N/hour` or `off`.
    pub anonymous_writes: String,
    /// Failed sign-ins and bad keys per client: `N/min`, `N/hour` or `off`.
    pub credential_failures: String,
    /// Requests this server handles at once; 0 for no cap.
    pub max_in_flight: usize,
    /// Of those, the most from callers who aren't signed in; 0 for no cap.
    pub anonymous_in_flight: usize,
    /// How long a client may take none of an answer before it's cut off: `30s`, `2m`.
    pub send_timeout: String,
}

impl Default for LimitsSettings {
    fn default() -> Self {
        Self {
            anonymous_writes: "20/min".into(),
            credential_failures: "30/min".into(),
            max_in_flight: 512,
            anonymous_in_flight: 384,
            send_timeout: "60s".into(),
        }
    }
}

/// `[import]` in the config file (or `TACHYON_IMPORT__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImportSettings {
    /// An uploaded source file, and a gzipped one once uncompressed: `1GB`.
    pub max_file_size: String,
    pub max_rows: u64,
    /// One CSV row, JSON object or WXR item, its body aside: `1MiB`.
    pub max_row_bytes: String,
    /// Rows written per transaction, 50 to 500.
    pub batch_rows: usize,
    pub inline_rows: usize,
    pub atomic_rows: usize,
    /// The rows of an all-or-nothing import, in bytes: `64MiB`, at least `max_row_bytes`.
    pub atomic_bytes: String,
    /// At least `max_rows`.
    pub planned_entries: usize,
    pub media_concurrency: usize,
    pub max_media_bytes: String,
    pub max_media_files: u64,
    /// Days a transfer and its file are kept after it finishes, 1 to 3650.
    pub keep_days: i64,
    /// The `[storage.<name>]` transfer files go to; `default` unless set.
    pub storage: Option<String>,
}

impl Default for ImportSettings {
    fn default() -> Self {
        let d = tachyon_api::ImportConfig::default();
        Self {
            max_file_size: "1GB".into(),
            max_rows: d.max_rows,
            max_row_bytes: "1MiB".into(),
            batch_rows: d.batch_rows,
            inline_rows: d.inline_rows,
            atomic_rows: d.atomic_rows,
            atomic_bytes: "64MiB".into(),
            planned_entries: d.planned_entries,
            media_concurrency: d.media_concurrency,
            max_media_bytes: "20GB".into(),
            max_media_files: d.max_media_files,
            keep_days: d.keep_days,
            storage: None,
        }
    }
}

/// `[export]` in the config file (or `TACHYON_EXPORT__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportSettings {
    /// Exports streamed at once; a quarter of the database pool unless set.
    pub max_streams: Option<usize>,
    /// Exports one caller may have under way at once, streamed and as jobs each.
    pub per_caller: usize,
    /// Days an export's file is kept, 1 to 3650.
    pub keep_days: i64,
}

impl Default for ExportSettings {
    fn default() -> Self {
        let d = tachyon_api::ExportConfig::default();
        Self {
            max_streams: d.max_streams,
            per_caller: d.per_caller,
            keep_days: d.keep_days,
        }
    }
}

/// `[uploads]` in the config file (or `TACHYON_UPLOADS__*` in the environment).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UploadsSettings {
    /// `25MB` (25,000,000 bytes) or `25MiB` (26,214,400).
    pub max_file_size: String,
    pub max_pixels: u64,
    pub temp_dir: PathBuf,
    pub timeout: String,
    /// Images decoding at once, each holding up to `max_pixels` in memory.
    pub decodes: usize,
    /// Of those, the most size jobs may hold, so uploads keep one of their own.
    pub job_decodes: usize,
    /// Whether a collection's `skipSafeFetch` may turn off the private-address guard on URL
    /// pastes. Host-only, so a schema writer alone can't open an SSRF.
    pub allow_skip_safe_fetch: bool,
}

impl Default for UploadsSettings {
    fn default() -> Self {
        Self {
            max_file_size: "25MB".into(),
            max_pixels: 50_000_000,
            temp_dir: "/var/tmp/tachyon".into(),
            timeout: "10m".into(),
            decodes: UploadsConfig::DECODES,
            job_decodes: UploadsConfig::JOB_DECODES,
            allow_skip_safe_fetch: false,
        }
    }
}

/// `[storage.<name>]`. Credentials aren't settings: they come only from
/// `TACHYON_STORAGE__<NAME>__ACCESS_KEY_ID` and `..._SECRET_ACCESS_KEY` (S3),
/// `..._ACCESS_KEY` or `..._SAS_TOKEN` (Azure) and `..._SERVICE_ACCOUNT_PATH` (Google), and
/// in the file they're an error, so a secret never sits in a config that gets copied around.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageSettings {
    /// `local`, `s3` (also R2, MinIO and other S3-compatible stores), `azure` or `gcs`.
    pub adapter: String,
    pub root: Option<PathBuf>,
    pub bucket: Option<String>,
    /// Azure's blob container, and the storage account it's in.
    pub container: Option<String>,
    pub account: Option<String>,
    pub prefix: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub public_url: Option<String>,
    #[serde(default)]
    pub client_uploads: bool,
    /// Signs through the machine's own Azure or Google identity, with no key here.
    #[serde(default)]
    pub sign_with_identity: bool,
    #[serde(default)]
    pub signed_downloads: SignedSetting,
    /// Only to name the right variable when one is found in the file.
    access_key_id: Option<serde::de::IgnoredAny>,
    secret_access_key: Option<serde::de::IgnoredAny>,
    session_token: Option<serde::de::IgnoredAny>,
    access_key: Option<serde::de::IgnoredAny>,
    sas_token: Option<serde::de::IgnoredAny>,
    service_account_path: Option<serde::de::IgnoredAny>,
}

/// The credential keys of a `[storage.<name>]`, each read from its own environment variable.
const CREDENTIALS: [&str; 6] = [
    "access_key_id",
    "secret_access_key",
    "session_token",
    "access_key",
    "sas_token",
    "service_account_path",
];

/// `signed_downloads = false | true | { mime_types = [..], expires_in = "2h" }`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum SignedSetting {
    Flag(bool),
    Options(SignedOptions),
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SignedOptions {
    pub mime_types: Vec<String>,
    pub expires_in: String,
}

impl Default for SignedOptions {
    fn default() -> Self {
        Self {
            mime_types: Vec::new(),
            expires_in: "2h".into(),
        }
    }
}

impl Default for SignedSetting {
    fn default() -> Self {
        Self::Flag(false)
    }
}

/// The keys a `[storage.<name>]` may set: its fields but the credentials.
static STORAGE_KEYS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    field_names::<StorageSettings>()
        .iter()
        .copied()
        .filter(|k| !CREDENTIALS.contains(k))
        .collect()
});

/// `e` with an unknown `[storage.<name>]` key offered only the keys that can be set there,
/// not the credentials, which would only be refused.
fn settable_only(e: figment::Error) -> figment::Error {
    let errors: Vec<figment::Error> = e
        .into_iter()
        .map(|mut e| {
            if let figment::error::Kind::UnknownField(_, expected) = &mut e.kind
                && expected.contains(&CREDENTIALS[0])
            {
                *expected = &STORAGE_KEYS;
            }
            // Someone following the README has only seen the variable, not the key.
            if matches!(&e.kind, figment::error::Kind::MissingField(f) if f == "database_url")
                && e.path.is_empty()
            {
                return figment::Error::from(NO_DATABASE_URL.to_owned());
            }
            e
        })
        .collect();
    // Iterated newest first; chained back oldest first.
    errors
        .into_iter()
        .rev()
        .reduce(|older, newer| older.chain(newer))
        .expect("an error is at least itself")
}

/// Environment variables that are storage credentials, or name a file holding one, which the
/// settings never read.
fn is_credential_var(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let key = key.strip_suffix("_file").unwrap_or(&key);
    key.starts_with("storage__") && CREDENTIALS.iter().any(|c| key.ends_with(&format!("__{c}")))
}

/// What a server with no database address says.
const NO_DATABASE_URL: &str = "no database address: set TACHYON_DATABASE_URL (or \
     TACHYON_DATABASE_URL_FILE), or database_url in the config file, to a URL such as \
     postgres://tachyon:secret@localhost:5432/tachyon";

/// What `FileEnv` calls itself in errors.
const FILE_ENV: &str = "`TACHYON_*_FILE` secret file(s)";

/// Each `TACHYON_*_FILE` naming a file whose contents are the setting `TACHYON_*` would give,
/// for a secret that shouldn't sit in the environment.
struct FileEnv;

impl figment::Provider for FileEnv {
    fn metadata(&self) -> figment::Metadata {
        figment::Metadata::named(FILE_ENV)
    }

    fn data(
        &self,
    ) -> Result<figment::value::Map<figment::Profile, figment::value::Dict>, figment::Error> {
        use figment::value::{Dict, Value};
        // `live_preview.site_url` is `site_url` in a `live_preview` dict, made if missing.
        fn insert(dict: &mut Dict, path: &[&str], value: Value) {
            match path {
                [] => {}
                [last] => drop(dict.insert((*last).into(), value)),
                [first, rest @ ..] => {
                    let entry = dict
                        .entry((*first).into())
                        .or_insert_with(|| Dict::new().into());
                    if !matches!(entry, Value::Dict(..)) {
                        *entry = Dict::new().into();
                    }
                    if let Value::Dict(_, inner) = entry {
                        insert(inner, rest, value);
                    }
                }
            }
        }
        let known = field_names::<Config>();
        let mut dict = Dict::new();
        for (var, _) in std::env::vars_os() {
            let Some(name) = var
                .to_str()
                .and_then(|v| v.strip_suffix("_FILE"))
                .filter(|n| n.starts_with("TACHYON_"))
            else {
                continue;
            };
            let key = name["TACHYON_".len()..]
                .to_ascii_lowercase()
                .replace("__", ".");
            // A credential's is the storage's to read; a variable that names no setting is
            // another program's, such as the CLI's `TACHYON_API_KEY_FILE`.
            if is_credential_var(&name["TACHYON_".len()..])
                || key.split('.').any(str::is_empty)
                || !known.contains(&key.split('.').next().unwrap_or_default())
            {
                continue;
            }
            if let Some(value) = tachyon_core::env::env_value(name)? {
                // Parsed as `Env` parses a variable, so the file works as the variable would.
                let value: Value = value.parse().expect("infallible");
                insert(&mut dict, &key.split('.').collect::<Vec<_>>(), value);
            }
        }
        Ok(figment::Profile::Default.collect(dict))
    }
}

/// `e` with any value from a secret file left out, so a mistyped one isn't printed.
fn redact_secret_files(e: figment::Error) -> figment::Error {
    use figment::error::{Actual, Kind};
    let errors: Vec<figment::Error> = e
        .into_iter()
        .map(|mut e| {
            if e.metadata.as_ref().is_some_and(|m| m.name == FILE_ENV) {
                let hidden = || Actual::Other("the contents of a secret file".into());
                match &mut e.kind {
                    Kind::InvalidType(actual, _)
                    | Kind::InvalidValue(actual, _)
                    | Kind::Unsupported(actual) => *actual = hidden(),
                    _ => {}
                }
            }
            e
        })
        .collect();
    // Iterated newest first; chained back oldest first.
    errors
        .into_iter()
        .rev()
        .reduce(|older, newer| older.chain(newer))
        .expect("an error is at least itself")
}

/// `25MB`, `25MiB`, `512KB`, `1GB` or plain bytes. `MB` is 1,000,000 bytes, `MiB` 1,048,576.
fn byte_size(text: &str) -> Option<u64> {
    let t = text.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let n: u64 = number.parse().ok()?;
    let unit: u64 = match unit.trim() {
        "" | "B" => 1,
        "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        _ => return None,
    };
    n.checked_mul(unit).filter(|&b| b > 0)
}

/// Can files be made in `dir`, and by nobody else? Creates it, private, if missing. Uploads
/// are spooled here, so a spool another user can write to could have them read or swapped.
/// A symbolic link is refused rather than followed, since what it points at can change.
fn check_writable(dir: &std::path::Path) -> Result<(), String> {
    let bad =
        |e: std::io::Error| format!("uploads.temp_dir: can't write to {}: {e}", dir.display());
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir).map_err(bad)?;
    let found = std::fs::symlink_metadata(dir).map_err(bad)?;
    if found.file_type().is_symlink() {
        return Err(format!(
            "uploads.temp_dir: {} is a symbolic link; set temp_dir to the directory itself",
            dir.display()
        ));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::mode(&found) & 0o022 != 0 {
        return Err(format!(
            "uploads.temp_dir: {} can be written by other users; run `chmod go-w {}` or set temp_dir to a private directory",
            dir.display(),
            dir.display()
        ));
    }
    // A new file of a name nobody can guess, never one already there, nor through a link:
    // it belongs to the user the server runs as, which std has no other way to ask.
    let mut probe = std::fs::OpenOptions::new();
    probe.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut probe, 0o600);
    let name = {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        format!(".tachyon-probe-{:016x}", h.finish())
    };
    let path = dir.join(name);
    let file = probe.open(&path).map_err(bad)?;
    let me = file.metadata();
    drop(file);
    std::fs::remove_file(&path).map_err(bad)?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::uid(&me.map_err(bad)?)
        != std::os::unix::fs::MetadataExt::uid(&found)
    {
        return Err(format!(
            "uploads.temp_dir: {} belongs to another user; make it the server's own, or set temp_dir to a directory that is",
            dir.display()
        ));
    }
    #[cfg(not(unix))]
    me.map_err(bad)?;
    Ok(())
}

impl StorageSettings {
    fn to_config(&self, name: &str) -> Result<StorageConfig, String> {
        let set = [
            self.access_key_id.is_some(),
            self.secret_access_key.is_some(),
            self.session_token.is_some(),
            self.access_key.is_some(),
            self.sas_token.is_some(),
            self.service_account_path.is_some(),
        ];
        for (key, set) in CREDENTIALS.into_iter().zip(set) {
            if set {
                return Err(format!(
                    "storage.{name}.{key} can't be in the config file; set {} in the environment instead",
                    credential_var(name, key)
                ));
            }
        }
        let needs = |value: &Option<String>, key: &str| {
            value.clone().ok_or_else(|| {
                format!(
                    "storage.{name}.{key} is required for adapter `{}`",
                    self.adapter
                )
            })
        };
        let adapter = match self.adapter.as_str() {
            "local" => Adapter::Local {
                root: self.root.clone().ok_or_else(|| {
                    format!("storage.{name}.root is required for adapter `local`")
                })?,
            },
            "s3" => Adapter::S3 {
                bucket: needs(&self.bucket, "bucket")?,
                endpoint: self.endpoint.clone(),
                region: self.region.clone(),
            },
            "azure" => Adapter::Azure {
                container: needs(&self.container, "container")?,
                account: needs(&self.account, "account")?,
                endpoint: self.endpoint.clone(),
            },
            "gcs" => Adapter::Gcs {
                bucket: needs(&self.bucket, "bucket")?,
                endpoint: self.endpoint.clone(),
            },
            other => {
                return Err(format!(
                    "storage.{name}.adapter: `{other}` isn't one; use local, s3, azure or gcs"
                ));
            }
        };
        let public_url = match &self.public_url {
            None => None,
            Some(u) => Some(web_url(u).ok_or_else(|| {
                format!("storage.{name}.public_url must be a full web address, like https://files.example.com")
            })?),
        };
        let signed_downloads = match &self.signed_downloads {
            SignedSetting::Flag(false) => SignedDownloads::Off,
            SignedSetting::Flag(true) => SignedDownloads::On {
                mime_types: Vec::new(),
                expires_in: Duration::from_secs(7200),
            },
            SignedSetting::Options(o) => SignedDownloads::On {
                mime_types: o.mime_types.clone(),
                expires_in: duration(
                    &format!("storage.{name}.signed_downloads.expires_in"),
                    &o.expires_in,
                )?,
            },
        };
        Ok(StorageConfig {
            adapter,
            prefix: self.prefix.clone(),
            public_url,
            client_uploads: self.client_uploads,
            signed_downloads,
            sign_with_identity: self.sign_with_identity,
        })
    }
}

/// The most images decoding at once. At 4 bytes a pixel, 64 of the default 50 MP
/// `max_pixels` is 12.8 GB of decoded image: past that it's a typo, not a machine.
const MAX_DECODES: usize = 64;

/// More workers than this would mostly wait on each other's database connections.
const MAX_WORKERS: usize = 16;

fn default_pool() -> u32 {
    10
}

fn default_client_ip_header() -> String {
    ClientIpHeader::default().name().into()
}

/// `10.0.0.1`, `10.0.0.0/8` or `fd00::/8`.
fn trusted_proxy(text: &str) -> Result<IpNet, String> {
    let t = text.trim();
    t.parse::<IpNet>()
        .or_else(|_| t.parse::<std::net::IpAddr>().map(IpNet::from))
        .map_err(|_| {
            format!(
                "trusted_proxies: `{text}` isn't an address or range; use one like 10.0.0.1 or 10.0.0.0/8"
            )
        })
}

/// Ten times Postgres's default `max_connections`: a bigger pool is a typo, not a plan.
const MAX_POOL: u32 = 1000;

/// A schema change building a unique index holds two connections, its index session and its
/// transaction, and requests need one more meanwhile. At this size the background index build
/// can briefly take that one while it waits its turn, so requests wait for the change to end.
const MIN_POOL: u32 = 3;

/// The longest `server.shutdown_delay` may be.
const MAX_SHUTDOWN_DELAY: Duration = Duration::from_secs(300);

/// The longest any duration setting may be. Each is added to the time now, in Rust or in
/// Postgres, where a value near the limit of its type would overflow; nothing needs more.
const MAX_DURATION_DAYS: u64 = 3650;

/// `15m`, `12h`, `7d`: a whole number and a unit, at most `MAX_DURATION_DAYS`.
fn duration(name: &str, text: &str) -> Result<Duration, String> {
    let bad = || {
        format!("{name}: `{text}` isn't a duration; use a number and s, m, h or d, like 15m or 7d")
    };
    let t = text.trim();
    let Some((last, _)) = t.char_indices().last() else {
        return Err(bad());
    };
    let (number, unit) = t.split_at(last);
    let n: u64 = number.parse().map_err(|_| bad())?;
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(bad()),
    };
    let secs = n.checked_mul(unit).ok_or_else(bad)?;
    if secs == 0 {
        return Err(bad());
    }
    if secs > MAX_DURATION_DAYS * 86_400 {
        return Err(format!(
            "{name}: `{text}` is too long; it can be at most {MAX_DURATION_DAYS}d"
        ));
    }
    Ok(Duration::from_secs(secs))
}

/// Read when `--config` isn't given, and only if it exists.
const DEFAULT_CONFIG: &str = "tachyon.toml";

/// A misspelt key in the file would otherwise be dropped and its default used. Only the file
/// is checked: `TACHYON_*` variables that aren't settings are left alone.
#[allow(clippy::result_large_err)]
fn check_file_keys(path: &str) -> Result<(), figment::Error> {
    let known = field_names::<Config>();
    let keys: figment::value::Dict = Figment::from(Toml::file(path)).extract()?;
    match keys.keys().find(|k| !known.contains(&k.as_str())) {
        Some(key) => Err(format!(
            "unknown key `{key}` in {path}; the top-level keys are {}",
            known.join(", ")
        )
        .into()),
        None => Ok(()),
    }
}

/// A struct's field names, as its derived `Deserialize` hands them to `deserialize_struct`,
/// so a field added to `Config` is a known key without being listed anywhere else.
fn field_names<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    use serde::de::{Error, Visitor, value};

    struct Names<'a>(&'a mut &'static [&'static str]);

    impl<'de> serde::Deserializer<'de> for Names<'_> {
        type Error = value::Error;

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            fields: &'static [&'static str],
            _visitor: V,
        ) -> Result<V::Value, value::Error> {
            *self.0 = fields;
            Err(value::Error::custom("only reading the field names"))
        }

        fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, value::Error> {
            Err(value::Error::custom("not a struct"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
            identifier ignored_any
        }
    }

    let mut names: &'static [&'static str] = &[];
    let _ = T::deserialize(Names(&mut names));
    names
}

/// `endpoint` as a place: its scheme, host (one trailing dot dropped), port and path
/// without its slashes, so spellings of one address compare equal. Empty when unset.
fn endpoint_place(endpoint: Option<&str>) -> String {
    let Some(raw) = endpoint else {
        return String::new();
    };
    match web_url(raw) {
        Some(u) => {
            let host = u.host_str().unwrap_or_default();
            format!(
                "{}://{}:{}/{}",
                u.scheme(),
                host.strip_suffix('.').unwrap_or(host),
                u.port_or_known_default().unwrap_or_default(),
                u.path().trim_matches('/')
            )
        }
        None => raw.to_owned(),
    }
}

/// A local `root` as a place: absolute, `.` dropped and `..` folded by name, since the
/// directory may not exist yet to be resolved.
fn root_place(root: &std::path::Path) -> String {
    use std::path::Component;
    let absolute = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let mut out = std::path::PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out.display().to_string()
}

/// An `http` or `https` address with a host, as `public_url` and each allowed origin must be.
fn web_url(text: &str) -> Option<url::Url> {
    url::Url::parse(text).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    })
}

/// An origin is a scheme, host and optional port: no user, password, path, query or fragment.
/// One that has them would never match a request's `Origin`, so writes from that site would be
/// refused.
fn check_origin(origin: &str) -> Result<(), String> {
    let url = web_url(origin);
    // url accepts `*` in a host, but origins are matched exactly, so `https://*.example.com`
    // would match nothing rather than every subdomain.
    if url
        .as_ref()
        .and_then(|u| u.host_str())
        .is_some_and(|h| h.contains('*'))
    {
        return Err(format!(
            "auth.allowed_origins: `{origin}` uses a wildcard, which isn't supported; list each origin, like https://www.example.com"
        ));
    }
    let ok = url.is_some_and(|u| {
        u.username().is_empty()
            && u.password().is_none()
            && u.path() == "/"
            && u.query().is_none()
            && u.fragment().is_none()
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "auth.allowed_origins: `{origin}` isn't an origin; use a scheme and host, like https://www.example.com"
        ))
    }
}

/// The admin's setup screen with `token` filled in. Only the origin: the admin is served at
/// its root, and userinfo has no place in a log. The token goes in the fragment, which the
/// browser never sends: no server, proxy access log or Referer ever sees it.
pub fn setup_link(public_url: &str, token: &str) -> String {
    let origin = url::Url::parse(public_url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| public_url.to_owned());
    let base = origin.trim_end_matches('/');
    format!("{base}/admin/setup#token={token}")
}

/// While no account exists the API is waiting for its first Admin; point the owner at the
/// admin's setup. `token` is the setup token when this server stored it, the one time it's
/// logged; another server's is never known here, so the owner is sent to the CLI for it.
pub fn setup_warning(has_accounts: bool, public_url: &str, token: Option<&str>) -> Option<String> {
    (!has_accounts).then(|| match token {
        Some(token) => format!(
            "setup needed: open {} to create the first Admin",
            setup_link(public_url, token)
        ),
        None => "setup needed: run tachyon setup-token on the host for the link".to_owned(),
    })
}

/// A warning when Postgres is across a network and `database_url` doesn't ask for a
/// verified certificate: sqlx's default `sslmode=prefer` falls back to plain text, and
/// `require` takes any certificate, so whoever sits between can read or change the traffic.
/// This machine, a private address and a one-word name (a container's) are left alone.
pub fn database_tls_warning(database_url: &str) -> Option<String> {
    use sqlx::postgres::{PgConnectOptions, PgSslMode};
    let options: PgConnectOptions = database_url.parse().ok()?;
    let host = options.get_host();
    if options.get_socket().is_some() || !crosses_a_network(host) {
        return None;
    }
    match options.get_ssl_mode() {
        PgSslMode::VerifyCa | PgSslMode::VerifyFull => None,
        _ => Some(format!(
            "database_url reaches Postgres at {host} without checking its certificate, so \
             anyone on the network between can read or change what's sent, password hashes \
             and tokens included; add sslmode=verify-full to it"
        )),
    }
}

fn crosses_a_network(host: &str) -> bool {
    match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(ip) => match ip.to_canonical() {
            std::net::IpAddr::V4(ip) => {
                !(ip.is_loopback() || ip.is_private() || ip.is_link_local())
            }
            std::net::IpAddr::V6(ip) => {
                !(ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local())
            }
        },
        Err(_) => !host.eq_ignore_ascii_case("localhost") && host.contains('.'),
    }
}

impl Config {
    /// Serving beyond this machine needs a public URL: cookie-signed writes are only accepted
    /// from it, so without one nobody could sign in from a browser.
    pub fn check_serve(&self) -> Result<(), String> {
        if self
            .public_url
            .as_deref()
            .is_some_and(|url| web_url(url).is_none())
        {
            return Err(
                "public_url must be a full web address, like https://cms.example.com".into(),
            );
        }
        if self.public_url.is_none() && !self.listen.ip().to_canonical().is_loopback() {
            return Err(
                "set public_url (such as https://cms.example.com) when listening beyond this machine"
                    .into(),
            );
        }
        self.schema_inline_rows()?;
        self.job_retention()?;
        self.limits_config()?;
        self.import_config()?;
        Ok(())
    }

    /// How long to keep serving after a stop signal, with `/readyz` failing.
    pub fn shutdown_delay(&self) -> Result<Duration, String> {
        let text = &self.server.shutdown_delay;
        // `duration` refuses zero, which here is the default: stop at once.
        if text
            .trim()
            .strip_suffix(['s', 'm', 'h', 'd'])
            .is_some_and(|n| n.parse() == Ok(0u64))
        {
            return Ok(Duration::ZERO);
        }
        let delay = duration("server.shutdown_delay", text)?;
        // Longer is likely a typo (`10m` for `10s`) that would hold every stop that long.
        if delay > MAX_SHUTDOWN_DELAY {
            return Err(format!("server.shutdown_delay is {text}; the most is 5m"));
        }
        Ok(delay)
    }

    /// The sign-in settings the API runs with.
    pub fn auth_config(&self) -> Result<AuthConfig, String> {
        let a = &self.auth;
        for origin in &a.allowed_origins {
            check_origin(origin)?;
        }
        // Zero would lock an account on its first wrong password, so anyone could lock out
        // anyone.
        if a.lockout_attempts < 1 {
            return Err(format!(
                "auth.lockout_attempts is {}; it has to be at least 1",
                a.lockout_attempts
            ));
        }
        let session_idle = duration("auth.session_idle", &a.session_idle)?;
        let session_absolute = duration("auth.session_absolute", &a.session_absolute)?;
        if session_absolute < session_idle {
            return Err(format!(
                "auth.session_absolute ({}) is shorter than auth.session_idle ({}), so the idle limit would never apply",
                a.session_absolute, a.session_idle
            ));
        }
        Ok(AuthConfig {
            public_url: self.cms_url(),
            allowed_origins: a.allowed_origins.clone(),
            session_idle,
            session_absolute,
            lockout_attempts: a.lockout_attempts,
            lockout_window: duration("auth.lockout_window", &a.lockout_window)?,
            lockout_duration: duration("auth.lockout_duration", &a.lockout_duration)?,
            trusted_proxies: self
                .trusted_proxies
                .iter()
                .map(|p| trusted_proxy(p))
                .collect::<Result<_, _>>()?,
            client_ip_header: ClientIpHeader::from_name(self.client_ip_header.trim()).ok_or_else(
                || {
                    format!(
                        "client_ip_header: `{}` isn't one the server reads; use one of {}",
                        self.client_ip_header,
                        ClientIpHeader::NAMES.join(", ")
                    )
                },
            )?,
            argon2_memory_kib: a.argon2_memory_kib,
            breach_check: a.breach_check,
            breach_check_url: a.breach_check_url.clone(),
        })
    }

    /// Rows a schema change may scan inside its request, at least 1.
    pub fn schema_inline_rows(&self) -> Result<i64, String> {
        match self.jobs.schema_inline_rows {
            n if n < 1 => Err(format!(
                "jobs.schema_inline_rows is {n}; it has to be 1 or more"
            )),
            n => Ok(n),
        }
    }

    /// Days a trashed document is kept before the sweep purges it, 0 (never) to 36500.
    pub fn trash_empty_after_days(&self) -> Result<u32, String> {
        match self.trash.empty_after_days {
            n if n > tachyon_api::TRASH_MAX_DAYS => Err(format!(
                "trash.empty_after_days is {n}; it can be at most {} days",
                tachyon_api::TRASH_MAX_DAYS
            )),
            n => Ok(n),
        }
    }

    /// How long finished jobs are kept, each 1 to 3650 days.
    pub fn job_retention(&self) -> Result<Retention, String> {
        let day = |key: &str, n: i32| match n {
            1..=3650 => Ok(n),
            _ => Err(format!(
                "jobs.{key} is {n}; it has to be between 1 and 3650 days"
            )),
        };
        Ok(Retention {
            finished_days: day("keep_finished_days", self.jobs.keep_finished_days)?,
            failed_days: day("keep_failed_days", self.jobs.keep_failed_days)?,
        })
    }

    /// The job workers the API runs with, given the database pool's size. A worker running a
    /// schema change holds three connections (its heartbeat, the session building its unique
    /// indexes, and the change), so the workers must leave at least one for requests.
    pub fn jobs_config(&self, pool_connections: u32) -> Result<JobsConfig, String> {
        let workers = self.jobs.workers;
        if workers > MAX_WORKERS {
            return Err(format!(
                "jobs.workers is {workers}; it can be at most {MAX_WORKERS}"
            ));
        }
        if workers > 0 && 3 * workers + 1 > pool_connections as usize {
            let most = (pool_connections as usize).saturating_sub(1) / 3;
            let needed = 3 * workers + 1;
            return Err(format!(
                "jobs.workers is {workers}, but the database pool has {pool_connections} connections; each worker can hold three and requests need one, so use at most {most} or raise database_pool to {needed}"
            ));
        }
        Ok(JobsConfig {
            workers,
            keep: self.job_retention()?,
            ..JobsConfig::default()
        })
    }

    /// `base` with at most `database_pool` connections.
    pub fn pool_options(&self, base: PgPoolOptions) -> PgPoolOptions {
        base.max_connections(self.database_pool)
    }

    /// Where people reach the CMS: `public_url`, else this machine on the listening port.
    pub fn cms_url(&self) -> String {
        self.public_url
            .clone()
            .unwrap_or_else(|| format!("http://localhost:{}", self.listen.port()))
    }

    /// Each `[storage.<name>]` as the storage reads it, checked but not opened. A bucket's
    /// `public_url` on the CMS's own host, on any port, or on a host under it is refused:
    /// its files have no `sandbox` there, cookies aren't kept apart by port, and a host under
    /// the CMS's is the same site, so an SVG or HTML upload would run beside the CMS. A
    /// sibling (`files.example.com` for `cms.example.com`) can't be told from another site
    /// without the public suffix list, and can't set the CMS's `__Host-` cookie.
    fn storage_configs(&self) -> Result<BTreeMap<String, StorageConfig>, String> {
        // `cms.example.com.` is the same host as `cms.example.com`.
        let host = |u: &url::Url| {
            u.host_str()
                .map(|h| h.strip_suffix('.').unwrap_or(h).to_owned())
        };
        let cms = web_url(&self.cms_url()).and_then(|u| host(&u));
        let under = |h: &str| {
            cms.as_ref()
                .is_some_and(|c| h == c || h.ends_with(&format!(".{c}")))
        };
        let mut configs = BTreeMap::new();
        for (name, s) in &self.storage {
            // Environment variables are named from it, upper-cased and split on `__`.
            let plain = name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !plain || name.contains("__") || name.starts_with('_') || name.ends_with('_') {
                return Err(format!(
                    "storage.{name}: a storage name is lowercase letters and digits, with single _ between them"
                ));
            }
            let config = s.to_config(name)?;
            if config
                .public_url
                .as_ref()
                .and_then(host)
                .is_some_and(|h| under(&h))
            {
                return Err(format!(
                    "storage.{name}.public_url is on the CMS's own host (public_url) or under it, where an uploaded SVG or HTML file would run beside the CMS on any port; serve the bucket from another host, like https://files.example.com"
                ));
            }
            configs.insert(name.clone(), config);
        }
        // Two names for one place would each sweep the other's `_staging/`.
        let place = |c: &StorageConfig| {
            let at = match &c.adapter {
                Adapter::Local { root } => vec!["local".to_owned(), root_place(root)],
                Adapter::S3 {
                    bucket, endpoint, ..
                } => {
                    vec![
                        "s3".into(),
                        bucket.clone(),
                        endpoint_place(endpoint.as_deref()),
                    ]
                }
                Adapter::Azure {
                    container,
                    account,
                    endpoint,
                } => vec![
                    "azure".into(),
                    account.clone(),
                    container.clone(),
                    endpoint_place(endpoint.as_deref()),
                ],
                Adapter::Gcs { bucket, endpoint } => {
                    vec![
                        "gcs".into(),
                        bucket.clone(),
                        endpoint_place(endpoint.as_deref()),
                    ]
                }
            };
            let prefix = c.prefix.as_deref().unwrap_or_default().trim_matches('/');
            (at, prefix.to_owned())
        };
        for (i, (a, ca)) in configs.iter().enumerate() {
            if let Some((b, _)) = configs
                .iter()
                .skip(i + 1)
                .find(|(_, cb)| place(cb) == place(ca))
            {
                return Err(format!(
                    "storage.{a} and storage.{b} are the same place (adapter, bucket or root, and prefix), so each would sweep the other's _staging/; give one its own prefix"
                ));
            }
        }
        Ok(configs)
    }

    /// What a schema's `upload` is checked against, for `tachyon schema`: the storages'
    /// names and kinds and the pixel cap. Nothing is created or written, and no credential
    /// is needed, so it works on a machine that only reaches the database.
    pub fn upload_limits(&self) -> Result<UploadLimits, String> {
        let mut storages: BTreeMap<String, bool> = self
            .storage_configs()?
            .into_iter()
            .map(|(name, c)| (name, matches!(c.adapter, Adapter::Local { .. })))
            .collect();
        storages.entry("default".into()).or_insert(true);
        Ok(UploadLimits {
            storages,
            max_pixels: self.uploads.max_pixels,
            allow_skip_safe_fetch: self.uploads.allow_skip_safe_fetch,
        })
    }

    /// Upload limits and the storages they go to, each storage opened (a local root is
    /// created). Refuses, naming the key, a size or duration it can't read, `max_pixels`
    /// of 0, `decodes` outside 1 to `MAX_DECODES`, `job_decodes` that leaves uploads no
    /// decode of their own, a `temp_dir` it can't write to and a credential in the file.
    pub fn uploads_config(&self) -> Result<UploadsConfig, String> {
        let u = &self.uploads;
        let max_file_size = byte_size(&u.max_file_size).ok_or_else(|| {
            format!(
                "uploads.max_file_size: `{}` isn't a size; use a number and B, KB, MB, GB, KiB, MiB or GiB, like 25MB",
                u.max_file_size
            )
        })?;
        if u.max_pixels < 1 {
            return Err("uploads.max_pixels is 0; it has to be at least 1".into());
        }
        if !(1..=MAX_DECODES).contains(&u.decodes) {
            return Err(format!(
                "uploads.decodes is {}; it has to be 1 to {MAX_DECODES}",
                u.decodes
            ));
        }
        // A size job's decode is taken before an upload's, so jobs holding every one would
        // leave uploads waiting on them; with a single decode, they take turns.
        let most_jobs = (u.decodes - 1).max(1);
        if !(1..=most_jobs).contains(&u.job_decodes) {
            let range = match most_jobs {
                1 => "1".to_owned(),
                n => format!("1 to {n}"),
            };
            return Err(format!(
                "uploads.job_decodes is {}; with decodes = {} it has to be {range}, so uploads keep a decode of their own",
                u.job_decodes, u.decodes
            ));
        }
        check_writable(&u.temp_dir)?;
        let configs = self.storage_configs()?;
        let timeout = duration("uploads.timeout", &u.timeout)?;
        // A reserved upload not taken within the grace is cleaned up, so a request still
        // streaming by then would lose its file and leave the object behind.
        if timeout >= PENDING_GRACE {
            return Err(format!(
                "uploads.timeout is {}; it has to be under {} min, after which an unfinished upload is cleaned up",
                u.timeout,
                PENDING_GRACE.as_secs() / 60
            ));
        }
        Ok(UploadsConfig {
            max_file_size,
            max_pixels: u.max_pixels,
            temp_dir: u.temp_dir.clone(),
            timeout,
            decodes: u.decodes,
            job_decodes: u.job_decodes,
            allow_skip_safe_fetch: u.allow_skip_safe_fetch,
            storages: Arc::new(Storages::open(&configs)?),
        })
    }

    /// `[live_preview]`, checked: `site_url` a web address with no query or fragment, and
    /// the defaults as a schema's would be. The default `url` may name any field: one a
    /// collection lacks gives that collection no URL.
    pub fn live_preview_config(&self) -> Result<LivePreviewConfig, String> {
        let mut lp = self.live_preview.clone();
        if let Some(site) = &lp.site_url {
            let parsed = web_url(site).filter(|u| {
                u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
            });
            let Some(parsed) = parsed else {
                return Err(format!(
                    "live_preview.site_url: `{site}` must be a web address with no query, like https://www.example.com"
                ));
            };
            // As parsed, so what's joined to each template is what was checked.
            lp.site_url = Some(parsed.as_str().trim_end_matches('/').to_owned());
        }
        if let Some(url) = &lp.url {
            tachyon_core::check_preview_url(url, Some(tachyon_core::LIVE_PREVIEW_TOKEN), |_| true)
                .map_err(|m| format!("live_preview.url: {m}"))?;
        }
        if let Some(b) = &lp.breakpoints {
            tachyon_core::check_breakpoints(b)
                .map_err(|m| format!("live_preview.breakpoints: {m}"))?;
        }
        Ok(lp)
    }

    /// `[limits]`, checked: each rate parses, the anonymous in-flight limit is no more than
    /// the total when both are on (0 is off), and `send_timeout` is 5 s to 1 h.
    pub fn limits_config(&self) -> Result<LimitsConfig, String> {
        let l = &self.limits;
        let rate = |key: &str, s: &str| {
            tachyon_api::parse_rate(s).map_err(|m| format!("limits.{key}: {m}"))
        };
        if l.max_in_flight > 0 && l.anonymous_in_flight > l.max_in_flight {
            return Err(format!(
                "limits.anonymous_in_flight is {}; it must be at most max_in_flight ({}), or 0 for off",
                l.anonymous_in_flight, l.max_in_flight
            ));
        }
        let send_timeout = duration("limits.send_timeout", &l.send_timeout)?;
        // Shorter cuts off a phone on a bad line; longer lets a stalled reader keep its slot.
        if !(5..=3600).contains(&send_timeout.as_secs()) {
            return Err(format!(
                "limits.send_timeout is {}; it must be between 5s and 1h",
                l.send_timeout
            ));
        }
        Ok(LimitsConfig {
            anonymous_writes: rate("anonymous_writes", &l.anonymous_writes)?,
            credential_failures: rate("credential_failures", &l.credential_failures)?,
            max_in_flight: l.max_in_flight,
            anonymous_in_flight: l.anonymous_in_flight,
            send_timeout,
            // A slow count is refused after this; tests and embedders default to longer.
            check_bound: std::time::Duration::from_secs(1),
        })
    }

    /// `[import]`, checked: each size readable, `batch_rows` 50 to 500, every count at least
    /// 1 and `keep_days` 1 to 3650. Whether `storage` names a storage is checked at startup,
    /// with the storages.
    pub fn import_config(&self) -> Result<ImportConfig, String> {
        let i = &self.import;
        let size = |key: &str, text: &str| {
            byte_size(text).ok_or_else(|| {
                format!(
                    "import.{key}: `{text}` isn't a size; use a number and B, KB, MB, GB, KiB, MiB or GiB, like 1GB"
                )
            })
        };
        if !ImportConfig::BATCH_ROWS.contains(&i.batch_rows) {
            return Err(format!(
                "import.batch_rows is {}; it has to be 50 to 500",
                i.batch_rows
            ));
        }
        if !(1..=ImportConfig::MAX_KEEP_DAYS).contains(&i.keep_days) {
            return Err(format!(
                "import.keep_days is {}; it has to be 1 to {}",
                i.keep_days,
                ImportConfig::MAX_KEEP_DAYS
            ));
        }
        for (key, n) in [
            ("max_rows", i.max_rows),
            ("inline_rows", i.inline_rows as u64),
            ("atomic_rows", i.atomic_rows as u64),
            ("planned_entries", i.planned_entries as u64),
            ("media_concurrency", i.media_concurrency as u64),
            ("max_media_files", i.max_media_files),
        ] {
            if n < 1 {
                return Err(format!("import.{key} is 0; it has to be at least 1"));
            }
        }
        // Past the planned set's entries, a dry run stops checking rows against the ones
        // before them: a file at `max_rows` should never get there on match keys alone.
        if (i.planned_entries as u64) < i.max_rows {
            return Err(format!(
                "import.planned_entries is {}; it has to be at least max_rows ({})",
                i.planned_entries, i.max_rows
            ));
        }
        let (max_row_bytes, atomic_bytes) = (
            size("max_row_bytes", &i.max_row_bytes)?,
            size("atomic_bytes", &i.atomic_bytes)?,
        );
        // An all-or-nothing import must take at least one row of the largest kind.
        if atomic_bytes < max_row_bytes {
            return Err(format!(
                "import.atomic_bytes is {atomic_bytes}; it has to be at least max_row_bytes ({max_row_bytes})"
            ));
        }
        Ok(ImportConfig {
            max_file_size: size("max_file_size", &i.max_file_size)?,
            max_rows: i.max_rows,
            max_row_bytes,
            batch_rows: i.batch_rows,
            inline_rows: i.inline_rows,
            atomic_rows: i.atomic_rows,
            atomic_bytes,
            planned_entries: i.planned_entries,
            media_concurrency: i.media_concurrency,
            max_media_bytes: size("max_media_bytes", &i.max_media_bytes)?,
            max_media_files: i.max_media_files,
            keep_days: i.keep_days,
            storage: i.storage.clone(),
            ..ImportConfig::default()
        })
    }

    /// `[export]`, checked: `max_streams` and `per_caller` at least 1, `keep_days` 1 to 3650.
    pub fn export_config(&self) -> Result<tachyon_api::ExportConfig, String> {
        let e = &self.export;
        if e.max_streams == Some(0) {
            return Err("export.max_streams is 0; it has to be at least 1".into());
        }
        if e.per_caller < 1 {
            return Err("export.per_caller is 0; it has to be at least 1".into());
        }
        if !(1..=ImportConfig::MAX_KEEP_DAYS).contains(&e.keep_days) {
            return Err(format!(
                "export.keep_days is {}; it has to be 1 to {}",
                e.keep_days,
                ImportConfig::MAX_KEEP_DAYS
            ));
        }
        Ok(tachyon_api::ExportConfig {
            max_streams: e.max_streams,
            per_caller: e.per_caller,
            keep_days: e.keep_days,
        })
    }

    /// Defaults, then the TOML file, then `TACHYON_*` environment variables, each of which
    /// can instead be `TACHYON_*_FILE` naming a file that holds it. With no
    /// `--config`, `tachyon.toml` is read if it exists; a file named with `--config` must exist.
    // figment's own error type; this runs once at startup.
    #[allow(clippy::result_large_err)]
    pub fn load(named: Option<&str>) -> Result<Self, figment::Error> {
        let path = named.unwrap_or(DEFAULT_CONFIG);
        if named.is_some() && !std::path::Path::new(path).exists() {
            return Err(format!("the config file {path} doesn't exist").into());
        }
        check_file_keys(path)?;
        let config: Self = Figment::new()
            .merge(Serialized::default("listen", "127.0.0.1:3000"))
            .merge(Toml::file(path))
            // TACHYON_AUTH__BREACH_CHECK=false sets [auth] breach_check.
            .merge(
                Env::prefixed("TACHYON_")
                    // Read by the storage itself, never kept with the settings; a `_FILE`
                    // is `FileEnv`'s. Bare TACHYON_SERVER is the client commands' address,
                    // not `[server]`.
                    .filter(|k| {
                        !is_credential_var(k.as_str())
                            && !k.as_str().to_ascii_lowercase().ends_with("_file")
                            && !k.as_str().eq_ignore_ascii_case("server")
                    })
                    .split("__"),
            )
            .merge(FileEnv)
            .extract()
            .map_err(|e| settable_only(redact_secret_files(e)))?;
        if config.database_url.trim().is_empty() {
            return Err(NO_DATABASE_URL.to_owned().into());
        }
        match config.database_pool {
            n if n < MIN_POOL => {
                return Err(format!(
                    "database_pool is {n}; the server needs at least {MIN_POOL} connections"
                )
                .into());
            }
            n if n > MAX_POOL => {
                return Err(format!("database_pool is {n}; it can be at most {MAX_POOL}").into());
            }
            _ => {}
        }
        config.shutdown_delay()?;
        Ok(config)
    }
}

#[cfg(test)]
#[allow(clippy::result_large_err)] // figment::Jail closures return figment::Error
mod tests {
    use super::{Adapter, Config, PgPoolOptions, database_tls_warning};

    #[test]
    fn a_remote_database_without_a_checked_certificate_is_warned_of() {
        for url in [
            "postgres://u:p@db.example.com/cms",
            "postgres://u:p@db.example.com/cms?sslmode=prefer",
            "postgres://u:p@db.example.com/cms?sslmode=require",
            "postgres://u:p@203.0.113.9:5432/cms?sslmode=disable",
            "postgres://u:p@[2001:db8::1]/cms?sslmode=require",
        ] {
            let warning = database_tls_warning(url).unwrap_or_else(|| panic!("{url}"));
            assert!(warning.contains("add sslmode=verify-full"), "{warning}");
            assert!(!warning.contains(":p@"), "{warning}");
        }
        assert!(
            database_tls_warning("postgres://u:p@db.example.com/cms")
                .unwrap()
                .starts_with("database_url reaches Postgres at db.example.com without")
        );
        for url in [
            "postgres://u:p@db.example.com/cms?sslmode=verify-full",
            "postgres://u:p@db.example.com/cms?sslmode=verify-ca",
            "postgres://u:p@localhost/cms",
            "postgres://u:p@127.0.0.1/cms",
            "postgres://u:p@[::1]/cms",
            "postgres://u:p@10.0.0.5/cms",
            "postgres://u:p@192.168.1.20/cms",
            "postgres://u:p@[fd00::5]/cms",
            "postgres://u:p@postgres/cms",
            "postgres://u:p@%2Fvar%2Frun%2Fpostgresql/cms",
            "not a url",
        ] {
            assert_eq!(database_tls_warning(url), None, "{url}");
        }
    }
    use figment::Jail;

    fn load(toml: &str) -> Config {
        let mut out = None;
        Jail::expect_with(|jail| {
            jail.create_file("tachyon.toml", toml)?;
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            out = Some(Config::load(None)?);
            Ok(())
        });
        out.unwrap()
    }

    #[test]
    fn trusted_proxies_and_the_client_header_are_checked() {
        use tachyon_api::auth::client::ClientIpHeader;
        let auth = load("").auth_config().unwrap();
        assert!(auth.trusted_proxies.is_empty());
        assert_eq!(auth.client_ip_header, ClientIpHeader::XForwardedFor);
        let auth = load(
            "trusted_proxies = [\"10.0.0.0/8\", \"192.0.2.7\", \"fd00::/8\"]\nclient_ip_header = \"cf-connecting-ip\"",
        )
        .auth_config()
        .unwrap();
        let shown: Vec<String> = auth.trusted_proxies.iter().map(|n| n.to_string()).collect();
        assert_eq!(shown, ["10.0.0.0/8", "192.0.2.7/32", "fd00::/8"]);
        assert_eq!(auth.client_ip_header, ClientIpHeader::CfConnectingIp);
        assert_eq!(
            load("trusted_proxies = [\"10.0.0.0/33\"]")
                .auth_config()
                .unwrap_err(),
            "trusted_proxies: `10.0.0.0/33` isn't an address or range; use one like 10.0.0.1 or 10.0.0.0/8"
        );
        assert_eq!(
            load("client_ip_header = \"x-client-ip\"")
                .auth_config()
                .unwrap_err(),
            "client_ip_header: `x-client-ip` isn't one the server reads; use one of x-forwarded-for, forwarded, x-real-ip, cf-connecting-ip, true-client-ip, fly-client-ip"
        );
        // From the environment, as the other keys are.
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env(
                "TACHYON_TRUSTED_PROXIES",
                "[\"10.0.0.0/8\", \"172.16.0.0/12\"]",
            );
            jail.set_env("TACHYON_CLIENT_IP_HEADER", "forwarded");
            let auth = Config::load(None)?.auth_config().unwrap();
            assert_eq!(auth.trusted_proxies.len(), 2);
            assert_eq!(auth.client_ip_header, ClientIpHeader::Forwarded);
            Ok(())
        });
    }

    #[test]
    fn public_url_is_required_off_loopback() {
        for listen in ["0.0.0.0:3000", "192.168.1.5:3000", "[::]:3000"] {
            let config = load(&format!("listen = \"{listen}\""));
            assert_eq!(
                config.check_serve().unwrap_err(),
                "set public_url (such as https://cms.example.com) when listening beyond this machine",
                "{listen}"
            );
            let with_url = load(&format!(
                "listen = \"{listen}\"\npublic_url = \"https://cms.example.com\""
            ));
            assert!(with_url.check_serve().is_ok());
        }
        for listen in ["127.0.0.1:3000", "[::1]:8080", "[::ffff:127.0.0.1]:3000"] {
            let config = load(&format!("listen = \"{listen}\""));
            assert!(config.check_serve().is_ok(), "{listen}");
        }
        assert_eq!(
            load("listen = \"127.0.0.1:4000\"")
                .auth_config()
                .unwrap()
                .public_url,
            "http://localhost:4000",
            "locally the public URL defaults to this machine"
        );
    }

    #[test]
    fn public_url_must_be_a_full_web_address() {
        for bad in [
            "cms.example.com",
            "ftp://cms.example.com",
            "https://",
            "not a url",
        ] {
            let config = load(&format!("public_url = \"{bad}\""));
            assert_eq!(
                config.check_serve().unwrap_err(),
                "public_url must be a full web address, like https://cms.example.com",
                "{bad}"
            );
        }
        assert!(
            load("public_url = \"https://cms.example.com/admin\"")
                .check_serve()
                .is_ok()
        );
    }

    #[test]
    fn the_binary_checks_rates_within_a_second() {
        let bound = |toml| load(toml).limits_config().unwrap().check_bound;
        assert_eq!(bound(""), std::time::Duration::from_secs(1));
        assert_eq!(
            bound("[limits]\nanonymous_writes = \"5/hour\""),
            std::time::Duration::from_secs(1)
        );
    }

    #[test]
    fn limits_settings_are_checked() {
        assert_eq!(
            load("").limits_config().unwrap(),
            tachyon_api::LimitsConfig {
                check_bound: std::time::Duration::from_secs(1),
                ..tachyon_api::LimitsConfig::default()
            }
        );
        let l = load(
            "[limits]\nanonymous_writes = \"5/hour\"\ncredential_failures = \"off\"\n\
             max_in_flight = 10\nanonymous_in_flight = 10\nsend_timeout = \"2m\"",
        )
        .limits_config()
        .unwrap();
        assert_eq!(l.send_timeout, std::time::Duration::from_secs(120));
        assert_eq!(l.anonymous_writes.unwrap().limit, 5);
        assert_eq!(l.credential_failures, None);
        assert_eq!((l.max_in_flight, l.anonymous_in_flight), (10, 10));
        for (toml, message) in [
            (
                "anonymous_writes = \"10/sec\"",
                "limits.anonymous_writes: `10/sec` isn't a rate; use N/min or N/hour with N at least 1, or off",
            ),
            (
                "anonymous_in_flight = 600",
                "limits.anonymous_in_flight is 600; it must be at most max_in_flight (512), or 0 for off",
            ),
            (
                "send_timeout = \"4s\"",
                "limits.send_timeout is 4s; it must be between 5s and 1h",
            ),
            (
                "send_timeout = \"61m\"",
                "limits.send_timeout is 61m; it must be between 5s and 1h",
            ),
            (
                "send_timeout = \"off\"",
                "limits.send_timeout: `off` isn't a duration; use a number and s, m, h or d, like 15m or 7d",
            ),
        ] {
            let config = load(&format!("[limits]\n{toml}"));
            assert_eq!(config.limits_config().unwrap_err(), message, "{toml}");
        }
        // 0 turns a cap off; with the total off, the anonymous cap has no ceiling.
        for (toml, caps) in [
            ("max_in_flight = 0\nanonymous_in_flight = 0", (0, 0)),
            ("max_in_flight = 0\nanonymous_in_flight = 600", (0, 600)),
            ("anonymous_in_flight = 0", (512, 0)),
        ] {
            let l = load(&format!("[limits]\n{toml}")).limits_config().unwrap();
            assert_eq!((l.max_in_flight, l.anonymous_in_flight), caps, "{toml}");
        }
    }

    #[test]
    fn live_preview_settings_are_checked() {
        let lp = load(
            "[live_preview]\nsite_url = \"https://www.example.com/site\"\nurl = \"/{anything}\"\n\
             collections = [\"posts\"]\n\
             breakpoints = [{ name = \"mobile\", label = \"Mobile\", width = 375, height = 667 }]",
        )
        .live_preview_config()
        .unwrap();
        assert_eq!(lp.site_url.as_deref(), Some("https://www.example.com/site"));
        // Stored as parsed: spaces around it gone, the host lowercased, no trailing `/`.
        for (given, stored) in [
            ("  https://WWW.Example.com/  ", "https://www.example.com"),
            ("https://example.com/a b/", "https://example.com/a%20b"),
        ] {
            let lp = load(&format!("[live_preview]\nsite_url = \"{given}\""))
                .live_preview_config()
                .unwrap();
            assert_eq!(lp.site_url.as_deref(), Some(stored), "{given}");
        }
        assert_eq!(lp.collections, ["posts"]);
        assert_eq!(lp.breakpoints.unwrap()[0].width, 375);
        assert!(load("").live_preview_config().unwrap().site_url.is_none());
        for (toml, message) in [
            (
                "site_url = \"www.example.com\"",
                "live_preview.site_url: `www.example.com` must be a web address with no query, like https://www.example.com",
            ),
            (
                "site_url = \"https://example.com/?a=1\"",
                "live_preview.site_url: `https://example.com/?a=1` must be a web address with no query, like https://www.example.com",
            ),
            (
                "url = \"https://evil.example/{slug}\"",
                "live_preview.url: must be a path starting with /, such as /blog/{slug}",
            ),
            (
                "url = \"/p/{token}\"",
                "live_preview.url: `{token}` goes only in shareUrl; live preview gets its token by postMessage",
            ),
            (
                "breakpoints = []",
                "live_preview.breakpoints: give 1 to 20 breakpoints",
            ),
        ] {
            let config = load(&format!("[live_preview]\n{toml}"));
            assert_eq!(config.live_preview_config().unwrap_err(), message, "{toml}");
        }
        // Set from the environment like any other.
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_LIVE_PREVIEW__SITE_URL", "http://localhost:4321");
            let config = Config::load(None)?;
            assert_eq!(
                config.live_preview.site_url.as_deref(),
                Some("http://localhost:4321")
            );
            Ok(())
        });
        // An unknown key is an error, as in every section.
        Jail::expect_with(|jail| {
            jail.create_file("tachyon.toml", "[live_preview]\nsite = \"x\"")?;
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            assert!(Config::load(None).is_err());
            Ok(())
        });
    }

    #[test]
    fn auth_settings_have_safe_defaults_and_read_durations() {
        let auth = load("").auth_config().unwrap();
        assert!(
            auth.breach_check,
            "the server checks breaches unless told not to"
        );
        assert_eq!(
            auth.session_idle,
            std::time::Duration::from_secs(7 * 86_400)
        );
        assert_eq!(auth.lockout_window, std::time::Duration::from_secs(15 * 60));
        let custom = load("[auth]\nsession_idle = \"12h\"\nlockout_attempts = 3\nbreach_check = false\nallowed_origins = [\"https://www.example.com\"]")
            .auth_config()
            .unwrap();
        assert_eq!(
            custom.session_idle,
            std::time::Duration::from_secs(12 * 3600)
        );
        assert_eq!(custom.lockout_attempts, 3);
        assert!(!custom.breach_check);
        assert_eq!(custom.allowed_origins, ["https://www.example.com"]);
        assert_eq!(
            load("[auth]\nsession_idle = \"soon\"")
                .auth_config()
                .unwrap_err(),
            "auth.session_idle: `soon` isn't a duration; use a number and s, m, h or d, like 15m or 7d"
        );
    }

    #[test]
    fn shutdown_delay_defaults_to_zero_and_reads_durations() {
        use std::time::Duration;
        assert_eq!(load("").shutdown_delay().unwrap(), Duration::ZERO);
        assert_eq!(
            load("[server]\nshutdown_delay = \"0s\"")
                .shutdown_delay()
                .unwrap(),
            Duration::ZERO
        );
        assert_eq!(
            load("[server]\nshutdown_delay = \"10s\"")
                .shutdown_delay()
                .unwrap(),
            Duration::from_secs(10)
        );
        assert_eq!(
            load("[server]\nshutdown_delay = \"5m\"")
                .shutdown_delay()
                .unwrap(),
            Duration::from_secs(300)
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            for (value, error) in [
                (
                    "soon",
                    "server.shutdown_delay: `soon` isn't a duration; use a number and s, m, h or d, like 15m or 7d",
                ),
                ("301s", "server.shutdown_delay is 301s; the most is 5m"),
                ("10m", "server.shutdown_delay is 10m; the most is 5m"),
            ] {
                jail.create_file(
                    "tachyon.toml",
                    &format!("[server]\nshutdown_delay = \"{value}\""),
                )?;
                assert_eq!(Config::load(None).unwrap_err().to_string(), error);
            }
            Ok(())
        });
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            // The client's address and the server's delay share the `SERVER` name.
            jail.set_env("TACHYON_SERVER", "https://cms.example.com");
            jail.set_env("TACHYON_SERVER__SHUTDOWN_DELAY", "7s");
            assert_eq!(
                Config::load(None)?.shutdown_delay().unwrap(),
                Duration::from_secs(7)
            );
            jail.create_file("tachyon.toml", "[server]\nshutdown_dela = \"5s\"")?;
            assert!(Config::load(None).is_err());
            Ok(())
        });
    }

    #[test]
    fn a_duration_too_long_to_hold_is_refused_not_wrapped() {
        // Ten years is the most, in any unit; past it, adding one to the time is refused.
        let ten_years = std::time::Duration::from_secs(3650 * 86_400);
        for most in ["3650d", "87600h", "5256000m", "315360000s"] {
            assert_eq!(super::duration("x", most).unwrap(), ten_years);
        }
        for longer in [
            "3651d",
            "87601h",
            "5256001m",
            "315360001s",
            "213503982334601d",
        ] {
            assert_eq!(
                super::duration("x", longer).unwrap_err(),
                format!("x: `{longer}` is too long; it can be at most 3650d")
            );
        }
        // The most of each unit that fits in a u64 of seconds, plus one, isn't a number of
        // seconds at all.
        for bigger in [
            "213503982334602d",
            "5124095576030432h",
            "307445734561825861m",
        ] {
            assert_eq!(
                super::duration("x", bigger).unwrap_err(),
                format!(
                    "x: `{bigger}` isn't a duration; use a number and s, m, h or d, like 15m or 7d"
                )
            );
        }
    }

    #[test]
    fn auth_settings_that_could_never_work_stop_startup() {
        for bad in [
            "www.example.com",
            "ftp://www.example.com",
            "https://www.example.com/admin",
            "https://www.example.com/?x=1",
            "https://www.example.com/#top",
            "https://user@www.example.com",
            "https://user:secret@www.example.com",
            "https://",
        ] {
            assert_eq!(
                load(&format!("[auth]\nallowed_origins = [\"{bad}\"]"))
                    .auth_config()
                    .unwrap_err(),
                format!(
                    "auth.allowed_origins: `{bad}` isn't an origin; use a scheme and host, like https://www.example.com"
                ),
                "{bad}"
            );
        }
        for wildcard in [
            "https://*.example.com",
            "https://www.*.com",
            "http://*:8080",
        ] {
            assert_eq!(
                load(&format!("[auth]\nallowed_origins = [\"{wildcard}\"]"))
                    .auth_config()
                    .unwrap_err(),
                format!(
                    "auth.allowed_origins: `{wildcard}` uses a wildcard, which isn't supported; list each origin, like https://www.example.com"
                ),
                "{wildcard}"
            );
        }
        let ok = load(
            "[auth]\nallowed_origins = [\"https://www.example.com\", \"http://localhost:4321\", \"https://shop.example.com/\"]",
        )
        .auth_config()
        .unwrap();
        assert_eq!(ok.allowed_origins.len(), 3);

        for attempts in [0, -1] {
            assert_eq!(
                load(&format!("[auth]\nlockout_attempts = {attempts}"))
                    .auth_config()
                    .unwrap_err(),
                format!("auth.lockout_attempts is {attempts}; it has to be at least 1")
            );
        }
        assert!(load("[auth]\nlockout_attempts = 1").auth_config().is_ok());

        assert_eq!(
            load("[auth]\nsession_idle = \"7d\"\nsession_absolute = \"1d\"")
                .auth_config()
                .unwrap_err(),
            "auth.session_absolute (1d) is shorter than auth.session_idle (7d), so the idle limit would never apply"
        );
        assert!(
            load("[auth]\nsession_idle = \"1d\"\nsession_absolute = \"1d\"")
                .auth_config()
                .is_ok(),
            "the same length is fine"
        );
    }

    #[test]
    fn setup_warning_links_the_token() {
        let want = "setup needed: open http://localhost:3000/admin/setup#token=abc-_9 to create the first Admin";
        for url in ["http://localhost:3000/", "http://localhost:3000"] {
            assert_eq!(
                super::setup_warning(false, url, Some("abc-_9")).as_deref(),
                Some(want)
            );
        }
        assert_eq!(
            super::setup_warning(
                false,
                "https://user:secret@cms.example.com/base/",
                Some("t")
            )
            .as_deref(),
            Some(
                "setup needed: open https://cms.example.com/admin/setup#token=t to create the first Admin"
            )
        );
        // Another server stored the token, so this one can only point at the CLI.
        assert_eq!(
            super::setup_warning(false, "http://localhost:3000", None).as_deref(),
            Some("setup needed: run tachyon setup-token on the host for the link")
        );
        assert!(super::setup_warning(true, "http://localhost:3000", Some("t")).is_none());
        assert!(super::setup_warning(true, "http://localhost:3000", None).is_none());
    }

    #[test]
    fn env_overrides_file() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "tachyon.toml",
                "database_url = \"postgres://file\"\nlisten = \"0.0.0.0:8080\"\n",
            )?;
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            let config = Config::load(Some("tachyon.toml"))?;
            assert_eq!(config.database_url, "postgres://env");
            assert_eq!(config.listen, "0.0.0.0:8080".parse().unwrap());
            Ok(())
        });
    }

    #[test]
    fn listens_on_localhost_by_default_and_file_is_optional() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            let config = Config::load(None)?;
            assert_eq!(config.listen, "127.0.0.1:3000".parse().unwrap());
            Ok(())
        });
    }

    #[test]
    fn the_known_keys_come_from_the_struct() {
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct Two {
            one: u8,
            #[serde(rename = "second_one")]
            two: Option<String>,
        }
        assert_eq!(super::field_names::<Two>(), ["one", "second_one"]);
        let config = super::field_names::<Config>();
        assert!(config.contains(&"database_url") && config.contains(&"auth"));
    }

    #[test]
    fn a_named_config_file_must_exist() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            let err = Config::load(Some("/etc/tachyon/prod.toml")).unwrap_err();
            assert_eq!(
                err.to_string(),
                "the config file /etc/tachyon/prod.toml doesn't exist"
            );
            Ok(())
        });
    }

    #[test]
    fn allow_id_on_create_comes_from_toml_and_env() {
        assert!(!load("").allow_id_on_create);
        assert!(load("allow_id_on_create = true").allow_id_on_create);
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_ALLOW_ID_ON_CREATE", "true");
            assert!(Config::load(None)?.allow_id_on_create);
            Ok(())
        });
    }

    #[test]
    fn unknown_keys_in_the_file_are_errors_but_not_in_the_environment() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file("tachyon.toml", "publc_url = \"https://cms.example.com\"\n")?;
            let err = Config::load(None).unwrap_err();
            assert_eq!(
                err.to_string(),
                "unknown key `publc_url` in tachyon.toml; the top-level keys are database_url, database_pool, listen, public_url, trusted_proxies, client_ip_header, allow_id_on_create, auth, jobs, uploads, trash, storage, live_preview, limits, server, import, export"
            );
            // A variable that isn't a setting, such as one for another tool, is left alone.
            jail.create_file(
                "tachyon.toml",
                "database_url = \"postgres://file\"\nlisten = \"127.0.0.1:3000\"\npublic_url = \"https://cms.example.com\"\n[auth]\nbreach_check = false\n",
            )?;
            jail.set_env("TACHYON_SOMETHING_ELSE", "1");
            assert!(Config::load(None)?.public_url.is_some());
            Ok(())
        });
    }

    #[test]
    fn schema_inline_rows_defaults_to_2000_and_loads() {
        assert_eq!(load("").schema_inline_rows(), Ok(2000));
        assert_eq!(
            load("[jobs]\nschema_inline_rows = 5").schema_inline_rows(),
            Ok(5)
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file("tachyon.toml", "[jobs]\nschema_inline_rows = 5\n")?;
            jail.set_env("TACHYON_JOBS__SCHEMA_INLINE_ROWS", "7");
            assert_eq!(Config::load(None)?.schema_inline_rows(), Ok(7));
            Ok(())
        });
    }

    #[test]
    fn schema_inline_rows_of_zero_is_refused_with_its_range() {
        for n in [0, -3] {
            assert_eq!(
                load(&format!("[jobs]\nschema_inline_rows = {n}")).schema_inline_rows(),
                Err(format!(
                    "jobs.schema_inline_rows is {n}; it has to be 1 or more"
                ))
            );
        }
    }

    #[test]
    fn retention_of_zero_days_is_refused() {
        for key in ["keep_finished_days", "keep_failed_days"] {
            for n in [0, -1, 3651] {
                assert_eq!(
                    load(&format!("[jobs]\n{key} = {n}")).job_retention(),
                    Err(format!(
                        "jobs.{key} is {n}; it has to be between 1 and 3650 days"
                    ))
                );
            }
        }
        let kept = load("[jobs]\nkeep_finished_days = 1\nkeep_failed_days = 3650")
            .job_retention()
            .unwrap();
        assert_eq!((kept.finished_days, kept.failed_days), (1, 3650));
        assert_eq!(
            load("").job_retention(),
            Ok(tachyon_db::jobs::Retention::default())
        );
    }

    #[test]
    fn trash_retention_is_off_unless_set_and_capped() {
        assert_eq!(load("").trash_empty_after_days(), Ok(0));
        assert_eq!(
            load("[trash]\nempty_after_days = 30").trash_empty_after_days(),
            Ok(30)
        );
        assert_eq!(
            load("[trash]\nempty_after_days = 36501").trash_empty_after_days(),
            Err("trash.empty_after_days is 36501; it can be at most 36500 days".into())
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file("tachyon.toml", "[trash]\nempty_after_days = -1\n")?;
            assert!(Config::load(None).is_err(), "a negative limit is refused");
            Ok(())
        });
    }

    #[test]
    fn export_settings_default_and_parse() {
        assert_eq!(
            load("").export_config(),
            Ok(tachyon_api::ExportConfig::default())
        );
        let e = load("[export]\nmax_streams = 3\nper_caller = 1\nkeep_days = 1")
            .export_config()
            .unwrap();
        assert_eq!((e.max_streams, e.per_caller, e.keep_days), (Some(3), 1, 1));
        for (toml, message) in [
            (
                "max_streams = 0",
                "export.max_streams is 0; it has to be at least 1",
            ),
            (
                "per_caller = 0",
                "export.per_caller is 0; it has to be at least 1",
            ),
            (
                "keep_days = 0",
                "export.keep_days is 0; it has to be 1 to 3650",
            ),
        ] {
            assert_eq!(
                load(&format!("[export]\n{toml}")).export_config(),
                Err(message.to_owned()),
                "{toml}"
            );
        }
    }

    #[test]
    fn import_settings_default_and_parse() {
        assert_eq!(
            load("").import_config(),
            Ok(tachyon_api::ImportConfig::default())
        );
        let i = load("[import]\nmax_file_size = \"2GB\"\nkeep_days = 30\nstorage = \"s3\"")
            .import_config()
            .unwrap();
        assert_eq!(i.max_file_size, 2_000_000_000);
        assert_eq!((i.keep_days, i.storage.as_deref()), (30, Some("s3")));
        for (toml, message) in [
            (
                "batch_rows = 20",
                "import.batch_rows is 20; it has to be 50 to 500",
            ),
            (
                "keep_days = 0",
                "import.keep_days is 0; it has to be 1 to 3650",
            ),
            (
                "planned_entries = 10\nmax_rows = 11",
                "import.planned_entries is 10; it has to be at least max_rows (11)",
            ),
            (
                "atomic_bytes = \"1B\"",
                "import.atomic_bytes is 1; it has to be at least max_row_bytes (1048576)",
            ),
            (
                "atomic_bytes = \"1KiB\"\nmax_row_bytes = \"2KiB\"",
                "import.atomic_bytes is 1024; it has to be at least max_row_bytes (2048)",
            ),
            (
                "atomic_bytes = \"lots\"",
                "import.atomic_bytes: `lots` isn't a size; use a number and B, KB, MB, GB, KiB, MiB or GiB, like 1GB",
            ),
            (
                "max_rows = 0",
                "import.max_rows is 0; it has to be at least 1",
            ),
            (
                "max_file_size = \"lots\"",
                "import.max_file_size: `lots` isn't a size; use a number and B, KB, MB, GB, KiB, MiB or GiB, like 1GB",
            ),
        ] {
            let got = load(&format!("[import]\n{toml}")).import_config();
            assert_eq!(got, Err(message.into()), "{toml}");
        }
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_IMPORT__BATCH_ROWS", "200");
            assert_eq!(Config::load(None)?.import.batch_rows, 200);
            jail.create_file("tachyon.toml", "[import]\nbatch_size = 100\n")?;
            assert!(Config::load(None).is_err(), "an unknown key is refused");
            Ok(())
        });
    }

    #[test]
    fn retention_reaches_the_jobs_config() {
        let keep = load("[jobs]\nkeep_finished_days = 7\nkeep_failed_days = 14")
            .jobs_config(10)
            .unwrap()
            .keep;
        assert_eq!((keep.finished_days, keep.failed_days), (7, 14));
    }

    #[test]
    fn schema_inline_rows_of_one_is_accepted_and_a_string_is_refused() {
        assert_eq!(
            load("[jobs]\nschema_inline_rows = 1").schema_inline_rows(),
            Ok(1)
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file("tachyon.toml", "[jobs]\nschema_inline_rows = \"x\"\n")?;
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("expected i64"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn serving_refuses_a_bad_schema_inline_rows_before_connecting() {
        let err = load("[jobs]\nschema_inline_rows = 0")
            .check_serve()
            .unwrap_err();
        assert!(err.contains("jobs.schema_inline_rows is 0"), "{err}");
    }

    #[test]
    fn jobs_run_two_workers_unless_told_otherwise() {
        assert_eq!(load("").jobs_config(10).unwrap().workers, 2);
        assert_eq!(
            load("[jobs]\nworkers = 0").jobs_config(10).unwrap().workers,
            0
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file("tachyon.toml", "[jobs]\nwokers = 4\n")?;
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("unknown field: found `wokers`"), "{err}");
            jail.create_file("tachyon.toml", "[jobs]\nworkers = -1\n")?;
            assert!(Config::load(None).is_err(), "a negative count");
            jail.create_file("tachyon.toml", "[jobs]\nworkers = 4\n")?;
            jail.set_env("TACHYON_JOBS__WORKERS", "1");
            assert_eq!(Config::load(None)?.jobs_config(10).unwrap().workers, 1);
            Ok(())
        });
    }

    #[test]
    fn jobs_workers_fit_the_pool_and_the_cap() {
        let at = |n: usize, pool: u32| load(&format!("[jobs]\nworkers = {n}")).jobs_config(pool);
        assert_eq!(at(16, 49).unwrap().workers, 16);
        assert_eq!(
            at(17, 60).unwrap_err(),
            "jobs.workers is 17; it can be at most 16"
        );
        assert_eq!(at(3, 10).unwrap().workers, 3);
        assert_eq!(
            at(4, 10).unwrap_err(),
            "jobs.workers is 4, but the database pool has 10 connections; each worker can hold three and requests need one, so use at most 3 or raise database_pool to 13"
        );
        assert_eq!(
            at(1, 3).unwrap_err(),
            "jobs.workers is 1, but the database pool has 3 connections; each worker can hold three and requests need one, so use at most 0 or raise database_pool to 4"
        );
        assert!(at(0, 3).is_ok(), "no workers fit any pool");
    }

    #[test]
    fn the_pool_is_ten_unless_set_and_the_workers_fit_it() {
        let config = load("");
        assert_eq!(
            config
                .pool_options(PgPoolOptions::new())
                .get_max_connections(),
            10
        );
        assert_eq!(
            config.jobs_config(10).unwrap().workers,
            2,
            "the default workers fit the default pool"
        );
        let config = load("database_pool = 49\n[jobs]\nworkers = 16");
        let pool = config
            .pool_options(PgPoolOptions::new())
            .get_max_connections();
        assert_eq!(pool, 49);
        assert_eq!(config.jobs_config(pool).unwrap().workers, 16);
        let config = load("database_pool = 48\n[jobs]\nworkers = 16");
        assert_eq!(
            config
                .jobs_config(
                    config
                        .pool_options(PgPoolOptions::new())
                        .get_max_connections()
                )
                .unwrap_err(),
            "jobs.workers is 16, but the database pool has 48 connections; each worker can hold three and requests need one, so use at most 15 or raise database_pool to 49"
        );
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_DATABASE_POOL", "33");
            assert_eq!(
                Config::load(None)?
                    .pool_options(PgPoolOptions::new())
                    .get_max_connections(),
                33
            );
            Ok(())
        });
    }

    #[test]
    fn the_pool_needs_three_connections_and_at_most_a_thousand() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            for (pool, err) in [
                (
                    "0",
                    "database_pool is 0; the server needs at least 3 connections",
                ),
                (
                    "2",
                    "database_pool is 2; the server needs at least 3 connections",
                ),
                ("1001", "database_pool is 1001; it can be at most 1000"),
            ] {
                jail.set_env("TACHYON_DATABASE_POOL", pool);
                assert_eq!(Config::load(None).unwrap_err().to_string(), err);
            }
            jail.set_env("TACHYON_DATABASE_POOL", "-1");
            assert!(Config::load(None).is_err(), "a negative size");
            jail.set_env("TACHYON_DATABASE_POOL", "3");
            assert_eq!(Config::load(None)?.database_pool, 3);
            jail.set_env("TACHYON_DATABASE_POOL", "1000");
            assert_eq!(Config::load(None)?.database_pool, 1000);
            Ok(())
        });
    }

    #[test]
    fn database_url_is_required() {
        Jail::expect_with(|jail| {
            // Clearing the whole environment would race with tests that need DATABASE_URL.
            jail.set_env("TACHYON_DATABASE_URL", "");
            let empty = Config::load(None).unwrap_err().to_string();
            assert!(empty.contains("set TACHYON_DATABASE_URL"), "{empty}");
            Ok(())
        });
    }

    #[test]
    fn a_missing_database_url_names_the_variable() {
        // What figment reports with no database address anywhere. Not made by unsetting
        // the variable, which would race tests that need it.
        let missing =
            figment::Error::from(figment::error::Kind::MissingField("database_url".into()));
        let said = super::settable_only(missing).to_string();
        assert!(said.contains("set TACHYON_DATABASE_URL"), "{said}");
        assert!(!said.contains("missing field"), "{said}");
        // A missing field elsewhere is left as figment says it.
        let other = figment::Error::from(figment::error::Kind::MissingField("bucket".into()))
            .with_path("storage.media");
        assert!(
            super::settable_only(other)
                .to_string()
                .contains("missing field")
        );
    }

    /// The client commands' variables share the `TACHYON_` prefix; the server never reads them.
    #[test]
    fn client_variables_leave_the_server_config_alone() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            let without = format!("{:?}", Config::load(None)?);
            jail.set_env("TACHYON_SERVER", "https://cms.example.com");
            jail.set_env("TACHYON_API_KEY", "tcy_x");
            let with = format!("{:?}", Config::load(None)?);
            assert_eq!(without, with);
            Ok(())
        });
    }

    /// `uploads_config` for `toml`, inside the jail: a local root is relative to the jail's
    /// directory, and no other test moves it meanwhile.
    fn uploads(toml: &str) -> Result<tachyon_api::UploadsConfig, String> {
        uploads_with(toml, &[])
    }

    /// `uploads`, with `env` set too.
    fn uploads_with(
        toml: &str,
        env: &[(&str, &str)],
    ) -> Result<tachyon_api::UploadsConfig, String> {
        let mut out = None;
        Jail::expect_with(|jail| {
            jail.create_file("tachyon.toml", toml)?;
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            for (k, v) in env {
                jail.set_env(k, v);
            }
            out = Some(Config::load(None)?.uploads_config());
            Ok(())
        });
        out.unwrap()
    }

    /// `[uploads] allow_skip_safe_fetch` is off unless the file or the environment sets it,
    /// and `tachyon schema` checks against the same value.
    #[test]
    fn allow_skip_safe_fetch_is_off_by_default() {
        assert!(!uploads("").unwrap().allow_skip_safe_fetch);
        assert!(
            uploads("[uploads]\nallow_skip_safe_fetch = true")
                .unwrap()
                .allow_skip_safe_fetch
        );
        let env = [("TACHYON_UPLOADS__ALLOW_SKIP_SAFE_FETCH", "true")];
        assert!(uploads_with("", &env).unwrap().allow_skip_safe_fetch);
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            assert!(!Config::load(None)?.upload_limits()?.allow_skip_safe_fetch);
            jail.set_env("TACHYON_UPLOADS__ALLOW_SKIP_SAFE_FETCH", "true");
            assert!(Config::load(None)?.upload_limits()?.allow_skip_safe_fetch);
            Ok(())
        });
    }

    #[test]
    fn two_storages_cant_be_one_place() {
        let keys = [
            ("TACHYON_STORAGE__A__ACCESS_KEY_ID", "id"),
            ("TACHYON_STORAGE__A__SECRET_ACCESS_KEY", "secret"),
            ("TACHYON_STORAGE__B__ACCESS_KEY_ID", "id"),
            ("TACHYON_STORAGE__B__SECRET_ACCESS_KEY", "secret"),
        ];
        let refused = "storage.a and storage.b are the same place (adapter, bucket or root, and prefix), so each would sweep the other's _staging/; give one its own prefix";
        let s3 = |name: &str, extra: &str| {
            format!(
                "[storage.{name}]\nadapter = \"s3\"\nbucket = \"media\"\nregion = \"auto\"\n{extra}\n"
            )
        };
        let local = |name: &str, extra: &str| {
            format!("[storage.{name}]\nadapter = \"local\"\nroot = \"shared\"\n{extra}\n")
        };
        for toml in [
            format!("{}{}", s3("a", ""), s3("b", "")),
            format!(
                "{}{}",
                s3("a", "prefix = \"site\""),
                s3("b", "prefix = \"/site/\"")
            ),
            format!("{}{}", local("a", ""), local("b", "")),
            format!(
                "{}{}",
                local("a", ""),
                "[storage.b]\nadapter = \"local\"\nroot = \"./shared/\"\n"
            ),
            format!(
                "{}{}",
                local("a", ""),
                "[storage.b]\nadapter = \"local\"\nroot = \"other/../shared\"\n"
            ),
        ]
        .into_iter()
        // One endpoint, spelt five ways.
        .chain(
            [
                "https://acct.r2.cloudflarestorage.com/",
                "https://acct.r2.cloudflarestorage.com:443",
                "https://ACCT.R2.cloudflarestorage.com",
                "https://acct.r2.cloudflarestorage.com./",
            ]
            .map(|other| {
                format!(
                    "{}{}",
                    s3("a", "endpoint = \"https://acct.r2.cloudflarestorage.com\""),
                    s3("b", &format!("endpoint = \"{other}\""))
                )
            }),
        ) {
            assert_eq!(uploads_with(&toml, &keys).unwrap_err(), refused, "{toml}");
        }
        // A root spelt relative and absolute: the jail is the working directory.
        Jail::expect_with(|jail| {
            let absolute = jail.directory().join("shared");
            let toml = format!(
                "{}[storage.b]\nadapter = \"local\"\nroot = \"{}\"\n",
                local("a", ""),
                absolute.display()
            );
            jail.create_file("tachyon.toml", &toml)?;
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            assert_eq!(Config::load(None)?.uploads_config().unwrap_err(), refused);
            Ok(())
        });
        for toml in [
            format!("{}{}", s3("a", ""), s3("b", "prefix = \"other\"")),
            format!(
                "{}{}",
                s3("a", ""),
                s3("b", "endpoint = \"https://acct.r2.cloudflarestorage.com\"")
            ),
            format!(
                "{}{}",
                local("a", ""),
                "[storage.b]\nadapter = \"local\"\nroot = \"elsewhere\"\n"
            ),
            format!("{}{}", local("a", ""), s3("b", "")),
        ] {
            assert!(uploads_with(&toml, &keys).is_ok(), "{toml}");
        }
    }

    #[test]
    fn a_bucket_cant_share_the_cms_address() {
        let toml = |cms: &str, bucket: &str| {
            format!(
                "public_url = \"{cms}\"\n[storage.r2]\nadapter = \"s3\"\nbucket = \"media\"\nregion = \"auto\"\npublic_url = \"{bucket}\"\n"
            )
        };
        let keys = [
            ("TACHYON_STORAGE__R2__ACCESS_KEY_ID", "id"),
            ("TACHYON_STORAGE__R2__SECRET_ACCESS_KEY", "secret"),
        ];
        let refused = "storage.r2.public_url is on the CMS's own host (public_url) or under it, where an uploaded SVG or HTML file would run beside the CMS on any port; serve the bucket from another host, like https://files.example.com";
        for (cms, bucket) in [
            ("https://cms.example.com", "https://cms.example.com/files"),
            ("https://cms.example.com", "https://CMS.example.com:443/"),
            ("https://cms.example.com", "https://cms.example.com./files"),
            ("https://cms.example.com.", "https://cms.example.com/files"),
            ("http://localhost:3000", "http://localhost:3000/media"),
            // Cookies aren't kept apart by port, and a host under the CMS's is same-site.
            ("https://cms.example.com", "https://cms.example.com:8443"),
            ("http://localhost:3000", "http://localhost:3001"),
            ("https://cms.example.com", "https://files.cms.example.com"),
            ("https://cms.example.com", "https://a.b.CMS.example.com./x"),
        ] {
            assert_eq!(
                uploads_with(&toml(cms, bucket), &keys).unwrap_err(),
                refused,
                "{bucket}"
            );
        }
        for (cms, bucket) in [
            ("https://cms.example.com", "https://files.example.com"),
            ("https://cms.example.com", "https://xcms.example.com"),
            ("http://localhost:3000", "http://127.0.0.1:3001"),
        ] {
            assert!(uploads_with(&toml(cms, bucket), &keys).is_ok(), "{bucket}");
        }
        // No public_url: the CMS is at localhost on its port.
        let default = "listen = \"127.0.0.1:3000\"\n[storage.r2]\nadapter = \"s3\"\nbucket = \"media\"\nregion = \"auto\"\npublic_url = \"http://localhost:3000/m\"\n";
        assert_eq!(uploads_with(default, &keys).unwrap_err(), refused);
    }

    #[cfg(unix)]
    #[test]
    fn the_spool_is_private_to_the_server() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!("tachyon-spool-{}", std::process::id()));
        let spool = root.join("spool");
        super::check_writable(&spool).unwrap();
        assert_eq!(mode(&spool), 0o700, "made for the server alone");

        // One that others can write to could have files swapped under an upload.
        for open in [0o770, 0o707, 0o777] {
            std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(open)).unwrap();
            let err = super::check_writable(&spool).unwrap_err();
            assert!(
                err.starts_with(&format!(
                    "uploads.temp_dir: {} can be written by other users",
                    spool.display()
                )),
                "{open:o}: {err}"
            );
        }
        std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::check_writable(&spool).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_spool_check_follows_no_links() {
        let root = std::env::temp_dir().join(format!("tachyon-links-{}", std::process::id()));
        let spool = root.join("spool");
        super::check_writable(&spool).unwrap();
        // A link to a private directory is still refused: what it points at can change.
        let link = root.join("link");
        std::os::unix::fs::symlink(&spool, &link).unwrap();
        let err = super::check_writable(&link).unwrap_err();
        assert_eq!(
            err,
            format!(
                "uploads.temp_dir: {} is a symbolic link; set temp_dir to the directory itself",
                link.display()
            )
        );
        // A link planted where an older server put its probe isn't followed.
        let target = root.join("planted");
        let planted = spool.join(format!(".tachyon-probe-{}", std::process::id()));
        std::os::unix::fs::symlink(&target, &planted).unwrap();
        super::check_writable(&spool).unwrap();
        assert!(!target.exists(), "the probe wrote through a planted link");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn decodes_are_two_and_jobs_one_unless_set() {
        let u = uploads("").unwrap();
        assert_eq!((u.decodes, u.job_decodes), (2, 1));
        let at =
            |d: usize, j: usize| uploads(&format!("[uploads]\ndecodes = {d}\njob_decodes = {j}"));
        let u = at(8, 3).unwrap();
        assert_eq!((u.decodes, u.job_decodes), (8, 3));
        let u = uploads("[uploads]\ndecodes = 64").unwrap();
        assert_eq!((u.decodes, u.job_decodes), (64, 1));
        assert_eq!(at(64, 63).unwrap().job_decodes, 63);
        // One decode: jobs and uploads take turns.
        let u = uploads("[uploads]\ndecodes = 1").unwrap();
        assert_eq!((u.decodes, u.job_decodes), (1, 1));
        let u = uploads_with(
            "",
            &[
                ("TACHYON_UPLOADS__DECODES", "4"),
                ("TACHYON_UPLOADS__JOB_DECODES", "2"),
            ],
        )
        .unwrap();
        assert_eq!((u.decodes, u.job_decodes), (4, 2));
        for (d, err) in [
            (0, "uploads.decodes is 0; it has to be 1 to 64"),
            (65, "uploads.decodes is 65; it has to be 1 to 64"),
        ] {
            assert_eq!(
                uploads(&format!("[uploads]\ndecodes = {d}")).unwrap_err(),
                err
            );
        }
        for (d, j, err) in [
            (
                2,
                0,
                "uploads.job_decodes is 0; with decodes = 2 it has to be 1, so uploads keep a decode of their own",
            ),
            (
                2,
                2,
                "uploads.job_decodes is 2; with decodes = 2 it has to be 1, so uploads keep a decode of their own",
            ),
            (
                1,
                2,
                "uploads.job_decodes is 2; with decodes = 1 it has to be 1, so uploads keep a decode of their own",
            ),
            (
                8,
                8,
                "uploads.job_decodes is 8; with decodes = 8 it has to be 1 to 7, so uploads keep a decode of their own",
            ),
        ] {
            assert_eq!(at(d, j).unwrap_err(), err);
        }
    }

    #[test]
    fn uploads_and_storage_config_defaults() {
        let u = uploads("").unwrap();
        assert_eq!(u.max_file_size, 25_000_000);
        assert_eq!(u.max_pixels, 50_000_000);
        assert_eq!(u.timeout, std::time::Duration::from_secs(600));
        assert_eq!(u.temp_dir, std::path::Path::new("/var/tmp/tachyon"));
        let default = u.storages.get("default").unwrap();
        assert!(default.is_local());
        assert_eq!(u.storages.0.len(), 1);

        let at = uploads;
        assert_eq!(
            at("[uploads]\nmax_file_size = \"25MiB\"")
                .unwrap()
                .max_file_size,
            26_214_400
        );
        for bad in ["25 megabytes", "MB", "0MB", "-1MB", "99999999999999GB"] {
            assert_eq!(
                at(&format!("[uploads]\nmax_file_size = \"{bad}\"")).unwrap_err(),
                format!(
                    "uploads.max_file_size: `{bad}` isn't a size; use a number and B, KB, MB, GB, KiB, MiB or GiB, like 25MB"
                ),
            );
        }
        assert_eq!(
            at("[uploads]\nmax_pixels = 0").unwrap_err(),
            "uploads.max_pixels is 0; it has to be at least 1"
        );
        assert!(
            at("[uploads]\ntimeout = \"soon\"")
                .unwrap_err()
                .starts_with("uploads.timeout: `soon` isn't a duration")
        );
        let unwritable = at("[uploads]\ntemp_dir = \"/dev/null/tachyon\"").unwrap_err();
        assert!(
            unwritable.starts_with("uploads.temp_dir: can't write to /dev/null/tachyon"),
            "{unwritable}"
        );

        let root = std::env::temp_dir().join(format!("tachyon-config-{}", std::process::id()));
        let keys = [
            ("TACHYON_STORAGE__R2__ACCESS_KEY_ID", "id"),
            ("TACHYON_STORAGE__R2__SECRET_ACCESS_KEY", "secret"),
        ];
        let r2 = uploads_with(&format!("[storage.r2]\nadapter = \"s3\"\nbucket = \"media\"\nendpoint = \"https://acct.r2.cloudflarestorage.com\"\nregion = \"auto\"\npublic_url = \"https://files.example.com\"\n[storage.default]\nadapter = \"local\"\nroot = \"{}\"", root.display()), &keys).unwrap();
        assert!(root.is_dir(), "a local root is created");
        assert!(!r2.storages.get("r2").unwrap().is_local());
        assert!(r2.storages.get("default").unwrap().is_local());
        assert_eq!(
            r2.storages
                .get("r2")
                .unwrap()
                .public_url("a/b.png")
                .unwrap(),
            "https://files.example.com/a/b.png"
        );
        std::fs::remove_dir_all(&root).unwrap();

        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.create_file(
                "tachyon.toml",
                "[storage.r2]\nadapter = \"s3\"\nbuckt = \"media\"\n",
            )?;
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("unknown field: found `buckt`"), "{err}");
            // Only what can be set is offered: credentials come from the environment.
            assert!(
                err.contains("`bucket`") && err.contains("`signed_downloads`"),
                "{err}"
            );
            for key in super::CREDENTIALS {
                assert!(!err.contains(&format!("`{key}`")), "{key}: {err}");
            }
            jail.create_file("tachyon.toml", "[uploads]\nmax_size = \"1MB\"\n")?;
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("unknown field: found `max_size`"), "{err}");
            Ok(())
        });
        assert_eq!(
            at("[storage.r2]\nadapter = \"s3\"").unwrap_err(),
            "storage.r2.bucket is required for adapter `s3`"
        );
        assert_eq!(
            at("[storage.disk]\nadapter = \"ftp\"").unwrap_err(),
            "storage.disk.adapter: `ftp` isn't one; use local, s3, azure or gcs"
        );
        for name in ["R2", "r__2", "_r2", "r2_", "r-2"] {
            assert_eq!(
                at(&format!(
                    "[storage.\"{name}\"]\nadapter = \"s3\"\nbucket = \"x\""
                ))
                .unwrap_err(),
                format!(
                    "storage.{name}: a storage name is lowercase letters and digits, with single _ between them"
                )
            );
        }
        assert!(at("[storage.old_r2]\nadapter = \"s3\"\nbucket = \"x\"").is_ok());
        for timeout in ["1h", "60m", "2h"] {
            assert_eq!(
                at(&format!("[uploads]\ntimeout = \"{timeout}\"")).unwrap_err(),
                format!(
                    "uploads.timeout is {timeout}; it has to be under 60 min, after which an unfinished upload is cleaned up"
                )
            );
        }
        assert_eq!(
            at("[uploads]\ntimeout = \"59m\"").unwrap().timeout,
            std::time::Duration::from_secs(59 * 60)
        );
        // R2 and MinIO have no instance role to fall back on.
        let r2 =
            "[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\nendpoint = \"http://127.0.0.1:9000\"";
        for env in [&keys[..1], &keys[1..], &[]] {
            assert_eq!(
                uploads_with(r2, env).unwrap_err(),
                "storage.r2: set TACHYON_STORAGE__R2__ACCESS_KEY_ID and TACHYON_STORAGE__R2__SECRET_ACCESS_KEY in the environment; a bucket with an endpoint needs its keys"
            );
        }
        assert!(uploads_with(r2, &keys).is_ok());
        assert_eq!(
            at("[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\nprefix = \"a//b\"").unwrap_err(),
            "storage.r2.prefix: `a//b` has to be a relative path of plain names, like media/images: no empty, `.` or `..` parts, no leading or trailing /, and no backslash"
        );
        let signed = at("[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\nsigned_downloads = { mime_types = [\"application/pdf\"], expires_in = \"15m\" }").unwrap();
        assert_eq!(
            signed.storages.get("r2").unwrap().config().signed_downloads,
            tachyon_media::storage::SignedDownloads::On {
                mime_types: vec!["application/pdf".into()],
                expires_in: std::time::Duration::from_secs(900),
            }
        );
    }

    #[test]
    fn azure_and_gcs_config_parse() {
        let at = uploads;
        assert_eq!(
            at("[storage.az]\nadapter = \"azure\"\naccount = \"acct\"").unwrap_err(),
            "storage.az.container is required for adapter `azure`"
        );
        assert_eq!(
            at("[storage.az]\nadapter = \"azure\"\ncontainer = \"media\"").unwrap_err(),
            "storage.az.account is required for adapter `azure`"
        );
        assert_eq!(
            at("[storage.g]\nadapter = \"gcs\"").unwrap_err(),
            "storage.g.bucket is required for adapter `gcs`"
        );
        let azure = "[storage.az]\nadapter = \"azure\"\ncontainer = \"media\"\naccount = \"acct\"\nendpoint = \"https://acct.blob.core.chinacloudapi.cn\"\nclient_uploads = true\n";
        // Read from the environment by the storage, not taken for a setting in the file.
        let key = [(
            "TACHYON_STORAGE__AZ__ACCESS_KEY",
            "dGFjaHlvbi10ZXN0LWtleQ==",
        )];
        let az = uploads_with(azure, &key).unwrap();
        let az = az.storages.get("az").unwrap();
        assert_eq!(
            az.config().adapter,
            Adapter::Azure {
                container: "media".into(),
                account: "acct".into(),
                endpoint: Some("https://acct.blob.core.chinacloudapi.cn".into()),
            }
        );
        assert!(az.takes_client_uploads());
        // No key: the machine's identity signs only when asked to.
        let ambient = "[storage.az]\nadapter = \"azure\"\ncontainer = \"media\"\naccount = \"acct\"\nclient_uploads = true\n";
        assert!(
            uploads(ambient)
                .unwrap_err()
                .contains("or sign_with_identity = true to sign that way")
        );
        let opted = uploads(&format!("{ambient}sign_with_identity = true\n")).unwrap();
        let opted = opted.storages.get("az").unwrap();
        assert!(opted.config().sign_with_identity);
        assert!(opted.takes_client_uploads());
        let sas = [("TACHYON_STORAGE__AZ__SAS_TOKEN", "sv=1&sig=x")];
        assert!(
            uploads_with(azure, &sas)
                .unwrap_err()
                .starts_with("storage.az.client_uploads: a SAS token can't sign links")
        );

        // An emulator's key file, so the machine's own Google credentials aren't read.
        let file =
            std::env::temp_dir().join(format!("tachyon-gcs-key-{}.json", std::process::id()));
        std::fs::write(
            &file,
            r#"{"private_key": "unused", "private_key_id": "1", "client_email": "a@b", "disable_oauth": true}"#,
        )
        .unwrap();
        let path = file.to_str().unwrap();
        let g = uploads_with(
            "[storage.g]\nadapter = \"gcs\"\nbucket = \"media\"\nendpoint = \"http://127.0.0.1:4443\"\n",
            &[("TACHYON_STORAGE__G__SERVICE_ACCOUNT_PATH", path)],
        );
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            g.unwrap().storages.get("g").unwrap().config().adapter,
            Adapter::Gcs {
                bucket: "media".into(),
                endpoint: Some("http://127.0.0.1:4443".into()),
            }
        );

        for (section, key) in [
            (
                "adapter = \"azure\"\ncontainer = \"m\"\naccount = \"a\"",
                "access_key",
            ),
            (
                "adapter = \"azure\"\ncontainer = \"m\"\naccount = \"a\"",
                "sas_token",
            ),
            ("adapter = \"gcs\"\nbucket = \"m\"", "service_account_path"),
        ] {
            let err = at(&format!("[storage.x]\n{section}\n{key} = \"in-the-file\"")).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "storage.x.{key} can't be in the config file; set TACHYON_STORAGE__X__{} in the environment instead",
                    key.to_ascii_uppercase()
                )
            );
            assert!(!err.contains("in-the-file"), "the secret isn't echoed");
        }
    }

    /// Writes `contents` to `name` in the jail and returns its full path.
    fn secret(jail: &mut Jail, name: &str, contents: &str) -> String {
        jail.create_file(name, contents).unwrap();
        jail.directory().join(name).to_str().unwrap().to_owned()
    }

    #[test]
    fn the_database_url_comes_from_a_file() {
        Jail::expect_with(|jail| {
            let path = secret(jail, "db", "postgres://from-file\n");
            jail.set_env("TACHYON_DATABASE_URL_FILE", &path);
            assert_eq!(Config::load(None)?.database_url, "postgres://from-file");
            // A value of the wrong type is refused without being printed.
            let path = secret(jail, "pool", "hunter2");
            jail.set_env("TACHYON_DATABASE_POOL_FILE", &path);
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("database_pool"), "{err}");
            assert!(!err.contains("hunter2"), "the file isn't echoed: {err}");
            Ok(())
        });
    }

    #[test]
    fn a_nested_key_comes_from_a_file() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            let path = secret(jail, "site", "https://www.example.com");
            jail.set_env("TACHYON_LIVE_PREVIEW__SITE_URL_FILE", &path);
            let config = Config::load(None)?;
            assert_eq!(
                config.live_preview.site_url.as_deref(),
                Some("https://www.example.com")
            );
            Ok(())
        });
    }

    #[test]
    fn both_forms_set_stop_loading() {
        Jail::expect_with(|jail| {
            let path = secret(jail, "db", "postgres://from-file");
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_DATABASE_URL_FILE", &path);
            let err = Config::load(None).unwrap_err().to_string();
            assert!(
                err.contains("set TACHYON_DATABASE_URL or TACHYON_DATABASE_URL_FILE, not both"),
                "{err}"
            );
            Ok(())
        });
    }

    #[test]
    fn an_unreadable_secret_file_stops_loading() {
        Jail::expect_with(|jail| {
            let missing = jail
                .directory()
                .join("missing")
                .to_str()
                .unwrap()
                .to_owned();
            jail.set_env("TACHYON_DATABASE_URL_FILE", &missing);
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains("TACHYON_DATABASE_URL_FILE"), "{err}");
            assert!(err.contains(&missing), "{err}");
            // Not UTF-8, so unreadable as text: the error names the file, not what's in it.
            let path = jail.directory().join("binary");
            std::fs::write(&path, b"hunter2\xff").unwrap();
            let path = path.to_str().unwrap().to_owned();
            jail.set_env("TACHYON_DATABASE_URL_FILE", &path);
            let err = Config::load(None).unwrap_err().to_string();
            assert!(err.contains(&path), "{err}");
            assert!(!err.contains("hunter2"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn no_config_key_ends_in_file() {
        use super::field_names;
        use super::{AuthSettings, JobsSettings, SignedOptions, StorageSettings, UploadsSettings};
        // `TACHYON_X_FILE` names the file for `x`, so a key `x_file` couldn't be set.
        for names in [
            field_names::<Config>(),
            field_names::<AuthSettings>(),
            field_names::<JobsSettings>(),
            field_names::<UploadsSettings>(),
            field_names::<StorageSettings>(),
            field_names::<SignedOptions>(),
            field_names::<tachyon_api::LivePreviewConfig>(),
        ] {
            assert!(!names.is_empty());
            for name in names {
                assert!(!name.ends_with("_file"), "{name}");
            }
        }
    }

    #[test]
    fn a_storage_credential_file_stays_out_of_the_settings() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            // Unreadable: the settings would stop on it if they read it.
            jail.set_env(
                "TACHYON_STORAGE__R2__SECRET_ACCESS_KEY_FILE",
                "/nowhere/secret-file",
            );
            jail.set_env(
                "TACHYON_STORAGE__R2__ACCESS_KEY_ID_FILE",
                "/nowhere/id-file",
            );
            jail.create_file(
                "tachyon.toml",
                "[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\n",
            )?;
            let config = Config::load(None)?;
            assert!(
                !format!("{config:?}").contains("/nowhere"),
                "credential files aren't settings"
            );
            Ok(())
        });
    }

    #[test]
    fn credentials_only_from_env() {
        for key in ["access_key_id", "secret_access_key", "session_token"] {
            let err = uploads(&format!(
                "[storage.r2]\nadapter = \"s3\"\nbucket = \"media\"\n{key} = \"AKIA-in-the-file\""
            ))
            .unwrap_err();
            assert_eq!(
                err,
                format!(
                    "storage.r2.{key} can't be in the config file; set TACHYON_STORAGE__R2__{} in the environment instead",
                    key.to_ascii_uppercase()
                )
            );
            assert!(!err.contains("AKIA"), "the secret isn't echoed");
        }
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            jail.set_env("TACHYON_STORAGE__R2__ACCESS_KEY_ID", "AKIA-env");
            jail.set_env("TACHYON_STORAGE__R2__SECRET_ACCESS_KEY", "secret-env");
            jail.set_env("TACHYON_STORAGE__R2__SESSION_TOKEN", "token-env");
            jail.set_env("TACHYON_STORAGE__R2__BUCKET", "from-env");
            jail.create_file("tachyon.toml", "[storage.r2]\nadapter = \"s3\"\n")?;
            let config = Config::load(None)?;
            let uploads = config.uploads_config().unwrap();
            assert!(
                uploads.storages.get("r2").is_some(),
                "other keys still come from the environment"
            );
            assert!(
                !["AKIA-env", "secret-env", "token-env"]
                    .iter()
                    .any(|c| format!("{config:?}").contains(c)),
                "credentials aren't settings"
            );
            Ok(())
        });
    }

    #[test]
    fn schema_checks_need_only_the_settings() {
        Jail::expect_with(|jail| {
            jail.set_env("TACHYON_DATABASE_URL", "postgres://env");
            // An unwritable spool, a local root that doesn't exist and an R2 bucket with no
            // keys in the environment: serving would refuse all three.
            jail.create_file(
                "tachyon.toml",
                "[uploads]\ntemp_dir = \"/dev/null/tachyon\"\nmax_pixels = 1000\n[storage.disk]\nadapter = \"local\"\nroot = \"never-made\"\n[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\nendpoint = \"https://acct.r2.cloudflarestorage.com\"\n",
            )?;
            let config = Config::load(None)?;
            let limits = config.upload_limits().unwrap();
            assert_eq!(
                limits.storages,
                std::collections::BTreeMap::from([
                    ("default".to_owned(), true),
                    ("disk".to_owned(), true),
                    ("r2".to_owned(), false),
                ])
            );
            assert_eq!(limits.max_pixels, 1000);
            for made in ["never-made", "uploads"] {
                assert!(
                    !jail.directory().join(made).exists(),
                    "{made} isn't created"
                );
            }
            assert!(config.uploads_config().is_err(), "serving would refuse it");
            // A setting that's wrong whatever runs is still refused.
            jail.create_file(
                "tachyon.toml",
                "[storage.r2]\nadapter = \"s3\"\nbucket = \"m\"\naccess_key_id = \"x\"\n",
            )?;
            assert!(Config::load(None)?.upload_limits().is_err());
            Ok(())
        });
    }
}
