//! Orders certificates for exact hostnames this Machine holds the serving role for. Every
//! holder may order, higher ranks first and later ranks as a bounded rescue. Nothing claims a
//! hostname, so two Machines with different views can both order. Each Machine keeps its own
//! backoff and attempt budget on disk, written before it contacts the authority.

mod attempts;
mod order;
mod plan;

use std::{
    collections::BTreeSet, fmt, future::Future, io, net::SocketAddr, path::PathBuf,
    time::SystemTime,
};

use instant_acme::{AuthorizationStatus, OrderStatus};
use ployz_core::{CertificatePolicy, IngressHost, MachineId};
use thiserror::Error;
use zeroize::Zeroizing;

pub(crate) use attempts::Attempts;
pub(crate) use order::AcmeRoots;
pub(crate) use plan::{
    ATTEMPT_BUDGET, ATTEMPT_WINDOW, Decision, Facts, Validity, Wait, decide, ranked,
};

/// Overrides the built-in certificate authority directory. Empty disables issuance.
pub(crate) const DIRECTORY_ENV: &str = "PLOYZ_ACME_DIRECTORY";

/// The directory `CertificatePolicy::built_in` takes: `PLOYZ_ACME_DIRECTORY` when set,
/// none when it is empty, and Let's Encrypt production otherwise.
#[must_use]
pub(crate) fn directory_from_env(value: Option<&str>) -> Option<String> {
    match value {
        Some("") => None,
        Some(url) => Some(url.to_owned()),
        None => Some(instant_acme::LetsEncrypt::Production.url().to_owned()),
    }
}

/// The public half of an HTTP-01 challenge: the token and the exact body to serve at
/// `/.well-known/acme-challenge/<token>`. Neither is secret.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Challenge {
    token: String,
    key_authorization: String,
}

impl Challenge {
    /// Refuses a token that is not base64url, so it cannot leave the challenge path.
    pub(crate) fn new(token: String, key_authorization: String) -> Result<Self, Error> {
        let base64url = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        };
        let thumbprint = key_authorization
            .strip_prefix(token.as_str())
            .and_then(|rest| rest.strip_prefix('.'));
        if !(base64url(&token) && thumbprint.is_some_and(base64url)) {
            return Err(Error::InvalidChallenge);
        }
        Ok(Self {
            token,
            key_authorization,
        })
    }

    #[must_use]
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    #[must_use]
    pub(crate) fn key_authorization(&self) -> &str {
        &self.key_authorization
    }
}

/// What the caller holds for the hostname right now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Current {
    /// No longer wanted here, or this Machine no longer holds its role.
    NotWanted,
    /// Wanted, with the validity of the best material this Machine can serve, if any.
    Wanted(Option<Validity>),
}

/// Material the authority issued, checked against the key this Machine generated.
pub(crate) struct Issued {
    /// PEM chain, leaf first, as the authority sent it.
    pub(crate) chain: String,
    /// PEM private key. Never logged: `Debug` leaves it out.
    pub(crate) key: Zeroizing<String>,
    /// SHA-256 of the leaf's DER.
    pub(crate) fingerprint: [u8; 32],
    pub(crate) validity: Validity,
}

impl fmt::Debug for Issued {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Issued")
            .field("fingerprint", &hex::encode(self.fingerprint))
            .field("validity", &self.validity)
            .finish_non_exhaustive()
    }
}

/// What the caller does for the issuer. Each call names the exact hostname.
pub(crate) trait Hooks: Sync {
    /// Serve `challenge` through every proxy for `host`, and return once it is published.
    fn publish(
        &self,
        host: &IngressHost,
        challenge: &Challenge,
    ) -> impl Future<Output = Result<(), Error>> + Send;

    /// Stop serving this exact token. Called for every published challenge once the
    /// authority has validated or the attempt ended, whatever the outcome.
    fn withdraw(
        &self,
        host: &IngressHost,
        challenge: &Challenge,
    ) -> impl Future<Output = ()> + Send;

    /// Read fresh before ordering, before the authority validates, and before adopting.
    fn current(&self, host: &IngressHost) -> impl Future<Output = Current> + Send;

    /// Persist the issued material for serving and offering.
    fn adopt(
        &self,
        host: &IngressHost,
        issued: Issued,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// This Machine's issuer: who it is, where it keeps its account and attempt records, and what
/// it trusts to reach the authority.
pub(crate) struct Issuer {
    pub(crate) me: MachineId,
    /// Holds `account.json` and `attempts/`.
    pub(crate) dir: PathBuf,
    pub(crate) roots: AcmeRoots,
}

/// What one call to [`Issuer::attempt`] did.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Step {
    NotWanted,
    /// No order now. The caller passes again by the decision's time.
    Decided(Decision),
    Adopted {
        fingerprint: [u8; 32],
    },
    /// The hostname stopped being wanted during the order. It counts toward the budget only.
    Abandoned,
}

impl Issuer {
    /// Decide for `host` from fresh facts and order when it is this Machine's turn.
    /// `holders` are the Machines authorized to serve `host`, `endpoints` every proxy address
    /// the challenge must be served through.
    ///
    /// # Errors
    ///
    /// Returns when the attempt record cannot be read or written, or the order failed, after
    /// recording the failure.
    pub(crate) async fn attempt<H: Hooks>(
        &self,
        policy: &CertificatePolicy,
        host: &IngressHost,
        holders: &BTreeSet<MachineId>,
        endpoints: &[SocketAddr],
        hooks: &H,
    ) -> Result<Step, Error> {
        let Current::Wanted(held) = hooks.current(host).await else {
            return Ok(Step::NotWanted);
        };
        let records = self.dir.join("attempts");
        let mut attempts = Attempts::load(&records, host)?;
        let now = SystemTime::now();
        let usable = held.is_some_and(|held| held.not_before <= now && now < held.not_after);
        let noted = if usable {
            attempts.served()
        } else {
            attempts.wanted(now)
        };
        if noted {
            attempts.save(&records, host)?;
        }
        let decision = decide(&Facts {
            host,
            holders,
            me: &self.me,
            held,
            attempts: &attempts,
            now,
            policy,
        });
        if decision != Decision::Order {
            return Ok(Step::Decided(decision));
        }
        attempts.started(now);
        attempts.save(&records, host)?;
        match order::order(&self.dir, &self.roots, policy, host, endpoints, hooks).await {
            Ok(issued) => {
                let fingerprint = issued.fingerprint;
                let adopted = hooks.adopt(host, issued).await;
                self.settle(&records, host, &mut attempts, adopted.as_ref().err())?;
                adopted.map(|()| Step::Adopted { fingerprint })
            }
            Err(Error::NotWanted) => Ok(Step::Abandoned),
            Err(error) => {
                self.settle(&records, host, &mut attempts, Some(&error))?;
                Err(error)
            }
        }
    }

    fn settle(
        &self,
        records: &std::path::Path,
        host: &IngressHost,
        attempts: &mut Attempts,
        failure: Option<&Error>,
    ) -> io::Result<()> {
        match failure {
            Some(_) => attempts.failed(SystemTime::now()),
            None => attempts.succeeded(),
        }
        attempts.save(records, host)
    }
}

/// Why an attempt failed. No variant carries key material.
#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("ACME request failed")]
    Acme(#[from] instant_acme::Error),
    #[error("certificate key")]
    Key(#[from] rcgen::Error),
    #[error("no certificate authority directory is set")]
    NoDirectory,
    #[error("ACME root PEM holds no certificate")]
    InvalidRoots,
    #[error("external account binding hmac_key is not base64")]
    InvalidEab,
    #[error("certificate key type is not supported")]
    UnsupportedKeyType,
    #[error("certificate authority returned an invalid HTTP-01 challenge")]
    InvalidChallenge,
    #[error("certificate authority offered no HTTP-01 challenge")]
    NoHttp01,
    #[error("HTTP-01 challenge was not served through every proxy")]
    ChallengeNotServed,
    #[error("authorization is {0:?}")]
    Authorization(AuthorizationStatus),
    #[error("order is {0:?}")]
    Order(OrderStatus),
    #[error("certificate authority returned invalid or mismatched certificate material")]
    InvalidMaterial,
    #[error("the hostname is no longer wanted here")]
    NotWanted,
    /// A hook's own failure, in words with no key material.
    #[error("{0}")]
    Hook(String),
}

#[cfg(test)]
mod tests;
