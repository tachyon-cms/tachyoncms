//! HTTP API for TachyonCMS.

mod access;
mod admin;
pub mod auth;
mod collections;
mod documents;
mod error;
mod export;
mod files;
mod folders;
mod globals;
pub mod health;
mod import;
mod jobs;
mod jobs_api;
mod joins;
mod limits;
mod locks;
mod media_jobs;
#[cfg(test)]
mod multipart_fuzz;
mod names;
mod params;
mod populate;
mod preview;
mod request_id;
mod routes;
mod schedule;
mod schemas;
mod serve;
mod share;
pub mod startup;
mod transfers;
mod trash;
mod uploads;
mod versions;
mod write;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use std::any::Any;

use axum::Router;
use axum::extract::{DefaultBodyLimit, MatchedPath, Request, State};
use axum::http::{HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sqlx::PgPool;
use tachyon_db::DbError;
use tachyon_media::storage::Storages;
use tower_http::catch_panic::CatchPanicLayer;

pub use admin::{AdminFile, AdminFiles};
pub use auth::{AuthConfig, AuthState};
pub use collections::{SKIP_REFUSED, check_upload};
#[doc(hidden)]
pub use documents::{Pause, pause_next_create, pause_next_undo, pause_next_update};
pub use error::ApiError;
pub use export::{fail_export_after, pause_next_export_page};
#[doc(hidden)]
pub use import::batch::pause_next_batch;
pub use jobs::{JobsConfig, RunningJobs};
pub use limits::{LimitsConfig, Rate, parse_rate};
#[doc(hidden)]
pub use media_jobs::{keep_requeuing_hashes, requeue_hashes};
pub use preview::LivePreviewConfig;
use routes::Routes;
pub use routes::{LimitRule, Need, RouteInfo, Sample, Who, route_table};
#[doc(hidden)]
pub use schedule::pause_next_scheduled;
use schemas::Schemas;
#[doc(hidden)]
pub use schemas::deafen_next_listener;
pub use serve::serve;
#[doc(hidden)]
pub use trash::pause_next_purge;
pub use uploads::decodes_peak;
#[doc(hidden)]
pub use versions::{pause_next_batch_lock, pause_next_publish};

#[derive(Clone)]
pub(crate) struct AppState {
    pub pool: PgPool,
    pub schemas: Arc<Schemas>,
    pub auth: Arc<auth::AuthState>,
    /// See `Options::schema_inline_rows`.
    pub inline_rows: i64,
    pub media: Arc<UploadsConfig>,
    /// For files sent as a URL.
    pub fetch: tachyon_media::fetch::SafeFetch,
    pub live_preview: Arc<LivePreviewConfig>,
    /// See `Options::allow_id_on_create`.
    pub allow_id_on_create: bool,
    pub admin: Arc<admin::AdminState>,
    /// See `Options::trash_empty_after_days`.
    pub trash_empty_after_days: u32,
    pub limits: Arc<limits::Limiter>,
    pub import: Arc<ImportConfig>,
    /// One import runs at a time on this server [M6].
    pub imports: import::OneAtATime,
    pub export: Arc<ExportConfig>,
    /// The streamed exports under way, in all and by caller.
    pub streams: export::Streams,
}

/// `[uploads]` and the `[storage.*]` they go to.
#[derive(Debug, Clone)]
pub struct UploadsConfig {
    /// Bytes; a collection's `filesizeLimit` when it sets none.
    pub max_file_size: u64,
    /// The most pixels an image may decode to, all its frames counted.
    pub max_pixels: u64,
    /// Where uploads are spooled while they're checked.
    pub temp_dir: PathBuf,
    /// How long an upload request may take.
    pub timeout: Duration,
    /// Images decoding at once in this process, each holding up to `max_pixels`.
    pub decodes: usize,
    /// Of those, the most a size job may hold; under `decodes` unless that's 1.
    pub job_decodes: usize,
    /// Whether a collection's `skipSafeFetch` is honoured (`[uploads]
    /// allow_skip_safe_fetch`). Off, it's ignored at fetch time and refused at write time.
    pub allow_skip_safe_fetch: bool,
    pub storages: Arc<Storages>,
}

/// What `check_upload` reads from the server's config: each storage by name, with whether
/// it's local, and the pixel cap. Built without opening anything, for `tachyon schema`.
#[derive(Debug, Clone)]
pub struct UploadLimits {
    pub storages: BTreeMap<String, bool>,
    pub max_pixels: u64,
    /// See `UploadsConfig::allow_skip_safe_fetch`.
    pub allow_skip_safe_fetch: bool,
}

impl UploadsConfig {
    pub const DECODES: usize = 2;
    pub const JOB_DECODES: usize = 1;

    pub fn limits(&self) -> UploadLimits {
        UploadLimits {
            storages: self
                .storages
                .0
                .iter()
                .map(|(name, s)| (name.clone(), s.is_local()))
                .collect(),
            max_pixels: self.max_pixels,
            allow_skip_safe_fetch: self.allow_skip_safe_fetch,
        }
    }
}

impl Default for UploadsConfig {
    /// For tests: the system temp dir, and `default` storage in `./uploads`.
    fn default() -> Self {
        Self {
            max_file_size: 25_000_000,
            max_pixels: 50_000_000,
            temp_dir: std::env::temp_dir(),
            timeout: Duration::from_secs(600),
            decodes: Self::DECODES,
            job_decodes: Self::JOB_DECODES,
            allow_skip_safe_fetch: false,
            storages: Arc::default(),
        }
    }
}

/// `[import]`: what one import or export may take, and where their files are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConfig {
    /// Bytes of an uploaded source file, and of a gzipped one once uncompressed.
    pub max_file_size: u64,
    pub max_rows: u64,
    /// Bytes of one CSV row, JSON object or WXR item's fields other than its body.
    pub max_row_bytes: u64,
    /// Rows written per transaction, 50 to 500.
    pub batch_rows: usize,
    /// The most rows a one-shot import answers inline, its report and all.
    pub inline_rows: usize,
    /// The most rows an all-or-nothing import takes.
    pub atomic_rows: usize,
    /// The most bytes of rows an all-or-nothing import takes: its real run holds them all
    /// in memory at once.
    pub atomic_bytes: u64,
    /// Entries of one import's planned set and id map, at least `max_rows`.
    pub planned_entries: usize,
    pub media_concurrency: usize,
    pub max_media_bytes: u64,
    pub max_media_files: u64,
    /// Days a transfer and its file are kept after it finishes, or after its upload if it
    /// never runs.
    pub keep_days: i64,
    /// The storage transfer files go to; `None` is `default`.
    pub storage: Option<String>,
    /// How long `POST /api/{collection}/import` waits for its run before answering 202:
    /// 10 s. Not a setting; tests with no worker shorten it.
    #[doc(hidden)]
    pub one_shot_wait: Duration,
}

impl ImportConfig {
    /// The rows a batch may hold (B2).
    pub const BATCH_ROWS: std::ops::RangeInclusive<usize> = 50..=500;
    /// The longest `keep_days` honoured: ten years.
    pub const MAX_KEEP_DAYS: i64 = 3_650;

    /// The storage transfer files go to.
    pub fn storage_name(&self) -> &str {
        self.storage.as_deref().unwrap_or("default")
    }
}

impl Default for ImportConfig {
    fn default() -> Self {
        Self {
            max_file_size: 1_000_000_000,
            max_rows: 1_000_000,
            max_row_bytes: 1 << 20,
            batch_rows: 100,
            inline_rows: 500,
            atomic_rows: 5_000,
            atomic_bytes: 64 << 20,
            planned_entries: 2_000_000,
            media_concurrency: 4,
            max_media_bytes: 20_000_000_000,
            max_media_files: 100_000,
            keep_days: 7,
            storage: None,
            one_shot_wait: Duration::from_secs(10),
        }
    }
}

/// `[export]`: how many exports run at once, and how long an export's file is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportConfig {
    /// Exports streamed at once by this server (`GET …/export`); `None` is a quarter of the
    /// database pool, at least 1. Each holds a connection for a page at a time until it ends.
    pub max_streams: Option<usize>,
    /// Exports one caller (an account, a key, or a signed-out address) may have under way at
    /// once: streams, and export jobs queued or running, each counted apart.
    pub per_caller: usize,
    /// Days an export's file is kept once it's made.
    pub keep_days: i64,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            max_streams: None,
            per_caller: 2,
            keep_days: 2,
        }
    }
}

/// The longest `Options::trash_empty_after_days` honoured: a hundred years.
pub const TRASH_MAX_DAYS: u32 = 36_500;

/// How long a request without a file may take, unless `Options::request_timeout` says.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How the router is set up. `Default` suits development and tests.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub auth: auth::AuthConfig,
    pub jobs: JobsConfig,
    /// The most rows a schema change or preview may scan inside its request; a bigger one
    /// runs on a job worker. `None` is 2,000; tests lower it.
    pub schema_inline_rows: Option<i64>,
    /// How long a request without a file may take. `None` is 30 s; tests lower it.
    pub request_timeout: Option<Duration>,
    pub uploads: UploadsConfig,
    pub live_preview: LivePreviewConfig,
    /// A create that sends `id` keeps it; off, a sent `id` is ignored. Install-wide.
    pub allow_id_on_create: bool,
    /// The admin app's files; `Default` is those built into this binary.
    pub admin: AdminFiles,
    /// Days a document stays in the trash before the hourly sweep purges it; 0, the
    /// default, keeps it until someone empties the trash.
    pub trash_empty_after_days: u32,
    /// What `/readyz` reports. `None` makes one on the pool's database, started once the
    /// router is built; the binary passes its own, which `startup::Switch::ready` starts and
    /// shutdown drains.
    pub health: Option<Arc<health::Health>>,
    /// Rate and in-flight limits; `Default` is the production limits.
    pub limits: LimitsConfig,
    pub import: ImportConfig,
    pub export: ExportConfig,
}

/// Why the API couldn't start.
/// One warning per slug made from a field with a read rule, saved before that was refused:
/// it loads, but makes no slug from that field, and slugs it made already still show it.
/// Logged each time the schemas are read: at startup and on every reload.
pub fn slug_source_warnings<'a>(
    schemas: impl IntoIterator<Item = &'a tachyon_core::CollectionSchema>,
) -> Vec<String> {
    schemas
        .into_iter()
        .flat_map(|s| {
            s.slugs_from_ruled_fields().into_iter().map(|(slug, from)| {
                format!(
                    "slug {}.{slug} is made from {from}, which has a read rule: its value shows in the slug, so no slug is made from it until `from` changes",
                    s.slug
                )
            })
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("{0}")]
    Config(String),
}

/// The API with default options; see `router_with`. The defaults suit development and tests:
/// the public URL is `http://localhost:3000` and the password breach check is off. A server
/// facing people should pass real settings to `router_with`.
pub async fn router(pool: PgPool) -> Result<Router, StartError> {
    router_with(pool, Options::default()).await
}

/// The API with `options`. It also starts `options.jobs.workers` job workers, which run until
/// `pool` closes: dropping the router doesn't stop them, and a second router on the same pool
/// starts as many again.
pub async fn router_with(pool: PgPool, options: Options) -> Result<Router, StartError> {
    // A storage that signs through the machine's identity signs once now, so a missing
    // grant stops startup instead of failing each request.
    options
        .uploads
        .storages
        .check_signing()
        .await
        .map_err(StartError::Config)?;
    uploads::size_decodes(&options.uploads);
    transfers::check_config(&options.import, &options.uploads.storages)
        .map_err(StartError::Config)?;
    // A process killed mid-upload leaves its spools behind: none is live this much later.
    let (spools, age) = (
        options.uploads.temp_dir.clone(),
        options.uploads.timeout + Duration::from_secs(3_600),
    );
    match tokio::task::spawn_blocking(move || tachyon_media::sweep_spools(&spools, age)).await {
        Ok(Ok(0)) => {}
        Ok(Ok(n)) => tracing::info!(files = n, "removed spools a crash left in temp_dir"),
        Ok(Err(error)) => tracing::warn!(%error, "couldn't sweep temp_dir"),
        Err(error) => tracing::warn!(%error, "couldn't sweep temp_dir"),
    }
    let auth = Arc::new(auth::AuthState::new(options.auth).map_err(StartError::Config)?);
    // Users are a collection like any other, so make sure it's there before serving.
    tachyon_db::auth::ensure_users_collection(&pool).await?;
    // So are folders, which any collection with `folders` links into.
    if tachyon_db::folders::ensure_folders_collection(&pool)
        .await?
        .is_none()
    {
        tracing::warn!(
            "built-in folders are off: the slug `folders` is taken by a collection the system \
             didn't make, which is left as it is and works like any other. To have built-in \
             folders, that collection's slug must be free; until then, leave folders off"
        );
    }
    let schemas = Arc::new(Schemas::load(&pool).await?);
    preview::warn_unknown(&options.live_preview, &schemas);
    let all = schemas.all();
    for warning in preview::token_warnings(all.iter().map(|c| &c.schema.0)) {
        tracing::warn!("{warning}");
    }
    schemas.fit_writes(pool.options().get_max_connections(), options.jobs.workers);
    // Builds any index a failed change left missing, in the background: a big build, or one
    // waiting on another server's, mustn't keep this one from answering.
    let collections = tachyon_db::collections::list(&pool).await?;
    let heal = pool.clone();
    tokio::spawn(async move {
        // And drops any a new collection's change built before it was cut short.
        if let Err(error) = tachyon_db::indexes::drop_orphans(&heal).await {
            tracing::warn!(%error, "couldn't drop indexes left by an unfinished change");
        }
        if let Err(error) = tachyon_db::indexes::ensure_time_indexes(&heal).await {
            tracing::warn!(%error, "couldn't build the indexes lists sort on by time, or the failed jobs' index");
        }
        for c in collections {
            if let Err(error) = tachyon_db::indexes::reconcile_indexes(&heal, c.id).await {
                tracing::warn!(%error, collection = %c.schema.slug, "couldn't build indexes");
            }
        }
    });
    tokio::spawn(media_jobs::keep_requeuing_hashes(
        pool.clone(),
        media_jobs::REQUEUE_HASHES_EVERY,
    ));
    // A passed-in one is the caller's to mark started, once it serves this router.
    let own_health = options.health.is_none();
    let health = options
        .health
        .unwrap_or_else(|| health::Health::new((*pool.connect_options()).clone()));
    health.watch_listener(schemas::spawn_listener(pool.clone(), schemas.clone()));
    let probes = health::router(health.clone());
    let limiter = Arc::new(limits::Limiter::new(options.limits.clone()));
    let all = limiter.permits.all.clone();
    let anonymous = limiter.permits.anonymous.clone();
    tokio::spawn(limits::keep_sweeping(
        pool.clone(),
        Duration::from_secs(300),
        limiter.sweep_after(),
    ));
    let (routes, table) = api_routes();
    let routes = routes.method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed });
    // Fixed at startup, as the storages are.
    let origins = options.uploads.storages.browser_origins();
    let streams = options
        .export
        .max_streams
        .unwrap_or_else(|| (pool.options().get_max_connections() as usize / 4).max(1));
    let state = AppState {
        pool,
        schemas,
        auth,
        inline_rows: options
            .schema_inline_rows
            .unwrap_or(collections::INLINE_ROWS),
        fetch: tachyon_media::fetch::SafeFetch::new(options.uploads.timeout)
            .map_err(StartError::Config)?
            .allowing_skip(options.uploads.allow_skip_safe_fetch),
        media: Arc::new(options.uploads),
        live_preview: Arc::new(options.live_preview),
        allow_id_on_create: options.allow_id_on_create,
        admin: Arc::new(
            admin::AdminState::new(options.admin, origins).map_err(StartError::Config)?,
        ),
        trash_empty_after_days: options.trash_empty_after_days,
        limits: limiter,
        import: Arc::new(options.import),
        imports: Default::default(),
        streams: export::Streams::new(streams),
        export: Arc::new(options.export),
    };
    let storages: Vec<String> = state.media.storages.0.keys().cloned().collect();
    media_jobs::seed_sweep(&state.pool, &storages).await?;
    let limits = TimeLimits {
        normal: options.request_timeout.unwrap_or(REQUEST_TIMEOUT),
        uploads: state.media.timeout,
    };
    let routes = routes
        // Innermost, so a write run again keeps the caller resolved and counted once.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            schemas::retry_stale,
        ))
        .layer(axum::middleware::from_fn_with_state(limits, anonymous_wait))
        // Directly inside `resolve`, which it reads the caller from (P1).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            limits::guard,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::principal::resolve,
        ))
        // Outside `guard`, which reads the row it puts on the request.
        .layer(axum::middleware::from_fn_with_state(
            routes::by_path(table),
            routes::tag,
        ))
        // After `resolve`, so admin files and probes skip the session and its limits; before
        // `layers`, so they still get the request ID and security headers. In the binary,
        // `startup::Switch` answers the probes itself, so these serve tests and embedders
        // that call `router_with` directly: a change to one copy belongs in the other.
        .merge(
            admin::routes(state.admin.clone()).layer(axum::middleware::from_fn_with_state(
                anonymous.clone(),
                limits::unresolved,
            )),
        )
        .merge(routes::probe_routes(probes).0);
    jobs::spawn_workers(state.clone(), &options.jobs);
    // Over https, browsers keep to https from then on.
    let hsts = state.auth.config.public_url.starts_with("https://");
    let site = preview::site_origin(&state.live_preview);
    let app = layers(routes, limits, hsts, site, all, anonymous);
    if own_health {
        health.finish_starting();
    }
    Ok(app.with_state(state))
}

/// The API's routes, each with its row in the route table; `router_with` adds the layers.
fn api_routes() -> (Router<AppState>, Vec<RouteInfo>) {
    use Method as M;
    use routes::{Info, Need::*, Who};
    const NEW_SCHEMA: &str = r#"{"slug": "made", "fields": [{"name": "title", "type": "text"}]}"#;
    const SCHEMA: &str = r#"{"schema": {"slug": "{collection}", "versions": {"drafts": true}, "fields": [{"name": "title", "type": "text"}, {"name": "note", "type": "text"}]}}"#;
    const DOC: &str = r#"{"title": "hi"}"#;
    const LIVE: &str = r#"{"data": {"title": "hi"}}"#;
    const SCHEDULE: &str = r#"{"publishAt": "{soon}"}"#;
    // A multipart body: the tests send a sample starting `--` as one, with that boundary.
    const TRANSFER: &str = "--tachyon-sample\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\ntitle\r\nhello\r\n--tachyon-sample--\r\n";
    Routes::new()
        .add(M::GET, "/api/admin/collections", collections::list, Info::read(Who::SignedIn))
        .add(M::POST, "/api/admin/collections", collections::create, Info::write(Who::Schemas).body(NEW_SCHEMA))
        .add(M::GET, "/api/admin/collections/{slug}", collections::get_one, Info::read(Who::SignedIn).needs(&[Collection]))
        .add(M::PUT, "/api/admin/collections/{slug}", collections::update, Info::write(Who::Schemas).docs().needs(&[Collection]).body(SCHEMA))
        .add(M::DELETE, "/api/admin/collections/{slug}", collections::delete, Info::write(Who::Schemas).needs(&[Collection]))
        .add(M::POST, "/api/admin/collections/{slug}/preview", collections::preview, Info::write(Who::Schemas).docs().needs(&[Collection]).body(SCHEMA))
        .add(M::POST, "/api/admin/collections/{slug}/delete-preview", collections::delete_preview, Info::write(Who::Schemas).needs(&[Collection]))
        .add(M::GET, "/api/admin/jobs", jobs_api::list, Info::read(Who::Users).docs())
        .add(M::GET, "/api/admin/jobs/{id}", jobs_api::get_one, Info::read(Who::UsersOrSchemas).docs().needs(&[FailedJob]))
        .add(M::POST, "/api/admin/jobs/{id}/retry", jobs_api::retry, Info::write(Who::Users).docs().needs(&[FailedJob]))
        .add(M::POST, "/api/admin/jobs/{id}/cancel", jobs_api::cancel, Info::write(Who::Users).docs().needs(&[QueuedJob]))
        .add(M::GET, "/api/admin/uploads", collections::upload_limits, Info::read(Who::Schemas))
        .add(M::GET, "/api/admin/transfers", transfers::list, Info::read(Who::SignedIn))
        .add(M::GET, "/api/admin/transfers/{id}", transfers::get_one, Info::read(Who::SignedIn).needs(&[Transfer]))
        .add(M::DELETE, "/api/admin/transfers/{id}", transfers::delete, Info::write(Who::SignedIn).needs(&[Transfer]))
        .add(M::GET, "/api/admin/transfers/{id}/rows", transfers::rows, Info::read(Who::SignedIn).needs(&[Transfer]))
        .add(M::GET, "/api/admin/transfers/{id}/report.csv", transfers::report, Info::read(Who::SignedIn).needs(&[Transfer]))
        .add(M::GET, "/api/admin/transfers/{id}/file", transfers::file, Info::read(Who::SignedIn).docs().needs(&[Transfer]))
        .add(M::POST, "/api/admin/transfers/{id}/dry-run", transfers::dry_run, Info::write(Who::SignedIn).needs(&[Transfer]).body(r#"{"collection": "{collection}", "mode": "create"}"#))
        .add(M::POST, "/api/admin/transfers/{id}/run", transfers::run, Info::write(Who::SignedIn).needs(&[Transfer, Reviewed]))
        .add(M::POST, "/api/admin/transfers/{id}/cancel", transfers::cancel, Info::write(Who::SignedIn).needs(&[Transfer, Running]))
        .add(M::POST, "/api/admin/transfers/{id}/resume", transfers::resume, Info::write(Who::SignedIn).needs(&[Transfer, Stopped]))
        .add(M::POST, "/api/admin/transfers/{id}/undo", transfers::undo, Info::write(Who::SignedIn).needs(&[Transfer]))
        .add(M::POST, "/api/admin/transfers", transfers::upload, Info::write(Who::SignedIn).needs(&[Collection]).query("collection={collection}").body(TRANSFER))
        .add(M::GET, "/api/access", access::report, Info::read(Who::Rules))
        .add(M::GET, "/api/globals/{slug}", globals::get, Info::read(Who::Rules).docs().needs(&[Global]))
        .add(M::PATCH, "/api/globals/{slug}", globals::update, Info::write(Who::Rules).docs().needs(&[Global]).body(DOC))
        .add(M::POST, "/api/globals/{slug}/publish", versions::publish_global, Info::write(Who::Rules).docs().needs(&[Global]))
        .add(M::POST, "/api/globals/{slug}/unpublish", versions::unpublish_global, Info::write(Who::Rules).docs().needs(&[Global, Published]))
        .add(M::GET, "/api/globals/{slug}/versions", versions::list_global, Info::read(Who::Rules).docs().needs(&[Global]))
        .add(M::GET, "/api/globals/{slug}/versions/{vid}", versions::get_global, Info::read(Who::Rules).docs().needs(&[Global, Version]))
        .add(M::POST, "/api/globals/{slug}/versions/{vid}/restore", versions::restore_global, Info::write(Who::Rules).docs().needs(&[Global, Version]))
        .add(M::GET, "/api/globals/{slug}/diff", versions::diff_global, Info::read(Who::Rules).docs().needs(&[Global, Version]).query("from={vid}&to=draft"))
        .add(M::POST, "/api/globals/{slug}/lock", locks::take_global, Info::write(Who::Rules).needs(&[Global]))
        .add(M::GET, "/api/globals/{slug}/lock", locks::get_global, Info::read(Who::Rules).needs(&[Global]))
        .add(M::DELETE, "/api/globals/{slug}/lock", locks::release_global, Info::write(Who::Rules).needs(&[Global]))
        .add(M::GET, "/api/globals/{slug}/access", access::global_report, Info::read(Who::Rules).needs(&[Global]))
        .add(M::POST, "/api/globals/{slug}/preview", preview::global, Info::write(Who::Session).docs().needs(&[Global, PreviewUrl]))
        .add(M::POST, "/api/globals/{slug}/share", share::mint_global, Info::write(Who::SessionOrShareOrAdminKey).docs().needs(&[Global]))
        .add(M::DELETE, "/api/globals/{slug}/share", share::revoke_global, Info::write(Who::SessionOrShareOrAdminKey).needs(&[Global]))
        .add(M::GET, "/api/globals/{slug}/share", share::list_global, Info::read(Who::SessionOrShareOrAdminKey).needs(&[Global]))
        .add(M::DELETE, "/api/globals/{slug}/share/{share}", share::revoke_global_one, Info::write(Who::SessionOrShareOrAdminKey).needs(&[Global, Share]))
        .add(M::GET, "/api/auth/shares", share::list_mine, Info::read(Who::SessionOrShareOrAdminKey))
        .add(M::DELETE, "/api/auth/shares", share::revoke_mine, Info::write(Who::SessionOrShareOrAdminKey))
        .add(M::DELETE, "/api/auth/shares/{share}", share::revoke_mine_one, Info::write(Who::SessionOrShareOrAdminKey).needs(&[Share]))
        .add(M::POST, "/api/globals/{slug}/live-preview", preview::live_global, Info::write(Who::SessionOrPopulate).docs().needs(&[Global, PreviewUrl]).body(LIVE))
        .add(M::PUT, "/api/globals/{slug}/schedule", schedule::put_global, Info::write(Who::Rules).needs(&[Global]).body(SCHEDULE))
        .add(M::GET, "/api/globals/{slug}/schedule", schedule::get_global, Info::read(Who::Rules).needs(&[Global]))
        .add(M::DELETE, "/api/globals/{slug}/schedule", schedule::delete_global, Info::write(Who::Rules).needs(&[Global]))
        .add(M::GET, "/api/{collection}", documents::list, Info::read(Who::Rules).docs().needs(&[Collection]))
        .add(M::POST, "/api/{collection}", documents::create, Info::write(Who::Rules).docs().needs(&[Collection]).body(DOC))
        .add(M::POST, "/api/publish-batch", versions::publish_batch, Info::write(Who::Rules).needs(&[Document]).body(r#"{"documents": [{"collection": "{collection}", "id": "{id}"}]}"#))
        .add(M::POST, "/api/upload-instructions", uploads::upload_instructions, Info::write(Who::Rules).needs(&[UploadCollection]).body(r#"{"collectionSlug": "{collection}", "filename": "a.png", "mimeType": "image/png", "filesize": 1}"#))
        .add(M::POST, "/api/{collection}/upload-instructions", uploads::instructions_for, Info::write(Who::Rules).needs(&[UploadCollection]).body(r#"{"filename": "a.png", "mimeType": "image/png", "filesize": 1}"#))
        .add(M::POST, "/api/{collection}/import", transfers::import_rows, Info::write(Who::Rules).needs(&[Collection]).query("dryRun=true").body(r#"{"rows": [{"title": "hi"}], "options": {"mode": "create"}}"#))
        .add(M::GET, "/api/{collection}/export", export::get, Info::read(Who::Rules).docs().needs(&[Collection]).query("format=json"))
        .add(M::POST, "/api/{collection}/export", export::post, Info::write(Who::Rules).needs(&[Collection]).body(r#"{"format": "csv"}"#))
        .add(M::GET, "/api/{collection}/trash", trash::list, Info::read(Who::Rules).docs().needs(&[Collection]))
        .add(M::DELETE, "/api/{collection}/trash", trash::empty, Info::write(Who::Rules).needs(&[Collection]))
        .add(M::GET, "/api/{collection}/trash/{id}", trash::get_one, Info::read(Who::Rules).docs().needs(&[Trashed]))
        .add(M::DELETE, "/api/{collection}/trash/{id}", trash::purge, Info::write(Who::Rules).needs(&[Trashed]))
        .add(M::GET, "/api/{collection}/access", access::documents_report, Info::read(Who::Rules).needs(&[Document]).query("ids={id}"))
        .add(M::GET, "/api/{collection}/locks", locks::list, Info::read(Who::Rules).needs(&[Collection]))
        // `GET` answers `HEAD` too.
        .add(M::GET, "/api/{collection}/file/{filename}", files::serve, Info::read(Who::Rules).docs().needs(&[File]))
        .add(M::POST, "/api/{collection}/trash/{id}/restore", trash::restore, Info::write(Who::Rules).docs().needs(&[Trashed]))
        .add(M::GET, "/api/{collection}/{id}", documents::get, Info::read(Who::Rules).docs().needs(&[Document]).query("draft=true"))
        .add(M::PATCH, "/api/{collection}/{id}", documents::update, Info::write(Who::Rules).docs().needs(&[Document]).body(DOC))
        .add(M::DELETE, "/api/{collection}/{id}", documents::delete, Info::write(Who::Rules).needs(&[Document]))
        .add(M::GET, "/api/{collection}/{id}/references", documents::references, Info::read(Who::Rules).docs().needs(&[Document]))
        .add(M::POST, "/api/{collection}/{id}/publish", versions::publish, Info::write(Who::Rules).docs().needs(&[Document]))
        .add(M::POST, "/api/{collection}/{id}/unpublish", versions::unpublish, Info::write(Who::Rules).docs().needs(&[Document, Published]))
        .add(M::GET, "/api/{collection}/{id}/versions", versions::list, Info::read(Who::Rules).docs().needs(&[Document]))
        .add(M::GET, "/api/{collection}/{id}/versions/{vid}", versions::get, Info::read(Who::Rules).docs().needs(&[Document, Version]))
        .add(M::POST, "/api/{collection}/{id}/versions/{vid}/restore", versions::restore, Info::write(Who::Rules).docs().needs(&[Document, Version]))
        .add(M::GET, "/api/{collection}/{id}/diff", versions::diff, Info::read(Who::Rules).docs().needs(&[Document, Version]).query("from={vid}&to=draft"))
        .add(M::POST, "/api/{collection}/{id}/lock", locks::take, Info::write(Who::Rules).needs(&[Document]))
        .add(M::GET, "/api/{collection}/{id}/lock", locks::get, Info::read(Who::Rules).needs(&[Document]))
        .add(M::DELETE, "/api/{collection}/{id}/lock", locks::release, Info::write(Who::Rules).needs(&[Document]))
        .add(M::GET, "/api/{collection}/{id}/access", access::document_report, Info::read(Who::Rules).needs(&[Document]))
        .add(M::POST, "/api/{collection}/{id}/preview", preview::document, Info::write(Who::Session).docs().needs(&[Document, PreviewUrl]))
        .add(M::POST, "/api/{collection}/{id}/share", share::mint_document, Info::write(Who::SessionOrShareOrAdminKey).docs().needs(&[Document]))
        .add(M::DELETE, "/api/{collection}/{id}/share", share::revoke_document, Info::write(Who::SessionOrShareOrAdminKey).needs(&[Document]))
        .add(M::GET, "/api/{collection}/{id}/share", share::list_document, Info::read(Who::SessionOrShareOrAdminKey).needs(&[Document]))
        .add(M::DELETE, "/api/{collection}/{id}/share/{share}", share::revoke_document_one, Info::write(Who::SessionOrShareOrAdminKey).needs(&[Document, Share]))
        .add(M::POST, "/api/{collection}/{id}/live-preview", preview::live_document, Info::write(Who::SessionOrPopulate).docs().needs(&[Document, PreviewUrl]).body(LIVE))
        .add(M::PUT, "/api/{collection}/{id}/schedule", schedule::put, Info::write(Who::Rules).needs(&[Document]).body(SCHEDULE))
        .add(M::GET, "/api/{collection}/{id}/schedule", schedule::get, Info::read(Who::Rules).needs(&[Document]))
        .add(M::DELETE, "/api/{collection}/{id}/schedule", schedule::delete, Info::write(Who::Rules).needs(&[Document]))
        .merge(auth::routes())
        .finish()
}

/// How long a request may take: `uploads` for one that may carry a file or waits for its
/// sizes, `normal` for the rest.
#[derive(Debug, Clone, Copy)]
struct TimeLimits {
    normal: Duration,
    uploads: Duration,
}

/// Why a request may take the upload time limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadTime {
    /// A multipart create or update of a document, or a transfer's upload.
    File,
    /// A create or update of a document that waits for what its file makes (`?wait=true`),
    /// once the caller is known to be signed in (`anonymous_wait`).
    Wait,
}

/// Whether `req` may take the upload time limit, and why. Decided by the route it matched,
/// so a route added later gets 30 s unless it's listed here.
fn upload_time(req: &Request) -> Option<UploadTime> {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    let transfer = matches!(
        (req.method(), route),
        (
            &Method::POST,
            Some("/api/admin/transfers" | "/api/{collection}/import")
        )
    );
    if transfer {
        return uploads::is_multipart(req.headers()).then_some(UploadTime::File);
    }
    let document = matches!(
        (req.method(), route),
        (&Method::POST, Some("/api/{collection}"))
            | (&Method::PATCH, Some("/api/{collection}/{id}"))
    );
    if !document {
        return None;
    }
    if uploads::is_multipart(req.headers()) {
        Some(UploadTime::File)
    } else if params::wants_wait(req.uri().query()) {
        Some(UploadTime::Wait)
    } else {
        None
    }
}

/// What every route sits behind: a body limit, a time limit and a panic guard, all answering
/// in problem+json with the request's ID, with `hsts` when the public URL is https.
/// Outermost last.
fn layers<S: Clone + Send + Sync + 'static>(
    routes: Router<S>,
    limit: TimeLimits,
    hsts: bool,
    site: Option<HeaderValue>,
    all: Option<Arc<tokio::sync::Semaphore>>,
    anonymous: Option<Arc<tokio::sync::Semaphore>>,
) -> Router<S> {
    let not_found = || async { ApiError::NotFound };
    let routes = routes
        // No route, so no caller: it takes an anonymous slot, as `guard` gives one.
        .fallback(axum::handler::Handler::layer(
            not_found,
            axum::middleware::from_fn_with_state(anonymous, limits::unresolved),
        ))
        .layer(DefaultBodyLimit::max(documents::JSON_LIMIT))
        .layer(CatchPanicLayer::custom(|panic: Box<dyn Any + Send>| {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            ApiError::Internal(format!("handler panicked: {message}")).into_response()
        }))
        .layer(axum::middleware::from_fn_with_state(limit, time_limit))
        // Outside everything a request's work runs in, so a full cap turns it away before
        // any; inside CORS, the request ID and security headers, so its 503 gets them.
        .layer(axum::middleware::from_fn_with_state(all, limits::in_flight))
        // Outside the time, panic and in-flight limits, so every answer on its routes carries
        // it, their refusals too; inside the request ID and security headers, so its
        // preflight gets them. It reads nothing but headers, so it costs a full cap nothing.
        .layer(axum::middleware::from_fn_with_state(site, preview::cors));
    identified(routes, hsts)
}

/// The request ID, then the security headers, with `hsts` when the public URL is https.
/// Outermost, so they also decorate responses created by panic/timeout guards.
pub(crate) fn identified<S: Clone + Send + Sync + 'static>(
    routes: Router<S>,
    hsts: bool,
) -> Router<S> {
    routes
        .layer(axum::middleware::from_fn(request_id::middleware))
        .layer(axum::middleware::map_response_with_state(
            hsts,
            add_security_headers,
        ))
}

/// On a response that may be framed: a served file, whose body is inert or sandboxed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frameable;

async fn add_security_headers(State(hsts): State<bool>, mut response: Response) -> Response {
    let frameable = response.extensions().get::<Frameable>().is_some();
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // A file gets one only from its collection's `modifyResponseHeaders`.
    if !frameable {
        headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    }
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if hsts {
        headers.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}

/// When the request's time is up: the handler's own waits stop short of it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline(pub(crate) tokio::time::Instant);

async fn time_limit(State(limits): State<TimeLimits>, mut req: Request, next: Next) -> Response {
    let now = tokio::time::Instant::now();
    let limit = match upload_time(&req) {
        Some(_) => limits.uploads,
        None => limits.normal,
    };
    let until = Limit::new(now, now + limit, limits);
    req.extensions_mut().insert(Deadline(now + limit));
    req.extensions_mut().insert(until.clone());
    let run = next.run(req);
    tokio::pin!(run);
    loop {
        let at = until.at();
        tokio::select! {
            res = &mut run => return res,
            () = tokio::time::sleep_until(at) => {
                if until.at() <= at {
                    return ApiError::Timeout.into_response();
                }
            }
            () = until.0.moved.notified() => {}
        }
    }
}

/// When `time_limit` ends a request. A URL found in the body raises it as its fetch
/// starts, past every check before it (`fetching`), to arrival + `[uploads] timeout` + the
/// normal limit, which no request outlives.
#[derive(Clone)]
pub(crate) struct Limit(Arc<LimitAt>);

struct LimitAt {
    at: std::sync::Mutex<tokio::time::Instant>,
    arrival: tokio::time::Instant,
    limits: TimeLimits,
    moved: tokio::sync::Notify,
}

impl Limit {
    fn new(arrival: tokio::time::Instant, at: tokio::time::Instant, limits: TimeLimits) -> Self {
        Self(Arc::new(LimitAt {
            at: std::sync::Mutex::new(at),
            arrival,
            limits,
            moved: tokio::sync::Notify::new(),
        }))
    }

    /// The latest any request may end.
    fn last(&self) -> tokio::time::Instant {
        self.0.arrival + self.0.limits.uploads + self.0.limits.normal
    }

    /// How long until `last`.
    pub(crate) fn left(&self) -> Duration {
        self.last()
            .saturating_duration_since(tokio::time::Instant::now())
    }

    pub(crate) fn at(&self) -> tokio::time::Instant {
        *self.0.at.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, at: tokio::time::Instant) {
        *self.0.at.lock().unwrap_or_else(|e| e.into_inner()) = at;
        self.0.moved.notify_one();
    }

    /// For a fetch starting now: the request may run to its last moment, and the fetch
    /// must end by arrival + `[uploads] timeout`, which is returned, so its own timeout
    /// always comes first. What follows the fetch keeps the rest, as a multipart upload's
    /// processing does.
    pub(crate) fn fetching(&self) -> tokio::time::Instant {
        self.lengthen();
        self.0.arrival + self.0.limits.uploads
    }

    /// Lets the request run to its last moment: for work an upload's limit is meant for
    /// (a paste's fetch, a crop's fetch and decode), once the request is authorised.
    pub(crate) fn lengthen(&self) {
        self.set(self.last());
    }
}

/// Inside `principal::resolve`: a signed-out caller's `?wait=true` keeps the normal limit,
/// so a parameter alone can't hold a connection open for the upload limit. With a file, the
/// upload itself still gets the upload limit, but the wait for its sizes doesn't.
async fn anonymous_wait(
    State(limits): State<TimeLimits>,
    mut req: Request,
    next: Next,
) -> Response {
    let signed_in = req
        .extensions()
        .get::<auth::principal::Principal>()
        .is_some_and(|p| p.identity().is_some());
    let upload = upload_time(&req);
    if signed_in || upload.is_none() || !params::wants_wait(req.uri().query()) {
        return next.run(req).await;
    }
    let normal = tokio::time::Instant::now() + limits.normal;
    let until = req
        .extensions()
        .get::<Deadline>()
        .map_or(normal, |d| d.0.min(normal));
    req.extensions_mut().insert(Deadline(until));
    // A wait alone ends the request at the normal limit; a URL found in its body still
    // lengthens it, as a file part would have.
    if upload == Some(UploadTime::Wait)
        && let Some(limit) = req.extensions().get::<Limit>()
    {
        limit.set(normal.min(limit.at()));
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    async fn call(app: Router, uri: &str) -> (StatusCode, String, Value) {
        call_with(app, Request::get(uri)).await
    }

    async fn call_with(
        app: Router,
        req: axum::http::request::Builder,
    ) -> (StatusCode, String, Value) {
        let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let kind = res
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            kind,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn app() -> Router {
        let routes = Router::new()
            .route("/ok", get(|| async { "ok" }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    "late"
                }),
            )
            .route(
                "/panic",
                get(|| async {
                    if true {
                        panic!("boom");
                    }
                    "unreachable"
                }),
            );
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "late"
        };
        let routes = routes
            .route("/api/{collection}", post(slow).get(slow))
            .route("/api/{collection}/{id}", axum::routing::patch(slow))
            .route("/api/globals/{slug}", axum::routing::patch(slow))
            .route("/api/admin/transfers", post(slow))
            .route("/api/auth/login", post(slow));
        let limits = TimeLimits {
            normal: Duration::from_millis(50),
            uploads: Duration::from_secs(5),
        };
        // No `resolve` here, so every caller is signed out.
        let routes = routes.layer(axum::middleware::from_fn_with_state(limits, anonymous_wait));
        layers(routes, limits, false, None, None, None)
    }

    #[tokio::test]
    async fn uploads_get_the_upload_time_limit() {
        let multipart = "multipart/form-data; boundary=x";
        for (method, uri, kind, status) in [
            ("POST", "/api/images", multipart, StatusCode::OK),
            ("PATCH", "/api/images/1", multipart, StatusCode::OK),
            ("POST", "/api/images?wait=true", multipart, StatusCode::OK),
            ("POST", "/api/admin/transfers", multipart, StatusCode::OK),
            (
                "POST",
                "/api/admin/transfers?wait=true",
                "application/json",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "POST",
                "/api/images",
                "application/json",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            // Signed out, `wait` alone earns nothing.
            (
                "POST",
                "/api/images?wait=true",
                "application/json",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "GET",
                "/api/images?wait=true",
                "",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "PATCH",
                "/api/globals/site",
                multipart,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "POST",
                "/api/auth/login?wait=true",
                multipart,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                "POST",
                "/api/nowhere/at/all",
                multipart,
                StatusCode::NOT_FOUND,
            ),
        ] {
            let mut req = Request::builder().method(method).uri(uri);
            if !kind.is_empty() {
                req = req.header("content-type", kind);
            }
            let (got, _, _) = call_with(app(), req).await;
            assert_eq!(got, status, "{method} {uri} {kind}");
        }
    }

    #[tokio::test]
    async fn a_signed_in_wait_gets_the_upload_time_limit() {
        let abilities = tachyon_core::auth::builtin_roles()
            .into_iter()
            .find(|r| r.0 == "admin")
            .unwrap()
            .2;
        let user = auth::principal::Principal::User {
            identity: tachyon_db::auth::Identity {
                user_id: uuid::Uuid::now_v7(),
                role: "admin".into(),
                abilities,
            },
            session: uuid::Uuid::now_v7(),
            cookie: false,
        };
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "late"
        };
        let limits = TimeLimits {
            normal: Duration::from_millis(50),
            uploads: Duration::from_secs(5),
        };
        let routes = Router::new()
            .route("/api/{collection}", post(slow))
            .layer(axum::middleware::from_fn_with_state(limits, anonymous_wait))
            .layer(axum::middleware::map_request(
                move |mut req: Request<Body>| {
                    req.extensions_mut().insert(user.clone());
                    async move { req }
                },
            ));
        let app = layers(routes, limits, false, None, None, None);
        for (uri, status) in [
            ("/api/images?wait=true", StatusCode::OK),
            ("/api/images", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let req = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json");
            assert_eq!(call_with(app.clone(), req).await.0, status, "{uri}");
        }
    }

    #[tokio::test]
    async fn a_signed_out_wait_ends_with_the_normal_limit() {
        // Answers how long the handler has left, in ms.
        let left = |req: Request<Body>| async move {
            let d = req.extensions().get::<Deadline>().unwrap().0;
            (d - tokio::time::Instant::now()).as_millis().to_string()
        };
        let limits = TimeLimits {
            normal: Duration::from_millis(50),
            uploads: Duration::from_secs(5),
        };
        let routes = Router::new()
            .route("/api/{collection}", post(left))
            .layer(axum::middleware::from_fn_with_state(limits, anonymous_wait));
        let app = layers(routes, limits, false, None, None, None);
        for (uri, most) in [("/api/images?wait=true", 50), ("/api/images", 5_000)] {
            let req = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "multipart/form-data; boundary=x")
                .body(Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let body = res.into_body().collect().await.unwrap().to_bytes();
            let ms: u128 = std::str::from_utf8(&body).unwrap().parse().unwrap();
            assert!(ms <= most && ms + 1_000 > most, "{uri}: {ms} ms");
        }
    }

    /// A pasted URL lifts the request's limit only as its fetch starts, past every check
    /// before it. The whole request ends by arrival + `[uploads] timeout` + the normal
    /// limit: the fetch gets until arrival + `timeout`, so a slow upstream is its 422, not
    /// the request's 503, and what follows the fetch has the rest of the bound, as a
    /// multipart upload has. Each route is a collection: `on` fetches and then works 10 ms,
    /// `work` works 1 s after its fetch, inside the bound, `long` 3 s, past it,
    /// `off` takes no URLs, `refused` is turned away before the fetch (as a field-write
    /// refusal is), `slow` fetches from a server too slow.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_pasted_url_gets_the_upload_time_limit(pool: sqlx::PgPool) {
        use futures_util::StreamExt;
        use tachyon_core::uploads::{PasteUrl, SkipSafeFetch, Upload};
        use tachyon_media::fixtures::{response, serve};
        let temp = tempfile::Builder::new()
            .prefix("tachyon-limit-")
            .tempdir()
            .unwrap();
        let limits = TimeLimits {
            // Every outcome is at least 400 ms from its edge, for loaded runners.
            normal: Duration::from_millis(500),
            uploads: Duration::from_millis(2_000),
        };
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(Schemas::load(&pool).await.unwrap()),
            auth: Arc::new(auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: collections::INLINE_ROWS,
            media: Arc::new(UploadsConfig {
                temp_dir: temp.path().to_path_buf(),
                timeout: limits.uploads,
                ..UploadsConfig::default()
            }),
            fetch: tachyon_media::fetch::SafeFetch::new(limits.uploads)
                .unwrap()
                .allowing_skip(true),
            live_preview: Default::default(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let fast = serve(|_| vec![response("200 OK", &["Content-Length: 2"], b"hi")]).await;
        let slow = serve(|_| {
            let mut pieces = vec![response("200 OK", &["Content-Length: 30"], b"a")];
            pieces.extend((0..29).map(|_| b"a".to_vec()));
            pieces
        })
        .await;
        let pasted = move |req: Request<Body>| {
            let state = state.clone();
            async move {
                let route = req.uri().path().trim_start_matches("/api/").to_owned();
                let u = Upload {
                    paste_url: if route == "off" {
                        PasteUrl::Off
                    } else {
                        PasteUrl::On
                    },
                    skip_safe_fetch: SkipSafeFetch::All,
                    ..Upload::default()
                };
                let work = |ms| tokio::time::sleep(Duration::from_millis(ms));
                let body = uploads::UploadBody::read(req, Some(1_000), &state.media.temp_dir).await;
                let Ok(uploads::UploadBody::Upload { file, .. }) = body else {
                    work(1_000).await;
                    return "not pasted".into_response();
                };
                if route == "refused" {
                    work(1_000).await;
                    return ApiError::Forbidden("no".into()).into_response();
                }
                match file.spool(&state, &route, &u).await {
                    Ok(_) => {
                        let ms = match route.as_str() {
                            "work" => 1_000,
                            "long" => 3_000,
                            _ => 10,
                        };
                        work(ms).await;
                        "fetched".into_response()
                    }
                    Err(e) if route == "slow" => e.into_response(),
                    Err(e) => {
                        work(1_000).await;
                        e.into_response()
                    }
                }
            }
        };
        let routes = Router::new()
            .route("/api/{collection}", post(pasted.clone()))
            .route("/api/{collection}/{id}", axum::routing::patch(pasted))
            .layer(axum::middleware::from_fn_with_state(limits, anonymous_wait));
        let app = layers(routes, limits, false, None, None, None);
        let json =
            |addr: std::net::SocketAddr| format!(r#"{{"file": {{"url": "http://{addr}/a.txt"}}}}"#);
        let named_part = |name: &str, addr| {
            format!(
                "--x\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{}\r\n--x--\r\n",
                json(addr)
            )
        };
        let part = |addr| named_part("_data", addr);
        let (kind, multipart) = ("application/json", "multipart/form-data; boundary=x");
        let ok = StatusCode::OK;
        let late = StatusCode::SERVICE_UNAVAILABLE;
        for (method, uri, kind, body, status) in [
            ("POST", "/api/on", kind, json(fast), ok),
            ("PATCH", "/api/on/1", kind, json(fast), ok),
            ("POST", "/api/on?wait=true", kind, json(fast), ok),
            ("POST", "/api/on", multipart, part(fast), ok),
            // The old part name still pastes, for clients written against it.
            (
                "POST",
                "/api/on",
                multipart,
                named_part("_payload", fast),
                ok,
            ),
            ("POST", "/api/work", kind, json(fast), ok),
            ("POST", "/api/long", kind, json(fast), late),
            ("POST", "/api/off", kind, json(fast), late),
            ("POST", "/api/refused", kind, json(fast), late),
            ("POST", "/api/on", kind, r#"{"alt": "x"}"#.into(), late),
            (
                "POST",
                "/api/slow",
                kind,
                json(slow),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", kind)
                .body(Body::from(body))
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), status, "{method} {uri} {kind}");
        }
        // A body dripped for most of the upload limit leaves its fetch only the rest: the
        // fetch's 422 comes by arrival + `timeout`, not a whole `timeout` after it starts.
        let body = part(slow).into_bytes();
        let (head, rest) = body.split_at(10);
        let pieces = vec![(0, head.to_vec()), (1_400, rest.to_vec())];
        let dripped = futures_util::stream::iter(pieces).then(|(ms, bytes)| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok::<_, std::io::Error>(bytes)
        });
        let req = Request::builder()
            .method("POST")
            .uri("/api/slow")
            .header("content-type", multipart)
            .body(Body::from_stream(dripped))
            .unwrap();
        let started = tokio::time::Instant::now();
        let res = app.clone().oneshot(req).await.unwrap();
        let took = started.elapsed();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let detail = res.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&detail).contains("file.url"));
        assert!(
            took < limits.uploads + Duration::from_millis(500),
            "{took:?}"
        );
        assert!(std::fs::read_dir(temp.path()).unwrap().next().is_none());
    }

    #[test]
    fn wait_is_read_as_the_handlers_read_it() {
        let wait = |uri: &str| {
            let req = Request::post(uri).body(Body::empty()).unwrap();
            params::wants_wait(req.uri().query())
        };
        assert!(wait("/api/images?wait=true"));
        assert!(wait("/api/images?a=1&wait=%74rue"));
        assert!(!wait("/api/images?wait=false"));
        assert!(!wait("/api/images?wait=truly"));
        assert!(!wait("/api/images"));
    }

    #[tokio::test]
    async fn slow_requests_get_503_problem_json() {
        let (status, kind, body) = call(app(), "/slow").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(kind, "application/problem+json");
        assert!(!body["requestId"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn panics_get_500_problem_json_with_request_id() {
        let (status, kind, body) = call(app(), "/panic").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(kind, "application/problem+json");
        assert!(!body["requestId"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn security_headers_cover_success_not_found_and_panics() {
        for (uri, expected_status) in [
            ("/ok", StatusCode::OK),
            ("/missing", StatusCode::NOT_FOUND),
            ("/panic", StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let res = app()
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), expected_status, "{uri}");
            assert_eq!(res.headers()["x-content-type-options"], "nosniff", "{uri}");
            assert_eq!(res.headers()["x-frame-options"], "DENY", "{uri}");
            assert_eq!(res.headers()["referrer-policy"], "no-referrer", "{uri}");
            // The API sends no COOP, so preview's opener survives a cross-origin hop. Only
            // /admin sends `same-origin-allow-popups` (tests/admin_serving.rs).
            assert_ne!(
                res.headers()
                    .get("cross-origin-opener-policy")
                    .map(|v| v.as_bytes()),
                Some(&b"same-origin"[..]),
                "{uri}"
            );
        }
    }
}
