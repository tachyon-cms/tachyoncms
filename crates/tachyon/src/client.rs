//! Shared by the client commands: commands that talk to a running server over HTTP with an API
//! key and never touch the database.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

pub use reqwest::Method;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::{StatusCode, redirect};
use serde_json::Value;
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
    /// Uploads and downloads: no total, 60 s idle.
    #[allow(dead_code)] // read by `request`, which image uploads (step 10) call
    long: reqwest::Client,
    /// For a download's first request, which a later step sends without the default header,
    /// and to hide the key in a server's words.
    key: String,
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
}

/// The most of a server's words an error line quotes.
const QUOTED: usize = 1024;

/// The most a JSON answer may hold (spec M12): a hostile or broken server can't fill memory.
pub const MAX_JSON: usize = 16 << 20;

/// Builds the clients for `base`, sending `key` on every request and following no redirects.
pub fn connect(base: Url, key: &str) -> Result<Client, Fatal> {
    let loopback = is_loopback(&base);
    let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| Fatal("TACHYON_API_KEY has characters a request header can't carry".into()))?;
    auth.set_sensitive(true);
    let headers = HeaderMap::from_iter([(AUTHORIZATION, auth)]);
    let build = |timeouts: fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder| {
        let mut b = reqwest::Client::builder()
            .default_headers(headers.clone())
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
        api: build(|b| b.timeout(Duration::from_secs(120)))?,
        long: build(|b| b.read_timeout(Duration::from_secs(60)))?,
        base,
        loopback,
        key: key.to_owned(),
    })
}

/// The pause before a GET is resent after a connect error, or a 502/503/504 without
/// `Retry-After`.
const RETRY_PAUSE: Duration = Duration::from_millis(500);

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
        self.call(Method::GET, path, None).await.map(|(v, _)| v)
    }

    /// [`Client::get_json`], with the answer's size in bytes.
    pub async fn get_json_sized(&self, path: &str) -> Result<(Value, usize), Failure> {
        self.call(Method::GET, path, None).await
    }

    /// Sends `body` as JSON. Never retried: a re-run finds what a lost request made.
    pub async fn send_json(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        self.call(method, path, Some(body)).await.map(|(v, _)| v)
    }

    /// A request on the uploads-and-downloads client, for multipart uploads.
    #[allow(dead_code)] // image uploads (step 10) call it
    pub fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, Fatal> {
        Ok(self.long.request(method, api_url(&self.base, path)?))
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
            Err(Failure::TooBig) => Err(not_ours(200)),
            Err(Failure::Stopped(f)) => Err(f),
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(Value, usize), Failure> {
        let url = api_url(&self.base, path).map_err(Failure::Stopped)?;
        // Spec D15: only a GET is ever resent.
        let get = method == Method::GET;
        let (mut retries, mut waited) = (0, false);
        loop {
            let mut req = self.api.request(method.clone(), url.clone());
            if let Some(body) = body {
                req = req.json(body);
            }
            let res = match req.send().await {
                Ok(res) => res,
                Err(e) if get && e.is_connect() && retries < 2 => {
                    retries += 1;
                    tokio::time::sleep(RETRY_PAUSE).await;
                    continue;
                }
                Err(e) => return Err(Failure::Stopped(self.unreachable(&e))),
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
            let bytes = self.capped(res).await?;
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes)
                    .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
            };
            return if status.is_success() {
                Ok((body, bytes.len()))
            } else {
                Err(Failure::Status {
                    status: status.as_u16(),
                    body,
                })
            };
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

    /// "couldn't reach <server>: <reason>", the reason being the innermost cause.
    fn unreachable(&self, e: &reqwest::Error) -> Fatal {
        Fatal(format!(
            "couldn't reach {}: {}",
            server_name(&self.base),
            innermost(e)
        ))
    }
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

    #[test]
    fn debug_output_never_shows_the_key() {
        let client = client(server_url("https://cms.example.com").unwrap());
        assert!(!format!("{client:?}").contains("tcy_test"));
    }
}
