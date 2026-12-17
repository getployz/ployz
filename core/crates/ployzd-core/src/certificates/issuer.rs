//! Orders certificates for exact hostnames this Machine holds the serving role for. Every
//! holder may order, higher ranks first and later ranks as a bounded rescue. Nothing claims a
//! hostname, so two Machines with different views can both order. Each Machine keeps its own
//! backoff and attempt budget on disk, written before it contacts the authority. Every turn
//! decides through `ployz_decide::issuance`, the functions the ACME issuance model checks.

mod attempts;
mod order;

use std::{
    collections::BTreeSet,
    fmt,
    future::Future,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use instant_acme::{AuthorizationStatus, OrderStatus};
use ployz_core::{CertificateFailureKind, CertificatePolicy, IngressHost, MachineId};
use thiserror::Error;
use zeroize::Zeroizing;

pub(crate) use order::AcmeRoots;
#[cfg(test)]
use ployz_decide::issuance::{ATTEMPT_BUDGET, Wait};
pub(crate) use ployz_decide::issuance::{Attempts, Current, Decision, Validity, ranked};
use ployz_decide::issuance::{Begin, Facts, Outcome, begin, still_owed};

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
    /// Every proxy address the challenge must be served through, probed only once an order is
    /// due. An error skips the order before the authority hears of it, so it costs no start.
    fn endpoints(
        &self,
        host: &IngressHost,
    ) -> impl Future<Output = Result<Vec<SocketAddr>, Error>> + Send;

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

    /// Read fresh before ordering, before the authority validates, and before adopting. Material
    /// that arrives before this Machine's renewal turn ends its order as surely as `NotWanted`.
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
    me: MachineId,
    /// Holds `account.json` and `attempts/`.
    dir: PathBuf,
    roots: AcmeRoots,
    /// Hostnames whose record this process noted wanted, so [`Issuer::forget`] knows what to
    /// clear. Held across every read and write of a record, so a turn and a forget never
    /// overwrite each other's start or note.
    noted: Mutex<BTreeSet<IngressHost>>,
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
    /// The order stopped being owed part way. It counts toward the budget only.
    Abandoned,
}

impl Issuer {
    pub(crate) fn new(me: MachineId, dir: PathBuf, roots: AcmeRoots) -> Self {
        Self {
            me,
            dir,
            roots,
            noted: Mutex::default(),
        }
    }

    /// One turn for `host`: note what a fresh read says and decide, then, when an order is due,
    /// probe the endpoints, record the start and order. `holders` are the Machines authorized
    /// to serve `host`.
    ///
    /// # Errors
    ///
    /// Returns when the attempt record cannot be read or written, the endpoints refused the
    /// order before it started, or the order failed, after recording the failure.
    pub(crate) async fn attempt<H: Hooks>(
        &self,
        policy: &CertificatePolicy,
        host: &IngressHost,
        holders: &BTreeSet<MachineId>,
        hooks: &H,
    ) -> Result<Step, Error> {
        let current = hooks.current(host).await;
        let begun = self.update(host, |attempts| {
            begin(
                current,
                attempts,
                host,
                holders,
                &self.me,
                SystemTime::now(),
                policy,
            )
        })?;
        match begun {
            Begin::NotWanted => return Ok(Step::NotWanted),
            Begin::Decided(decision) => return Ok(Step::Decided(decision)),
            Begin::Order => {}
        }
        let endpoints = hooks.endpoints(host).await?;
        let attempts = self.update(host, |attempts| {
            attempts.start(SystemTime::now());
            attempts.clone()
        })?;
        let owed = |current| {
            still_owed(
                current,
                &Facts {
                    host,
                    holders,
                    me: &self.me,
                    held: None,
                    attempts: &attempts,
                    now: SystemTime::now(),
                    policy,
                },
            )
        };
        let ordered = order::order(
            &self.dir,
            &self.roots,
            policy,
            host,
            &endpoints,
            hooks,
            owed,
        )
        .await;
        let (outcome, step) = match ordered {
            Ok(issued) => {
                let fingerprint = issued.fingerprint;
                match hooks.adopt(host, issued).await {
                    Ok(()) => (Outcome::Adopted, Ok(Step::Adopted { fingerprint })),
                    Err(error) => (Outcome::Failed, Err(error)),
                }
            }
            Err(Error::NotOwed) => (Outcome::Abandoned, Ok(Step::Abandoned)),
            Err(error) => (Outcome::Failed, Err(error)),
        };
        self.update(host, |attempts| {
            attempts.settle(outcome, SystemTime::now());
        })?;
        step
    }

    /// Notes that every hostname `wanted` refuses is not wanted here, as a turn that read it
    /// would. The coordinator calls it each pass, since it stops a hostname's turns without
    /// one that reads it gone, so a later need starts the rank delay again. Keeps a hostname
    /// whose record could not be written to try again.
    pub(crate) fn forget(&self, wanted: impl Fn(&IngressHost) -> bool) {
        let mut noted = self.lock();
        let records = self.records();
        noted.retain(|host| {
            if wanted(host) {
                return true;
            }
            match Self::rewrite(&records, host, Attempts::unwanted) {
                Ok(_) => false,
                Err(error) => {
                    tracing::warn!(%host, %error, "could not clear the order record");
                    true
                }
            }
        });
    }

    /// Reads `host`'s record, changes it, and writes it back when it changed, under the lock.
    fn update<T>(
        &self,
        host: &IngressHost,
        change: impl FnOnce(&mut Attempts) -> T,
    ) -> io::Result<T> {
        let mut noted = self.lock();
        let (value, attempts) = Self::rewrite(&self.records(), host, change)?;
        if attempts.first_wanted().is_some() {
            noted.insert(host.clone());
        }
        Ok(value)
    }

    fn rewrite<T>(
        dir: &Path,
        host: &IngressHost,
        change: impl FnOnce(&mut Attempts) -> T,
    ) -> io::Result<(T, Attempts)> {
        let mut attempts = attempts::load(dir, host)?;
        let before = attempts.clone();
        let value = change(&mut attempts);
        if attempts != before {
            attempts::save(dir, host, &attempts)?;
        }
        Ok((value, attempts))
    }

    fn records(&self) -> PathBuf {
        self.dir.join("attempts")
    }

    fn lock(&self) -> MutexGuard<'_, BTreeSet<IngressHost>> {
        self.noted.lock().unwrap_or_else(PoisonError::into_inner)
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
    #[error("the hostname no longer needs this order")]
    NotOwed,
    /// The endpoints refused the hostname before an order started.
    #[error("{reason}")]
    Refused {
        kind: CertificateFailureKind,
        reason: String,
    },
    /// A hook's own failure, in words with no key material.
    #[error("{0}")]
    Hook(String),
}

#[cfg(test)]
mod tests;
