//! One ACME order for one exact hostname over the local account, HTTP-01 only.

use std::{
    future::Future,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use futures_util::future::join_all;
use http_body_util::BodyExt;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BytesResponse, ChallengeType,
    ExternalAccountKey, HttpClient, Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use ployz_core::{ACME_CHALLENGE_PREFIX, CertificateKeyType, CertificatePolicy, IngressHost};
use reqwest::{Client, redirect::Policy};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{Challenge, Current, Error, Hooks, Issued, Validity};
use crate::filesystem::atomic_write;

const ACCOUNT_FILE: &str = "account.json";
const CHALLENGE_POLL: Duration = Duration::from_millis(200);

/// What the ACME client trusts beyond the system roots: a local test authority's root.
#[derive(Clone, Default)]
pub(crate) struct AcmeRoots(Vec<reqwest::Certificate>);

impl AcmeRoots {
    /// Roots from PEM, one or more certificates.
    ///
    /// # Errors
    ///
    /// Returns when the PEM holds no certificate.
    pub(crate) fn from_pem(pem: &[u8]) -> Result<Self, Error> {
        let roots = reqwest::Certificate::from_pem_bundle(pem)?;
        if roots.is_empty() {
            return Err(Error::InvalidRoots);
        }
        Ok(Self(roots))
    }
}

/// `owed` reads a fresh `current` before the authority validates and before the result is
/// returned for adoption.
pub(super) async fn order<H: Hooks>(
    account_dir: &Path,
    roots: &AcmeRoots,
    policy: &CertificatePolicy,
    host: &IngressHost,
    endpoints: &[SocketAddr],
    hooks: &H,
    owed: impl Fn(Current) -> bool,
) -> Result<Issued, Error> {
    let account = account(account_dir, roots, policy).await?;
    let identifiers = [Identifier::Dns(host.as_str().to_owned())];
    let mut order = account
        .new_order(&NewOrder::new(identifiers.as_slice()))
        .await?;
    let mut published = Vec::new();
    let validated = validate(
        &mut order,
        policy,
        host,
        endpoints,
        hooks,
        &owed,
        &mut published,
    )
    .await;
    for challenge in &published {
        hooks.withdraw(host, challenge).await;
    }
    validated?;
    let key = generate_key(policy.key_type())?;
    let mut params = rcgen::CertificateParams::new(vec![host.as_str().to_owned()])?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    order
        .finalize_csr(params.serialize_request(&key)?.der())
        .await?;
    let chain = order.poll_certificate(&RetryPolicy::default()).await?;
    if !owed(hooks.current(host).await) {
        return Err(Error::NotOwed);
    }
    issued(host, chain, &key, SystemTime::now())
}

/// Present every pending authorization, and tell the authority to validate one only once the
/// answer is published and served through every endpoint.
async fn validate<H: Hooks>(
    order: &mut instant_acme::Order,
    policy: &CertificatePolicy,
    host: &IngressHost,
    endpoints: &[SocketAddr],
    hooks: &H,
    owed: &impl Fn(Current) -> bool,
    published: &mut Vec<Challenge>,
) -> Result<(), Error> {
    let mut authorizations = order.authorizations();
    while let Some(authz) = authorizations.next().await {
        let mut authz = authz?;
        match authz.status {
            AuthorizationStatus::Pending => {}
            AuthorizationStatus::Valid => continue,
            status @ (AuthorizationStatus::Invalid
            | AuthorizationStatus::Revoked
            | AuthorizationStatus::Expired
            | AuthorizationStatus::Deactivated) => {
                return Err(Error::Authorization(status));
            }
        }
        let mut handle = authz
            .challenge(ChallengeType::Http01)
            .ok_or(Error::NoHttp01)?;
        let challenge = Challenge::new(
            handle.token.clone(),
            handle.key_authorization().as_str().to_owned(),
        )?;
        hooks.publish(host, &challenge).await?;
        published.push(challenge.clone());
        served(host, &challenge, endpoints, policy.probe_timeout()).await?;
        if !owed(hooks.current(host).await) {
            return Err(Error::NotOwed);
        }
        handle.set_ready().await?;
    }
    let status = order.poll_ready(&RetryPolicy::default()).await?;
    if status != OrderStatus::Ready {
        return Err(Error::Order(status));
    }
    Ok(())
}

/// Waits until every endpoint answers the challenge path for `host` with the exact key
/// authorization. No endpoint is no proof.
async fn served(
    host: &IngressHost,
    challenge: &Challenge,
    endpoints: &[SocketAddr],
    timeout: Duration,
) -> Result<(), Error> {
    if endpoints.is_empty() {
        return Err(Error::ChallengeNotServed);
    }
    let client = ployz_core::http_client_builder()
        .redirect(Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(2).min(timeout))
        .build()?;
    let deadline = Instant::now() + timeout;
    loop {
        let answers = join_all(
            endpoints
                .iter()
                .map(|endpoint| answers(&client, host, challenge, *endpoint)),
        )
        .await;
        if answers.into_iter().all(|served| served) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::ChallengeNotServed);
        }
        // real-wait: the proxies are other processes, polled as the authority will dial them.
        tokio::time::sleep(CHALLENGE_POLL).await;
    }
}

async fn answers(
    client: &Client,
    host: &IngressHost,
    challenge: &Challenge,
    endpoint: SocketAddr,
) -> bool {
    let url = format!(
        "http://{endpoint}{ACME_CHALLENGE_PREFIX}{}",
        challenge.token()
    );
    let Ok(response) = client
        .get(url)
        .header(reqwest::header::HOST, host.as_str())
        .send()
        .await
    else {
        return false;
    };
    response.status().is_success()
        && response.text().await.ok().as_deref() == Some(challenge.key_authorization())
}

fn generate_key(key_type: &CertificateKeyType) -> Result<rcgen::KeyPair, Error> {
    let algorithm = match key_type {
        CertificateKeyType::EcdsaP256 => &rcgen::PKCS_ECDSA_P256_SHA256,
        CertificateKeyType::EcdsaP384 => &rcgen::PKCS_ECDSA_P384_SHA384,
        CertificateKeyType::Rsa2048 => &rcgen::PKCS_RSA_SHA256,
        CertificateKeyType::Unrecognized(_) => return Err(Error::UnsupportedKeyType),
    };
    Ok(rcgen::KeyPair::generate_for(algorithm)?)
}

/// The authority's chain with the key it was requested for, once the leaf names exactly
/// `host`, carries that key, and is valid at `now`.
pub(super) fn issued(
    host: &IngressHost,
    chain: String,
    key: &rcgen::KeyPair,
    now: SystemTime,
) -> Result<Issued, Error> {
    let (_, pem) =
        x509_parser::pem::parse_x509_pem(chain.as_bytes()).map_err(|_| Error::InvalidMaterial)?;
    let leaf = pem.parse_x509().map_err(|_| Error::InvalidMaterial)?;
    let names_host = leaf
        .subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|names| {
            names.value.general_names.iter().any(|name| {
                matches!(name, x509_parser::extensions::GeneralName::DNSName(dns)
                    if dns.eq_ignore_ascii_case(host.as_str()))
            })
        });
    let validity = Validity {
        not_before: system_time(leaf.validity().not_before).ok_or(Error::InvalidMaterial)?,
        not_after: system_time(leaf.validity().not_after).ok_or(Error::InvalidMaterial)?,
    };
    let carries_key =
        leaf.public_key().raw == rcgen::PublicKeyData::subject_public_key_info(key).as_slice();
    let current = validity.not_before <= now && now < validity.not_after;
    if !(names_host && carries_key && current) {
        return Err(Error::InvalidMaterial);
    }
    Ok(Issued {
        fingerprint: Sha256::digest(&pem.contents).into(),
        validity,
        key: Zeroizing::new(key.serialize_pem()),
        chain,
    })
}

fn system_time(time: x509_parser::time::ASN1Time) -> Option<SystemTime> {
    let seconds = time.timestamp();
    match u64::try_from(seconds) {
        Ok(seconds) => UNIX_EPOCH.checked_add(Duration::from_secs(seconds)),
        Err(_) => UNIX_EPOCH.checked_sub(Duration::from_secs(seconds.unsigned_abs())),
    }
}

/// The local account for the policy's directory, created once and kept in `account_dir`.
async fn account(
    account_dir: &Path,
    roots: &AcmeRoots,
    policy: &CertificatePolicy,
) -> Result<Account, Error> {
    let directory = policy.directory_url().ok_or(Error::NoDirectory)?;
    let http = || -> Result<Box<dyn HttpClient>, Error> { Ok(Box::new(AcmeClient::new(roots)?)) };
    let path = account_dir.join(ACCOUNT_FILE);
    match std::fs::read(&path) {
        Ok(bytes) if stored_directory(&bytes).as_deref() == Some(directory) => {
            let credentials: AccountCredentials = serde_json::from_slice(&bytes)?;
            return Ok(Account::builder_with_http(http()?)
                .from_credentials(credentials)
                .await?);
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let eab = match policy.eab() {
        Some(eab) => Some(ExternalAccountKey::new(
            eab.kid().to_owned(),
            &eab.to_hmac_key_bytes().map_err(|_| Error::InvalidEab)?,
        )),
        None => None,
    };
    let (account, credentials) = Account::builder_with_http(http()?)
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            directory.to_owned(),
            eab.as_ref(),
        )
        .await?;
    std::fs::create_dir_all(account_dir)?;
    atomic_write(&path, &serde_json::to_vec(&credentials)?, 0o600)?;
    Ok(account)
}

fn stored_directory(bytes: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Stored {
        directory: Option<String>,
    }
    serde_json::from_slice::<Stored>(bytes).ok()?.directory
}

struct AcmeClient {
    client: Client,
}

impl AcmeClient {
    fn new(roots: &AcmeRoots) -> Result<Self, Error> {
        let builder = roots.0.iter().cloned().fold(
            ployz_core::http_client_builder()
                .redirect(Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(30)),
            reqwest::ClientBuilder::add_root_certificate,
        );
        Ok(Self {
            client: builder.build()?,
        })
    }
}

impl HttpClient for AcmeClient {
    fn request(
        &self,
        req: http::Request<instant_acme::BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let client = self.client.clone();
        Box::pin(async move {
            let other = |error| instant_acme::Error::Other(Box::new(error));
            let (parts, body) = req.into_parts();
            let body = body
                .collect()
                .await
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?
                .to_bytes();
            let response = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(body)
                .send()
                .await
                .map_err(other)?;
            let mut builder = http::Response::builder().status(response.status());
            if let Some(headers) = builder.headers_mut() {
                headers.extend(response.headers().clone());
            }
            let body = response.bytes().await.map_err(other)?;
            let response = builder
                .body(http_body_util::Full::new(body))
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?;
            Ok(BytesResponse::from(response))
        })
    }
}
