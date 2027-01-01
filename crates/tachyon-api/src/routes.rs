//! The route table (P9): every route the server answers, with who may call it, the rate
//! rule it falls under, whether it can return document data, and a sample request. Routes
//! are added only through [`Routes`], so a route can't ship without its row
//! (`tests/inventory.rs` fails on any other router call); the router, the tests and
//! `security/routes.md` all read the same table.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::handler::Handler;
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{MethodFilter, on};

use crate::AppState;

/// Who may call a route: the identity gate its handler, and `resolve` before it, enforce,
/// exactly. It names the identity only: on a route with a collection or global in its path,
/// that one's access rules also apply after this gate (read, drafts, or the right to share),
/// as on the `/preview`, share and live-preview rows. A preview token reaches only the routes
/// `principal::preview_allows` lets it: the read of one document or global (`Rules` rows) and
/// live preview (`SessionOrPopulate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// No identity checked: health, setup, sign-in and the admin app's files.
    Public,
    /// The `Access` extractor and the collection's access rules decide, anonymous callers
    /// included; a read or share token also reaches the read of its one document or global.
    Rules,
    /// Any principal but anonymous: a session or an API key with any scopes
    /// (`collections::shown`).
    SignedIn,
    /// A signed-in session only (`Principal::User`); API keys and preview tokens refused.
    Session,
    /// A session, or an API key with the `admin` scope (`Principal::require`).
    SessionOrAdminKey,
    /// `Principal::require` acting on its own account; another account needs the Users
    /// ability (`users::self_or_admin`).
    OwnOrUsers,
    /// A session, an API key with the `admin` scope, or an API key with a `share` scope: for
    /// that collection on a document's or global's share routes (`share::minter`, through
    /// `Principal::may_share`), any share scope on `/api/auth/shares` (`share::sharer`,
    /// through `Principal::share_slugs`).
    SessionOrShareOrAdminKey,
    /// A session, or a `populate` preview token for this document or global
    /// (`preview::live_caller`, after `principal::preview_allows`); API keys refused.
    SessionOrPopulate,
    /// The Users ability (`authorize(Action::Users)`): a session whose role has it, or an API
    /// key with the `admin` scope whose owner's role has it; never a preview token.
    Users,
    /// The Schemas ability (`authorize(Action::Schemas)`), as `Users` is checked.
    Schemas,
    /// Either the Users or the Schemas ability; what Schemas alone may see is narrowed by
    /// the handler (`jobs_api::get_one`: schema jobs only).
    UsersOrSchemas,
    /// Never over HTTP; listed for the threat model only.
    Host,
}

/// The per-address rate rule a route falls under. Every route also takes an in-flight slot,
/// except `/healthz` and `/readyz`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitRule {
    /// A write under `/api/`: counted by `anonymous_writes` when the caller isn't signed
    /// in, and by `credential_failures` when it presents a credential that doesn't resolve.
    AnonymousWrites,
    /// A write `anonymous_writes` never counts [M3]: login has its lockout; logout and
    /// setup would be counted twice (setup's failures count as credential failures). Live
    /// preview needs none: a valid populate token isn't anonymous, and a bad one is a
    /// credential failure.
    Exempt,
    /// A read under `/api/`: only `credential_failures` can refuse it.
    CredentialOnly,
    /// Outside the session layer, so no rate rule sees it.
    None,
}

/// What the authorization matrix must create before a route's sample request can get past
/// validation (B6a). Each is made fresh for the row, by an Admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A collection with drafts and a text `title`, for `{collection}` or a schema's `{slug}`.
    Collection,
    /// An upload collection whose storage takes files straight from clients
    /// (`client_uploads`), for `{collection}` on the upload-instruction routes.
    UploadCollection,
    /// The collection or global has `admin.preview` and `admin.livePreview` URLs, and the
    /// server a `live_preview.site_url`.
    PreviewUrl,
    /// A global with drafts and a text `title`, saved once, for a global's `{slug}`.
    Global,
    /// A document in the collection, for `{id}`.
    Document,
    /// A past version of the document or global, for `{vid}`.
    Version,
    /// The document or global is published.
    Published,
    /// A document in the trash, for `{id}`.
    Trashed,
    /// A file uploaded to an upload collection, for `{collection}` and `{filename}`.
    File,
    /// A share link of the document or global (any of the caller's own on
    /// `/api/auth/shares`), for `{share}`.
    Share,
    /// A failed job that may be retried, for `{id}`.
    FailedJob,
    /// A queued job that may be cancelled, for `{id}`.
    QueuedJob,
    /// Another session of the caller, for `{id}`.
    Session,
    /// An API key of the caller, for `{id}`.
    Key,
    /// Another user, for `{id}`.
    User,
    /// A custom role, for `{slug}`.
    Role,
    /// A transfer of the caller's (the Admin's for a caller who may not make one), its CSV
    /// uploaded into the row's collection, for `{id}`.
    Transfer,
    /// The transfer's dry run has finished, with options that create in its collection.
    Reviewed,
    /// The transfer's real run is running (no worker runs it).
    Running,
    /// The transfer's real run failed, and may resume.
    Stopped,
}

/// A request that gets past a route's validation once its `needs` exist, as
/// `tests/inventory.rs` proves sending it as the Admin (anonymously for `Public` rows): its
/// query string and JSON body, with `{collection}`, `{id}` and `{vid}` filled in as in the
/// path, and `{soon}` as a time a day from now. A narrower caller may need its own fixtures,
/// such as its own id on an `OwnOrUsers` row; step 21's matrix makes those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub query: Option<&'static str>,
    pub body: Option<&'static str>,
    pub needs: &'static [Need],
}

/// One row of the route table: a method on a path, as the router matches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    pub method: Method,
    pub path: &'static str,
    pub who: Who,
    pub limit: LimitRule,
    pub document_data: bool,
    pub sample: Sample,
}

/// A row without its method and path, which [`Routes::add`] supplies.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Info {
    who: Who,
    limit: LimitRule,
    document_data: bool,
    sample: Sample,
}

impl Info {
    const fn new(who: Who, limit: LimitRule) -> Self {
        Self {
            who,
            limit,
            document_data: false,
            sample: Sample {
                query: None,
                body: None,
                needs: &[],
            },
        }
    }

    /// A read under `/api/`.
    pub(crate) const fn read(who: Who) -> Self {
        Self::new(who, LimitRule::CredentialOnly)
    }

    /// A write under `/api/`.
    pub(crate) const fn write(who: Who) -> Self {
        Self::new(who, LimitRule::AnonymousWrites)
    }

    /// A write `anonymous_writes` never counts.
    pub(crate) const fn exempt(who: Who) -> Self {
        Self::new(who, LimitRule::Exempt)
    }

    /// A route outside the session layer.
    pub(crate) const fn outside(who: Who) -> Self {
        Self::new(who, LimitRule::None)
    }

    /// It can return document data.
    pub(crate) const fn docs(mut self) -> Self {
        self.document_data = true;
        self
    }

    pub(crate) const fn needs(mut self, needs: &'static [Need]) -> Self {
        self.sample.needs = needs;
        self
    }

    pub(crate) const fn body(mut self, body: &'static str) -> Self {
        self.sample.body = Some(body);
        self
    }

    pub(crate) const fn query(mut self, query: &'static str) -> Self {
        self.sample.query = Some(query);
        self
    }
}

/// A router built one method and path at a time, each with its row.
pub(crate) struct Routes {
    router: Router<AppState>,
    table: Vec<RouteInfo>,
}

impl Routes {
    pub(crate) fn new() -> Self {
        Self {
            router: Router::new(),
            table: Vec::new(),
        }
    }

    /// Routes `method` on `path` to `handler`; axum merges methods on one path.
    pub(crate) fn add<H, T>(
        mut self,
        method: Method,
        path: &'static str,
        handler: H,
        info: Info,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        let filter = MethodFilter::try_from(method.clone()).expect("a method axum routes");
        self.router = self.router.route(path, on(filter, handler));
        self.table.push(RouteInfo {
            method,
            path,
            who: info.who,
            limit: info.limit,
            document_data: info.document_data,
            sample: info.sample,
        });
        self
    }

    /// Mounts `service` at `path` for `methods` only, recording a row for each, so the table
    /// and the router agree: any other method gets 405.
    pub(crate) fn service<T>(
        mut self,
        path: &'static str,
        service: T,
        methods: &[Method],
        info: Info,
    ) -> Self
    where
        T: tower::Service<Request, Error = std::convert::Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        T::Response: axum::response::IntoResponse,
        T::Future: Send + 'static,
    {
        let filter = methods
            .iter()
            .map(|m| MethodFilter::try_from(m.clone()).expect("a method axum routes"))
            .reduce(MethodFilter::or)
            .expect("at least one method");
        self.router = self
            .router
            .route(path, axum::routing::on_service(filter, service));
        self.table.extend(methods.iter().map(|method| RouteInfo {
            method: method.clone(),
            path,
            who: info.who,
            limit: info.limit,
            document_data: info.document_data,
            sample: info.sample,
        }));
        self
    }

    pub(crate) fn merge(mut self, (router, table): (Router<AppState>, Vec<RouteInfo>)) -> Self {
        self.router = self.router.merge(router);
        self.table.extend(table);
        self
    }

    pub(crate) fn finish(self) -> (Router<AppState>, Vec<RouteInfo>) {
        (self.router, self.table)
    }
}

/// `/healthz` and `/readyz`, both served by `probes` (`health::router`), for `GET` and `HEAD`.
pub(crate) fn probe_routes<T>(probes: T) -> (Router<AppState>, Vec<RouteInfo>)
where
    T: tower::Service<Request, Error = std::convert::Infallible> + Clone + Send + Sync + 'static,
    T::Response: axum::response::IntoResponse,
    T::Future: Send + 'static,
{
    let methods = [Method::GET, Method::HEAD];
    let public = Info::outside(Who::Public);
    Routes::new()
        .service("/healthz", probes.clone(), &methods, public)
        .service("/readyz", probes, &methods, public)
        .finish()
}

/// Every route the API router answers, built without a database.
pub fn route_table() -> Vec<RouteInfo> {
    let mut table = crate::api_routes().1;
    table.extend(crate::admin::file_routes().1);
    // Any service will do: only the rows are kept.
    table.extend(probe_routes(Router::new()).1);
    table
}

/// The rows of one router by matched path, for [`tag`].
pub(crate) type Table = HashMap<&'static str, Vec<RouteInfo>>;

pub(crate) fn by_path(rows: Vec<RouteInfo>) -> Arc<Table> {
    let mut table = Table::new();
    for row in rows {
        table.entry(row.path).or_default().push(row);
    }
    Arc::new(table)
}

/// Middleware, outside `limits::guard`: puts the matched route's row on the request, for
/// the rate rules to read, and on the response. A method the route doesn't answer gets
/// none; `HEAD` gets its `GET` row.
pub(crate) async fn tag(State(table): State<Arc<Table>>, mut req: Request, next: Next) -> Response {
    let info = req
        .extensions()
        .get::<MatchedPath>()
        .and_then(|path| table.get(path.as_str()))
        .and_then(|rows| {
            let find = |m: &Method| rows.iter().find(|r| r.method == *m);
            find(req.method()).or_else(|| match *req.method() {
                Method::HEAD => find(&Method::GET),
                _ => None,
            })
        })
        .cloned();
    let Some(info) = info else {
        return next.run(req).await;
    };
    req.extensions_mut().insert(info.clone());
    let mut res = next.run(req).await;
    res.extensions_mut().insert(info);
    res
}
