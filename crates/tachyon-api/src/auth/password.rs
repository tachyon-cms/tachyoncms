//! Hashing passwords with Argon2id, and checking them against known breaches.

use std::sync::Arc;
use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};
use sha1::{Digest, Sha1};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::ApiError;

/// How long a hash or check waits for its turn before the caller is told to come back.
const HASH_WAIT: Duration = Duration::from_secs(2);

/// Argon2id with the configured memory, time cost 2 and parallelism 1 (the OWASP baseline).
/// Hashing runs off the async threads, since it's deliberately slow.
#[derive(Clone)]
pub(crate) struct Hasher {
    argon2: Argon2<'static>,
    /// A real hash of a random password, so an unknown email costs a real verify.
    dummy: Arc<String>,
    /// Hashes and checks running at once, one per core: each holds the configured memory,
    /// so a flood of logins waits its turn instead of piling up.
    gate: Arc<Semaphore>,
    /// Argon2 runs, hashes and checks alike (real or dummy), so a test can see each login
    /// paid for exactly one, whichever way it went.
    #[cfg(test)]
    pub(crate) checks: Arc<std::sync::atomic::AtomicUsize>,
}

impl Hasher {
    pub(crate) fn new(memory_kib: u32) -> Result<Self, String> {
        let params = Params::new(memory_kib, 2, 1, None).map_err(|e| e.to_string())?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let random: [u8; 32] = rand::random();
        let dummy = argon2
            .hash_password(&random)
            .map_err(|e| e.to_string())?
            .to_string();
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Ok(Self {
            argon2,
            dummy: Arc::new(dummy),
            gate: Arc::new(Semaphore::new(cores)),
            #[cfg(test)]
            checks: Arc::default(),
        })
    }

    /// A turn at the gate, or a 429 when none comes within `HASH_WAIT`. It's moved into the
    /// blocking work, so a request dropped meanwhile can't give it back early.
    pub(crate) async fn turn(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        match tokio::time::timeout(HASH_WAIT, self.gate.clone().acquire_owned()).await {
            Ok(turn) => Ok(turn.expect("the gate is never closed")),
            Err(_) => Err(ApiError::TooManyRequests {
                detail: "Too many passwords are being checked right now; try again in a moment."
                    .into(),
                retry_after: 1,
            }),
        }
    }

    pub(crate) async fn hash(&self, password: &str) -> Result<String, ApiError> {
        let turn = self.turn().await?;
        let argon2 = self.argon2.clone();
        let password = password.to_owned();
        #[cfg(test)]
        self.checks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            argon2
                .hash_password(password.as_bytes())
                .map(|h| h.to_string())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|hashed| hashed)
        .map_err(ApiError::Internal)
    }

    /// Whether `password` matches `hash`. A malformed hash never matches.
    #[cfg(test)]
    pub(crate) async fn verify(&self, password: &str, hash: &str) -> Result<bool, ApiError> {
        let turn = self.turn().await?;
        Ok(self.verify_in(turn, password, hash).await)
    }

    /// `verify` on a turn already taken.
    pub(crate) async fn verify_in(
        &self,
        turn: OwnedSemaphorePermit,
        password: &str,
        hash: &str,
    ) -> bool {
        let argon2 = self.argon2.clone();
        let (password, hash) = (password.to_owned(), hash.to_owned());
        #[cfg(test)]
        let checks = self.checks.clone();
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            PasswordHash::new(&hash).is_ok_and(|parsed| {
                #[cfg(test)]
                checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                argon2.verify_password(password.as_bytes(), &parsed).is_ok()
            })
        })
        .await
        .unwrap_or(false)
    }

    /// Whether `hash` was made with other settings than today's (variant, version, m/t/p or
    /// output length), so checking it costs other than a fresh hash does. The dummy is made
    /// with today's, so it's the yardstick.
    pub(crate) fn outdated(&self, hash: &str) -> bool {
        let cost = |phc: &str| {
            PasswordHash::new(phc).ok().map(|p| {
                (
                    p.algorithm.to_string(),
                    p.version,
                    p.params.to_string(),
                    p.hash.map(|h| h.len()),
                )
            })
        };
        cost(hash) != cost(&self.dummy)
    }

    /// Spends the time a real check takes, for logins with an unknown email.
    #[cfg(test)]
    pub(crate) async fn dummy_verify(&self) -> Result<(), ApiError> {
        let turn = self.turn().await?;
        self.dummy_in(turn).await;
        Ok(())
    }

    /// `dummy_verify` on a turn already taken.
    pub(crate) async fn dummy_in(&self, turn: OwnedSemaphorePermit) {
        // A fresh random guess each time, so there's no fixed input to reason about.
        let guess = hex::encode(rand::random::<[u8; 16]>());
        self.verify_in(turn, &guess, &self.dummy).await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Breach {
    Found,
    Clear,
    /// The service couldn't be asked; treated as clear, with a warning logged.
    Unknown,
}

/// Asks the Have I Been Pwned range API whether a password is known from a breach. Only
/// the first five characters of its SHA-1 leave the server (k-anonymity), and responses are
/// padded so their size says nothing either.
#[derive(Clone)]
pub(crate) struct BreachCheck {
    client: reqwest::Client,
    base: String,
}

impl BreachCheck {
    pub(crate) fn new(base: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .user_agent("TachyonCMS")
            .build()
            .expect("an HTTP client with a timeout always builds");
        Self {
            client,
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    pub(crate) async fn check(&self, password: &str) -> Breach {
        let hash = hex::encode_upper(Sha1::digest(password.as_bytes()));
        let (prefix, suffix) = hash.split_at(5);
        let response = self
            .client
            .get(format!("{}/range/{prefix}", self.base))
            .header("Add-Padding", "true")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status);
        let body = match response {
            Ok(r) => r.text().await,
            Err(e) => Err(e),
        };
        match body {
            Ok(body) => {
                let found = body.lines().any(|line| {
                    line.split_once(':').is_some_and(|(s, count)| {
                        s.trim().eq_ignore_ascii_case(suffix) && count.trim() != "0"
                    })
                });
                if found { Breach::Found } else { Breach::Clear }
            }
            Err(error) => {
                tracing::warn!(%error, "couldn't check the password against known breaches");
                Breach::Unknown
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::Path;
    use axum::routing::get;
    use std::time::{Duration, Instant};

    fn hasher() -> Hasher {
        // Small memory keeps the tests quick; production uses the configured 19 MiB.
        Hasher::new(1024).unwrap()
    }

    #[tokio::test]
    async fn hashes_verify_and_differ_each_time() {
        let h = hasher();
        let a = h.hash("correct horse battery").await.unwrap();
        let b = h.hash("correct horse battery").await.unwrap();
        assert_ne!(a, b, "a fresh salt each time");
        assert!(a.starts_with("$argon2id$"));
        assert!(h.verify("correct horse battery", &a).await.unwrap());
        assert!(!h.verify("wrong horse battery", &a).await.unwrap());
        assert!(!h.verify("anything", "not a hash").await.unwrap());
    }

    #[tokio::test]
    async fn a_full_gate_answers_429_with_retry_after() {
        let h = Hasher {
            gate: Arc::new(Semaphore::new(1)),
            ..hasher()
        };
        let a = h.hash("correct horse battery").await.unwrap();
        let held = h.gate.clone().acquire_owned().await.unwrap();
        let start = Instant::now();
        let busy = h.verify("correct horse battery", &a).await.unwrap_err();
        assert!(start.elapsed() >= HASH_WAIT, "waits its turn first");
        assert!(matches!(
            busy,
            ApiError::TooManyRequests { retry_after: 1, .. }
        ));
        assert!(matches!(
            h.hash("another passphrase").await,
            Err(ApiError::TooManyRequests { .. })
        ));
        drop(held);
        assert!(h.verify("correct horse battery", &a).await.unwrap());
    }

    /// Everything in a PHC string that sets what checking against it costs: the variant, the
    /// version, m/t/p, and the salt and output lengths. Not the salt or hash themselves.
    fn cost(phc: &str) -> (String, Option<u32>, String, Option<usize>, Option<usize>) {
        let p = PasswordHash::new(phc).unwrap();
        (
            p.algorithm.to_string(),
            p.version,
            p.params.to_string(),
            p.salt.map(|s| s.len()),
            p.hash.map(|h| h.len()),
        )
    }

    /// With `the_dummy_check_runs_argon2_as_a_real_one_does`, the dummy check is the same
    /// work as a real one. The memory cost is read once at startup, so the dummy is made
    /// with it in `Hasher::new`.
    #[tokio::test]
    async fn the_dummy_hash_costs_what_a_real_one_does() {
        for memory_kib in [1024, 19_456, 65_536] {
            let h = Hasher::new(memory_kib).unwrap();
            let real = h.hash("correct horse battery").await.unwrap();
            assert_eq!(cost(&h.dummy), cost(&real), "at {memory_kib} KiB");
            assert!(
                h.dummy.contains(&format!("m={memory_kib},t=2,p=1")),
                "{}",
                h.dummy
            );
        }
    }

    #[tokio::test]
    async fn a_hash_at_other_settings_is_outdated() {
        let h = hasher();
        assert!(!h.outdated(&h.hash("correct horse battery").await.unwrap()));
        let old = Hasher::new(2048).unwrap();
        assert!(h.outdated(&old.hash("correct horse battery").await.unwrap()));
        let argon2i = Argon2::new(
            Algorithm::Argon2i,
            Version::V0x13,
            Params::new(1024, 2, 1, None).unwrap(),
        );
        let argon2i = argon2i.hash_password(b"correct horse battery").unwrap();
        assert!(h.outdated(&argon2i.to_string()));
    }

    /// The dummy check runs Argon2 on a hash it can parse, as a real check does: counted,
    /// not timed, so a busy machine can't sway it. Skipping the hash for an unknown email, or
    /// a dummy that fails to parse and so is never checked, counts nothing.
    #[tokio::test]
    async fn the_dummy_check_runs_argon2_as_a_real_one_does() {
        let h = hasher();
        let checks = || h.checks.load(std::sync::atomic::Ordering::Relaxed);
        let real = h.hash("correct horse battery").await.unwrap();
        assert_eq!(checks(), 1, "a hash");
        h.verify("nope nope nope", &real).await.unwrap();
        assert_eq!(checks(), 2, "a real check");
        h.dummy_verify().await.unwrap();
        assert_eq!(checks(), 3, "a dummy check");
        h.verify("anything", "not a hash").await.unwrap();
        assert_eq!(checks(), 3, "a malformed hash is never checked");
    }

    /// A stand-in for the breach service: knows one password.
    async fn stub(knows: &'static str, delay: Duration) -> String {
        let hash = hex::encode_upper(<sha1::Sha1 as sha1::Digest>::digest(knows.as_bytes()));
        let (prefix, suffix) = (hash[..5].to_owned(), hash[5..].to_owned());
        let app = Router::new().route(
            "/range/{prefix}",
            get(move |Path(p): Path<String>| {
                let (prefix, suffix) = (prefix.clone(), suffix.clone());
                async move {
                    tokio::time::sleep(delay).await;
                    if p == prefix {
                        format!("0000000000000000000000000000000000A:0\r\n{suffix}:42\r\n")
                    } else {
                        "0000000000000000000000000000000000A:0\r\n".to_owned()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn breach_check_finds_a_listed_password() {
        let url = stub("password123456", Duration::ZERO).await;
        let check = BreachCheck::new(&url);
        assert_eq!(check.check("password123456").await, Breach::Found);
        assert_eq!(check.check("a much better passphrase").await, Breach::Clear);
    }

    #[tokio::test]
    async fn breach_check_passes_when_the_service_is_down_or_slow() {
        let check = BreachCheck::new("http://127.0.0.1:9");
        assert_eq!(check.check("password123456").await, Breach::Unknown);
        let slow = stub("password123456", Duration::from_secs(5)).await;
        let check = BreachCheck::new(&slow);
        let start = Instant::now();
        assert_eq!(check.check("password123456").await, Breach::Unknown);
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "gives up after about 2 seconds"
        );
    }
}
