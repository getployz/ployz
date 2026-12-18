//! What this Server may serve over HTTPS: the certificate files the material owner pins per
//! hostname and the HTTP-01 answers its current orders publish.
//!
//! Only a hostname a signed spec publishes over HTTPS here takes either. A pinned file is
//! served only while the leaf it holds has the fingerprint it was handed over with.

use base64::Engine as _;
use ployz_core::{HOSTNAME_VERIFY_PATH, IngressHost};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// The directory under the daemon's `data_dir` that Caddy sees as `ingress_certs_dir()`.
const CERTS_DIR: &str = "ingress/caddy/certs";
/// Where an ACME server asks for an HTTP-01 answer.
const ACME_CHALLENGE_PREFIX: &str = "/.well-known/acme-challenge/";
/// The longest certificate file Caddy is pointed at; a leaf and its chain fit well inside.
const MAX_PEM: u64 = 1 << 20;

/// What Serving hands the Publisher each pass, keyed by exact hostname.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Https {
    pub certificates: BTreeMap<IngressHost, Pinned>,
    pub challenges: BTreeMap<IngressHost, BTreeSet<Http01>>,
}

/// Certificate files the material owner wrote under [`certificate_dir`] and never rewrites.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Pinned {
    /// File name of the PEM chain, leaf first.
    pub certificate: String,
    /// File name of the PEM private key, which no other user may read.
    pub key: String,
    /// SHA-256 of the leaf certificate's DER.
    pub fingerprint: [u8; 32],
}

/// One HTTP-01 answer: `key_authorization` is served at the token's path.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Http01 {
    pub token: String,
    pub key_authorization: String,
}

/// Where the material owner writes the files [`Pinned`] names.
#[must_use]
pub fn certificate_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(CERTS_DIR)
}

impl Http01 {
    pub(super) fn path(&self) -> String {
        format!("{ACME_CHALLENGE_PREFIX}{}", self.token)
    }

    /// Both values land in a Caddy path matcher and a response body, which expand `*` and
    /// `{placeholders}`, so only base64url tokens and a token-bound thumbprint pass. The
    /// hostname verify probe shares the prefix, and no answer may shadow it.
    fn admissible(&self) -> bool {
        if self.path() == HOSTNAME_VERIFY_PATH {
            return false;
        }
        let base64url = |value: &str, length: std::ops::RangeInclusive<usize>| {
            length.contains(&value.len())
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        };
        base64url(&self.token, 1..=256)
            && self
                .key_authorization
                .strip_prefix(self.token.as_str())
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|thumbprint| base64url(thumbprint, 43..=43))
    }
}

impl Https {
    /// The pins whose files hold their fingerprinted leaf, and the admissible answers.
    /// Blocking: it reads every pinned certificate.
    pub(super) fn admitted(mut self, certs: &Path) -> Self {
        self.certificates
            .retain(|_, pinned| pinned.holds_its_leaf(certs));
        for answers in self.challenges.values_mut() {
            answers.retain(Http01::admissible);
        }
        self.challenges.retain(|_, answers| !answers.is_empty());
        self
    }
}

impl Pinned {
    fn holds_its_leaf(&self, certs: &Path) -> bool {
        let (Some(certificate), Some(key)) = (file_name(&self.certificate), file_name(&self.key))
        else {
            return false;
        };
        if certificate == key || !private(&certs.join(key)) {
            return false;
        }
        regular(&certs.join(certificate))
            .and_then(|path| {
                use std::io::Read as _;
                let mut pem = String::new();
                fs::File::open(path)
                    .ok()?
                    .take(MAX_PEM)
                    .read_to_string(&mut pem)
                    .ok()?;
                leaf_fingerprint(&pem)
            })
            .is_some_and(|fingerprint| fingerprint == self.fingerprint)
    }
}

/// One path component Caddy's JSON and a file system both read literally.
fn file_name(name: &str) -> Option<&str> {
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 255
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    plain.then_some(name)
}

fn regular(path: &Path) -> Option<&Path> {
    fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|_| path)
}

fn private(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o007 == 0)
}

/// SHA-256 of the first certificate's DER in `pem`.
pub(super) fn leaf_fingerprint(pem: &str) -> Option<[u8; 32]> {
    let body = pem
        .split_once("-----BEGIN CERTIFICATE-----")?
        .1
        .split_once("-----END CERTIFICATE-----")?
        .0;
    let base64: String = body.split_ascii_whitespace().collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    Some(Sha256::digest(der).into())
}
