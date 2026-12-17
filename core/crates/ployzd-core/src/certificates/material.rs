//! One host's TLS certificate chain and private key, checked whole before anything holds it.
//!
//! [`Material`] exists only after its chain reaches a trusted root, its leaf serves the host
//! and is valid now, and its key belongs to that leaf. Its private key never reaches `Debug`,
//! an error, or a serialized form other than [`Material::to_transfer`].

mod install;

use std::{
    fmt,
    io::Cursor,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::Engine as _;
use ployz_core::CertificateHost;
use rustls::{
    RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier as _},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    sign::CertifiedKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use x509_parser::{extensions::GeneralName, pem::Pem};
use zeroize::Zeroizing;

pub(crate) use install::{Installed, Installs};

/// Bound on a PEM chain: a leaf and a few intermediates fit many times over.
const MAX_CHAIN_BYTES: usize = 64 * 1024;
/// Bound on the certificates in a chain.
const MAX_CHAIN_CERTIFICATES: usize = 8;
/// Bound on a PEM private key: a 8192-bit RSA key is under 7 KiB.
const MAX_KEY_BYTES: usize = 16 * 1024;
/// Bound on a transfer, which holds one chain and one key.
const MAX_TRANSFER_BYTES: usize = MAX_CHAIN_BYTES + MAX_KEY_BYTES + 4 * 1024;
/// A name under the wildcard parent, used only to check the chain of a `*.x` certificate.
/// The `*.x` name itself is checked against the leaf directly.
const WILDCARD_PROBE_LABEL: &str = "ployz-wildcard-probe";

/// Where a certificate came from, which decides the roots it must reach.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Source {
    /// Issued by the ACME directory this cluster orders from.
    Acme,
    /// Provided by the operator.
    Manual,
}

/// SHA-256 of the leaf certificate's DER, the identity peers advertise and Caddy serves.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Fingerprint(pub(crate) [u8; 32]);

impl Fingerprint {
    fn of(leaf: &CertificateDer<'_>) -> Self {
        Self(Sha256::digest(leaf.as_ref()).into())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

/// The roots a chain must reach.
#[derive(Clone)]
pub(crate) struct Trust {
    roots: Arc<RootCertStore>,
}

impl Trust {
    /// The public Web PKI roots, which Let's Encrypt and other public CAs chain to.
    #[must_use]
    pub(crate) fn public() -> Self {
        Self {
            roots: Arc::new(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            }),
        }
    }

    /// Only the roots in `pem`, such as a local ACME directory's CA.
    ///
    /// # Errors
    /// [`MaterialError::InvalidRoots`] unless `pem` holds one or more parseable root certificates.
    pub(crate) fn from_roots_pem(pem: &[u8]) -> Result<Self, MaterialError> {
        Self {
            roots: Arc::new(RootCertStore::empty()),
        }
        .with_roots_pem(pem)
    }

    /// These roots and the ones in `pem`, such as the roots an operator's own certificates use.
    ///
    /// # Errors
    /// [`MaterialError::InvalidRoots`] unless `pem` holds one or more parseable root certificates.
    pub(crate) fn with_roots_pem(self, pem: &[u8]) -> Result<Self, MaterialError> {
        let added = certificates(pem, MAX_CHAIN_BYTES).map_err(|_| MaterialError::InvalidRoots)?;
        let mut roots = Arc::unwrap_or_clone(self.roots);
        for root in added {
            roots.add(root).map_err(|_| MaterialError::InvalidRoots)?;
        }
        Ok(Self {
            roots: Arc::new(roots),
        })
    }

    fn verifier(&self) -> Result<Arc<WebPkiServerVerifier>, MaterialError> {
        WebPkiServerVerifier::builder_with_provider(Arc::clone(&self.roots), provider())
            .build()
            .map_err(|_| MaterialError::Untrusted)
    }
}

impl fmt::Debug for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Trust({} roots)", self.roots.len())
    }
}

/// What a caller requires of material before it holds it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Expect<'a> {
    pub(crate) host: &'a CertificateHost,
    pub(crate) source: Source,
    pub(crate) generation: u64,
    /// The leaf an offer advertised. A transfer must name one.
    pub(crate) fingerprint: Option<Fingerprint>,
}

/// Why material was refused. No variant carries supplied bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum MaterialError {
    #[error("certificate material is too large")]
    TooLarge,
    #[error("invalid certificate chain")]
    InvalidChain,
    #[error("invalid certificate private key")]
    InvalidPrivateKey,
    #[error("certificate does not match its private key")]
    KeyMismatch,
    #[error("certificate does not chain to a trusted root")]
    Untrusted,
    #[error("certificate is not valid at this time")]
    NotValidNow,
    #[error("certificate does not cover the hostname")]
    HostnameNotCovered,
    #[error("certificate is not the one offered")]
    FingerprintMismatch,
    #[error("certificate transfer is malformed or for another host, source or generation")]
    TransferMismatch,
    #[error("invalid trust roots")]
    InvalidRoots,
}

/// A validated chain and key for one host.
pub(crate) struct Material {
    host: CertificateHost,
    source: Source,
    generation: u64,
    fingerprint: Fingerprint,
    not_before: SystemTime,
    not_after: SystemTime,
    /// Leaf first, re-encoded from the checked DER so nothing unchecked rides along.
    chain_pem: String,
    key_pem: Zeroizing<String>,
}

impl Material {
    /// Check `chain_pem` and `key_pem` together against `expect` and `trust` at `now`.
    ///
    /// # Errors
    /// The first check the material fails. The error never holds the material.
    pub(crate) fn validate(
        chain_pem: &[u8],
        key_pem: &[u8],
        expect: &Expect<'_>,
        trust: &Trust,
        now: SystemTime,
    ) -> Result<Self, MaterialError> {
        let chain = certificates(chain_pem, MAX_CHAIN_BYTES)?;
        let (leaf, intermediates) = chain.split_first().ok_or(MaterialError::InvalidChain)?;
        let (key, key_label) = private_key(key_pem)?;
        let signing_key = provider()
            .key_provider
            .load_private_key(key.clone_key())
            .map_err(|_| MaterialError::InvalidPrivateKey)?;
        CertifiedKey::new(vec![leaf.clone()], signing_key)
            .keys_match()
            .map_err(|_| MaterialError::KeyMismatch)?;

        let (_, parsed) =
            x509_parser::parse_x509_certificate(leaf).map_err(|_| MaterialError::InvalidChain)?;
        let not_before = asn1_time(parsed.validity().not_before)?;
        let not_after = asn1_time(parsed.validity().not_after)?;
        if now < not_before || now > not_after {
            return Err(MaterialError::NotValidNow);
        }
        let name = match expect.host.as_str().strip_prefix("*.") {
            Some(parent) => {
                if !names_literal(&parsed, expect.host.as_str()) {
                    return Err(MaterialError::HostnameNotCovered);
                }
                format!("{WILDCARD_PROBE_LABEL}.{parent}")
            }
            None => expect.host.as_str().to_owned(),
        };
        let name = ServerName::try_from(name).map_err(|_| MaterialError::HostnameNotCovered)?;
        trust
            .verifier()?
            .verify_server_cert(leaf, intermediates, &name, &[], unix_time(now)?)
            .map_err(|error| verify_error(&error))?;

        let fingerprint = Fingerprint::of(leaf);
        if expect
            .fingerprint
            .is_some_and(|expected| expected != fingerprint)
        {
            return Err(MaterialError::FingerprintMismatch);
        }
        Ok(Self {
            host: expect.host.clone(),
            source: expect.source,
            generation: expect.generation,
            fingerprint,
            not_before,
            not_after,
            chain_pem: chain
                .iter()
                .map(|der| pem("CERTIFICATE", der).as_str().to_owned())
                .collect(),
            key_pem: pem(key_label, key.secret_der()),
        })
    }

    /// The bytes to send this material to an authorized peer over the direct channel. They
    /// hold the private key, so they go nowhere else and are wiped when dropped.
    #[must_use]
    pub(crate) fn to_transfer(&self) -> Zeroizing<Vec<u8>> {
        let transfer = Transfer {
            host: self.host.as_str(),
            source: self.source,
            generation: self.generation,
            chain: &self.chain_pem,
            key: &self.key_pem,
        };
        // Serializing borrowed strings into a Vec cannot fail.
        Zeroizing::new(serde_json::to_vec(&transfer).unwrap_or_default())
    }

    /// Material a peer sent with [`Material::to_transfer`], checked as fresh input. The
    /// transfer must name exactly the expected host, source and generation, and its leaf
    /// must be the offered one.
    ///
    /// # Errors
    /// [`MaterialError::TransferMismatch`] for a malformed transfer, one for anything other
    /// than `expect`, or one without an expected fingerprint. Otherwise as [`Material::validate`].
    pub(crate) fn from_transfer(
        bytes: &[u8],
        expect: &Expect<'_>,
        trust: &Trust,
        now: SystemTime,
    ) -> Result<Self, MaterialError> {
        if bytes.len() > MAX_TRANSFER_BYTES {
            return Err(MaterialError::TooLarge);
        }
        if expect.fingerprint.is_none() {
            return Err(MaterialError::TransferMismatch);
        }
        let transfer: OwnedTransfer =
            serde_json::from_slice(bytes).map_err(|_| MaterialError::TransferMismatch)?;
        let key = Zeroizing::new(transfer.key);
        if transfer.host != expect.host.as_str()
            || transfer.source != expect.source
            || transfer.generation != expect.generation
        {
            return Err(MaterialError::TransferMismatch);
        }
        Self::validate(
            transfer.chain.as_bytes(),
            key.as_bytes(),
            expect,
            trust,
            now,
        )
    }

    #[must_use]
    pub(crate) fn host(&self) -> &CertificateHost {
        &self.host
    }

    #[must_use]
    pub(crate) fn source(&self) -> Source {
        self.source
    }

    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub(crate) fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    #[must_use]
    pub(crate) fn not_before(&self) -> SystemTime {
        self.not_before
    }

    #[must_use]
    pub(crate) fn not_after(&self) -> SystemTime {
        self.not_after
    }

    /// The checked chain as PEM, leaf first. Public.
    #[must_use]
    pub(crate) fn chain_pem(&self) -> &str {
        &self.chain_pem
    }

    fn key_pem(&self) -> &str {
        &self.key_pem
    }
}

impl fmt::Debug for Material {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Material")
            .field("host", &self.host)
            .field("source", &self.source)
            .field("generation", &self.generation)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct Transfer<'a> {
    host: &'a str,
    source: Source,
    generation: u64,
    chain: &'a str,
    key: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnedTransfer {
    host: String,
    source: Source,
    generation: u64,
    chain: String,
    key: String,
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Every block in `pem` as a certificate. Any other block, or none, refuses the whole input.
fn certificates(pem: &[u8], limit: usize) -> Result<Vec<CertificateDer<'static>>, MaterialError> {
    if pem.len() > limit {
        return Err(MaterialError::TooLarge);
    }
    let blocks = pem_blocks(pem).ok_or(MaterialError::InvalidChain)?;
    if blocks.is_empty() || blocks.len() > MAX_CHAIN_CERTIFICATES {
        return Err(MaterialError::InvalidChain);
    }
    blocks
        .into_iter()
        .map(|block| {
            if block.label != "CERTIFICATE" {
                return Err(MaterialError::InvalidChain);
            }
            x509_parser::parse_x509_certificate(&block.contents)
                .ok()
                .filter(|(rest, _)| rest.is_empty())
                .ok_or(MaterialError::InvalidChain)?;
            Ok(CertificateDer::from(block.contents))
        })
        .collect()
}

/// The one private key in `pem`, with the PEM label it came under.
fn private_key(pem: &[u8]) -> Result<(PrivateKeyDer<'static>, &'static str), MaterialError> {
    if pem.len() > MAX_KEY_BYTES {
        return Err(MaterialError::TooLarge);
    }
    let mut blocks = pem_blocks(pem).ok_or(MaterialError::InvalidPrivateKey)?;
    let block = blocks.pop().ok_or(MaterialError::InvalidPrivateKey)?;
    let der = block.contents;
    if !blocks.is_empty() {
        drop(Zeroizing::new(der));
        blocks
            .into_iter()
            .for_each(|block| drop(Zeroizing::new(block.contents)));
        return Err(MaterialError::InvalidPrivateKey);
    }
    match block.label.as_str() {
        "PRIVATE KEY" => Ok((PrivateKeyDer::Pkcs8(der.into()), "PRIVATE KEY")),
        "EC PRIVATE KEY" => Ok((PrivateKeyDer::Sec1(der.into()), "EC PRIVATE KEY")),
        "RSA PRIVATE KEY" => Ok((PrivateKeyDer::Pkcs1(der.into()), "RSA PRIVATE KEY")),
        _ => {
            drop(Zeroizing::new(der));
            Err(MaterialError::InvalidPrivateKey)
        }
    }
}

/// Every PEM block in `pem`, or `None` when any block is malformed.
fn pem_blocks(pem: &[u8]) -> Option<Vec<Pem>> {
    Pem::iter_from_reader(Cursor::new(pem))
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// `der` as PEM. The result and its scratch are wiped when dropped, since `der` may be a key.
fn pem(label: &str, der: &[u8]) -> Zeroizing<String> {
    let body = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(der));
    let mut out = Zeroizing::new(String::with_capacity(body.len() + body.len() / 64 + 64));
    out.push_str("-----BEGIN ");
    out.push_str(label);
    out.push_str("-----\n");
    let mut rest = body.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(64));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    out
}

/// Whether a DNS subject alternative name on `leaf` is exactly `name`.
fn names_literal(leaf: &x509_parser::certificate::X509Certificate<'_>, name: &str) -> bool {
    leaf.subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|names| {
            names.value.general_names.iter().any(
                |general| matches!(general, GeneralName::DNSName(dns) if dns.eq_ignore_ascii_case(name)),
            )
        })
}

fn asn1_time(time: x509_parser::time::ASN1Time) -> Result<SystemTime, MaterialError> {
    let seconds = u64::try_from(time.timestamp()).map_err(|_| MaterialError::InvalidChain)?;
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or(MaterialError::InvalidChain)
}

fn unix_time(now: SystemTime) -> Result<UnixTime, MaterialError> {
    now.duration_since(UNIX_EPOCH)
        .map(UnixTime::since_unix_epoch)
        .map_err(|_| MaterialError::NotValidNow)
}

fn verify_error(error: &rustls::Error) -> MaterialError {
    use rustls::{CertificateError, Error};
    if matches!(
        error,
        Error::InvalidCertificate(
            CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. }
        )
    ) {
        MaterialError::NotValidNow
    } else if matches!(
        error,
        Error::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }
        )
    ) {
        MaterialError::HostnameNotCovered
    } else {
        MaterialError::Untrusted
    }
}

#[cfg(test)]
mod tests;
