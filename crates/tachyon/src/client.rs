//! Shared by the client commands: commands that talk to a running server over HTTP with an API
//! key and never touch the database.
#![allow(dead_code)] // until the first client command calls it

use url::{Host, Url};

/// Flattened into every client command. The key has no flag: it comes from `TACHYON_API_KEY`
/// only, so it never shows in argv.
#[derive(clap::Args)]
pub struct ClientArgs {
    /// The server's address, such as https://cms.example.com.
    #[arg(long, env = "TACHYON_SERVER")]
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
    let mut url = Url::parse(raw).map_err(|_| SCHEME.to_owned())?;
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
pub fn api_url(base: &Url, path: &str) -> Url {
    debug_assert!(!path.starts_with('/'), "{path}");
    base.join(path)
        .expect("a relative path joins onto an http(s) base")
}

/// The checked server address and the API key, or what to set. The server is checked first.
pub fn key_and_server(args: &ClientArgs, key: Option<String>) -> Result<(Url, String), Fatal> {
    let raw = args
        .server
        .as_deref()
        .ok_or_else(|| Fatal("set --server or TACHYON_SERVER to the server's address".into()))?;
    let server = server_url(raw).map_err(Fatal)?;
    let key = key
        .filter(|k| !k.is_empty())
        .ok_or_else(|| Fatal("set TACHYON_API_KEY to an API key (Settings > API keys)".into()))?;
    Ok((server, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_rules() {
        for ok in [
            "http://localhost:3000",
            "http://127.1.2.3",
            "http://[::1]:8080/",
            "https://cms.example.com/base",
        ] {
            assert!(server_url(ok).is_ok(), "{ok}");
        }
        for (bad, why) in [
            ("http://example.com", "https"),
            ("https://u:p@cms.example.com", "user"),
            ("https://cms.example.com/?q=1", "query"),
            ("https://cms.example.com/#x", "fragment"),
            ("ftp://cms.example.com", "http"),
            ("cms.example.com", "http"),
        ] {
            assert!(server_url(bad).unwrap_err().contains(why), "{bad}");
        }
    }

    #[test]
    fn api_paths_keep_the_base_path() {
        for base in ["https://example.com/cms", "https://example.com/cms/"] {
            let b = server_url(base).unwrap();
            assert_eq!(
                api_url(&b, "api/access").as_str(),
                "https://example.com/cms/api/access"
            );
        }
    }

    #[test]
    fn missing_key_and_server_say_what_to_set() {
        let none = ClientArgs { server: None };
        assert_eq!(
            key_and_server(&none, Some("tcy_x".into())).unwrap_err().0,
            "set --server or TACHYON_SERVER to the server's address"
        );
        let some = ClientArgs {
            server: Some("http://localhost:3000".into()),
        };
        assert_eq!(
            key_and_server(&some, None).unwrap_err().0,
            "set TACHYON_API_KEY to an API key (Settings > API keys)"
        );
    }
}
