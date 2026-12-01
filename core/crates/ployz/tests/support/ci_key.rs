//! `PLOYZ_KEY` for a fake Cloud: a CI key's seed, and who the Cloud token it derives
//! belongs to.

use base64::Engine as _;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static NAMES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// The seed of `name`'s CI key, as `PLOYZ_KEY` holds it.
pub fn key(name: &str) -> String {
    let seed = Sha256::digest(name.as_bytes());
    NAMES.lock().unwrap().insert(token(&seed), name.to_owned());
    hex::encode(seed)
}

/// The Cloud token `name`'s key acts with.
pub fn token_of(name: &str) -> String {
    token(&Sha256::digest(name.as_bytes()))
}

/// Whose key derived `token`, for a key made by [`key`] in this process.
pub fn named(token: &str) -> Option<String> {
    NAMES.lock().unwrap().get(token).cloned()
}

fn token(seed: &[u8]) -> String {
    let derived = Sha256::new()
        .chain_update(b"ployz ci key cloud token v1\0")
        .chain_update(seed)
        .finalize();
    format!(
        "ployz_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(derived)
    )
}
