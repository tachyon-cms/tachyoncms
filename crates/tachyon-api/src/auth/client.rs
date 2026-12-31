//! Who is on the other end: the client address that wrong passwords are counted against.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
pub use ipnet::IpNet;

use crate::AppState;

/// The header a trusted proxy names the client in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientIpHeader {
    /// A list, each proxy adding the address it heard from.
    #[default]
    XForwardedFor,
    /// RFC 7239's list, the address in each element's `for=`.
    Forwarded,
    XRealIp,
    CfConnectingIp,
    TrueClientIp,
    FlyClientIp,
}

impl ClientIpHeader {
    pub const NAMES: [&str; 6] = [
        "x-forwarded-for",
        "forwarded",
        "x-real-ip",
        "cf-connecting-ip",
        "true-client-ip",
        "fly-client-ip",
    ];
    const ALL: [Self; 6] = [
        Self::XForwardedFor,
        Self::Forwarded,
        Self::XRealIp,
        Self::CfConnectingIp,
        Self::TrueClientIp,
        Self::FlyClientIp,
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }

    /// The header called `name`, in any case; `None` for any other.
    pub fn from_name(name: &str) -> Option<Self> {
        let i = Self::NAMES
            .iter()
            .position(|n| n.eq_ignore_ascii_case(name))?;
        Some(Self::ALL[i])
    }
}

/// The client's address. A peer that isn't a trusted proxy is the client, whatever it
/// sends. Behind trusted proxies only `header` is read: a one-address header names the
/// client when it holds exactly one address, and a list is read from its right end, where
/// the nearest proxy wrote, past every trusted hop to the first that isn't. Anything
/// missing or malformed leaves the last trusted hop, never an address the client chose.
pub fn client_ip(
    peer: IpAddr,
    headers: &HeaderMap,
    trusted: &[IpNet],
    header: ClientIpHeader,
) -> IpAddr {
    let is_trusted = |ip: &IpAddr| is_trusted(ip, trusted);
    let peer = peer.to_canonical();
    if !is_trusted(&peer) {
        return peer;
    }
    let values: Option<Vec<&str>> = headers
        .get_all(header.name())
        .iter()
        .map(|v| v.to_str().ok())
        .collect();
    let Some(values) = values else {
        return peer;
    };
    let list = matches!(
        header,
        ClientIpHeader::XForwardedFor | ClientIpHeader::Forwarded
    );
    if !list {
        return match values[..] {
            [one] => address(one.trim()).unwrap_or(peer),
            _ => peer,
        };
    }
    let mut last = peer;
    // The lines in order make one list, as if joined with commas.
    for entry in values.iter().flat_map(|v| v.split(',')).rev() {
        let ip = match header {
            ClientIpHeader::Forwarded => forwarded_for(entry),
            _ => address(entry.trim()),
        };
        match ip {
            Some(ip) if is_trusted(&ip) => last = ip,
            Some(ip) => return ip,
            None => return last,
        }
    }
    last
}

/// Whether `ip`, canonical, is one of the `trusted` proxies.
fn is_trusted(ip: &IpAddr, trusted: &[IpNet]) -> bool {
    trusted.iter().any(|n| n.contains(ip))
}

/// `1.2.3.4`, `1.2.3.4:80`, `::1`, `[::1]` or `[::1]:80`.
fn address(text: &str) -> Option<IpAddr> {
    let ip = text
        .parse::<IpAddr>()
        .ok()
        .or_else(|| text.parse::<SocketAddr>().ok().map(|s| s.ip()))
        .or_else(|| text.strip_prefix('[')?.strip_suffix(']')?.parse().ok())?;
    Some(ip.to_canonical())
}

/// The address in one `Forwarded` element's `for=`, quoted or not. An element without
/// exactly one, or naming `unknown` or an obfuscated `_identifier`, is malformed.
fn forwarded_for(element: &str) -> Option<IpAddr> {
    let mut found = element.split(';').filter_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("for")
            .then_some(value.trim())
    });
    let value = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let value = match value.strip_prefix('"') {
        Some(rest) => rest.strip_suffix('"')?,
        None => value,
    };
    address(value)
}

/// What failures are counted against: an IPv4 address, or an IPv6 address's /64, since
/// whoever has one address there usually has the whole /64.
pub fn client_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{}/64", Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

/// The client a request comes from, and its `client_key`. Served without connect info (as
/// in tests), every request comes from `0.0.0.0`, which a server warns about once: every
/// client would then share one limit.
pub(crate) struct Client {
    pub key: String,
    pub ip: IpAddr,
    /// Whether the socket's peer is a trusted proxy, whose `client_ip_header` is read.
    pub peer_trusted: bool,
}

impl Client {
    /// The client `parts` comes from, as `state`'s proxy settings read it.
    pub(crate) fn of(parts: &Parts, state: &AppState) -> Self {
        let config = &state.auth.config;
        let peer = peer(parts);
        let ip = client_ip(
            peer,
            &parts.headers,
            &config.trusted_proxies,
            config.client_ip_header,
        );
        Self {
            key: client_key(ip),
            ip,
            peer_trusted: is_trusted(&peer.to_canonical(), &config.trusted_proxies),
        }
    }
}

/// The socket's peer, or `0.0.0.0` when served without connect info.
pub(crate) fn peer(parts: &Parts) -> IpAddr {
    static WARNED: std::sync::Once = std::sync::Once::new();
    match parts.extensions.get::<ConnectInfo<SocketAddr>>() {
        Some(c) => c.0.ip(),
        None => {
            WARNED.call_once(|| {
                tracing::warn!(
                    "served without connect info, so every client shares one limit; serve with tachyon_api::serve, or into_make_service_with_connect_info::<SocketAddr>()"
                );
            });
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        }
    }
}

impl FromRequestParts<AppState> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self::of(parts, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClientIpHeader::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn headers(lines: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (name, value) in lines {
            h.append(*name, value.parse().unwrap());
        }
        h
    }

    #[test]
    fn the_client_is_the_first_untrusted_hop_from_the_right() {
        let trusted: Vec<IpNet> = ["10.0.0.0/8", "2001:db8:ffff::/48"]
            .iter()
            .map(|n| n.parse().unwrap())
            .collect();
        let proxy = ip("10.0.0.1");
        // What it shows, the peer, the header read, the lines sent, and the client.
        type Case = (
            &'static str,
            IpAddr,
            ClientIpHeader,
            &'static [(&'static str, &'static str)],
            &'static str,
        );
        let cases: &[Case] = &[
            (
                "untrusted peer's headers are ignored",
                ip("203.0.113.1"),
                XForwardedFor,
                &[("x-forwarded-for", "198.51.100.1")],
                "203.0.113.1",
            ),
            (
                "untrusted peer, any header",
                ip("203.0.113.1"),
                XRealIp,
                &[("x-real-ip", "198.51.100.1")],
                "203.0.113.1",
            ),
            (
                "one hop",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "198.51.100.1")],
                "198.51.100.1",
            ),
            (
                "spoofed left entries",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "6.6.6.6, 7.7.7.7, 198.51.100.1")],
                "198.51.100.1",
            ),
            (
                "trusted chain",
                proxy,
                XForwardedFor,
                &[(
                    "x-forwarded-for",
                    "6.6.6.6, 198.51.100.1, 10.1.1.1, 10.2.2.2",
                )],
                "198.51.100.1",
            ),
            (
                "lines joined in order",
                proxy,
                XForwardedFor,
                &[
                    ("x-forwarded-for", "6.6.6.6, 198.51.100.1"),
                    ("x-forwarded-for", "10.3.3.3"),
                ],
                "198.51.100.1",
            ),
            (
                "all trusted",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "10.9.9.9, 10.3.3.3")],
                "10.9.9.9",
            ),
            ("missing", proxy, XForwardedFor, &[], "10.0.0.1"),
            (
                "malformed after a trusted hop",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "198.51.100.1, nonsense, 10.3.3.3")],
                "10.3.3.3",
            ),
            (
                "empty entry",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "198.51.100.1,,")],
                "10.0.0.1",
            ),
            (
                "ports and brackets",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "[2001:db8::7]:443, 198.51.100.1:5000")],
                "198.51.100.1",
            ),
            (
                "bracketed IPv6",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "[2001:db8::7]")],
                "2001:db8::7",
            ),
            (
                "IPv4-mapped",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "::ffff:198.51.100.1")],
                "198.51.100.1",
            ),
            (
                "trusted IPv6 hop",
                proxy,
                XForwardedFor,
                &[("x-forwarded-for", "2001:db8::7, 2001:db8:ffff::1")],
                "2001:db8::7",
            ),
            (
                "mapped trusted peer",
                ip("::ffff:10.0.0.1"),
                XForwardedFor,
                &[("x-forwarded-for", "198.51.100.1")],
                "198.51.100.1",
            ),
            (
                "sibling header never read",
                proxy,
                XForwardedFor,
                &[("x-real-ip", "198.51.100.1")],
                "10.0.0.1",
            ),
            (
                "forwarded",
                proxy,
                Forwarded,
                &[(
                    "forwarded",
                    "for=6.6.6.6, for=198.51.100.1;proto=https;by=10.0.0.1",
                )],
                "198.51.100.1",
            ),
            (
                "forwarded quoted IPv6 and port",
                proxy,
                Forwarded,
                &[("forwarded", "For=\"[2001:db8:cafe::17]:4711\"")],
                "2001:db8:cafe::17",
            ),
            (
                "forwarded IPv4 and port",
                proxy,
                Forwarded,
                &[("forwarded", "for=\"198.51.100.1:80\"")],
                "198.51.100.1",
            ),
            (
                "forwarded obfuscated",
                proxy,
                Forwarded,
                &[("forwarded", "for=198.51.100.1, for=_hidden, for=10.3.3.3")],
                "10.3.3.3",
            ),
            (
                "forwarded unknown",
                proxy,
                Forwarded,
                &[("forwarded", "for=unknown")],
                "10.0.0.1",
            ),
            (
                "forwarded without for",
                proxy,
                Forwarded,
                &[("forwarded", "proto=https")],
                "10.0.0.1",
            ),
            (
                "forwarded two fors",
                proxy,
                Forwarded,
                &[("forwarded", "for=6.6.6.6;for=198.51.100.1")],
                "10.0.0.1",
            ),
            (
                "forwarded unclosed quote",
                proxy,
                Forwarded,
                &[("forwarded", "for=\"198.51.100.1")],
                "10.0.0.1",
            ),
            (
                "forwarded lines",
                proxy,
                Forwarded,
                &[
                    ("forwarded", "for=198.51.100.1"),
                    ("forwarded", "for=10.3.3.3"),
                ],
                "198.51.100.1",
            ),
            (
                "one-address header",
                proxy,
                CfConnectingIp,
                &[("cf-connecting-ip", " 198.51.100.1 ")],
                "198.51.100.1",
            ),
            (
                "one-address header IPv6",
                proxy,
                TrueClientIp,
                &[("true-client-ip", "2001:db8::9")],
                "2001:db8::9",
            ),
            (
                "one-address header twice",
                proxy,
                XRealIp,
                &[("x-real-ip", "198.51.100.1"), ("x-real-ip", "198.51.100.2")],
                "10.0.0.1",
            ),
            (
                "one-address header list",
                proxy,
                FlyClientIp,
                &[("fly-client-ip", "198.51.100.1, 198.51.100.2")],
                "10.0.0.1",
            ),
            (
                "one-address header missing",
                proxy,
                XRealIp,
                &[("x-forwarded-for", "198.51.100.1")],
                "10.0.0.1",
            ),
        ];
        for (name, peer, header, lines, want) in cases {
            let got = client_ip(*peer, &headers(lines), &trusted, *header);
            assert_eq!(got, ip(want), "{name}");
        }
        let mut bad = HeaderMap::new();
        bad.append("x-forwarded-for", "198.51.100.1".parse().unwrap());
        bad.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        assert_eq!(
            client_ip(proxy, &bad, &trusted, XForwardedFor),
            proxy,
            "not text"
        );
    }

    #[test]
    fn ipv6_counts_by_its_64() {
        assert_eq!(client_key(ip("203.0.113.9")), "203.0.113.9");
        assert_eq!(client_key(ip("::ffff:203.0.113.9")), "203.0.113.9");
        assert_eq!(client_key(ip("2001:db8:1:2:3:4:5:6")), "2001:db8:1:2::/64");
        assert_eq!(client_key(ip("2001:db8:1:2::ffff")), "2001:db8:1:2::/64");
    }

    #[test]
    fn header_names_round_trip() {
        for name in ClientIpHeader::NAMES {
            assert_eq!(ClientIpHeader::from_name(name).unwrap().name(), name);
        }
        assert_eq!(
            ClientIpHeader::from_name("X-Forwarded-For"),
            Some(XForwardedFor)
        );
        assert_eq!(ClientIpHeader::from_name("x-client-ip"), None);
    }
}
