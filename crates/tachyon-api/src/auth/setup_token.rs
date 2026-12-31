//! The setup token: while no account exists, `POST /api/setup` needs it, so a fresh server on
//! a public address can't be claimed by whoever reaches it first. Only its SHA-256 is stored.

use base64::Engine;
use rand::TryRng;
use subtle::ConstantTimeEq;
use tachyon_db::DbError;
use tachyon_db::auth;

use super::token_hash;

/// A new token, 32 bytes from the operating system's generator as base64url, and its hash.
fn generate() -> Result<(String, [u8; 32]), DbError> {
    let mut bytes = [0u8; 32];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| DbError::Refused(format!("no randomness from the system: {e}")))?;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let hash = token_hash(&token);
    Ok((token, hash))
}

/// What a starting server with no accounts calls: stores a new token unless one is stored
/// already, and returns it when this call stored it. Of servers starting together, only one
/// gets it.
pub async fn on_start(pool: &sqlx::PgPool) -> Result<Option<String>, DbError> {
    let (token, hash) = generate()?;
    Ok(auth::insert_setup_token(pool, &hash)
        .await?
        .then_some(token))
}

/// `tachyon setup-token`: a new token in place of any other. Refused with `Conflict` once an
/// account exists.
pub async fn replace(pool: &sqlx::PgPool) -> Result<String, DbError> {
    let (token, hash) = generate()?;
    auth::replace_setup_token(pool, &hash).await?;
    Ok(token)
}

/// Whether `token` is the one whose hash is `stored`, compared in constant time.
pub(crate) fn matches(token: &str, stored: &[u8]) -> bool {
    token_hash(token).as_slice().ct_eq(stored).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_token_is_43_url_safe_characters_and_matches_only_itself() {
        let (a, hash) = super::generate().unwrap();
        let (b, _) = super::generate().unwrap();
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        assert_ne!(a, b);
        assert!(super::matches(&a, &hash));
        assert!(!super::matches(&b, &hash));
        assert!(!super::matches("", &hash));
        assert!(!super::matches(&a, &hash[..31]));
    }
}
