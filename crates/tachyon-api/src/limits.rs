//! Rate limits: how they're written in the config, and how long a refused client waits.
//! And the caps on requests in flight, so a flood is turned away and doesn't pile up.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sqlx::PgPool;
use tachyon_db::rates::{self, Hit};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::time::Instant;

use crate::auth::client::Client;
use crate::auth::principal::Principal;
use crate::error::ProblemCode;
use crate::routes::{LimitRule, RouteInfo};
use crate::{ApiError, AppState};

/// At most `limit` hits in any `window`, counted as a sliding window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub limit: u32,
    pub window: Duration,
}

/// `N/min` or `N/hour` with `N` at least 1, or `off` for no limit.
pub fn parse_rate(s: &str) -> Result<Option<Rate>, String> {
    if s == "off" {
        return Ok(None);
    }
    let refused = || format!("`{s}` isn't a rate; use N/min or N/hour with N at least 1, or off");
    let (n, unit) = s.split_once('/').ok_or_else(refused)?;
    let window = match unit {
        "min" => Duration::from_secs(60),
        "hour" => Duration::from_secs(3_600),
        _ => return Err(refused()),
    };
    // Digits only: `parse` would take a leading `+`. Counts are Postgres `int`s.
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused());
    }
    match n.parse::<u32>() {
        Ok(limit) if limit >= 1 && i32::try_from(limit).is_ok() => Ok(Some(Rate { limit, window })),
        _ => Err(refused()),
    }
}

/// The request limits. `Default` is what a server runs with unless its config says.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitsConfig {
    /// Writes from callers who aren't signed in, per client.
    pub anonymous_writes: Option<Rate>,
    /// Failed sign-ins and bad keys, per client.
    pub credential_failures: Option<Rate>,
    /// Requests this server handles at once; 0 for no cap.
    pub max_in_flight: usize,
    /// Of those, the most from callers who aren't signed in; 0 for no cap.
    pub anonymous_in_flight: usize,
    /// How long a client may take none of an answer before `serve` cuts it off, so a
    /// stalled reader can't keep its in-flight slot. Not used by `router_with`: pass it to
    /// `tachyon_api::serve`, which is what applies it.
    pub send_timeout: Duration,
    /// The longest a rate check takes, waiting in line included, before it's `Busy`. Not
    /// a config setting: the `tachyon` binary uses 1 s. `Default` is 10 s, so tests and
    /// embedders on a loaded machine aren't refused for slowness.
    pub check_bound: Duration,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        let per_minute = |limit| {
            Some(Rate {
                limit,
                window: Duration::from_secs(60),
            })
        };
        Self {
            anonymous_writes: per_minute(20),
            credential_failures: per_minute(30),
            max_in_flight: 512,
            anonymous_in_flight: 384,
            send_timeout: Duration::from_secs(60),
            check_bound: Duration::from_secs(10),
        }
    }
}

/// Whole seconds until the next hit would be allowed: until the sliding count
/// `previous × (1 − elapsed) + current` is at most `limit − 1`. At least 1, never more
/// than the window: a longer wait (any refusal at limit 1, say) is reported as the
/// window, so the client may be refused once more when it comes back.
pub(crate) fn retry_after(h: &Hit, rate: &Rate) -> u64 {
    let room = f64::from(rate.limit) - 1.0;
    let (previous, current) = (f64::from(h.previous.max(0)), f64::from(h.current.max(0)));
    // Where the count gets low enough, as a fraction of this window from its start.
    let target = if current > room {
        // This window's hits alone keep it over: wait for the next window, where they
        // become the previous ones and slide out as it goes.
        1.0 + (1.0 - room / current).max(0.0)
    } else if previous > 0.0 {
        (1.0 - (room - current) / previous).max(h.elapsed)
    } else {
        h.elapsed
    };
    let window = rate.window.as_secs_f64();
    let secs = ((target - h.elapsed) * window).ceil();
    // `as` saturates, and NaN becomes 0, which the clamp lifts to 1.
    (secs as u64).clamp(1, rate.window.as_secs().max(1))
}

/// Which limit a hit counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Rule {
    AnonymousWrites,
    CredentialFailures,
}

impl Rule {
    /// The rule's name in `rate_counts`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::AnonymousWrites => "anonymous_writes",
            Self::CredentialFailures => "credential_failures",
        }
    }
}

/// What `Limiter::check` decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allowed,
    /// Over the limit: ask again in `retry_after` seconds.
    Refused {
        retry_after: u64,
    },
    /// The counts are unreachable: the query failed, or the pool gave no connection
    /// (refused one, or its own acquire timeout ran out first).
    Unavailable,
    /// No answer within `LimitsConfig::check_bound`: queued behind another check of the same key, or
    /// this check's own query still running. Never failed open: a slow database is what a
    /// flood of writes makes, and failing open then would turn the limit off under load.
    Busy,
}

/// The most refusals this server remembers.
const DENIED_MAX: usize = 10_000;

/// How often a limiter warns that it can't reach the counts.
const WARN_EVERY: Duration = Duration::from_secs(60);

/// How often a limiter warns of the proxy trap, per client.
const PROXY_WARN_EVERY: Duration = Duration::from_secs(3_600);

/// How many reserve slots one client (an IPv4 address or IPv6 /64) may hold at once: enough
/// for a browser's parallel first requests, while one address can't fill the reserve.
const RESERVE_PER_CLIENT: usize = 8;

/// The reserve when `max_in_flight` is off: what the default caps leave it.
const RESERVE_UNCAPPED: usize = 64;

/// The most credentials this server remembers as verified.
const PROVEN_MAX: usize = 10_000;

type Key = (Rule, String);

/// This server's side of the rate limits. Postgres keeps the counts every server shares;
/// this only remembers refusals until they lapse, so a refused client costs no query, and
/// lets one query per client and rule run at a time, so a burst from one address waits
/// here and not on one row's lock with a connection each.
#[derive(Debug, Default)]
pub(crate) struct Limiter {
    config: LimitsConfig,
    pub(crate) permits: Permits,
    /// When each refusal lapses. Only refusals: a hit is never allowed from here.
    denied: Mutex<HashMap<Key, Instant>>,
    /// One per key with a check under way; gone when the last of them finishes.
    gates: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
    /// When it last warned the counts were out of reach.
    warned: Mutex<Option<Instant>>,
    /// When it last warned of the proxy trap, per client.
    proxy_warned: Mutex<HashMap<String, Instant>>,
    /// The reserve slots held, per client; gone at none.
    reserved: Mutex<HashMap<String, usize>>,
    /// The hashes of credentials verified on this server, each with the tick of its last
    /// verification; at most `PROVEN_MAX`. A hint for admission only, never an answer.
    proven: Mutex<Proven>,
    #[cfg(test)]
    hits_now: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    hits_most: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    hits_total: std::sync::atomic::AtomicUsize,
}

impl Limiter {
    pub(crate) fn new(config: LimitsConfig) -> Self {
        Self {
            permits: Permits::new(&config),
            config,
            ..Self::default()
        }
    }

    fn rate(&self, rule: Rule) -> Option<Rate> {
        match rule {
            Rule::AnonymousWrites => self.config.anonymous_writes,
            Rule::CredentialFailures => self.config.credential_failures,
        }
    }

    /// How old a count may get before the sweep takes it: twice the longest window, so
    /// the window before the current one is always there, and never under 2 minutes.
    pub(crate) fn sweep_after(&self) -> Duration {
        [Rule::AnonymousWrites, Rule::CredentialFailures]
            .into_iter()
            .filter_map(|r| self.rate(r))
            .map(|r| r.window * 2)
            .fold(Duration::from_secs(120), Duration::max)
    }

    /// Counts a hit for `client` under `rule`, or says why not, within
    /// `LimitsConfig::check_bound` in all. The bound running out is `Busy`, whether waiting in line or on the query;
    /// only an error, the database's or the pool's, is `Unavailable`.
    pub(crate) async fn check(&self, pool: &PgPool, rule: Rule, client: &str) -> Verdict {
        let Some(rate) = self.rate(rule) else {
            return Verdict::Allowed;
        };
        let key = (rule, client.to_owned());
        if let Some(refused) = self.refused(&key) {
            return refused;
        }
        // One deadline for the wait in line and the query together: behind a starved
        // pool, each waiter would otherwise wait out the pool's whole timeout in turn.
        // Cut short, the gate goes with the dropped future; a hit already sent may count.
        let checked = tokio::time::timeout(self.config.check_bound, async {
            let gate = self.gate(&key);
            let _held = gate.mutex.lock().await;
            // Whoever held the gate may have just been refused.
            if let Some(refused) = self.refused(&key) {
                return Ok::<_, tachyon_db::DbError>(refused);
            }
            #[cfg(test)]
            let _counted = self.count_hit();
            // A limit past i32::MAX can never be reached; clamping it changes nothing.
            let limit = i32::try_from(rate.limit).unwrap_or(i32::MAX);
            let h = rates::hit(pool, rule.name(), client, rate.window, limit).await?;
            if h.allowed {
                return Ok(Verdict::Allowed);
            }
            let retry_after = retry_after(&h, &rate);
            self.deny(
                key.clone(),
                Instant::now() + Duration::from_secs(retry_after),
            );
            Ok(Verdict::Refused { retry_after })
        })
        .await;
        let error = match checked {
            Ok(Ok(verdict)) => return verdict,
            Ok(Err(error)) => error,
            Err(_) => return Verdict::Busy,
        };
        let now = Instant::now();
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.is_none_or(|at| now >= at + WARN_EVERY) {
            *warned = Some(now);
            tracing::warn!(%error, "couldn't reach the rate counts");
        }
        Verdict::Unavailable
    }

    /// The seconds left on a live refusal of `client` under `rule`, from the cache alone.
    fn cached(&self, rule: Rule, client: &str) -> Option<u64> {
        match self.refused(&(rule, client.to_owned()))? {
            Verdict::Refused { retry_after } => Some(retry_after),
            _ => None,
        }
    }

    /// Whether a credential with this hash has verified on this server.
    fn is_proven(&self, hash: &[u8; 32]) -> bool {
        let proven = self.proven.lock().unwrap_or_else(PoisonError::into_inner);
        proven.ticks.contains_key(hash)
    }

    /// Remembers that a credential with this hash just verified. When full, a new hash
    /// takes the place of the one verified longest ago.
    pub(crate) fn prove(&self, hash: [u8; 32]) {
        let mut proven = self.proven.lock().unwrap_or_else(PoisonError::into_inner);
        proven.tick += 1;
        let tick = proven.tick;
        if proven.ticks.len() >= PROVEN_MAX && !proven.ticks.contains_key(&hash) {
            let oldest = proven
                .ticks
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(h, _)| *h);
            if let Some(oldest) = oldest {
                proven.ticks.remove(&oldest);
            }
        }
        proven.ticks.insert(hash, tick);
    }

    /// Forgets a credential that no longer verifies.
    pub(crate) fn forget(&self, hash: &[u8; 32]) {
        let mut proven = self.proven.lock().unwrap_or_else(PoisonError::into_inner);
        proven.ticks.remove(hash);
    }

    /// Warns of the proxy trap for `client`, at most once an hour each. Past `DENIED_MAX`
    /// clients warned of this hour, the rest go unwarned until some lapse.
    fn warn_proxy(&self, client: &str) {
        let now = Instant::now();
        let mut warned = self
            .proxy_warned
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let fresh = |at: &Instant| now < *at + PROXY_WARN_EVERY;
        if warned.get(client).is_some_and(fresh) {
            return;
        }
        if warned.len() >= DENIED_MAX {
            warned.retain(|_, at| fresh(at));
            if warned.len() >= DENIED_MAX {
                return;
            }
        }
        warned.insert(client.to_owned(), now);
        drop(warned);
        tracing::warn!(
            client,
            "a proxy is forwarding client addresses but isn't in trusted_proxies, so every visitor may share one limit"
        );
    }

    /// A live refusal for `key`, with the whole seconds left on it. A lapsed one is dropped.
    fn refused(&self, key: &Key) -> Option<Verdict> {
        let mut denied = self.denied.lock().unwrap_or_else(PoisonError::into_inner);
        let until = *denied.get(key)?;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            denied.remove(key);
            return None;
        }
        let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        Some(Verdict::Refused { retry_after: secs })
    }

    /// Remembers that `key` is refused until `until`. When full, lapsed refusals go
    /// first, then the one that lapses soonest, found in the same pass.
    fn deny(&self, key: Key, until: Instant) {
        let mut denied = self.denied.lock().unwrap_or_else(PoisonError::into_inner);
        if denied.len() >= DENIED_MAX && !denied.contains_key(&key) {
            let now = Instant::now();
            let mut soonest: Option<(Key, Instant)> = None;
            denied.retain(|k, t| {
                if *t <= now {
                    return false;
                }
                if soonest.as_ref().is_none_or(|(_, s)| *t < *s) {
                    soonest = Some((k.clone(), *t));
                }
                true
            });
            if denied.len() >= DENIED_MAX
                && let Some((soonest, _)) = soonest
            {
                denied.remove(&soonest);
            }
        }
        denied.insert(key, until);
    }

    fn gate(&self, key: &Key) -> Gate<'_> {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let mutex = gates.entry(key.clone()).or_default().clone();
        Gate {
            gates: &self.gates,
            key: key.clone(),
            mutex,
        }
    }

    #[cfg(test)]
    fn count_hit(&self) -> impl Drop + '_ {
        use std::sync::atomic::Ordering::SeqCst;
        struct Counted<'a>(&'a Limiter);
        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                self.0.hits_now.fetch_sub(1, SeqCst);
            }
        }
        self.hits_total.fetch_add(1, SeqCst);
        let now = self.hits_now.fetch_add(1, SeqCst) + 1;
        self.hits_most.fetch_max(now, SeqCst);
        Counted(self)
    }
}

/// The proven set's entries and its clock, which ticks once per verification.
#[derive(Debug, Default)]
struct Proven {
    ticks: HashMap<[u8; 32], u64>,
    tick: u64,
}

/// A client's hold on a reserve slot, given back when dropped: done, failed, panicked or
/// cancelled alike.
struct ReserveTurn {
    limits: Arc<Limiter>,
    client: String,
}

impl Drop for ReserveTurn {
    fn drop(&mut self) {
        let mut reserved = self
            .limits
            .reserved
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = reserved.get_mut(&self.client) {
            *n -= 1;
            if *n == 0 {
                reserved.remove(&self.client);
            }
        }
    }
}

/// What an unproven credential holds while it's looked up, and while a failed one is
/// counted and answered: a slot of the anonymous share, or of the reserve with its client's
/// turn. Both go back when it's dropped.
pub(crate) struct Admitted {
    _slot: OwnedSemaphorePermit,
    _turn: Option<ReserveTurn>,
}

/// What `before_lookup` decided.
pub(crate) enum Lookup {
    /// Look it up, holding this (nothing when the credential is proven, or the anonymous
    /// cap is off).
    Go(Option<Admitted>),
    /// Answered from memory, with no slot and no query.
    Answered(Response),
}

/// On a request that carries a credential, before `resolve` looks it up [S7 amendment]. A
/// credential that has verified here (`hash` in the proven set) needs nothing. Anything else
/// is no one until it verifies: it takes a slot of the anonymous share, else one of the
/// reserve while its client holds fewer than `RESERVE_PER_CLIENT`, else 503 from memory.
/// `hash` is `None` for a value that can't be a credential, which is never proven.
pub(crate) fn before_lookup(state: &AppState, parts: &Parts, hash: Option<&[u8; 32]>) -> Lookup {
    let limits = &state.limits;
    let (Some(anonymous), Some(reserve)) = (&limits.permits.anonymous, &limits.permits.reserve)
    else {
        return Lookup::Go(None);
    };
    if hash.is_some_and(|h| limits.is_proven(h)) {
        return Lookup::Go(None);
    }
    if let Ok(slot) = anonymous.clone().try_acquire_owned() {
        return Lookup::Go(Some(Admitted {
            _slot: slot,
            _turn: None,
        }));
    }
    let client = Client::of(parts, state).key;
    let slot = {
        let mut reserved = limits
            .reserved
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let n = reserved.get(&client).copied().unwrap_or(0);
        let slot = (n < RESERVE_PER_CLIENT)
            .then(|| reserve.clone().try_acquire_owned().ok())
            .flatten();
        if slot.is_some() {
            reserved.insert(client.clone(), n + 1);
        }
        slot
    };
    // Decided under the lock, answered outside it.
    match slot {
        Some(slot) => Lookup::Go(Some(Admitted {
            _slot: slot,
            _turn: Some(ReserveTurn {
                limits: Arc::clone(limits),
                client,
            }),
        })),
        None => Lookup::Answered(busy()),
    }
}

/// A key's place in line. Dropped, waiting or done, it takes the key's gate away with it
/// when nobody else holds or waits on it.
struct Gate<'a> {
    gates: &'a Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
    key: Key,
    mutex: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        // Clones are only taken under this lock: two means the map's and this one.
        if Arc::strong_count(&self.mutex) == 2 {
            gates.remove(&self.key);
        }
    }
}

/// Who a request is counted against, and whether it springs the proxy trap: it came from a
/// peer outside `trusted_proxies` that sent the configured `client_ip_header` [M10].
struct Counted {
    key: String,
    untrusted_forwarder: bool,
}

impl Counted {
    fn of(state: &AppState, parts: &Parts) -> Self {
        let client = Client::of(parts, state);
        let header = state.auth.config.client_ip_header.name();
        Self {
            untrusted_forwarder: !client.peer_trusted && parts.headers.contains_key(header),
            key: client.key,
        }
    }

    /// The 429 for a refusal, warning of the proxy trap when this request springs it.
    fn refused(&self, state: &AppState, retry_after: u64) -> Response {
        if self.untrusted_forwarder {
            state.limits.warn_proxy(&self.key);
        }
        ApiError::TooManyRequests {
            detail: "Too many requests from your network. Try again later.".into(),
            retry_after,
        }
        .coded("rate_limited")
        .into_response()
    }

    /// Counts a failed credential: `failed` when allowed, a 429 when over the limit, and
    /// 503 when the counts can't be reached, since the request had failed anyway [M4].
    async fn failed(&self, state: &AppState, failed: Response) -> Response {
        match state
            .limits
            .check(&state.pool, Rule::CredentialFailures, &self.key)
            .await
        {
            Verdict::Allowed => failed,
            Verdict::Refused { retry_after } => self.refused(state, retry_after),
            Verdict::Unavailable | Verdict::Busy => ApiError::Busy {
                detail: "the server is busy; try again in a moment".into(),
                retry_after: 1,
            }
            .into_response(),
        }
    }
}

/// The slots for requests in flight, one semaphore per cap; `None` when the cap is 0.
#[derive(Debug, Default)]
pub(crate) struct Permits {
    pub(crate) all: Option<Arc<Semaphore>>,
    pub(crate) anonymous: Option<Arc<Semaphore>>,
    /// For credentials not yet verified when `anonymous` is full: `reserve_size`. `None`
    /// when `anonymous` is off, and then there's no admission step at all.
    pub(crate) reserve: Option<Arc<Semaphore>>,
}

/// The reserve's size: half of what the anonymous share leaves of `max`, at least 1 while it
/// leaves any, so anonymous plus reserve stays under `max` and verified callers keep the rest.
/// `None` with the anonymous cap off.
fn reserve_size(max: usize, anonymous: usize) -> Option<usize> {
    match (max, anonymous) {
        (_, 0) => None,
        (0, _) => Some(RESERVE_UNCAPPED),
        _ if max <= anonymous => Some(0),
        _ => Some(((max - anonymous) / 2).max(1)),
    }
}

impl Permits {
    fn new(config: &LimitsConfig) -> Self {
        let cap = |n: usize| (n > 0).then(|| Arc::new(Semaphore::new(n)));
        Self {
            all: cap(config.max_in_flight),
            anonymous: cap(config.anonymous_in_flight),
            reserve: reserve_size(config.max_in_flight, config.anonymous_in_flight)
                .map(|n| Arc::new(Semaphore::new(n))),
        }
    }
}

/// A slot from `sem`, if it's on. Never queues: a flood waiting in line would hold its
/// memory and sockets all the same.
fn take(sem: Option<&Arc<Semaphore>>) -> Result<Option<OwnedSemaphorePermit>, TryAcquireError> {
    sem.map(|sem| sem.clone().try_acquire_owned()).transpose()
}

/// The answer when a cap is full.
fn busy() -> Response {
    ApiError::Busy {
        detail: "The server is busy.".into(),
        retry_after: 1,
    }
    .into_response()
}

/// `response`, holding `permit` until its body has been sent or dropped.
pub(crate) fn held<P: Send + Unpin + 'static>(response: Response, permit: Option<P>) -> Response {
    match permit {
        Some(permit) => response.map(|inner| {
            Body::new(HeldBody {
                inner,
                permit: Some(permit),
            })
        }),
        None => response,
    }
}

/// Middleware, the outer cap: every request but the health checks takes a slot of
/// `max_in_flight` and keeps it until its response body is done (P1).
pub(crate) async fn in_flight(
    State(all): State<Option<Arc<Semaphore>>>,
    req: Request,
    next: Next,
) -> Response {
    if matches!(req.uri().path(), "/healthz" | "/readyz") {
        return next.run(req).await;
    }
    match take(all.as_ref()) {
        Ok(permit) => held(next.run(req).await, permit),
        Err(_) => busy(),
    }
}

/// Middleware for what `resolve` never sees, the admin's files and the 404 for no route: no
/// caller is known there, so each takes a slot of `anonymous_in_flight` until its body ends,
/// as `guard` gives anyone not signed in. Probes never come through here.
pub(crate) async fn unresolved(
    State(anonymous): State<Option<Arc<Semaphore>>>,
    req: Request,
    next: Next,
) -> Response {
    match take(anonymous.as_ref()) {
        Ok(permit) => held(next.run(req).await, permit),
        Err(_) => busy(),
    }
}

/// A response body that holds its request's slots until it ends, fails or is dropped
/// [M12]: a streamed download keeps its slot for as long as it streams.
pub(crate) struct HeldBody<B, P> {
    inner: B,
    permit: Option<P>,
}

impl<B: HttpBody + Unpin, P: Unpin> HttpBody for HeldBody<B, P> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(polled, Poll::Ready(None | Some(Err(_)))) {
            self.permit = None;
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// Middleware, directly inside `principal::resolve`. For a caller who isn't signed in: a
/// refusal still live in the deny cache first, so the client hears its real wait; then
/// `anonymous_in_flight`; then the count of an anonymous write, before the body is read, or
/// of a failed setup (`setup_done`, or a wrong `setup_token`), on the way out.
pub(crate) async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    // Signed-in callers are never counted per address.
    let anonymous = matches!(
        req.extensions().get::<Principal>(),
        None | Some(Principal::Anonymous)
    );
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned());
    let method = req.method();
    let setup = anonymous && *method == Method::POST && route.as_deref() == Some("/api/setup");
    let write = anonymous
        && matches!(
            *method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
        && req.uri().path().starts_with("/api/")
        && !req
            .extensions()
            .get::<RouteInfo>()
            .is_some_and(|r| r.limit == LimitRule::Exempt);
    // Probes are anonymous; a full cap mustn't fail them (P1).
    let probe = matches!(req.uri().path(), "/healthz" | "/readyz");
    let (parts, body) = req.into_parts();
    let counted = (setup || write).then(|| Counted::of(&state, &parts));
    let req = Request::from_parts(parts, body);
    if let Some(counted) = &counted {
        let rule = if write {
            Rule::AnonymousWrites
        } else {
            Rule::CredentialFailures
        };
        if let Some(retry_after) = state.limits.cached(rule, &counted.key) {
            return counted.refused(&state, retry_after);
        }
    }
    let anonymous_cap = state.limits.permits.anonymous.as_ref();
    let permit = match take(anonymous_cap.filter(|_| anonymous && !probe)) {
        Ok(permit) => permit,
        Err(_) => return busy(),
    };
    let response = match counted {
        None => next.run(req).await,
        Some(counted) => count(&state, write, &counted, req, next).await,
    };
    held(response, permit)
}

/// `guard`'s count of an anonymous write (`write`) or setup, past the deny cache.
async fn count(
    state: &AppState,
    write: bool,
    counted: &Counted,
    req: Request,
    next: Next,
) -> Response {
    if write {
        // Fails open only when the counts are unreachable: `check` warns, at most once a
        // minute [M4]. No answer in time, queued or mid-query, is refused.
        return match state
            .limits
            .check(&state.pool, Rule::AnonymousWrites, &counted.key)
            .await
        {
            Verdict::Refused { retry_after } => counted.refused(state, retry_after),
            Verdict::Busy => counted.refused(state, 1),
            Verdict::Allowed | Verdict::Unavailable => next.run(req).await,
        };
    }
    let response = next.run(req).await;
    let code = response.extensions().get::<ProblemCode>().map(|c| c.0);
    // A wrong token is a guess, as a wrong password is; a 422 is the caller's typo.
    if !matches!(code, Some("setup_done" | "setup_token")) {
        return response;
    }
    counted.failed(state, response).await
}

/// Counts a credential `resolve` refused with `e`, a 401, and answers for it.
pub(crate) async fn credential_failed(state: &AppState, parts: &Parts, e: ApiError) -> Response {
    Counted::of(state, parts)
        .failed(state, e.into_response())
        .await
}

/// Every `every`, deletes the rate counts older than `older_than`
/// (`Limiter::sweep_after`), until the pool closes.
pub(crate) async fn keep_sweeping(pool: PgPool, every: Duration, older_than: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = pool.close_event() => return,
        }
        if let Err(error) = rates::sweep(&pool, older_than).await {
            tracing::warn!(%error, "couldn't sweep old rate counts");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(previous: i32, current: i32, elapsed: f64) -> Hit {
        Hit {
            allowed: false,
            current,
            previous,
            elapsed,
        }
    }

    #[test]
    fn rates_parse_minutes_hours_and_off() {
        assert_eq!(
            parse_rate("20/min").unwrap(),
            Some(Rate {
                limit: 20,
                window: Duration::from_secs(60)
            })
        );
        assert_eq!(
            parse_rate("5/hour").unwrap(),
            Some(Rate {
                limit: 5,
                window: Duration::from_secs(3_600)
            })
        );
        assert_eq!(parse_rate("off").unwrap(), None);
        assert_eq!(
            parse_rate("2147483647/min").unwrap().unwrap().limit,
            2_147_483_647
        );
        for bad in [
            "0/min",
            "-1/min",
            "x/min",
            "20",
            "20/day",
            "/min",
            "",
            "20/minute",
            "+5/min",
            "20 / min",
            " 20/min",
            "20/min ",
            "2147483648/min",
            "4294967296/min",
        ] {
            let err = parse_rate(bad).unwrap_err();
            assert!(err.contains("N/min or N/hour"), "{bad}: {err}");
        }
    }

    #[test]
    fn per_second_rates_are_refused() {
        let err = parse_rate("10/sec").unwrap_err();
        assert_eq!(
            err,
            "`10/sec` isn't a rate; use N/min or N/hour with N at least 1, or off"
        );
        assert!(parse_rate("10/s").is_err());
    }

    #[test]
    fn retry_after_is_never_longer_than_the_window() {
        let rate = Rate {
            limit: 3,
            window: Duration::from_secs(60),
        };
        for h in [
            hit(0, 1_000, 0.0),
            hit(1_000_000, 1_000_000, 0.0),
            hit(i32::MAX, i32::MAX, 0.5),
            hit(3, 3, 0.999),
            hit(0, 0, 0.0),
        ] {
            let s = retry_after(&h, &rate);
            assert!((1..=60).contains(&s), "{h:?}: {s}");
        }
    }

    /// The sliding count `secs` after `h`, rolling into the next window if it ends.
    fn count_after(h: &Hit, rate: &Rate, secs: u64) -> f64 {
        let e = h.elapsed + secs as f64 / rate.window.as_secs_f64();
        if e < 1.0 {
            f64::from(h.previous) * (1.0 - e) + f64::from(h.current)
        } else {
            f64::from(h.current) * (2.0 - e).max(0.0)
        }
    }

    #[test]
    fn retry_after_reaches_under_the_limit() {
        for (limit, window) in [(3, 60), (20, 60), (30, 60), (5, 3_600), (1, 60)] {
            let rate = Rate {
                limit,
                window: Duration::from_secs(window),
            };
            let limit = f64::from(limit);
            for previous in 0..=40 {
                for current in 0..=40 {
                    for tenth in 0..10 {
                        let h = hit(previous, current, f64::from(tenth) / 10.0);
                        let s = retry_after(&h, &rate);
                        assert!((1..=window).contains(&s), "{h:?}: {s}");
                        if s < window {
                            // Waiting that long lets the next hit in...
                            let after = count_after(&h, &rate, s);
                            assert!(after + 1.0 <= limit + 1e-9, "{h:?} {limit}: {s}s, {after}");
                            // ...and a second less, unless already 1, wouldn't have, give or
                            // take rounding, where a second late is the safe side.
                            if s > 1 {
                                let sooner = count_after(&h, &rate, s - 1);
                                assert!(
                                    sooner + 1.0 > limit - 1e-9,
                                    "{h:?} {limit}: {s}s, {sooner}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn limiter(limit: u32) -> Limiter {
        bounded(limit, Duration::from_secs(1))
    }

    /// `limiter`, with the checks bounded at `check_bound` rather than the binary's second,
    /// for a test about something else that a slow machine mustn't fail.
    fn bounded(limit: u32, check_bound: Duration) -> Limiter {
        Limiter::new(LimitsConfig {
            // An hour, so no test straddles a window's end.
            anonymous_writes: Some(Rate {
                limit,
                window: Duration::from_secs(3_600),
            }),
            check_bound,
            ..LimitsConfig::default()
        })
    }

    async fn small_pool(pool: &PgPool, size: u32, wait: Duration) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(size)
            .acquire_timeout(wait)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_cached_refusal_needs_no_database(pool: PgPool) {
        let limits = limiter(2);
        let rule = Rule::AnonymousWrites;
        for _ in 0..2 {
            assert_eq!(limits.check(&pool, rule, "1.2.3.4").await, Verdict::Allowed);
        }
        let Verdict::Refused { retry_after } = limits.check(&pool, rule, "1.2.3.4").await else {
            panic!("the third hit wasn't refused");
        };
        // A pool whose only connection is taken: a query would wait the full minute.
        let held = small_pool(&pool, 1, Duration::from_secs(60)).await;
        let _conn = held.acquire().await.unwrap();
        let again = tokio::time::timeout(
            Duration::from_secs(10),
            limits.check(&held, rule, "1.2.3.4"),
        )
        .await
        .expect("the cached refusal waited on the database");
        let Verdict::Refused { retry_after: left } = again else {
            panic!("{again:?}");
        };
        assert!((1..=retry_after).contains(&left), "{left} of {retry_after}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_cache_never_allows_what_postgres_refused(pool: PgPool) {
        // Two servers on one database.
        let (a, b) = (limiter(3), limiter(3));
        let rule = Rule::AnonymousWrites;
        for _ in 0..3 {
            assert_eq!(a.check(&pool, rule, "5.6.7.8").await, Verdict::Allowed);
        }
        // b has refused nobody, so it asks Postgres, which says no.
        assert!(matches!(
            b.check(&pool, rule, "5.6.7.8").await,
            Verdict::Refused { .. }
        ));
        assert!(matches!(
            a.check(&pool, rule, "5.6.7.8").await,
            Verdict::Refused { .. }
        ));
        assert!(matches!(
            b.check(&pool, rule, "5.6.7.8").await,
            Verdict::Refused { .. }
        ));
        let hits: i32 = sqlx::query_scalar("SELECT sum(hits)::int FROM rate_counts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hits, 3);
        // Another client is its own count.
        assert_eq!(b.check(&pool, rule, "9.9.9.9").await, Verdict::Allowed);
    }

    #[test]
    fn the_sweep_keeps_twice_the_longest_window() {
        let hourly = Some(Rate {
            limit: 5,
            window: Duration::from_secs(3_600),
        });
        let config = |anonymous_writes, credential_failures| LimitsConfig {
            anonymous_writes,
            credential_failures,
            ..LimitsConfig::default()
        };
        let after = |c| Limiter::new(c).sweep_after().as_secs();
        assert_eq!(after(LimitsConfig::default()), 120);
        assert_eq!(after(config(None, None)), 120);
        assert_eq!(after(config(None, hourly)), 7_200);
        assert_eq!(
            after(config(LimitsConfig::default().anonymous_writes, hourly)),
            7_200
        );
    }

    #[test]
    fn the_cache_evicts_at_ten_thousand() {
        let limits = Limiter::default();
        let now = Instant::now();
        let key = |i: usize| {
            (
                Rule::AnonymousWrites,
                format!("10.0.{}.{}", i / 256, i % 256),
            )
        };
        // Key 0 lapses soonest; every other one later.
        for i in 0..DENIED_MAX {
            limits.deny(key(i), now + Duration::from_secs(60 + i as u64));
        }
        limits.deny(key(DENIED_MAX), now + Duration::from_secs(30));
        let denied = limits.denied.lock().unwrap();
        assert_eq!(denied.len(), DENIED_MAX);
        assert!(!denied.contains_key(&key(0)));
        assert!(denied.contains_key(&key(1)));
        assert!(denied.contains_key(&key(DENIED_MAX)));
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn one_key_asks_postgres_once_at_a_time(pool: PgPool) {
        use std::sync::atomic::Ordering::SeqCst;
        let small = small_pool(&pool, 10, Duration::from_secs(30)).await;
        // Enough room that every check reaches Postgres. A hundred checks at once take more
        // than the binary's second on a busy machine, and this is about how many reach it.
        let limits = Arc::new(bounded(1_000, Duration::from_secs(30)));
        let checks: Vec<_> = (0..100)
            .map(|_| {
                let (limits, small) = (limits.clone(), small.clone());
                tokio::spawn(
                    async move { limits.check(&small, Rule::AnonymousWrites, "1.1.1.1").await },
                )
            })
            .collect();
        for check in checks {
            assert_eq!(check.await.unwrap(), Verdict::Allowed);
        }
        assert_eq!(limits.hits_most.load(SeqCst), 1);
        assert_eq!(limits.hits_now.load(SeqCst), 0);
        assert!(limits.gates.lock().unwrap().is_empty(), "a gate was left");
        let hits: i32 = sqlx::query_scalar("SELECT hits FROM rate_counts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hits, 100);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_starved_pool_is_unavailable(pool: PgPool) {
        // A 200 ms wait for a connection, so the pool gives up before the check's bound.
        // Connecting can take longer than that on a busy machine, so the one held is
        // tried for until it's made.
        let held = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy_with(pool.connect_options().as_ref().clone());
        let mut tries = 0;
        let _conn = loop {
            match held.acquire().await {
                Ok(conn) => break conn,
                Err(_) if tries < 50 => tries += 1,
                Err(e) => panic!("{e}"),
            }
        };
        let limits = limiter(5);
        assert_eq!(
            limits.check(&held, Rule::AnonymousWrites, "2.2.2.2").await,
            Verdict::Unavailable
        );
        assert!(limits.gates.lock().unwrap().is_empty(), "a gate was left");
    }

    /// Waits, a bounded while, until `done` holds.
    async fn until(mut done: impl FnMut() -> bool) {
        for _ in 0..2_000 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("gave up waiting");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_queued_waiter_on_a_starved_pool_gives_up_in_time(pool: PgPool) {
        use std::sync::atomic::Ordering::SeqCst;
        // A query here would wait a minute for a connection.
        let held = small_pool(&pool, 1, Duration::from_secs(60)).await;
        let _conn = held.acquire().await.unwrap();
        let limits = Arc::new(limiter(5));
        let check = |limits: Arc<Limiter>, held: PgPool| {
            tokio::spawn(async move {
                let start = Instant::now();
                let verdict = limits.check(&held, Rule::AnonymousWrites, "3.3.3.3").await;
                (verdict, start.elapsed())
            })
        };
        let first = check(limits.clone(), held.clone());
        until(|| limits.hits_now.load(SeqCst) == 1).await;
        // Queued behind the first, which is stuck on the pool.
        let second = check(limits.clone(), held.clone());
        for (verdict, took) in [first.await.unwrap(), second.await.unwrap()] {
            assert_eq!(verdict, Verdict::Busy);
            assert!(
                took < limits.config.check_bound + Duration::from_secs(2),
                "{took:?}"
            );
        }
        assert!(limits.gates.lock().unwrap().is_empty(), "a gate was left");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_stuck_holder_and_its_waiters_are_all_busy(pool: PgPool) {
        use std::sync::atomic::Ordering::SeqCst;
        // The holder's query waits a minute for a connection, past the bound.
        let held = small_pool(&pool, 1, Duration::from_secs(60)).await;
        let _conn = held.acquire().await.unwrap();
        let limits = Arc::new(limiter(5));
        let check = |limits: Arc<Limiter>, held: PgPool| {
            tokio::spawn(async move { limits.check(&held, Rule::AnonymousWrites, "5.5.5.5").await })
        };
        let holder = check(limits.clone(), held.clone());
        until(|| limits.hits_now.load(SeqCst) == 1).await;
        let waiters: Vec<_> = (0..5)
            .map(|_| check(limits.clone(), held.clone()))
            .collect();
        // A hang isn't an outage: the holder too is refused, never let through.
        assert_eq!(holder.await.unwrap(), Verdict::Busy);
        // Each gets the gate in turn once the one before gives up, still too late.
        for waiter in waiters {
            assert_eq!(waiter.await.unwrap(), Verdict::Busy);
        }
        assert!(limits.gates.lock().unwrap().is_empty(), "a gate was left");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn waiters_behind_a_refusal_take_it_from_the_cache(pool: PgPool) {
        use std::sync::atomic::Ordering::SeqCst;
        let limits = Arc::new(limiter(1));
        let key = (Rule::AnonymousWrites, "4.4.4.4".to_owned());
        // Stand in for a holder mid-query.
        let gate = limits.gate(&key);
        let holding = gate.mutex.lock().await;
        let waiters: Vec<_> = (0..20)
            .map(|_| {
                let (limits, pool) = (limits.clone(), pool.clone());
                tokio::spawn(
                    async move { limits.check(&pool, Rule::AnonymousWrites, "4.4.4.4").await },
                )
            })
            .collect();
        // The map's, ours, and one per waiter.
        until(|| Arc::strong_count(&gate.mutex) == 22).await;
        // The holder's query comes back refused.
        limits.deny(key, Instant::now() + Duration::from_secs(60));
        drop(holding);
        drop(gate);
        for waiter in waiters {
            assert!(matches!(
                waiter.await.unwrap(),
                Verdict::Refused {
                    retry_after: 1..=60
                }
            ));
        }
        assert_eq!(limits.hits_total.load(SeqCst), 0, "a waiter asked Postgres");
        assert!(limits.gates.lock().unwrap().is_empty(), "a gate was left");
    }

    /// The deny cache at its edge, on a paused clock: a refusal answers from the cache to
    /// the last nanosecond, lapses at the instant it was given, and then Postgres decides,
    /// which still refuses: the lapse allows nothing by itself. Here, not in
    /// `tests/limits_bypass.rs`: the cache's clock and its query count are inside.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_refusal_lapses_at_its_edge_and_postgres_decides_after(pool: PgPool) {
        use std::sync::atomic::Ordering::SeqCst;
        let limits = limiter(1);
        let (rule, client) = (Rule::AnonymousWrites, "6.6.6.6");
        assert_eq!(limits.check(&pool, rule, client).await, Verdict::Allowed);
        assert!(matches!(
            limits.check(&pool, rule, client).await,
            Verdict::Refused { .. }
        ));
        let asked = limits.hits_total.load(SeqCst);
        let key = (rule, client.to_owned());
        tokio::time::pause();
        let until = limits.denied.lock().unwrap()[&key];
        let left = until.duration_since(Instant::now());
        assert!(left > Duration::from_millis(1), "{left:?}");
        tokio::time::advance(left - Duration::from_nanos(1)).await;
        assert_eq!(limits.cached(rule, client), Some(1));
        assert_eq!(
            limits.check(&pool, rule, client).await,
            Verdict::Refused { retry_after: 1 }
        );
        assert_eq!(
            limits.hits_total.load(SeqCst),
            asked,
            "the cache asked Postgres"
        );
        tokio::time::advance(Duration::from_nanos(1)).await;
        assert_eq!(Instant::now(), until);
        // The query needs the clock running, or the paused one jumps to the bound.
        tokio::time::resume();
        assert!(matches!(
            limits.check(&pool, rule, client).await,
            Verdict::Refused { .. }
        ));
        assert_eq!(
            limits.hits_total.load(SeqCst),
            asked + 1,
            "the lapse wasn't asked about"
        );
        assert!(limits.denied.lock().unwrap().contains_key(&key));
        let hits: i32 = sqlx::query_scalar("SELECT hits FROM rate_counts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hits, 1);
    }

    /// Here, not in `tests/in_flight.rs`: no route there panics.
    #[tokio::test]
    async fn a_slot_comes_back_after_a_panic() {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let routes = axum::Router::new()
            .route(
                "/panic",
                axum::routing::get(|| async {
                    if true {
                        panic!("boom");
                    }
                    "unreachable"
                }),
            )
            .route("/ok", axum::routing::get(|| async { "ok" }));
        let limits = crate::TimeLimits {
            normal: Duration::from_secs(30),
            uploads: Duration::from_secs(30),
        };
        let all = Arc::new(Semaphore::new(1));
        let app = crate::layers(routes, limits, false, None, Some(all.clone()), None);
        let get = |uri| {
            let app = app.clone();
            async move {
                let req = Request::get(uri).body(Body::empty()).unwrap();
                let res = app.oneshot(req).await.unwrap();
                let status = res.status();
                res.into_body().collect().await.unwrap();
                status
            }
        };
        assert_eq!(get("/panic").await, 500);
        assert_eq!(all.available_permits(), 1);
        assert_eq!(get("/ok").await, 200);
    }

    /// Here, not in `tests/in_flight.rs`: no probe route there sits behind `guard`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn probes_pass_a_full_anonymous_cap(pool: PgPool) {
        use tokio::sync::Notify;
        use tower::ServiceExt;
        let temp = tempfile::tempdir().unwrap();
        let state = app_state(
            &pool,
            &temp,
            LimitsConfig {
                anonymous_in_flight: 1,
                ..LimitsConfig::default()
            },
        )
        .await;
        let (reached, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let held = {
            let (reached, go) = (reached.clone(), go.clone());
            move || async move {
                reached.notify_one();
                go.notified().await;
                "done"
            }
        };
        let ok = || async { "ok" };
        // No `resolve`, so every caller is anonymous.
        let app = axum::Router::new()
            .route("/held", axum::routing::get(held))
            .route("/healthz", axum::routing::get(ok))
            .route("/readyz", axum::routing::get(ok))
            .route("/other", axum::routing::get(ok))
            .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
            .with_state(state);
        let status = |uri: &'static str| {
            let app = app.clone();
            async move {
                let req = Request::get(uri).body(Body::empty()).unwrap();
                app.oneshot(req).await.unwrap().status()
            }
        };
        let holding = tokio::spawn(status("/held"));
        tokio::time::timeout(Duration::from_secs(30), reached.notified())
            .await
            .expect("the held request never arrived");
        assert_eq!(status("/other").await, 503);
        assert_eq!(status("/healthz").await, 200);
        assert_eq!(status("/readyz").await, 200);
        go.notify_one();
        assert_eq!(holding.await.unwrap(), 200);
    }

    /// An `AppState` on `pool` with `config`'s limits, its spool in `temp`.
    async fn app_state(pool: &PgPool, temp: &tempfile::TempDir, config: LimitsConfig) -> AppState {
        AppState {
            limits: Arc::new(Limiter::new(config)),
            pool: pool.clone(),
            schemas: Arc::new(crate::Schemas::load(pool).await.unwrap()),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Arc::new(crate::UploadsConfig {
                temp_dir: temp.path().to_path_buf(),
                ..crate::UploadsConfig::default()
            }),
            fetch: tachyon_media::fetch::SafeFetch::new(Duration::from_secs(5)).unwrap(),
            live_preview: Default::default(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        }
    }

    #[test]
    fn proven_stays_under_ten_thousand_and_the_least_recent_goes_first() {
        let limits = Limiter::default();
        let hash = |i: usize| {
            let mut h = [0u8; 32];
            h[..8].copy_from_slice(&(i as u64).to_le_bytes());
            h
        };
        let len = |l: &Limiter| l.proven.lock().unwrap().ticks.len();
        for i in 0..PROVEN_MAX {
            limits.prove(hash(i));
        }
        // The first one keeps verifying, as a credential in use does; the rest never again.
        for i in PROVEN_MAX..3 * PROVEN_MAX {
            if i % (PROVEN_MAX / 2) == 0 {
                // Still there since its last verification, however many came in since.
                assert!(limits.is_proven(&hash(0)), "evicted by {i}");
                limits.prove(hash(0));
            }
            limits.prove(hash(i));
            assert!(len(&limits) <= PROVEN_MAX);
        }
        assert_eq!(len(&limits), PROVEN_MAX);
        assert!(limits.is_proven(&hash(0)), "bumped, kept");
        assert!(!limits.is_proven(&hash(1)), "never bumped, gone");
        assert!(
            limits.is_proven(&hash(3 * PROVEN_MAX - 1)),
            "the newest is kept"
        );
        // The lowest tick goes, and nothing else.
        let lowest = {
            let proven = limits.proven.lock().unwrap();
            let (h, _) = proven.ticks.iter().min_by_key(|(_, t)| **t).unwrap();
            *h
        };
        limits.prove(hash(3 * PROVEN_MAX));
        assert!(!limits.is_proven(&lowest));
        assert_eq!(len(&limits), PROVEN_MAX);
        assert!(limits.is_proven(&hash(0)));
        limits.forget(&hash(0));
        assert!(!limits.is_proven(&hash(0)));
    }

    #[test]
    fn the_reserve_follows_the_two_caps() {
        assert_eq!(reserve_size(512, 384), Some(64));
        assert_eq!(reserve_size(2, 1), Some(1));
        assert_eq!(reserve_size(3, 1), Some(1));
        assert_eq!(reserve_size(10, 10), Some(0));
        assert_eq!(reserve_size(0, 600), Some(64));
        assert_eq!(reserve_size(512, 0), None);
        assert_eq!(reserve_size(0, 0), None);
        let caps = Permits::new(&LimitsConfig::default());
        assert_eq!(caps.reserve.unwrap().available_permits(), 64);
    }

    /// The shapes of the flood tests in `tests/limits_bypass.rs`, with `before_lookup`
    /// called directly: once every slot is dropped, aborted or refused, no client has a
    /// reserve entry left.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_reserve_map_is_empty_when_nothing_is_held(pool: PgPool) {
        let temp = tempfile::tempdir().unwrap();
        let config = LimitsConfig {
            max_in_flight: 40,
            anonymous_in_flight: 4,
            ..LimitsConfig::default()
        };
        let state = app_state(&pool, &temp, config).await;
        let parts = |peer: [u8; 4]| {
            let addr = std::net::SocketAddr::from((peer, 40_000));
            let req = Request::get("/api/messages")
                .extension(axum::extract::ConnectInfo(addr))
                .body(())
                .unwrap();
            req.into_parts().0
        };
        let guess = crate::auth::token_hash("tcy_nope_0123456789abcdef");
        let flood = |peer: [u8; 4], n: usize| {
            let parts = parts(peer);
            let mut held = Vec::new();
            let mut busy = 0;
            for _ in 0..n {
                match before_lookup(&state, &parts, Some(&guess)) {
                    Lookup::Go(Some(admitted)) => held.push(admitted),
                    Lookup::Go(None) => panic!("a guess was proven"),
                    Lookup::Answered(res) => {
                        assert_eq!(res.status(), 503);
                        busy += 1;
                    }
                }
            }
            (held, busy)
        };
        let reserved = || state.limits.reserved.lock().unwrap().len();
        let a = [203, 0, 113, 1];
        for _ in 0..3 {
            let (held, busy) = flood(a, 30);
            assert_eq!((held.len(), busy), (12, 18));
            assert_eq!(reserved(), 1);
            drop(held);
            assert_eq!(reserved(), 0);
        }
        // Three others fill the reserve; the first is turned away at it.
        let mut all = Vec::new();
        for (n, expect) in [(2, 12), (3, 8), (4, 2)] {
            let (held, _) = flood([203, 0, 113, n], 30);
            assert_eq!(held.len(), expect, "address {n}");
            all.extend(held);
        }
        let (held, busy) = flood(a, 30);
        assert_eq!((held.len(), busy), (0, 30));
        assert_eq!(reserved(), 3);
        drop(all);
        assert_eq!(reserved(), 0);
        let (held, _) = flood(a, 30);
        assert_eq!(held.len(), 12);
        drop(held);
        assert_eq!(reserved(), 0);
        // A proven credential takes nothing.
        state.limits.prove(guess);
        assert!(matches!(
            before_lookup(&state, &parts(a), Some(&guess)),
            Lookup::Go(None)
        ));
    }
}
