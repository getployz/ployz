//! `PLOYZ_KEY`: a CI key's 64 hex digits, which sign on Servers and, through the Cloud
//! token derived from them, act in Ployz Cloud; or a Cloud token (`ployz_…`), such as an
//! Agent sandbox's, which only acts in Cloud.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// What a Cloud token starts with.
const TOKEN_PREFIX: &str = "ployz_";
/// Keeps the derived token apart from every other use of the key's seed.
const DOMAIN: &[u8] = b"ployz ci key cloud token v1\0";

/// What `PLOYZ_KEY` holds.
pub(crate) enum EnvKey {
    /// A CI key's seed.
    Key([u8; 32]),
    /// A Cloud token with no key.
    Token(String),
    /// Neither, as set.
    Malformed(String),
}

/// `PLOYZ_KEY` as set, without the whitespace a paste leaves around it, or `None` when
/// it is unset or blank.
pub(crate) fn from_env() -> Option<EnvKey> {
    let value = std::env::var(crate::env::KEY).ok()?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.starts_with(TOKEN_PREFIX) {
        return Some(EnvKey::Token(value.to_owned()));
    }
    Some(
        hex::decode(value)
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map_or_else(|| EnvKey::Malformed(value.to_owned()), EnvKey::Key),
    )
}

/// The Cloud token a CI key acts in Ployz Cloud with. Cloud keeps only its hash, and
/// neither tells anything about the key's seed.
pub(crate) fn cloud_token(seed: &[u8; 32]) -> String {
    let derived = Sha256::new()
        .chain_update(DOMAIN)
        .chain_update(seed)
        .finalize();
    format!(
        "{TOKEN_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(derived)
    )
}

/// The hash Cloud keeps of `token`, which is all it learns of it when a key is made.
pub(crate) fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}
