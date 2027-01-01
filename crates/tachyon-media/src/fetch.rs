//! Fetching a file from a URL the caller names (`pasteURL`) into a spool file, without
//! letting that URL reach the server's own network.
//!
//! Each hop is checked before it's sent: `http` or `https`, no user name or password, a
//! host, on the collection's `allowList`. Its host is then resolved once, through a resolver
//! that refuses a name with any non-public address, and the connection goes to the addresses
//! that resolver returned, so a name can't answer differently once checked. An address
//! written into the URL is checked the same way. Redirects are followed by hand, at most
//! `MAX_REDIRECTS`, each one a new hop. Proxies from the environment are ignored, bodies
//! aren't decompressed, and the whole fetch is bounded by one timeout.
//!
//! A collection's `skipSafeFetch` turns the address check off only when the host allows
//! it (`allowing_skip`, from `[uploads] allow_skip_safe_fetch`); otherwise it's ignored.
//!
//! `fetch_listed`, for an import, takes its own list of hosts in place of a collection's
//! `pasteURL`, and always goes through the guard.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};
use tachyon_core::net::is_public_addr;
use tachyon_core::uploads::{
    PasteUrl, SkipSafeFetch, Upload, UrlPattern, pattern_host, sanitize_filename,
};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use url::{Host, Url};

/// How much of a file is kept in memory for sniffing.
pub const HEAD: usize = 8 * 1024;
/// The longest URL a fetch takes, on any hop. A browser or CDN URL never needs more, and
/// it bounds every check made on one.
pub const MAX_URL: usize = 8 * 1024;
/// The most redirects a fetch follows.
pub const MAX_REDIRECTS: usize = 5;
/// What a target on a non-public address is refused with. It never names the address.
pub const PRIVATE: &str = "this URL points at a private address";
/// What `fetch_listed` refuses a host that isn't on its list with.
pub const OFF_LIST: &str = "this URL's host isn't on the import's list";

/// A file written to a temporary file that's deleted when this is dropped.
pub struct Spool {
    pub file: NamedTempFile,
    pub len: u64,
    /// The first `HEAD` bytes, for sniffing.
    pub head: Vec<u8>,
    /// The name it came under, sanitised.
    pub name: String,
    /// The SHA-256 of the bytes as they came, in lowercase hex; `None` when whoever
    /// spooled them had no use for it.
    pub sha256: Option<String>,
}

/// Why a fetch failed. None of them carry the resolved address or what the server sent.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The URL, or a redirect, isn't one this fetch may follow.
    #[error("{0}")]
    Refused(String),
    /// The file is over this many bytes.
    #[error("the file is over this collection's limit of {0} bytes")]
    TooLarge(u64),
    #[error("the server answered {0}")]
    Status(u16),
    #[error("the server didn't send the file in time")]
    Timeout,
    /// The connection couldn't be made, or broke.
    #[error("couldn't fetch this URL")]
    Unreachable,
    /// The spool file couldn't be written.
    #[error("can't spool a fetched file: {0}")]
    Io(String),
}

/// A client for fetches made for someone else; see the module docs.
#[derive(Clone)]
pub struct SafeFetch {
    /// Resolves through `Guard`.
    guarded: Client,
    /// For URLs `skipSafeFetch` names.
    open: Client,
    timeout: Duration,
    /// Whether `skipSafeFetch` is honoured; off, every hop goes through the guard.
    allow_skip: bool,
}

impl SafeFetch {
    /// With the system's resolver, each fetch bounded by `timeout`.
    pub fn new(timeout: Duration) -> Result<Self, String> {
        Self::with_resolver(timeout, Arc::new(System))
    }

    /// With `resolver` in place of the system's, which tests use to give names addresses.
    pub fn with_resolver(timeout: Duration, resolver: Arc<dyn Resolve>) -> Result<Self, String> {
        let client = |r: Arc<dyn Resolve>| {
            Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd()
                // One fetch per paste: an idle socket kept per host would only hold a file
                // descriptor, for as many hosts as a caller can name.
                .pool_max_idle_per_host(0)
                .dns_resolver(r)
                .build()
                .map_err(|e| format!("can't set up the URL fetch client: {e}"))
        };
        Ok(Self {
            guarded: client(Arc::new(Guard(resolver.clone())))?,
            open: client(resolver)?,
            timeout,
            allow_skip: false,
        })
    }

    /// Honours a collection's `skipSafeFetch` when `allow` is set, as `[uploads]
    /// allow_skip_safe_fetch` says. Off by default: a schema alone can't turn the guard off.
    pub fn allowing_skip(mut self, allow: bool) -> Self {
        self.allow_skip = allow;
        self
    }

    /// Fetches `url` for upload collection `u` into a new spool file in `dir`, named by
    /// `url`'s last path segment. Refused one byte past `cap`. On any failure the spool file
    /// is gone.
    pub async fn to_spool(
        &self,
        url: &Url,
        u: &Upload,
        cap: u64,
        dir: &Path,
    ) -> Result<Spool, FetchError> {
        // Dropped on timeout, the spool file with it.
        tokio::time::timeout(self.timeout, self.fetch(url, u, cap, dir))
            .await
            .map_err(|_| FetchError::Timeout)?
    }

    /// Whether `u`'s `skipSafeFetch` would skip the guard for `url`, which passes every other
    /// check, but is ignored because the host doesn't allow it. Nothing is fetched.
    pub fn skip_ignored(&self, url: &Url, u: &Upload) -> bool {
        !self.allow_skip && matches!(guarded(url, u, true), Ok(false))
    }

    /// Fetches `url` into a new spool file in `dir`, as `to_spool` does, but with every
    /// hop's host checked against `allow` (exact hosts, compared ignoring ASCII case; `www.`
    /// isn't implied; the port isn't part of the list) in place of a collection's
    /// `pasteURL`, and every hop through the guard:
    /// `skipSafeFetch` never applies. Entries must be in `Url::host_str` form: punycode for
    /// an internationalised host, so `bücher.test` never matches `xn--bcher-kva.test`.
    pub async fn fetch_listed(
        &self,
        url: &Url,
        allow: &[String],
        cap: u64,
        dir: &Path,
    ) -> Result<Spool, FetchError> {
        let hop = |at: &Url| listed(at, allow).map(|()| &self.guarded);
        tokio::time::timeout(self.timeout, self.hops(url, cap, dir, hop))
            .await
            .map_err(|_| FetchError::Timeout)?
    }

    async fn fetch(
        &self,
        url: &Url,
        u: &Upload,
        cap: u64,
        dir: &Path,
    ) -> Result<Spool, FetchError> {
        self.hops(url, cap, dir, |at| {
            Ok(if guarded(at, u, self.allow_skip)? {
                &self.guarded
            } else {
                &self.open
            })
        })
        .await
    }

    /// Follows `url`'s redirects, each hop first passing `check`, which names the client
    /// to send it with, then spools the file.
    async fn hops<'a>(
        &'a self,
        url: &Url,
        cap: u64,
        dir: &Path,
        check: impl Fn(&Url) -> Result<&'a Client, FetchError>,
    ) -> Result<Spool, FetchError> {
        let (mut at, mut hops) = (url.clone(), 0);
        let mut res = loop {
            let client = check(&at)?;
            let res = client.get(at.clone()).send().await.map_err(failed)?;
            if !matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                break res;
            }
            if hops == MAX_REDIRECTS {
                return Err(FetchError::Refused(format!(
                    "this URL redirects more than {MAX_REDIRECTS} times"
                )));
            }
            hops += 1;
            let location = res.headers().get(LOCATION).and_then(|l| l.to_str().ok());
            // Measured before it's parsed, as the first URL is.
            if location.is_some_and(|l| l.len() > MAX_URL) {
                return Err(FetchError::Refused("this URL is too long".into()));
            }
            at = location.and_then(|l| at.join(l).ok()).ok_or_else(|| {
                FetchError::Refused("this URL redirects without saying where".into())
            })?;
        };
        if res.status() != StatusCode::OK {
            return Err(FetchError::Status(res.status().as_u16()));
        }
        if res.content_length().is_some_and(|n| n > cap) {
            return Err(FetchError::TooLarge(cap));
        }
        let io = |e: std::io::Error| FetchError::Io(e.to_string());
        let file = crate::spool_in(dir).map_err(io)?;
        let mut out = tokio::fs::File::from_std(file.as_file().try_clone().map_err(io)?);
        let (mut head, mut len) = (Vec::with_capacity(HEAD), 0u64);
        let mut hash = Sha256::new();
        // On any error `file` is dropped, which deletes it.
        while let Some(chunk) = res.chunk().await.map_err(failed)? {
            len += chunk.len() as u64;
            if len > cap {
                return Err(FetchError::TooLarge(cap));
            }
            let room = HEAD - head.len();
            head.extend_from_slice(&chunk[..room.min(chunk.len())]);
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(io)?;
        }
        out.flush().await.map_err(io)?;
        Ok(Spool {
            file,
            len,
            head,
            name: filename_of(url),
            sha256: Some(crate::sha256_finish(hash)),
        })
    }
}

/// Whether `url` may be fetched for `u`, and whether through the guard: `false` when
/// `skipSafeFetch` names it and `allow_skip` honours it.
fn guarded(url: &Url, u: &Upload, allow_skip: bool) -> Result<bool, FetchError> {
    let refused = |m: &str| Err(FetchError::Refused(m.into()));
    let host = checked(url)?;
    match &u.paste_url {
        PasteUrl::Off => return refused("this collection doesn't take URLs"),
        PasteUrl::AllowList(list) if !pattern_allows(list, url) => {
            return refused("this URL isn't on this collection's pasteURL allowList");
        }
        _ => {}
    }
    let skip = allow_skip
        && match &u.skip_safe_fetch {
            SkipSafeFetch::No => false,
            SkipSafeFetch::All => true,
            SkipSafeFetch::AllowList(list) => pattern_allows(list, url),
        };
    if !skip && private_literal(&host) {
        return refused(PRIVATE);
    }
    Ok(!skip)
}

/// Whether `url` may be fetched for an import allowing `allow`'s hosts. The guard always
/// runs after this.
fn listed(url: &Url, allow: &[String]) -> Result<(), FetchError> {
    let host = checked(url)?;
    // `url` holds a domain in lowercase, punycoded; an address as it's written in a URL.
    let name = url.host_str().unwrap_or_default();
    if !allow.iter().any(|a| a.eq_ignore_ascii_case(name)) {
        return Err(FetchError::Refused(OFF_LIST.into()));
    }
    if private_literal(&host) {
        return Err(FetchError::Refused(PRIVATE.into()));
    }
    Ok(())
}

/// The checks every hop gets, whatever it's fetched for: its length, `http` or `https`, no
/// user name or password, and a host, which it returns.
fn checked(url: &Url) -> Result<Host<&str>, FetchError> {
    let refused = |m: &str| Err(FetchError::Refused(m.into()));
    if url.as_str().len() > MAX_URL {
        return refused("this URL is too long");
    }
    if !matches!(url.scheme(), "http" | "https") {
        return refused("only http and https URLs can be fetched");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return refused("a URL with a user name or password can't be fetched");
    }
    match url.host() {
        Some(Host::Domain("")) | None => refused("this URL has no host"),
        Some(h) => Ok(h),
    }
}

/// Whether `host` is an address, written in the URL, that isn't public. A name is checked
/// as it's resolved instead, by `Guard`.
fn private_literal(host: &Host<&str>) -> bool {
    let ip: std::net::IpAddr = match *host {
        Host::Ipv4(ip) => ip.into(),
        Host::Ipv6(ip) => ip.into(),
        Host::Domain(_) => return false,
    };
    !is_public_addr(ip)
}

/// What a failed request was: refused by the guard, too slow, or unreachable. Its own text,
/// which can name the address, isn't kept.
fn failed(e: reqwest::Error) -> FetchError {
    if e.is_timeout() {
        return FetchError::Timeout;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(s) = source {
        if s.is::<PrivateAddress>() {
            return FetchError::Refused(PRIVATE.into());
        }
        source = s.source();
    }
    FetchError::Unreachable
}

/// Whether any of `patterns` matches `url`, as `allowList` and `skipSafeFetch` entries do.
/// `protocol` is `https` when unset, in any case; `hostname` takes a leading `*.` for one
/// label or `**.` for any number; `pathname` takes `*` within a segment, `**` across them,
/// and a trailing `/` that may be left off; `port` matches exactly, and unset means the
/// protocol's default port only; `search` matches exactly. An empty value is unset.
pub fn pattern_allows(patterns: &[UrlPattern], url: &Url) -> bool {
    let set = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
    patterns.iter().any(|p| {
        let protocol = set(&p.protocol).unwrap_or_else(|| "https".into());
        // `url` holds no port when it's the scheme's default.
        let port = url.port_or_known_default().map(|p| p.to_string());
        let search = url.query().map(|q| format!("?{q}")).unwrap_or_default();
        // A URL's scheme is lowercase; a pattern's is read without case, as its host is.
        protocol
            .trim_end_matches(':')
            .eq_ignore_ascii_case(url.scheme())
            && host_matches(&p.hostname, url.host_str().unwrap_or_default())
            && match set(&p.port) {
                Some(want) => Some(want) == port,
                None => url.port().is_none(),
            }
            && set(&p.search).is_none_or(|want| want == search)
            && set(&p.pathname).is_none_or(|want| path_matches(&want, url.path()))
    })
}

/// `host`, as `url` gives it, against a pattern's hostname; both are read the same way
/// (`pattern_host`), and a pattern that isn't a hostname matches nothing.
fn host_matches(pattern: &str, host: &str) -> bool {
    let Ok(pattern) = pattern_host(pattern) else {
        return false;
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if let Some(base) = pattern.strip_prefix("**.") {
        host.strip_suffix(base)
            .and_then(|s| s.strip_suffix('.'))
            .is_some_and(|labels| !labels.is_empty())
    } else if let Some(base) = pattern.strip_prefix("*.") {
        host.strip_suffix(base)
            .and_then(|s| s.strip_suffix('.'))
            .is_some_and(|label| !label.is_empty() && !label.contains('.'))
    } else {
        pattern == host
    }
}

/// `path` against a `pathname` glob.
fn path_matches(pattern: &str, path: &str) -> bool {
    let (pattern, slash) = match pattern.strip_suffix('/') {
        Some(p) if !p.is_empty() => (p, true),
        _ => (pattern, false),
    };
    let path = if slash {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    };
    glob(pattern.as_bytes(), path.as_bytes())
}

/// A `pathname` glob's pieces.
#[derive(Clone, Copy, PartialEq)]
enum Piece {
    Byte(u8),
    /// `*`: anything but `/`.
    Star,
    /// `**`: anything.
    Stars,
}

/// Whether `s` matches glob `p`, in O(|p|·|s|) time with no recursion: one row of "the
/// first j pieces match what's been read" per byte of `s`. A two-pointer match that
/// backtracks to the last star alone can't be used, as a `*` that can't cross a `/` may
/// need an earlier `**` to take it.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let mut pieces = Vec::with_capacity(p.len());
    let mut i = 0;
    while i < p.len() {
        match (p[i], p.get(i + 1)) {
            (b'*', Some(b'*')) => {
                pieces.push(Piece::Stars);
                i += 2;
            }
            (b'*', _) => {
                pieces.push(Piece::Star);
                i += 1;
            }
            (c, _) => {
                pieces.push(Piece::Byte(c));
                i += 1;
            }
        }
    }
    // Matching nothing so far: only stars.
    let mut row = vec![false; pieces.len() + 1];
    row[0] = true;
    for (j, piece) in pieces.iter().enumerate() {
        row[j + 1] = row[j] && !matches!(piece, Piece::Byte(_));
    }
    let mut next = vec![false; pieces.len() + 1];
    for &c in s {
        next[0] = false;
        for (j, piece) in pieces.iter().enumerate() {
            next[j + 1] = match *piece {
                Piece::Byte(b) => row[j] && b == c,
                // Empty here, or taking `c` too.
                Piece::Star => next[j] || (row[j + 1] && c != b'/'),
                Piece::Stars => next[j] || row[j + 1],
            };
        }
        std::mem::swap(&mut row, &mut next);
    }
    row[pieces.len()]
}

/// `url`'s last path segment, percent-decoded and sanitised.
fn filename_of(url: &Url) -> String {
    let last = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or_default();
    let b = last.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit));
        match (b[i], hex) {
            (b'%', Some(h)) => {
                out.push(
                    u8::from_str_radix(std::str::from_utf8(h).unwrap_or("0"), 16).unwrap_or(0),
                );
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    sanitize_filename(&String::from_utf8_lossy(&out))
}

/// The guard's refusal, found again in the request's error.
#[derive(Debug, thiserror::Error)]
#[error("{PRIVATE}")]
struct PrivateAddress;

/// Resolves through another resolver, refusing a name with any non-public address.
struct Guard(Arc<dyn Resolve>);

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        let inner = self.0.resolve(name);
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = inner.await?.collect();
            if addrs.iter().any(|a| !is_public_addr(a.ip())) {
                return Err(Box::new(PrivateAddress) as _);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// The system's resolver.
struct System;

impl Resolve for System {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(json: serde_json::Value) -> Vec<UrlPattern> {
        vec![serde_json::from_value(json).unwrap()]
    }

    fn allows(p: serde_json::Value, url: &str) -> bool {
        pattern_allows(&pattern(p), &Url::parse(url).unwrap())
    }

    #[test]
    fn patterns_match_as_documented() {
        let host = serde_json::json!({"hostname": "example.com"});
        assert!(allows(host.clone(), "https://example.com/a.png"));
        assert!(
            !allows(host.clone(), "http://example.com/a.png"),
            "https unless set"
        );
        assert!(!allows(host.clone(), "https://a.example.com/"));
        // Without a port, the protocol's default port only.
        assert!(allows(host.clone(), "https://example.com:443/"));
        assert!(!allows(host, "https://example.com:8443/"));
        let http = serde_json::json!({"protocol": "http", "hostname": "example.com"});
        assert!(allows(http.clone(), "http://example.com:80/"));
        // A scheme is read without case, as a URL's is.
        let upper = serde_json::json!({"protocol": "HTTPS:", "hostname": "example.com"});
        assert!(allows(upper.clone(), "https://example.com/"));
        assert!(!allows(upper, "http://example.com/"));
        assert!(!allows(http, "http://example.com:8080/"));
        // With one, that port alone, the default included when it's named.
        let port = serde_json::json!({"hostname": "example.com", "port": "8443"});
        assert!(allows(port.clone(), "https://example.com:8443/"));
        assert!(!allows(port.clone(), "https://example.com/"));
        assert!(!allows(port, "https://example.com:9443/"));
        let named = serde_json::json!({"hostname": "example.com", "port": "443"});
        assert!(allows(named.clone(), "https://example.com/"));
        assert!(allows(named, "https://example.com:443/"));
        let one = serde_json::json!({"hostname": "*.example.com"});
        assert!(allows(one.clone(), "https://a.example.com/"));
        assert!(!allows(one.clone(), "https://a.b.example.com/"));
        assert!(!allows(one.clone(), "https://example.com/"));
        assert!(!allows(one, "https://aexample.com/"));
        let any = serde_json::json!({"hostname": "**.example.com"});
        assert!(allows(any.clone(), "https://a.b.example.com/"));
        assert!(!allows(any.clone(), "https://example.com/"));
        assert!(!allows(any, "https://evil-example.com/"));
        let full = serde_json::json!({
            "protocol": "http", "hostname": "127.0.0.1", "port": "8080",
            "pathname": "/images/*", "search": "?v=1"
        });
        assert!(allows(
            full.clone(),
            "http://127.0.0.1:8080/images/a.png?v=1"
        ));
        assert!(!allows(
            full.clone(),
            "http://127.0.0.1:8081/images/a.png?v=1"
        ));
        assert!(!allows(
            full.clone(),
            "http://127.0.0.1:8080/images/a/b.png?v=1"
        ));
        assert!(!allows(full.clone(), "http://127.0.0.1:8080/images/a.png"));
        assert!(!allows(full, "http://127.0.0.1:8080/other/a.png?v=1"));
        let deep = serde_json::json!({"hostname": "x.io", "pathname": "/a/**"});
        assert!(allows(deep.clone(), "https://x.io/a/b/c.png"));
        assert!(!allows(deep, "https://x.io/b/c.png"));
        let slash = serde_json::json!({"hostname": "x.io", "pathname": "/a/"});
        assert!(allows(slash.clone(), "https://x.io/a"));
        assert!(allows(slash, "https://x.io/a/"));
        let empty = serde_json::json!({"hostname": "x.io", "port": "", "pathname": ""});
        assert!(allows(empty.clone(), "https://x.io/any"));
        assert!(
            !allows(empty, "https://x.io:9/any"),
            "an empty port is unset"
        );
    }

    /// However many wildcards and however long the path, matching is linear in the path.
    #[test]
    fn a_long_path_matches_quickly() {
        let started = crate::fixtures::cpu_time();
        let p = serde_json::json!({"hostname": "x.io", "pathname": "/i/*-*-*.png"});
        let long = format!("https://x.io/i/{}", "-".repeat(100_000));
        assert!(!allows(p.clone(), &long));
        assert!(allows(p, &format!("{long}.png")));
        let deep = serde_json::json!({"hostname": "x.io", "pathname": "/**/**/**/x"});
        assert!(!allows(
            deep,
            &format!("https://x.io/{}", "a/".repeat(50_000))
        ));
        let took = crate::fixtures::cpu_time() - started;
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }

    /// The recursive matcher `glob` replaced, kept as the reference for what a glob means.
    fn slow_glob(p: &[u8], s: &[u8]) -> bool {
        match p {
            [] => s.is_empty(),
            [b'*', b'*', rest @ ..] => (0..=s.len()).any(|i| slow_glob(rest, &s[i..])),
            [b'*', rest @ ..] => (0..=s.len())
                .take_while(|i| *i == 0 || s[i - 1] != b'/')
                .any(|i| slow_glob(rest, &s[i..])),
            [c, rest @ ..] => s.first() == Some(c) && slow_glob(rest, &s[1..]),
        }
    }

    /// `glob` agrees with the recursive matcher on short patterns and paths, fixed seed.
    #[test]
    fn glob_agrees_with_the_recursive_matcher() {
        let mut seed: u64 = 0x5eed;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..50_000 {
            let mut word = |alphabet: &[u8], most: usize| -> Vec<u8> {
                (0..next(most))
                    .map(|_| alphabet[next(alphabet.len())])
                    .collect()
            };
            let p = word(b"ab/*", 8);
            let s = word(b"ab/", 10);
            assert_eq!(
                glob(&p, &s),
                slow_glob(&p, &s),
                "{:?} {:?}",
                String::from_utf8_lossy(&p),
                String::from_utf8_lossy(&s)
            );
        }
    }

    /// Hostnames compare as the URL reads them: case, punycode, one trailing dot and IPv6
    /// brackets don't matter on either side.
    #[test]
    fn hostnames_are_normalised_on_both_sides() {
        let host = |h: &str| serde_json::json!({"protocol": "http", "hostname": h});
        for (pattern, url) in [
            ("example.com", "http://example.com./"),
            ("Example.COM.", "http://example.com/"),
            ("bücher.de", "http://bücher.de/"),
            ("bücher.de", "http://xn--bcher-kva.de/"),
            ("xn--bcher-kva.de", "http://BÜCHER.de/"),
            ("*.bücher.de", "http://a.bücher.de./"),
            ("**.example.com", "http://a.b.example.com./"),
            ("::1", "http://[::1]/"),
            ("[::1]", "http://[0:0::1]/"),
            ("2001:DB8::1", "http://[2001:db8:0::1]/"),
            ("127.1", "http://127.0.0.1/"),
        ] {
            assert!(allows(host(pattern), url), "{pattern} vs {url}");
        }
        assert!(!allows(host("example.com"), "http://example.com../"));
        assert!(!allows(host("::1"), "http://[::2]/"));
        assert!(
            !allows(host("exa mple.com"), "http://example.com/"),
            "fails closed"
        );
    }

    #[test]
    fn filenames_come_from_the_last_segment() {
        let name = |u: &str| filename_of(&Url::parse(u).unwrap());
        assert_eq!(name("https://x.io/a/my%20cat.png?x=1"), "my cat.png");
        assert_eq!(name("https://x.io/a/..%2F..%2Fetc%2Fpasswd"), "passwd");
        assert_eq!(name("https://x.io/"), "file");
        assert_eq!(name("https://x.io/%zz%2"), "%zz%2");
    }

    #[test]
    fn hops_are_checked_before_they_are_sent() {
        let u = Upload::default();
        let refusal = |url: &str| match guarded(&Url::parse(url).unwrap(), &u, true) {
            Err(FetchError::Refused(m)) => m,
            other => panic!("{url}: {other:?}"),
        };
        assert!(refusal("ftp://example.com/a").contains("http and https"));
        assert!(refusal("file:///etc/passwd").contains("http and https"));
        assert!(refusal("https://user:pw@example.com/").contains("user name"));
        assert!(refusal("https://user@example.com/").contains("user name"));
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL));
        assert_eq!(refusal(&long), "this URL is too long");
        for private in [
            "http://127.0.0.1/",
            "http://[::1]/",
            "http://169.254.169.254/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://[::ffff:10.0.0.1]/",
            "http://0/",
        ] {
            assert_eq!(refusal(private), PRIVATE, "{private}");
        }
        assert!(matches!(
            guarded(&Url::parse("https://example.com/").unwrap(), &u, true),
            Ok(true)
        ));
        let skip = Upload {
            skip_safe_fetch: SkipSafeFetch::All,
            ..Upload::default()
        };
        assert!(matches!(
            guarded(&Url::parse("http://127.0.0.1/").unwrap(), &skip, true),
            Ok(false)
        ));
        // Without the host's consent the schema's skipSafeFetch is ignored.
        assert!(matches!(
            guarded(&Url::parse("http://127.0.0.1/").unwrap(), &skip, false),
            Err(FetchError::Refused(m)) if m == PRIVATE
        ));
        // skipSafeFetch reads its patterns the same way: no port, the default port only.
        let skip_one = Upload {
            skip_safe_fetch: SkipSafeFetch::AllowList(pattern(
                serde_json::json!({"protocol": "http", "hostname": "127.0.0.1"}),
            )),
            ..Upload::default()
        };
        assert!(matches!(
            guarded(&Url::parse("http://127.0.0.1/").unwrap(), &skip_one, true),
            Ok(false)
        ));
        assert_eq!(refusal_for("http://127.0.0.1:8080/", &skip_one), PRIVATE);
        // The list form too is ignored without the host's consent, for the host it lists.
        assert!(matches!(
            guarded(&Url::parse("http://127.0.0.1/").unwrap(), &skip_one, false),
            Err(FetchError::Refused(m)) if m == PRIVATE
        ));
        let strict = SafeFetch::new(Duration::from_secs(1)).unwrap();
        let open = strict.clone().allowing_skip(true);
        let listed = Url::parse("http://127.0.0.1/").unwrap();
        assert!(strict.skip_ignored(&listed, &skip_one));
        assert!(strict.skip_ignored(&listed, &skip));
        assert!(!open.skip_ignored(&listed, &skip_one));
        assert!(!strict.skip_ignored(&Url::parse("http://127.0.0.1:8080/").unwrap(), &skip_one));
        assert!(!strict.skip_ignored(&listed, &Upload::default()));
        // Skipping the guard never skips the allowList.
        let listed = Upload {
            paste_url: PasteUrl::AllowList(pattern(serde_json::json!({"hostname": "example.com"}))),
            skip_safe_fetch: SkipSafeFetch::All,
            ..Upload::default()
        };
        assert!(refusal_for("http://127.0.0.1/", &listed).contains("allowList"));
        assert!(refusal_for("https://other.com/", &listed).contains("allowList"));
        assert!(matches!(
            guarded(&Url::parse("https://example.com/").unwrap(), &listed, true),
            Ok(false)
        ));
    }

    /// Gives every name 127.0.0.1.
    struct Loopback;

    impl Resolve for Loopback {
        fn resolve(&self, _: Name) -> Resolving {
            let addrs = vec![SocketAddr::from(([127, 0, 0, 1], 0))];
            Box::pin(async move { Ok(Box::new(addrs.into_iter()) as Addrs) })
        }
    }

    /// A `SafeFetch` whose guarded client is the open one, every name resolving to
    /// 127.0.0.1, so a test server can be reached by name: only this module can build one,
    /// and only its tests do.
    fn unguarded() -> SafeFetch {
        let mut f = SafeFetch::with_resolver(Duration::from_secs(10), Arc::new(Loopback)).unwrap();
        f.guarded = f.open.clone();
        f
    }

    async fn listed(
        url: &str,
        allow: &[String],
        cap: u64,
    ) -> (Result<Spool, FetchError>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let out = unguarded()
            .fetch_listed(&Url::parse(url).unwrap(), allow, cap, dir.path())
            .await;
        if out.is_err() {
            assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        }
        (out, dir)
    }

    fn ok(body: &[u8]) -> Vec<Vec<u8>> {
        vec![crate::fixtures::response(
            "200 OK",
            &[&format!("Content-Length: {}", body.len())],
            body,
        )]
    }

    fn redirect(to: &str) -> Vec<Vec<u8>> {
        vec![crate::fixtures::response(
            "302 Found",
            &[&format!("Location: {to}"), "Content-Length: 0"],
            b"",
        )]
    }

    #[tokio::test]
    async fn fetch_listed_refuses_a_redirect_to_a_host_off_the_list() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let off = crate::fixtures::serve(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ok(b"off the list")
        })
        .await;
        let on = crate::fixtures::serve(move |path| match path {
            "/off" => redirect(&format!("http://off.test:{}/", off.port())),
            "/private" => redirect("http://10.0.0.5/"),
            "/on" => redirect("/file"),
            _ => ok(b"listed"),
        })
        .await;
        let allow = vec!["on.test".to_owned()];
        let (out, _dir) = listed(&format!("http://on.test:{}/on", on.port()), &allow, 100).await;
        assert_eq!(
            out.unwrap().head,
            b"listed",
            "a redirect on the list is followed"
        );
        let (out, _dir) = listed(&format!("http://on.test:{}/off", on.port()), &allow, 100).await;
        assert!(
            matches!(&out, Err(FetchError::Refused(m)) if m == OFF_LIST),
            "{:?}",
            out.err()
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the unlisted hop was never sent"
        );
        // A listed private address is refused on its hop, the list notwithstanding.
        let allow = vec!["on.test".to_owned(), "10.0.0.5".to_owned()];
        let (out, _dir) = listed(
            &format!("http://on.test:{}/private", on.port()),
            &allow,
            100,
        )
        .await;
        assert!(
            matches!(&out, Err(FetchError::Refused(m)) if m == PRIVATE),
            "{:?}",
            out.err()
        );
    }

    #[tokio::test]
    async fn fetch_listed_caps_the_size() {
        let addr = crate::fixtures::serve(|path| match path {
            "/said" => ok(&[b'a'; 2048]),
            "/unsaid" => vec![
                crate::fixtures::response("200 OK", &[], &[b'a'; 1024]),
                vec![b'a'; 1024],
            ],
            _ => ok(&[b'a'; 1024]),
        })
        .await;
        let allow = vec!["on.test".to_owned()];
        for path in ["/said", "/unsaid"] {
            let (out, _dir) = listed(
                &format!("http://on.test:{}{path}", addr.port()),
                &allow,
                1024,
            )
            .await;
            assert!(
                matches!(out, Err(FetchError::TooLarge(1024))),
                "{path}: {:?}",
                out.err()
            );
        }
        let (out, _dir) = listed(
            &format!("http://on.test:{}/exact", addr.port()),
            &allow,
            1024,
        )
        .await;
        assert_eq!(out.unwrap().len, 1024);
    }

    fn refusal_for(url: &str, u: &Upload) -> String {
        match guarded(&Url::parse(url).unwrap(), u, true) {
            Err(FetchError::Refused(m)) => m,
            other => panic!("{url}: {other:?}"),
        }
    }
}
