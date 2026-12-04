//! `PLOYZ_KEY`: a key's 64 hex digits. A CI key's sign on Servers and, through the Cloud
//! token derived from them, act in Ployz Cloud. An Agent sandbox's, after `sandbox_`, act
//! only in Cloud, and this computer's Device signs for the sandbox instead.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// What a Cloud token starts with.
const TOKEN_PREFIX: &str = "ployz_";
const SANDBOX_PREFIX: &str = "sandbox_";
/// Keeps the derived token apart from every other use of the key's seed.
const DOMAIN: &[u8] = b"ployz ci key cloud token v1\0";

/// What `PLOYZ_KEY` holds.
pub(crate) enum EnvKey {
    /// A key's seed.
    Key([u8; 32]),
    /// An Agent sandbox's key's seed.
    Sandbox([u8; 32]),
    /// A Cloud token, which no longer acts on its own.
    Legacy,
    /// Neither.
    Malformed,
}

/// `PLOYZ_KEY` as set, without the whitespace a paste leaves around it, or `None` when
/// it is unset or blank.
pub(crate) fn from_env() -> Option<EnvKey> {
    let value = std::env::var(crate::env::KEY).ok()?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(parse(value))
}

fn parse(value: &str) -> EnvKey {
    if value.starts_with(TOKEN_PREFIX) {
        return EnvKey::Legacy;
    }
    let seed = |hex: &str| {
        hex::decode(hex)
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
    };
    match value.strip_prefix(SANDBOX_PREFIX) {
        Some(sandbox) => seed(sandbox).map_or(EnvKey::Malformed, EnvKey::Sandbox),
        None => seed(value).map_or(EnvKey::Malformed, EnvKey::Key),
    }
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

#[cfg(test)]
mod tests {
    use super::EnvKey;

    #[test]
    fn only_a_sandbox_key_reads_as_a_sandbox() {
        let hex = "ab".repeat(32);
        assert!(
            matches!(super::parse(&format!("sandbox_{hex}")), EnvKey::Sandbox(seed) if seed == [0xab; 32])
        );
        assert!(matches!(super::parse(&hex), EnvKey::Key(seed) if seed == [0xab; 32]));
        assert!(matches!(super::parse("sandbox_"), EnvKey::Malformed));
    }

    #[test]
    fn a_key_derives_the_token_cloud_derives() {
        let seed: [u8; 32] = std::array::from_fn(|i| u8::try_from(i).unwrap());
        assert_eq!(
            super::cloud_token(&seed),
            "ployz_sJt6FB-g00KHRIppSPZeYVErEjHId5X_oShV0NjW8DA"
        );
    }
}
