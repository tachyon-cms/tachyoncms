//! `tachyon health`: ask a running server whether it is ready, for a container HEALTHCHECK.
//! Never reads the database settings or connects to Postgres.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use figment::Figment;
use figment::providers::{Format, Toml};

/// The server's own address: `TACHYON_LISTEN`, else `listen` from `--config`'s file (an
/// unreadable one is an error), else `listen` from `default_file` (any error ignored, so a
/// broken file can't stop a probe), else `127.0.0.1:3000`.
pub fn default_url(
    env_listen: Option<&str>,
    config: Option<&str>,
    default_file: &Path,
) -> anyhow::Result<String> {
    let listen = match (env_listen.filter(|l| !l.is_empty()), config) {
        (Some(l), _) => Some(l.to_owned()),
        (None, Some(file)) => read_listen(Path::new(file))
            .map_err(|e| anyhow::anyhow!("couldn't read listen from {file}: {e}"))?,
        (None, None) if default_file.exists() => read_listen(default_file).ok().flatten(),
        (None, None) => None,
    }
    .unwrap_or_else(|| "127.0.0.1:3000".to_owned());
    Ok(match listen.parse::<SocketAddr>() {
        Ok(mut addr) => {
            if addr.ip().is_unspecified() {
                addr.set_ip(if addr.is_ipv4() {
                    IpAddr::from([127, 0, 0, 1])
                } else {
                    IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])
                });
            }
            format!("http://{addr}")
        }
        Err(_) => format!("http://{listen}"),
    })
}

/// `listen` from a TOML file; `None` when it has no such key. A missing file is an error.
fn read_listen(file: &Path) -> anyhow::Result<Option<String>> {
    match Figment::from(Toml::file_exact(file)).extract_inner::<String>("listen") {
        Ok(l) => Ok(Some(l)),
        Err(e) if e.missing() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Probes `/readyz` (or `/healthz` when `live`) and prints the verdict. 0 on a 200, else 1.
pub async fn run(url: &str, live: bool) -> i32 {
    let path = if live { "healthz" } else { "readyz" };
    let target = format!("{}/{path}", url.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    match client.get(&target).send().await {
        Ok(res) if res.status() == reqwest::StatusCode::OK => {
            println!("{}", if live { "live" } else { "ready" });
            0
        }
        Ok(res) => {
            let body: serde_json::Value = res.json().await.unwrap_or_default();
            let mut failed: Vec<&str> = body["checks"]
                .as_object()
                .map(|c| {
                    c.iter()
                        .filter(|(_, v)| v.as_str() != Some("ok"))
                        .map(|(k, _)| k.as_str())
                        .collect()
                })
                .unwrap_or_default();
            failed.sort_unstable();
            if live || failed.is_empty() {
                println!("not {}", if live { "live" } else { "ready" });
            } else {
                println!("not ready: {}", failed.join(", "));
            }
            1
        }
        Err(e) => {
            eprintln!("{target}: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(env: Option<&str>, file: &Path) -> String {
        default_url(env, None, file).unwrap()
    }

    #[test]
    fn the_url_comes_from_tachyon_listen_first() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tachyon.toml");
        std::fs::write(&f, "listen = \"0.0.0.0:4000\"").unwrap();
        assert_eq!(url(Some("10.0.0.5:9000"), &f), "http://10.0.0.5:9000");
    }

    #[test]
    fn the_url_falls_back_to_the_default_files_listen() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tachyon.toml");
        std::fs::write(&f, "listen = \"0.0.0.0:4000\"").unwrap();
        assert_eq!(url(None, &f), "http://127.0.0.1:4000");
        assert_eq!(
            url(None, &dir.path().join("none.toml")),
            "http://127.0.0.1:3000"
        );
    }

    #[test]
    fn a_broken_default_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tachyon.toml");
        std::fs::write(&f, "listen = = nope").unwrap();
        assert_eq!(url(None, &f), "http://127.0.0.1:3000");
        // The same file named with --config is reported.
        assert!(default_url(None, f.to_str(), &f).is_err());
        let missing = dir.path().join("missing.toml");
        assert!(default_url(None, missing.to_str(), &f).is_err());
    }

    #[test]
    fn unspecified_addresses_map_to_loopback() {
        let none = Path::new("/nonexistent/tachyon.toml");
        assert_eq!(url(Some("[::]:3000"), none), "http://[::1]:3000");
        assert_eq!(url(Some("0.0.0.0:3000"), none), "http://127.0.0.1:3000");
    }
}
