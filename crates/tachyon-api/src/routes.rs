//! The route table (P9): every route the server answers, with who may call it, the rate
//! rule it falls under, whether it can return document data, and a sample request. Routes
//! are added only through [`Routes`], so a route can't ship without its row; the router and
//! the tests, and `security/routes.md`, all read the same table.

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

/// Who may call a route, by what its handler enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// No identity needed: health, setup, sign-in and the admin app's files.
    Public,
    /// The collection's access rules decide; anonymous callers may get through.
    Rules,
    /// Any identity; the handler may narrow it further, such as to a session.
    SignedIn,
    /// The Users ability.
    Users,
    /// The Schemas ability.
    Schemas,
    /// Never over HTTP; listed for the threat model only.
    Host,
}

/// The per-address rate rule a route falls under (S6). Every route also takes an in-flight
/// slot (S7), except `/healthz` and `/readyz`.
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
/// validation (B6a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A collection, for `{collection}` or a schema's `{slug}`.
    Collection,
    /// A global, for a global's `{slug}`.
    Global,
    /// A document, for `{id}`.
    Document,
    /// A past version, for `{vid}`.
    Version,
    /// A document in the trash, for `{id}`.
    Trashed,
    /// An uploaded file, for `{filename}`.
    File,
    /// A share link, for `{share}`.
    Share,
    /// A job, for `{id}`.
    Job,
    /// A session, for `{id}`.
    Session,
    /// An API key, for `{id}`.
    Key,
    /// A user, for `{id}`.
    User,
    /// A custom role, for `{slug}`.
    Role,
}

/// A request that gets past a route's validation: its JSON body, with `{collection}` and
/// `{id}` filled in as in the path, and what must exist first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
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

    pub(crate) fn merge(mut self, (router, table): (Router<AppState>, Vec<RouteInfo>)) -> Self {
        self.router = self.router.merge(router);
        self.table.extend(table);
        self
    }

    pub(crate) fn finish(self) -> (Router<AppState>, Vec<RouteInfo>) {
        (self.router, self.table)
    }
}

/// `/healthz` and `/readyz`, mounted as a service (`health::router`), so recorded here.
fn probes() -> Vec<RouteInfo> {
    let row = |method, path| RouteInfo {
        method,
        path,
        who: Who::Public,
        limit: LimitRule::None,
        document_data: false,
        sample: Sample {
            body: None,
            needs: &[],
        },
    };
    vec![
        row(Method::GET, "/healthz"),
        row(Method::HEAD, "/healthz"),
        row(Method::GET, "/readyz"),
        row(Method::HEAD, "/readyz"),
    ]
}

/// Every route the API router answers, built without a database.
pub fn route_table() -> Vec<RouteInfo> {
    let mut table = crate::api_routes().1;
    table.extend(crate::admin::file_routes().1);
    table.extend(probes());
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
