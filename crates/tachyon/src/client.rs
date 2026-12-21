//! Shared by the client commands: commands that talk to a running server over HTTP with an API
//! key and never touch the database.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

pub use reqwest::Method;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, LOCATION, RETRY_AFTER};
use reqwest::{StatusCode, redirect};
use serde_json::Value;
use tachyon_core::net::is_public_addr;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::{Host, Url};

/// Flattened into every client command. The key has no flag: it comes from `TACHYON_API_KEY`
/// only, so it never shows in argv.
#[derive(clap::Args)]
pub struct ClientArgs {
    /// The server's address, such as https://cms.example.com.
    // Hidden: a password someone put in the address would otherwise print in help.
    #[arg(long, env = "TACHYON_SERVER", hide_env_values = true)]
    pub server: Option<String>,
}

/// A client command's exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Ok = 0,
    /// Some file failed; the rest went on.
    Failed = 1,
    /// The run stopped.
    Stopped = 2,
}

/// An error that stops the run: always exit 2.
#[derive(Debug)]
pub struct Fatal(pub String);

/// Checks a server address: an `http`/`https` origin plus an optional base path, returned ending
/// in `/`. `http` is only for a server on this machine, since the key rides on every request.
pub fn server_url(raw: &str) -> Result<Url, String> {
    const SCHEME: &str =
        "the server's address must start with https:// (or http:// for this machine)";
    // The error's text only, never the raw input, which may hold a password.
    let mut url = Url::parse(raw).map_err(|e| match e {
        url::ParseError::RelativeUrlWithoutBase => SCHEME.to_owned(),
        e => format!("that isn't a server address: {e}"),
    })?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        "http" => {
            return Err("use https:// for the server; http:// is only for this machine".into());
        }
        _ => return Err(SCHEME.into()),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("leave the user name and password out of the server's address".into());
    }
    if url.query().is_some() {
        return Err("leave the query (?…) out of the server's address".into());
    }
    if url.fragment().is_some() {
        return Err("leave the fragment (#…) out of the server's address".into());
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// Whether the parsed host is this machine: the domain `localhost` or a loopback IP literal.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Looks up the addresses a name points at; a fake in tests.
pub trait Resolver {
    fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = std::io::Result<Vec<SocketAddr>>> + Send;
}

/// The system's resolver.
pub struct SystemResolver;

impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    }
}

/// Where a download may follow a redirect to, and every address its connection is pinned to.
pub struct Target {
    pub url: Url,
    pub addrs: Vec<SocketAddr>,
}

/// Judges one `Location` a download was redirected to (D14). A loopback server may send it to a
/// loopback IP literal or `localhost`, `http` included, since that's the user's own machine;
/// every other target must be `https` and every address it is or resolves to must be public.
/// `localhost` and `*.localhost` (any case, trailing dot too) are never sent to `resolver`: from
/// any other server they're refused. No setting relaxes this.
pub async fn redirect_target(
    server: &Url,
    location: &str,
    resolver: &impl Resolver,
) -> Result<Target, String> {
    if location.len() > 2048 {
        return Err("its address is over 2048 bytes".into());
    }
    let url = Url::parse(location).map_err(|_| "it isn't an absolute address".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("its address carries a user name or password".into());
    }
    let port = url
        .port_or_known_default()
        .ok_or("its address has no port")?;
    let pin = |ip: IpAddr| SocketAddr::new(ip.to_canonical(), port);
    if is_loopback(server) && matches!(url.scheme(), "http" | "https") {
        let local = match url.host() {
            Some(Host::Domain("localhost")) => vec![
                pin(Ipv4Addr::LOCALHOST.into()),
                pin(Ipv6Addr::LOCALHOST.into()),
            ],
            Some(Host::Ipv4(ip)) => vec![pin(ip.into())],
            Some(Host::Ipv6(ip)) => vec![pin(ip.into())],
            _ => vec![],
        };
        if !local.is_empty() && local.iter().all(|a| a.ip().is_loopback()) {
            return Ok(Target { url, addrs: local });
        }
    }
    if url.scheme() != "https" {
        return Err("it isn't https".into());
    }
    let addrs: Vec<SocketAddr> = match url.host() {
        Some(Host::Ipv4(ip)) => vec![pin(ip.into())],
        Some(Host::Ipv6(ip)) => vec![pin(ip.into())],
        Some(Host::Domain(name)) if is_localhost(name) => {
            return Err("it points at this machine".into());
        }
        Some(Host::Domain(name)) => resolver
            .resolve(name, port)
            .await
            .map_err(|e| format!("its host didn't resolve: {e}"))?
            .into_iter()
            .map(|a| pin(a.ip()))
            .collect(),
        None => vec![],
    };
    if addrs.is_empty() {
        return Err("its host has no address".into());
    }
    if let Some(a) = addrs.iter().find(|a| !public_target(a.ip())) {
        return Err(format!("{} isn't a public address", a.ip()));
    }
    Ok(Target { url, addrs })
}

/// `localhost` or a name under it, which resolvers answer with this machine (RFC 6761).
fn is_localhost(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost")
}

/// D14's address rule, for a canonical address: IPv4 by the server's fetch rule plus 6to4
/// relays; NAT64 (`64:ff9b::/96`) by its IPv4, checked first as it lies outside the allow-list;
/// other IPv6 only inside global unicast, minus Teredo and special-purpose, documentation and
/// 6to4 space.
fn public_target(ip: IpAddr) -> bool {
    let v4 = |ip: Ipv4Addr| is_public_addr(ip.into()) && ip.octets()[..3] != [192, 88, 99];
    let v6 = u128::from(match ip {
        IpAddr::V4(ip) => return v4(ip),
        IpAddr::V6(ip) => ip,
    });
    let within = |net: u128, len: u32| v6 >> (128 - len) == net >> (128 - len);
    if within(0x0064_ff9b << 96, 96) {
        return v4(Ipv4Addr::from(v6 as u32));
    }
    within(0x2000 << 112, 3)
        && ![
            (0x2001 << 112, 23),
            (0x2001_0db8 << 96, 32),
            (0x2002 << 112, 16),
            (0x3fff << 112, 20),
        ]
        .iter()
        .any(|&(net, len)| within(net, len))
}

/// An API URL under the server's base path. `path` has no leading `/`, as in `api/access`.
/// Refuses anything that would land on another origin or outside the base path (checked after
/// `..`, `%2e%2e` and `\` are normalised), since the key goes wherever this points and the rest
/// of the origin may belong to something else.
pub fn api_url(base: &Url, path: &str) -> Result<Url, Fatal> {
    // An encoded `/` or `\`, or a `;` parameter, can climb past the base path behind a proxy
    // that decodes or strips them after this check (spec N1).
    let route = path
        .split('?')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let sneaky = route.contains("%2f") || route.contains("%5c") || route.contains(';');
    match base.join(path) {
        // `base.path()` always ends in `/`, so `/base/` can't match `/basement/`.
        Ok(url)
            if !sneaky && url.origin() == base.origin() && url.path().starts_with(base.path()) =>
        {
            Ok(url)
        }
        _ => Err(Fatal(format!(
            "`{path}` isn't a path on {}",
            server_name(base)
        ))),
    }
}

/// `s` as one segment of an API path: a collection, slug or id that can't name another
/// path (spec N1).
pub fn segment(s: &str) -> Result<&str, Fatal> {
    match matches!(s, "" | "." | "..") || s.contains(['/', '\\', ';', '%', '?', '#']) {
        // Raw: a client command escapes every line once, as it prints it.
        true => Err(Fatal(format!("`{s}` can't be part of a path"))),
        false => Ok(s),
    }
}

/// The server as messages name it: its address without the trailing `/`.
fn server_name(base: &Url) -> &str {
    base.as_str().trim_end_matches('/')
}

/// The checked server address and the API key, or what to set. The server is checked first.
pub fn key_and_server(args: &ClientArgs, key: Option<String>) -> Result<(Url, String), Fatal> {
    let raw = args
        .server
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fatal("set --server or TACHYON_SERVER to the server's address".into()))?;
    let server = server_url(raw).map_err(Fatal)?;
    let key = key
        .filter(|k| !k.is_empty())
        .ok_or_else(|| Fatal("set TACHYON_API_KEY to an API key (Settings > API keys)".into()))?;
    Ok((server, key))
}

/// Talks to one server with one key. Built by [`connect`].
pub struct Client {
    pub base: Url,
    pub loopback: bool,
    /// JSON requests: 120 s in total.
    api: reqwest::Client,
    /// Uploads: no client-wide timer; each sets its own from its size ([`Client::send_form`]).
    long: reqwest::Client,
    /// Downloads (spec D10): no default headers, so the key goes only where it's set.
    fetch: reqwest::Client,
    /// The key's header, for a download's first request.
    auth: HeaderValue,
    /// To hide the key in a server's words.
    key: String,
    /// An upload's time: this, plus its size at this many bytes a second.
    upload_wait: (Duration, u64),
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base.as_str())
            .field("loopback", &self.loopback)
            .finish_non_exhaustive()
    }
}

/// Why a request didn't give back a 2xx.
#[derive(Debug)]
pub enum Failure {
    /// The run can't go on: the server is unreachable, or the path was refused.
    Stopped(Fatal),
    /// The server answered with this status; `body` is its JSON, else its text as a string.
    Status { status: u16, body: Value },
    /// The answer ran past [`MAX_JSON`]; it was cut off unread.
    TooBig,
    /// An upload broke off while its body was being sent: that request's own failure, with
    /// why, not the server's.
    Unsent(String),
}

/// What an upload's body stream fails with: the file's own failure, told apart from the
/// connection's by [`Client::send_form`].
#[derive(Debug)]
pub struct BodyError(pub String);

impl std::fmt::Display for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BodyError {}

/// Why a download failed.
#[derive(Debug)]
pub enum Lost {
    /// The server is unreachable or refused the key: the run stops.
    Stop(Fatal),
    /// This file failed; the rest go on.
    File(String),
    /// The server sent more than the cap.
    TooBig,
}

impl From<String> for Lost {
    fn from(why: String) -> Self {
        Lost::File(why)
    }
}

/// The most of a server's words an error line quotes.
const QUOTED: usize = 1024;

/// The most a JSON answer may hold (spec M12): a hostile or broken server can't fill memory.
pub const MAX_JSON: usize = 16 << 20;

/// Builds the clients for `base`, sending `key` on every request and following no redirects.
pub fn connect(base: Url, key: &str) -> Result<Client, Fatal> {
    connect_with(base, key, (UPLOAD_BASE, UPLOAD_FLOOR))
}

/// [`connect`], an upload getting `upload_wait`'s time (a test's clock is scaled down).
fn connect_with(base: Url, key: &str, upload_wait: (Duration, u64)) -> Result<Client, Fatal> {
    let loopback = is_loopback(&base);
    let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| Fatal("TACHYON_API_KEY has characters a request header can't carry".into()))?;
    auth.set_sensitive(true);
    let headers = HeaderMap::from_iter([(AUTHORIZATION, auth.clone())]);
    let build =
        |headers: HeaderMap,
         timeouts: &dyn Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder| {
            let mut b = reqwest::Client::builder()
                .default_headers(headers)
                .redirect(redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10));
            if loopback {
                // No proxy may see the key in clear, and no DNS may move `localhost`.
                let local = [
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
                ];
                b = b.no_proxy().resolve_to_addrs("localhost", &local);
            }
            timeouts(b)
                .build()
                .map_err(|e| Fatal(format!("couldn't set up the HTTP client: {e}")))
        };
    Ok(Client {
        api: build(headers.clone(), &|b| b.timeout(Duration::from_secs(120)))?,
        // No read timeout: reqwest's runs from the request's start to the answer's head,
        // whatever the body's progress, so it would cut off any upload that long.
        long: build(headers, &|b| b)?,
        fetch: build(HeaderMap::new(), &|b| {
            b.read_timeout(Duration::from_secs(60))
        })?,
        auth,
        base,
        loopback,
        key: key.to_owned(),
        upload_wait,
    })
}

/// The pause before a GET is resent after a connect error, or a 502/503/504 without
/// `Retry-After`.
const RETRY_PAUSE: Duration = Duration::from_millis(500);

/// What an upload gets before its first byte counts: connecting, and the server's answer.
const UPLOAD_BASE: Duration = Duration::from_secs(60);

/// The slowest steady upload allowed, in bytes a second: 64 KiB/s, half a 1 Mbit/s uplink,
/// so a slow link still gets through while a server that never answers ends.
const UPLOAD_FLOOR: u64 = 64 * 1024;

impl Client {
    /// A server's own words, as an error line quotes them: the key replaced wherever it
    /// appears (a server may echo the request), then cut to [`QUOTED`] bytes.
    pub fn their_words(&self, text: &str) -> String {
        let mut out = text.replace(&self.key, "[API key]");
        if out.len() > QUOTED {
            let mut at = QUOTED;
            while !out.is_char_boundary(at) {
                at -= 1;
            }
            out.truncate(at);
            out.push_str(" … (cut)");
        }
        out
    }

    /// `GET`s JSON; retried twice on connect errors and 502/503/504, and once after a 429.
    pub async fn get_json(&self, path: &str) -> Result<Value, Failure> {
        self.call(Method::GET, path, None).await
    }

    /// Sends `body` as JSON. Never retried: a re-run finds what a lost request made.
    pub async fn send_json(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        self.call(method, path, Some(body)).await
    }

    /// A request on the uploads-and-downloads client, for multipart uploads.
    pub fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, Fatal> {
        Ok(self.long.request(method, api_url(&self.base, path)?))
    }

    /// Sends `form`, a multipart upload of `file` (`len` bytes), as [`Client::request`]
    /// builds it, with [`UPLOAD_BASE`] plus `len` at [`UPLOAD_FLOOR`] to finish: answer
    /// included. Never retried (spec D15): a re-run finds what a lost upload made by its
    /// hash.
    pub async fn send_form(
        &self,
        method: Method,
        path: &str,
        file: &std::path::Path,
        len: u64,
        form: reqwest::multipart::Form,
    ) -> Result<Value, Failure> {
        let (base, floor) = self.upload_wait;
        let time = base + Duration::from_secs_f64(len as f64 / floor as f64);
        let req = (self.request(method, path).map_err(Failure::Stopped)?).timeout(time);
        // A body that fails as it's read (the file changed or couldn't be read) is that
        // upload's failure, and so is a connection the server ends or lets go quiet while
        // the file is sent (a body-size limit, an auth proxy): it was reached. Only one
        // that couldn't be made is the server out of reach. hyper gives back an answer
        // sent before the body was read where it got it.
        let res = (req.multipart(form).send().await).map_err(|e| {
            let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
            while let Some(c) = cause {
                if let Some(BodyError(why)) = c.downcast_ref::<BodyError>() {
                    return Failure::Unsent(why.clone());
                }
                cause = c.source();
            }
            let file = file.display();
            match (e.is_connect(), e.is_timeout()) {
                (true, _) => Failure::Stopped(self.unreachable(&e)),
                (_, true) => Failure::Unsent(format!(
                    "the server didn't answer in time while {file} was being sent"
                )),
                _ => Failure::Unsent(format!(
                    "the server closed the connection while {file} was being sent"
                )),
            }
        })?;
        self.answer(res).await
    }

    /// `GET api/access`: the first request of a run, telling a refused key and a server that
    /// isn't TachyonCMS apart. Returns the access JSON.
    pub async fn first_contact(&self) -> Result<Value, Fatal> {
        let server = server_name(&self.base);
        let not_ours = |status: u16| {
            Fatal(format!(
                "{server} doesn't look like a TachyonCMS server (GET /api/access answered {status})"
            ))
        };
        match self.get_json("api/access").await {
            Ok(v) if v["collections"].is_object() && v["globals"].is_object() => Ok(v),
            Ok(_) => Err(not_ours(200)),
            Err(Failure::Status { status: 401, body })
                if body["status"] == 401 && body["title"].is_string() =>
            {
                Err(Fatal(format!(
                    "{server} refused the key (401); check TACHYON_API_KEY"
                )))
            }
            Err(Failure::Status { status, .. }) => Err(not_ours(status)),
            Err(Failure::TooBig | Failure::Unsent(_)) => Err(not_ours(200)),
            Err(Failure::Stopped(f)) => Err(f),
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failure> {
        let url = api_url(&self.base, path).map_err(Failure::Stopped)?;
        // Spec D15: only a GET is ever resent.
        let get = method == Method::GET;
        let req = || {
            let req = self.api.request(method.clone(), url.clone());
            match body {
                Some(body) => req.json(body),
                None => req,
            }
        };
        let res = self.send(get, req).await.map_err(Failure::Stopped)?;
        self.answer(res).await
    }

    /// `res`'s JSON (its text as a string when it isn't JSON, null when empty): `Ok` for a
    /// 2xx, else its status.
    async fn answer(&self, res: reqwest::Response) -> Result<Value, Failure> {
        let status = res.status();
        let bytes = self.capped(res).await?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        if status.is_success() {
            Ok(body)
        } else {
            Err(Failure::Status {
                status: status.as_u16(),
                body,
            })
        }
    }

    /// Sends what `req` builds. A GET (`get`) is sent again twice on connect errors and
    /// 502/503/504, and once after a 429, waiting out `Retry-After`; the server still
    /// unreachable after that stops the run.
    async fn send(
        &self,
        get: bool,
        req: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, Fatal> {
        let (mut retries, mut waited) = (0, false);
        loop {
            let res = match req().send().await {
                Ok(res) => res,
                Err(e) if get && e.is_connect() && retries < 2 => {
                    retries += 1;
                    tokio::time::sleep(RETRY_PAUSE).await;
                    continue;
                }
                Err(e) => return Err(self.unreachable(&e)),
            };
            let status = res.status();
            if get && matches!(status.as_u16(), 502..=504) && retries < 2 {
                retries += 1;
                // Our own 503 (`ApiError::Busy`) says how long to wait.
                tokio::time::sleep(retry_after(res.headers(), RETRY_PAUSE)).await;
                continue;
            }
            if get && status == StatusCode::TOO_MANY_REQUESTS && !waited {
                waited = true;
                tokio::time::sleep(retry_after(res.headers(), Duration::from_secs(1))).await;
                continue;
            }
            return Ok(res);
        }
    }

    /// The body of `res`, read up to [`MAX_JSON`]: past it, `TooBig`, without reading on.
    async fn capped(&self, mut res: reqwest::Response) -> Result<Vec<u8>, Failure> {
        if res.content_length().is_some_and(|n| n > MAX_JSON as u64) {
            return Err(Failure::TooBig);
        }
        let mut bytes = Vec::new();
        loop {
            match res.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() > MAX_JSON => {
                    return Err(Failure::TooBig);
                }
                Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                Ok(None) => return Ok(bytes),
                Err(e) => {
                    return Err(Failure::Stopped(Fatal(format!(
                        "{} stopped answering mid-reply: {}",
                        server_name(&self.base),
                        innermost(&e)
                    ))));
                }
            }
        }
    }

    /// Streams the file at `path` (spec D10, D14) into `to`, flushed: its SHA-256 in hex.
    /// The key goes on this request only, which is retried as any GET (spec D15); the server
    /// unreachable or refusing the key stops the run. A 302 is followed once, to a target
    /// [`redirect_target`] allows, on a connection pinned to its addresses, with no key and
    /// no cookie; any other 3xx, or a second one, fails the file. Past `cap` bytes it stops,
    /// and the caller deletes what `to` got. No total time limit: 60 s without a byte fails it.
    pub async fn download(
        &self,
        path: &str,
        cap: u64,
        to: &mut (impl AsyncWrite + Unpin),
    ) -> Result<String, Lost> {
        let url = api_url(&self.base, path).map_err(Lost::Stop)?;
        let req = || (self.fetch.get(url.clone())).header(AUTHORIZATION, self.auth.clone());
        let res = self.send(true, req).await.map_err(Lost::Stop)?;
        if res.status() == StatusCode::UNAUTHORIZED {
            return Err(Lost::Stop(Fatal(format!(
                "{} refused the key (401); check TACHYON_API_KEY",
                server_name(&self.base)
            ))));
        }
        let res = self.followed(res, path).await?;
        save(res, cap, to).await
    }

    /// The file route's answer `res` to `path`, or the bucket's where it redirected once.
    async fn followed(
        &self,
        res: reqwest::Response,
        path: &str,
    ) -> Result<reqwest::Response, String> {
        let route = path.split('?').next().unwrap_or_default();
        let status = res.status();
        if status == StatusCode::FOUND {
            let Some(location) = res.headers().get(LOCATION) else {
                return Err("the server sent a redirect with no Location; refused".into());
            };
            let location = String::from_utf8_lossy(location.as_bytes()).into_owned();
            // Only scheme, host and port: the rest of a presigned link is a working credential.
            let refused = |_| {
                let u = Url::parse(&location).ok();
                let Some((u, host)) = u.as_ref().and_then(|u| Some((u, u.host()?))) else {
                    return "the server sent the download to an address it can't read; refused"
                        .to_owned();
                };
                let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
                let at = self.their_words(&format!("{}://{host}{port}/…", u.scheme()));
                format!("the server sent the download elsewhere ({at}); refused")
            };
            let target =
                (redirect_target(&self.base, &location, &SystemResolver).await).map_err(refused)?;
            let res = (pinned(&target)?.get(target.url).send().await).map_err(|e| {
                format!("the download link failed: {}", innermost(&e.without_url()))
            })?;
            match res.status() {
                s if s.is_redirection() => {
                    Err("the download link sent it elsewhere again; not followed".into())
                }
                s if !s.is_success() => Err(format!("the download link answered {}", s.as_u16())),
                _ => Ok(res),
            }
        } else if status.is_redirection() {
            Err(format!(
                "GET /{route} answered {}; only a 302 is followed",
                status.as_u16()
            ))
        } else if !status.is_success() {
            let body = self.capped(res).await.unwrap_or_default();
            let body = serde_json::from_slice(&body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
            let why = (body["detail"].as_str().or(body["title"].as_str()))
                .or(body.as_str())
                .filter(|w| !w.is_empty());
            Err(format!(
                "GET /{route} answered {}{}",
                status.as_u16(),
                why.map(|w| format!(": {}", self.their_words(w)))
                    .unwrap_or_default()
            ))
        } else {
            Ok(res)
        }
    }

    /// "couldn't reach <server>: <reason>", the reason being the innermost cause.
    fn unreachable(&self, e: &reqwest::Error) -> Fatal {
        Fatal(format!(
            "couldn't reach {}: {}",
            server_name(&self.base),
            innermost(e)
        ))
    }
}

/// A client for one download link: pinned to `target`'s checked addresses, so no DNS answer
/// can move it, with no key, no cookie and no redirects. A loopback target bypasses any
/// proxy, which would otherwise reach it from elsewhere.
// shortcut: one reqwest client per redirected download; cache by host+addrs if large sites
// make it slow
fn pinned(target: &Target) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60));
    // An IP literal is connected to as it is: `redirect_target` judged that address.
    if let Some(Host::Domain(name)) = target.url.host() {
        b = b.resolve_to_addrs(name, &target.addrs);
    }
    if target.addrs.iter().all(|a| a.ip().is_loopback()) {
        b = b.no_proxy();
    }
    b.build()
        .map_err(|e| format!("couldn't set up the HTTP client: {e}"))
}

/// Writes `res`'s body to `to`, hashing it: past `cap` bytes, it stops.
async fn save(
    mut res: reqwest::Response,
    cap: u64,
    to: &mut (impl AsyncWrite + Unpin),
) -> Result<String, Lost> {
    let mut hash = tachyon_media::Hasher::default();
    let mut got = 0u64;
    let wrote = |e: std::io::Error| format!("couldn't write it: {e}");
    let stopped =
        |e: reqwest::Error| format!("the download stopped: {}", innermost(&e.without_url()));
    while let Some(chunk) = res.chunk().await.map_err(stopped)? {
        got += chunk.len() as u64;
        if got > cap {
            return Err(Lost::TooBig);
        }
        hash.update(&chunk);
        to.write_all(&chunk).await.map_err(wrote)?;
    }
    to.flush().await.map_err(wrote)?;
    Ok(hash.finish())
}

/// The innermost cause of `e`, which names what went wrong without reqwest's wrapping.
fn innermost(e: &reqwest::Error) -> &dyn std::error::Error {
    let mut reason: &dyn std::error::Error = e;
    while let Some(inner) = reason.source() {
        reason = inner;
    }
    reason
}

/// A retry's wait: `Retry-After` in seconds, at most 30; `default` when absent or not seconds.
/// shortcut: an HTTP date gets `default`; our server sends seconds. Parse dates if one doesn't.
fn retry_after(headers: &HeaderMap, default: Duration) -> Duration {
    let Some(v) = headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()) else {
        return default;
    };
    let v = v.trim();
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return default;
    }
    // All digits but too big for u64 is a long wait: the cap.
    Duration::from_secs(v.parse::<u64>().map_or(30, |s| s.min(30)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_words_never_carry_the_key_and_are_cut() {
        let client = connect(server_url("http://localhost").unwrap(), "tcy_secret").unwrap();
        assert_eq!(
            client.their_words("bad header Bearer tcy_secret, again tcy_secret"),
            "bad header Bearer [API key], again [API key]"
        );
        // Cut at 1 KiB on a character boundary, and marked.
        let long = format!("{}é{}", "a".repeat(1023), "b".repeat(5000));
        let cut = client.their_words(&long);
        assert_eq!(cut, format!("{} … (cut)", "a".repeat(1023)));
        // The key is hidden before the cut, so no part of it is left at the end.
        let edge = format!("{}tcy_secret", "a".repeat(1020));
        assert_eq!(
            client.their_words(&edge),
            format!("{}[API … (cut)", "a".repeat(1020))
        );
    }

    #[test]
    fn server_url_rules() {
        for ok in [
            "http://localhost:3000",
            "http://LOCALHOST",
            "http://local%68ost",
            "http://127.1.2.3",
            "http://127.1",
            "http://2130706433",
            "http://0x7f.0.0.1",
            "http://[::1]:8080/",
            "https://cms.example.com/base",
        ] {
            assert!(server_url(ok).is_ok(), "{ok}");
        }
        const HTTP: &str = "use https:// for the server; http:// is only for this machine";
        const SCHEME: &str =
            "the server's address must start with https:// (or http:// for this machine)";
        for (bad, why) in [
            ("http://example.com", HTTP),
            ("http://localhost.example.com", HTTP),
            ("http://localhost.", HTTP),
            ("http://localhost@evil.com", HTTP),
            ("http://127.0.0.1.evil.com", HTTP),
            ("http://[::2]", HTTP),
            ("http://[::ffff:127.0.0.1]", HTTP),
            ("http://0.0.0.0", HTTP),
            ("http://[::]", HTTP),
            ("https://u:p@cms.example.com", "user"),
            ("https://cms.example.com/?q=1", "query"),
            ("https://cms.example.com/#x", "fragment"),
            ("ftp://cms.example.com", SCHEME),
            ("cms.example.com", SCHEME),
            (
                "http://localhost:99999",
                "that isn't a server address: invalid port number",
            ),
            (
                "http://[::1%25lo0]",
                "that isn't a server address: invalid IPv6 address",
            ),
        ] {
            let err = server_url(bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
    }

    #[test]
    fn exit_codes() {
        assert_eq!(
            [Exit::Ok as i32, Exit::Failed as i32, Exit::Stopped as i32],
            [0, 1, 2]
        );
    }

    #[test]
    fn retry_after_waits_seconds_up_to_30() {
        let default = Duration::from_millis(700);
        for (value, secs) in [
            (None, None),
            (Some("abc"), None),
            (Some("Wed, 21 Oct 2026 07:28:00 GMT"), None),
            (Some("0"), Some(0)),
            (Some("1"), Some(1)),
            (Some(" 30 "), Some(30)),
            (Some("31"), Some(30)),
            (Some("99999999999999999999"), Some(30)),
        ] {
            let mut headers = HeaderMap::new();
            if let Some(v) = value {
                headers.insert(RETRY_AFTER, HeaderValue::from_static(v));
            }
            let want = secs.map_or(default, Duration::from_secs);
            assert_eq!(retry_after(&headers, default), want, "{value:?}");
        }
    }

    #[test]
    fn api_paths_keep_the_base_path() {
        for base in ["https://example.com/cms", "https://example.com/cms/"] {
            let b = server_url(base).unwrap();
            assert_eq!(
                api_url(&b, "api/access").unwrap().as_str(),
                "https://example.com/cms/api/access"
            );
        }
    }

    #[test]
    fn api_paths_never_leave_the_server() {
        let b = server_url("https://cms.example.com/base").unwrap();
        for bad in [
            "//evil.example",
            "https://evil.example/x",
            "/\\evil.example",
            "http://cms.example.com/x",
            "https://cms.example.com:8443/x",
            // Same origin, but outside the base path.
            "../x",
            "/api/x",
            "%2e%2e/x",
            "%2E%2E/x",
            "api/%2e%2e/%2e%2e/x",
            "api\\..\\..\\x",
            "api/posts/../../../x",
            "//cms.example.com/x",
            "https:/evil.example/x",
            "https://cms.example.com/x",
            "https://cms.example.com/basement/x",
        ] {
            assert!(api_url(&b, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn api_paths_refuse_encoded_slashes_and_semicolons() {
        let b = server_url("https://cms.example.com/base").unwrap();
        for bad in [
            "api/posts%2f..%2f..%2fx",
            "api/posts%2F..",
            "api/a%5c..",
            "api/a%5Cb",
            "api/posts;x=1",
            "api/posts/..;/x",
        ] {
            assert!(api_url(&b, bad).is_err(), "{bad}");
        }
        // A query may hold anything encoded.
        assert!(api_url(&b, "api/posts?where[slug][in]=a%2Fb,c%5C;d").is_ok());
    }

    #[test]
    fn segments_refuse_what_could_change_the_path() {
        for bad in [
            "", ".", "..", "a/b", "a\\b", "a;b", "a%2fb", "%", "a?b", "a#b",
        ] {
            assert!(segment(bad).is_err(), "{bad}");
        }
        for ok in [
            "posts",
            "hello-world",
            "0190c5c8-7b5e-7c3a-9f1e-2b3c4d5e6f70",
            "café",
            "a.b",
        ] {
            assert_eq!(segment(ok).unwrap(), ok);
        }
    }

    #[test]
    fn api_paths_stay_under_the_base_path() {
        let b = server_url("https://cms.example.com/base").unwrap();
        for (ok, want) in [
            ("api/access", "/base/api/access"),
            ("api/posts/../media", "/base/api/media"),
            ("", "/base/"),
        ] {
            assert_eq!(api_url(&b, ok).unwrap().path(), want, "{ok}");
        }
    }

    #[test]
    fn missing_key_and_server_say_what_to_set() {
        const SERVER: &str = "set --server or TACHYON_SERVER to the server's address";
        const KEY: &str = "set TACHYON_API_KEY to an API key (Settings > API keys)";
        for server in [None, Some(String::new())] {
            let args = ClientArgs { server };
            assert_eq!(
                key_and_server(&args, Some("tcy_x".into())).unwrap_err().0,
                SERVER
            );
        }
        let some = ClientArgs {
            server: Some("http://localhost:3000".into()),
        };
        for key in [None, Some(String::new())] {
            assert_eq!(key_and_server(&some, key).unwrap_err().0, KEY);
        }
    }

    use axum::Json;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::{Html, IntoResponse, Response};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Seen {
        hits: AtomicUsize,
        auth: Mutex<Vec<String>>,
    }

    impl Seen {
        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    /// A server on 127.0.0.1 that answers the nth request (from 0) with `answer(n)`.
    async fn stub(
        answer: impl Fn(usize) -> Response + Clone + Send + Sync + 'static,
    ) -> (Url, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let s = seen.clone();
        let app = axum::Router::new().fallback(move |headers: HeaderMap| {
            let (s, answer) = (s.clone(), answer.clone());
            async move {
                if let Some(v) = headers.get(header::AUTHORIZATION) {
                    s.auth.lock().unwrap().push(v.to_str().unwrap().to_owned());
                }
                answer(s.hits.fetch_add(1, Ordering::SeqCst))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = server_url(&format!("http://{addr}")).unwrap();
        (base, seen)
    }

    fn client(base: Url) -> Client {
        connect(base, "tcy_test").unwrap()
    }

    fn status(s: u16) -> Response {
        StatusCode::from_u16(s).unwrap().into_response()
    }

    fn status_of(r: Result<Value, Failure>) -> u16 {
        match r {
            Err(Failure::Status { status, .. }) => status,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    /// A server that closes an upload's connection unread (a body-size limit, an auth
    /// proxy) fails that upload, in its words where they arrived: it was reached, so the
    /// run goes on.
    #[tokio::test]
    async fn an_upload_the_server_closes_unread_is_its_own_failure() {
        use reqwest::multipart::{Form, Part};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let refused = &b"HTTP/1.1 413 Payload Too Large\r\ncontent-length: 0\r\n\r\n"[..];
        for answer in [&b""[..], refused] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                // The request line and headers, never the body.
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut b = [0u8; 1];
                    if s.read(&mut b).await.unwrap() == 0 {
                        break;
                    }
                    head.push(b[0]);
                }
                let _ = s.write_all(answer).await;
            });
            let part = Part::bytes(vec![0u8; 16 << 20]).file_name("a.png");
            let form = Form::new().part("file", part);
            let base = server_url(&format!("http://{addr}")).unwrap();
            let file = std::path::Path::new("media/a.png");
            let sent =
                (client(base).send_form(Method::POST, "api/media", file, 16 << 20, form)).await;
            match sent {
                Err(Failure::Status { status: 413, .. }) if !answer.is_empty() => {}
                Err(Failure::Unsent(why)) => assert_eq!(
                    why,
                    "the server closed the connection while media/a.png was being sent"
                ),
                other => panic!("expected the upload's own failure, got {other:?}"),
            }
        }
    }

    /// A raw server taking one upload: it reads the head, then the body `chunk` bytes at a
    /// time with `pause` between, then answers 201 unless `answer` is false (and holds
    /// the connection open).
    async fn slow_reader(chunk: usize, pause: Duration, answer: bool) -> Url {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut b = [0u8; 1];
                if s.read(&mut b).await.unwrap() == 0 {
                    return;
                }
                head.push(b[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let len: usize = (head.lines())
                .find_map(|l| l.strip_prefix("content-length:"))
                .map(|v| v.trim().parse().unwrap())
                .expect("a sized upload");
            let (mut got, mut buf) = (0, vec![0u8; chunk]);
            while got < len {
                let n = s.read(&mut buf[..chunk.min(len - got)]).await.unwrap();
                if n == 0 {
                    return;
                }
                got += n;
                tokio::time::sleep(pause).await;
            }
            if answer {
                let body = r#"{"doc": {"id": "x"}}"#;
                let res = format!(
                    "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(res.as_bytes()).await.unwrap();
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        server_url(&format!("http://{addr}")).unwrap()
    }

    /// An upload's time grows with its size: one sent steadily for longer than the base
    /// time gets through, and a server that never answers fails that file once the time
    /// for its size is up (here on a clock scaled down from 60 s and 64 KiB/s).
    #[tokio::test]
    async fn an_upload_has_time_for_its_size() {
        use reqwest::multipart::{Form, Part};
        let len = 1u64 << 20;
        // 2 s for 1 MiB: room for a loaded CI runner to read slower than planned.
        let wait = (Duration::from_millis(300), 1 << 19);
        let form = || Form::new().part("file", Part::bytes(vec![0u8; len as usize]));
        let file = std::path::Path::new("media/a.png");
        // About 0.8 s at 64 KiB every 50 ms: past the base, well within base + 2 s.
        let base = slow_reader(64 << 10, Duration::from_millis(50), true).await;
        let c = connect_with(base, "tcy_test", wait).unwrap();
        let started = std::time::Instant::now();
        let sent = c
            .send_form(Method::POST, "api/media", file, len, form())
            .await;
        assert!(started.elapsed() > wait.0, "{:?}", started.elapsed());
        assert!(sent.is_ok(), "{sent:?}");

        let base = slow_reader(1 << 20, Duration::ZERO, false).await;
        let c = connect_with(base, "tcy_test", wait).unwrap();
        let started = std::time::Instant::now();
        let sent = c
            .send_form(Method::POST, "api/media", file, len, form())
            .await;
        let took = started.elapsed();
        match sent {
            Err(Failure::Unsent(why)) => assert_eq!(
                why,
                "the server didn't answer in time while media/a.png was being sent"
            ),
            other => panic!("expected the upload's own failure, got {other:?}"),
        }
        let due = wait.0 + Duration::from_secs(2);
        assert!(took >= due && took < due * 3, "{took:?}");
    }

    /// An upload whose body fails as it's sent is that upload's failure; a server that
    /// can't be reached still stops the run.
    #[tokio::test]
    async fn an_upload_whose_body_breaks_off_is_its_own_failure() {
        use reqwest::multipart::{Form, Part};
        let app = axum::Router::new()
            .fallback(|body: axum::body::Bytes| async move { Json(json!({ "got": body.len() })) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let form = || {
            let chunks = [
                Ok(b"abc".to_vec()),
                Err(BodyError("the file went away".into())),
            ];
            let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks));
            Form::new().part(
                "file",
                Part::stream_with_length(body, 10).file_name("a.png"),
            )
        };
        let base = server_url(&format!("http://{addr}")).unwrap();
        match client(base)
            .send_form(
                Method::POST,
                "api/media",
                std::path::Path::new("a.png"),
                10,
                form(),
            )
            .await
        {
            Err(Failure::Unsent(why)) => assert!(why.contains("the file went away"), "{why}"),
            other => panic!("expected the upload's own failure, got {other:?}"),
        }
        let gone = server_url("http://127.0.0.1:1").unwrap();
        let sent = client(gone)
            .send_form(
                Method::POST,
                "api/media",
                std::path::Path::new("a.png"),
                10,
                form(),
            )
            .await;
        assert!(matches!(sent, Err(Failure::Stopped(_))), "{sent:?}");
    }

    #[tokio::test]
    async fn the_key_header_is_sent_and_redirects_are_not_followed() {
        let (base, seen) =
            stub(|_| (StatusCode::FOUND, [(header::LOCATION, "/elsewhere")]).into_response()).await;
        assert_eq!(status_of(client(base).get_json("api/access").await), 302);
        assert_eq!(seen.hits(), 1);
        assert_eq!(*seen.auth.lock().unwrap(), ["Bearer tcy_test"]);
    }

    #[tokio::test]
    async fn gets_retry_twice_on_503_and_posts_never() {
        let (base, seen) = stub(|n| {
            if n < 2 {
                status(503)
            } else {
                Json(json!({})).into_response()
            }
        })
        .await;
        assert!(client(base).get_json("api/x").await.is_ok());
        assert_eq!(seen.hits(), 3);

        let (base, seen) = stub(|_| status(503)).await;
        assert_eq!(status_of(client(base.clone()).get_json("api/x").await), 503);
        assert_eq!(seen.hits(), 3);

        let (base, seen) = stub(|_| busy_503()).await;
        let posted = client(base)
            .send_json(Method::POST, "api/x", &json!({}))
            .await;
        assert_eq!(status_of(posted), 503);
        assert_eq!(seen.hits(), 1);
    }

    /// The server's own 503 (`ApiError::Busy`) carries `Retry-After`.
    fn busy_503() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "1")],
        )
            .into_response()
    }

    #[tokio::test]
    async fn a_get_waits_out_a_503s_retry_after() {
        let (base, seen) = stub(|n| {
            if n == 0 {
                busy_503()
            } else {
                Json(json!({})).into_response()
            }
        })
        .await;
        let started = std::time::Instant::now();
        assert!(client(base).get_json("api/x").await.is_ok());
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(seen.hits(), 2);
    }

    #[tokio::test]
    async fn a_download_from_an_unreachable_server_stops_the_run() {
        // A port nothing listens on any more.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let c = client(server_url(&format!("http://127.0.0.1:{port}")).unwrap());
        let mut sink = Vec::new();
        match c.download("api/media/file/card.png", 10, &mut sink).await {
            Err(Lost::Stop(Fatal(why))) => {
                assert!(
                    why.starts_with(&format!("couldn't reach http://127.0.0.1:{port}: ")),
                    "{why}"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(sink.is_empty());
    }

    #[tokio::test]
    async fn a_reply_cut_off_says_the_server_stopped_answering() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{";
            sock.write_all(head.as_bytes()).await.unwrap();
        });
        let base = server_url(&format!("http://{addr}")).unwrap();
        let Err(Failure::Stopped(Fatal(msg))) = client(base).get_json("api/x").await else {
            panic!("expected the run to stop");
        };
        assert!(
            msg.starts_with(&format!("http://{addr} stopped answering mid-reply: ")),
            "{msg}"
        );
    }

    // Spec D15 wins over the plan: only a GET is resent; a POST is never retried.
    #[tokio::test]
    async fn a_429_is_waited_out_once() {
        let busy = || (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "1")]).into_response();
        let (base, seen) = stub(move |n| {
            if n == 0 {
                busy()
            } else {
                Json(json!({})).into_response()
            }
        })
        .await;
        assert!(client(base).get_json("api/x").await.is_ok());
        assert_eq!(seen.hits(), 2);

        let (base, seen) = stub(move |_| busy()).await;
        assert_eq!(status_of(client(base).get_json("api/x").await), 429);
        assert_eq!(seen.hits(), 2);

        let (base, seen) = stub(move |_| busy()).await;
        let posted = client(base)
            .send_json(Method::POST, "api/x", &json!({}))
            .await;
        assert_eq!(status_of(posted), 429);
        assert_eq!(seen.hits(), 1);
    }

    #[tokio::test]
    async fn first_contact_names_what_answered() {
        async fn contact(
            answer: impl Fn(usize) -> Response + Clone + Send + Sync + 'static,
        ) -> (String, Result<Value, Fatal>) {
            let (base, _) = stub(answer).await;
            let server = base.as_str().trim_end_matches('/').to_owned();
            (server, client(base).first_contact().await)
        }
        let not_ours = |status| {
            format!(" doesn't look like a TachyonCMS server (GET /api/access answered {status})")
        };

        let (server, r) =
            contact(|_| (StatusCode::NOT_FOUND, Html("<h1>nope</h1>")).into_response()).await;
        assert_eq!(r.unwrap_err().0, format!("{server}{}", not_ours(404)));

        let problem = json!({"type": "about:blank", "title": "Unauthorized", "status": 401});
        let (server, r) =
            contact(move |_| (StatusCode::UNAUTHORIZED, Json(problem.clone())).into_response())
                .await;
        assert_eq!(
            r.unwrap_err().0,
            format!("{server} refused the key (401); check TACHYON_API_KEY")
        );

        let (server, r) = contact(|_| (StatusCode::UNAUTHORIZED, "go away").into_response()).await;
        assert_eq!(r.unwrap_err().0, format!("{server}{}", not_ours(401)));

        let (server, r) =
            contact(|_| (StatusCode::FOUND, [(header::LOCATION, "/login")]).into_response()).await;
        assert_eq!(r.unwrap_err().0, format!("{server}{}", not_ours(302)));

        let (server, r) = contact(|_| Json(json!({"collections": []})).into_response()).await;
        assert_eq!(r.unwrap_err().0, format!("{server}{}", not_ours(200)));

        let access = json!({"collections": {}, "globals": {}});
        let (_, r) = contact(move |_| Json(access.clone()).into_response()).await;
        assert_eq!(r.unwrap()["globals"], json!({}));

        // Nothing listens on port 1 (tcpmux) on a dev or CI machine, and tests bind port 0,
        // so no other test takes it.
        let base = server_url("http://127.0.0.1:1").unwrap();
        let msg = client(base).first_contact().await.unwrap_err().0;
        assert!(
            msg.starts_with("couldn't reach http://127.0.0.1:1: "),
            "{msg}"
        );
    }

    /// A segment holding a newline reads raw in the error, and escaped exactly once as
    /// push prints it.
    #[test]
    fn a_refused_segment_is_escaped_once() {
        let Fatal(why) = segment("a\nb/c").unwrap_err();
        assert_eq!(why, "`a\nb/c` can't be part of a path");
        assert_eq!(
            crate::content::out::shown(&why),
            "`a\\nb/c` can't be part of a path"
        );
        let base = server_url("https://cms.example.com").unwrap();
        let Fatal(why) = api_url(&base, "a%2fb\n").unwrap_err();
        assert_eq!(
            crate::content::out::shown(&why),
            "`a%2fb\\n` isn't a path on https://cms.example.com"
        );
    }

    #[tokio::test]
    async fn an_answer_over_16_mib_fails_cleanly() {
        // A JSON string exactly at the cap is read; one byte more isn't.
        let at_cap = |extra: usize| {
            let mut body = vec![b'"'; 1];
            body.resize(MAX_JSON - 1 + extra, b'a');
            body.push(b'"');
            body
        };
        let (base, _) = stub(move |n| at_cap(n).into_response()).await;
        let c = client(base);
        assert_eq!(
            c.get_json("api/x").await.unwrap().as_str().unwrap().len(),
            MAX_JSON - 2
        );
        assert!(matches!(c.get_json("api/x").await, Err(Failure::TooBig)));
        // Sent without a length, it's cut off as it arrives.
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await;
            let head = "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";
            sock.write_all(head.as_bytes()).await.unwrap();
            let chunk = [
                format!("{:x}\r\n", 1 << 20).into_bytes(),
                vec![b' '; 1 << 20],
            ];
            // 20 MiB with no length: the client must stop at the cap on its own.
            for _ in 0..20 {
                for part in &chunk {
                    if sock.write_all(part).await.is_err() {
                        return;
                    }
                }
                if sock.write_all(b"\r\n").await.is_err() {
                    return;
                }
            }
            let _ = sock.write_all(b"0\r\n\r\n").await;
        });
        let base = server_url(&format!("http://{addr}")).unwrap();
        assert!(matches!(
            client(base).get_json("api/x").await,
            Err(Failure::TooBig)
        ));
    }

    /// Names the redirect tests resolve; anything else, `localhost` included, must never reach it.
    struct FakeDns;

    impl Resolver for FakeDns {
        async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            let ips: &[&str] = match host {
                "cdn.example" => &["93.184.216.34", "2606:2800:220:1::1"],
                "intranet.example" => &["10.0.0.1"],
                "mixed.example" => &["93.184.216.34", "192.168.1.1"],
                "empty.example" => &[],
                "broken.example" => return Err(std::io::ErrorKind::NotFound.into()),
                other => panic!("{other} was sent to the resolver"),
            };
            Ok(ips
                .iter()
                .map(|ip| SocketAddr::new(ip.parse().unwrap(), port))
                .collect())
        }
    }

    async fn follows(server: &str, location: &str) -> bool {
        let server = server_url(server).unwrap();
        redirect_target(&server, location, &FakeDns).await.is_ok()
    }

    #[tokio::test]
    async fn redirect_target_table() {
        let remote = "https://cms.example.com";
        let long = format!("https://cdn.example/{}", "a".repeat(2049 - 20));
        assert_eq!(long.len(), 2049);
        let rows: &[(&str, &str, bool)] = &[
            (remote, "https://cdn.example", true),
            (remote, "http://cdn.example", false),
            (remote, "https://[::ffff:169.254.169.254]/", false),
            (remote, "https://[::ffff:10.0.0.5]/", false),
            (remote, "https://[64:ff9b::a00:1]/", false),
            (remote, "https://[2002:a00:1::]/", false),
            (remote, "https://0.0.0.1/", false),
            (remote, "https://224.0.0.1/", false),
            (remote, "https://2130706433/", false),
            (remote, "https://[64:ff9b:1::a00:1]/", false),
            (remote, "https://[2001::1]/", false),
            (remote, "https://[2001:db8::1]/", false),
            (remote, "https://[100::1]/", false),
            (remote, "https://[3fff::1]/", false),
            (remote, "https://203.0.113.5/", false),
            (remote, "https://192.88.99.1/", false),
            (remote, "https://[2600::1]/", true),
            (remote, "https://[64:ff9b::808:808]/", true),
            (remote, "https://intranet.example/", false),
            (remote, "https://mixed.example/", false),
            (remote, "https://empty.example/", false),
            (remote, "https://broken.example/", false),
            (remote, "https://localhost/", false),
            (remote, "https://foo.localhost./", false),
            (remote, "https://LocalHost./", false),
            (remote, "https://0x7f.1/", false),
            (remote, "https://10.0.0.1./", false),
            (remote, "https://[::a00:1]/", false),
            // Teredo carrying 8.8.8.8 as server and client.
            (remote, "https://[2001:0:808:808::f7f7:f7f7]/", false),
            (remote, "https://user:pass@cdn.example/", false),
            (remote, "/files/card.png", false),
            (remote, &long, false),
            ("http://127.0.0.1:3000", "http://127.0.0.1:9000/", true),
            ("http://127.0.0.1:3000", "http://localhost:9000/", true),
            (
                "http://127.0.0.1:3000",
                "http://[::ffff:127.0.0.1]:9000/",
                true,
            ),
            ("http://127.0.0.1:3000", "https://cdn.example", true),
            ("http://127.0.0.1:3000", "https://169.254.169.254/", false),
            ("http://127.0.0.1:3000", "http://cdn.example", false),
        ];
        for (server, location, ok) in rows {
            assert_eq!(
                follows(server, location).await,
                *ok,
                "{server} -> {location}"
            );
        }
        // Every checked address comes back, for the download to pin.
        let server = server_url(remote).unwrap();
        let t = redirect_target(&server, "https://cdn.example/a.png", &FakeDns)
            .await
            .unwrap();
        assert_eq!(t.url.as_str(), "https://cdn.example/a.png");
        assert_eq!(
            t.addrs,
            ["93.184.216.34:443", "[2606:2800:220:1::1]:443"].map(|a| a.parse().unwrap())
        );
    }

    /// The allowed set, written out from D14 independently of the code: IPv4 outside every listed
    /// range; IPv6 as its mapped or NAT64 IPv4, else inside 2000::/3 minus four ranges.
    fn d14_allows(ip: IpAddr) -> bool {
        fn within(addr: u128, cidr: &str) -> bool {
            let (net, len) = cidr.split_once('/').unwrap();
            let len: u32 = len.parse().unwrap();
            let (net, bits) = match net.parse::<IpAddr>().unwrap() {
                IpAddr::V4(n) => (u128::from(u32::from(n)), 32),
                IpAddr::V6(n) => (u128::from(n), 128),
            };
            len == 0 || addr >> (bits - len) == net >> (bits - len)
        }
        const V4: &[&str] = &[
            "0.0.0.0/8",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "127.0.0.0/8",
            "168.63.129.16/32",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.0.0.0/24",
            "192.0.2.0/24",
            "192.88.99.0/24",
            "192.168.0.0/16",
            "198.18.0.0/15",
            "198.51.100.0/24",
            "203.0.113.0/24",
            "224.0.0.0/4",
            "240.0.0.0/4",
        ];
        let v4 = |a: u32| !V4.iter().any(|c| within(u128::from(a), c));
        match ip {
            IpAddr::V4(a) => v4(u32::from(a)),
            IpAddr::V6(a) => {
                let a = u128::from(a);
                if within(a, "::ffff:0:0/96") || within(a, "64:ff9b::/96") {
                    return v4(a as u32);
                }
                within(a, "2000::/3")
                    && !["2001::/23", "2001:db8::/32", "2002::/16", "3fff::/20"]
                        .iter()
                        .any(|c| within(a, c))
            }
        }
    }

    #[tokio::test]
    async fn redirect_target_sweep() {
        let mut state: u64 = 0x0bad_c0de_dead_beef;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        // Prefixes a uniform draw would almost never hit.
        const V6: &[u128] = &[
            0,
            0xffff << 32,
            0x0064_ff9b << 96,
            0x0064_ff9b_0001 << 80,
            0x0100 << 112,
            0x2001 << 112,
            0x2001_0db8 << 96,
            0x2002 << 112,
            0x2600 << 112,
            0x3fff << 112,
            0xfc00 << 112,
            0xfe80 << 112,
            0xff02 << 112,
        ];
        let server = server_url("https://cms.example.com").unwrap();
        let (mut accepted, mut refused) = (0, 0);
        for _ in 0..50_000 {
            let r = next();
            let ip = match r % 3 {
                0 => IpAddr::V4(Ipv4Addr::from((r >> 32) as u32)),
                1 => IpAddr::V6(Ipv6Addr::from(
                    (u128::from(next()) << 64) | u128::from(next()),
                )),
                _ => {
                    let prefix = V6[(r >> 8) as usize % V6.len()];
                    let tail = if r & 0x10 == 0 {
                        u128::from(next() as u32)
                    } else {
                        (u128::from(next()) << 64 | u128::from(next())) >> 16
                    };
                    IpAddr::V6(Ipv6Addr::from(prefix | tail))
                }
            };
            let location = match ip {
                IpAddr::V4(a) => format!("https://{a}/"),
                IpAddr::V6(a) => format!("https://[{a}]/"),
            };
            match redirect_target(&server, &location, &FakeDns).await {
                Ok(t) => {
                    accepted += 1;
                    assert!(d14_allows(ip), "{location} was accepted");
                    assert!(t.addrs.iter().all(|a| d14_allows(a.ip())), "{location}");
                }
                Err(_) => {
                    refused += 1;
                    assert!(!d14_allows(ip), "{location} was refused");
                }
            }
        }
        assert!(
            accepted > 10_000 && refused > 10_000,
            "{accepted} {refused}"
        );
    }

    #[test]
    fn debug_output_never_shows_the_key() {
        let client = client(server_url("https://cms.example.com").unwrap());
        assert!(!format!("{client:?}").contains("tcy_test"));
    }
}
