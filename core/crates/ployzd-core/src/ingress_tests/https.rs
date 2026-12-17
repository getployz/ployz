//! What the Publisher serves over HTTPS and which leaves it claims, against an admin that
//! answers as Caddy's does and a TLS listener that serves the leaf the loaded config selects.

use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};

use ployz_core::{CopyRotation, HOSTNAME_VERIFY_PATH, IngressHost};
use rustls::{
    ServerConfig,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Admin, Harness, caddy_container, dialed, https_only, id};
use crate::ingress::{
    Http01, Https, Pinned, PublishedRoutes, caddy, certificate_dir,
    tests::reachable::{copy, local, machine},
};

struct Leaves(Arc<Mutex<Admin>>);

impl std::fmt::Debug for Leaves {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Leaves")
    }
}

impl ResolvesServerCert for Leaves {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let admin = self.0.lock().unwrap();
        let path = admin.served.get(hello.server_name()?)?;
        admin.keys.get(path).cloned()
    }
}

fn host() -> IngressHost {
    IngressHost::parse("api.example").unwrap()
}

impl Harness {
    /// Caddy's HTTPS listener on loopback, where the Publisher's handshakes go.
    async fn serve_https(&mut self) {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Leaves(Arc::clone(&self.admin))));
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        self.publisher.https_probe = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut request = Vec::new();
                    let mut chunk = [0; 1024];
                    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                        match tls.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => {
                                request.extend_from_slice(chunk.get(..read).unwrap_or_default())
                            }
                        }
                    }
                    let verify = format!("GET {HOSTNAME_VERIFY_PATH} ");
                    let response = if request.starts_with(verify.as_bytes()) {
                        let body = machine('a').as_str().to_owned();
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    } else {
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            .to_owned()
                    };
                    let _ = tls.write_all(response.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
    }

    /// A self-signed leaf for `names`, written as the material owner does under `stem`.
    fn pin(&self, stem: &str, names: &[&str]) -> Pinned {
        let pair = rcgen::generate_simple_self_signed(
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let certs = certificate_dir(&self.dir.0.join("data"));
        std::fs::create_dir_all(&certs).unwrap();
        let (certificate, key) = (format!("{stem}.crt"), format!("{stem}.key"));
        std::fs::write(certs.join(&certificate), pair.cert.pem()).unwrap();
        std::fs::write(certs.join(&key), pair.signing_key.serialize_pem()).unwrap();
        std::fs::set_permissions(certs.join(&key), std::fs::Permissions::from_mode(0o600)).unwrap();
        let der = rustls::pki_types::PrivateKeyDer::Pkcs8(pair.signing_key.serialize_der().into());
        let signing = rustls::crypto::ring::sign::any_supported_type(&der).unwrap();
        self.admin.lock().unwrap().keys.insert(
            caddy::certificate_path(&ployz_core::ingress_certs_dir(), &certificate),
            Arc::new(CertifiedKey::new(vec![pair.cert.der().clone()], signing)),
        );
        Pinned {
            certificate,
            key,
            fingerprint: Sha256::digest(pair.cert.der()).into(),
        }
    }

    async fn serve(&mut self) -> std::io::Result<PublishedRoutes> {
        let copies = vec![https_only(copy(1, machine('a'), CopyRotation::In))];
        self.apply(&local(), copies, &[caddy_container(0xc)]).await
    }

    fn config(&self) -> Value {
        serde_json::from_str(&self.file()).unwrap()
    }
}

fn pinned(pins: &[(IngressHost, &Pinned)]) -> BTreeMap<IngressHost, Pinned> {
    pins.iter()
        .map(|(host, pinned)| (host.clone(), (*pinned).clone()))
        .collect()
}

fn claimed(routes: &PublishedRoutes) -> Option<BTreeMap<IngressHost, [u8; 32]>> {
    routes.certificates.clone()
}

fn files(pins: &[&Pinned]) -> BTreeSet<String> {
    pins.iter()
        .flat_map(|pin| [pin.certificate.clone(), pin.key.clone()])
        .collect()
}

fn challenge(token: &str) -> Http01 {
    Http01 {
        token: token.to_owned(),
        key_authorization: format!("{token}.{}", "t".repeat(43)),
    }
}

async fn started() -> Harness {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    harness.serve_https().await;
    harness
}

#[tokio::test]
async fn a_pinned_leaf_is_claimed_once_its_own_handshake_shows_it() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    let other = harness.pin("other", &["other.example"]);
    harness.https.certificates = pinned(&[
        (host(), &first),
        (IngressHost::parse("other.example").unwrap(), &other),
    ]);

    let routes = harness.serve().await.unwrap();

    assert_eq!(
        claimed(&routes),
        Some(BTreeMap::from([(host(), first.fingerprint)]))
    );
    assert_eq!(dialed(&routes), Some(BTreeSet::from([id(1)])));
    let config = harness.config();
    let policies = config
        .pointer("/apps/http/servers/srv0/tls_connection_policies")
        .unwrap();
    assert_eq!(
        policies,
        &serde_json::json!([{
            "match": {"sni": ["api.example"]},
            "certificate_selection": {"any_tag": ["first.crt"]},
        }]),
        "a hostname no signed spec publishes takes no certificate"
    );
    assert_eq!(
        config.pointer("/apps/http/servers/srv0/strict_sni_host"),
        Some(&Value::Bool(true))
    );
    let plain = config.pointer("/apps/http/servers/srv1/routes").unwrap();
    assert!(plain.to_string().contains("https://{http.request.host}"));
    assert!(!plain.to_string().contains("10.210.1.2:80"), "{plain}");

    // A later pass with nothing changed claims the same leaf without a reload.
    let marker = harness.live_marker();
    assert_eq!(claimed(&harness.serve().await.unwrap()), claimed(&routes));
    assert_eq!(harness.live_marker(), marker);
}

#[tokio::test]
async fn a_leaf_caddy_does_not_serve_for_the_hostname_is_never_claimed() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &first)]);
    harness.serve().await.unwrap();
    let second = harness.pin("second", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &second)]);
    harness.admin.lock().unwrap().stale_leaves = true;

    let stale = harness.serve().await.unwrap();

    assert_eq!(
        stale.evidence,
        super::settled(&[1]),
        "the routes still load"
    );
    assert_eq!(claimed(&stale), Some(BTreeMap::new()));
}

#[tokio::test]
async fn a_replacement_caddy_claims_no_leaf_until_its_own_handshake_shows_it() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &first)]);
    let routes = harness.serve().await.unwrap();
    assert_eq!(
        claimed(&routes),
        Some(BTreeMap::from([(host(), first.fingerprint)]))
    );
    // Another Caddy starts from the file the last load wrote, but serves no leaf for the name.
    let file = harness.file();
    harness.start_caddy(&file);
    harness.admin.lock().unwrap().keys.clear();

    let copies = vec![https_only(copy(1, machine('a'), CopyRotation::In))];
    let replaced = harness
        .apply(&local(), copies, &[caddy_container(0xd)])
        .await
        .unwrap();

    assert_eq!(replaced.evidence, super::settled(&[1]));
    assert_eq!(claimed(&replaced), Some(BTreeMap::new()));
}

#[tokio::test]
async fn material_whose_file_holds_another_leaf_is_not_served_and_https_never_falls_to_http() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    let swapped = Pinned {
        fingerprint: harness.pin("second", &["api.example"]).fingerprint,
        ..first.clone()
    };
    let readable = harness.pin("readable", &["api.example"]);
    let certs = certificate_dir(&harness.dir.0.join("data"));
    std::fs::set_permissions(
        certs.join(&readable.key),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    for stale in [swapped, readable] {
        harness.https.certificates = pinned(&[(host(), &stale)]);

        let routes = harness.serve().await.unwrap();

        assert_eq!(claimed(&routes), Some(BTreeMap::new()));
        assert_eq!(dialed(&routes), Some(BTreeSet::new()));
        let config = harness.config();
        assert_eq!(config.pointer("/apps/http/servers/srv0"), None);
        assert_eq!(config.pointer("/apps/tls"), None);
        let plain = config.pointer("/apps/http/servers/srv1/routes").unwrap();
        assert!(!plain.to_string().contains("10.210.1.2:80"), "{plain}");
    }
}

#[tokio::test]
async fn a_refused_reload_keeps_serving_and_claiming_the_previous_leaf() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &first)]);
    assert_eq!(
        harness.publisher.subscribe().borrow().certificate_files,
        None,
        "files are unbounded before a confirmed load"
    );
    let loaded = harness.serve().await.unwrap();
    assert_eq!(loaded.certificate_files, Some(files(&[&first])));
    let safe = harness.file();
    let second = harness.pin("second", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &second)]);
    harness.admin.lock().unwrap().refuse = true;

    assert!(harness.serve().await.is_err());

    assert_eq!(harness.file(), safe, "a restart serves the healthy load");
    let refused = harness.publisher.subscribe().borrow().clone();
    assert_eq!(
        claimed(&refused),
        Some(BTreeMap::from([(host(), first.fingerprint)]))
    );
    assert_eq!(
        refused.certificate_files,
        Some(files(&[&first, &second])),
        "the refused load may have landed, and Caddy kept the one before it"
    );
    harness.admin.lock().unwrap().refuse = false;
    let reloaded = harness.serve().await.unwrap();
    assert_eq!(
        claimed(&reloaded),
        Some(BTreeMap::from([(host(), second.fingerprint)]))
    );
    assert_eq!(reloaded.certificate_files, Some(files(&[&second])));
}

#[tokio::test]
async fn a_withdrawn_certificate_or_answer_leaves_caddy_with_the_next_load() {
    let mut harness = started().await;
    let first = harness.pin("first", &["api.example"]);
    harness.https.certificates = pinned(&[(host(), &first)]);
    harness.https.challenges = BTreeMap::from([(host(), BTreeSet::from([challenge("tok")]))]);
    harness.serve().await.unwrap();
    assert!(harness.file().contains("/.well-known/acme-challenge/tok"));

    harness.https = Https::default();
    let withdrawn = harness.serve().await.unwrap();

    assert_eq!(claimed(&withdrawn), Some(BTreeMap::new()));
    let config = harness.config();
    assert_eq!(config.pointer("/apps/http/servers/srv0"), None);
    assert_eq!(config.pointer("/apps/tls"), None);
    assert!(!harness.file().contains("acme-challenge/tok"));
    assert!(
        harness.admin.lock().unwrap().served.is_empty(),
        "Caddy serves no leaf"
    );
}

#[tokio::test]
async fn only_well_formed_answers_for_a_hostname_published_over_https_are_served() {
    let mut harness = started().await;
    let api_answers = BTreeSet::from([
        challenge("good_token-1"),
        challenge("*"),
        challenge("{http.request.uri}"),
        challenge("ployz-verify"),
        Http01 {
            token: "mismatch".to_owned(),
            key_authorization: format!("other.{}", "t".repeat(43)),
        },
    ]);
    harness.https.challenges = BTreeMap::from([
        (host(), api_answers),
        (
            IngressHost::parse("other.example").unwrap(),
            BTreeSet::from([challenge("unpublished")]),
        ),
    ]);

    harness.serve().await.unwrap();

    let file = harness.file();
    let config = harness.config();
    let plain = config.pointer("/apps/http/servers/srv1/routes").unwrap();
    let answer = format!("good_token-1.{}", "t".repeat(43));
    assert!(plain.to_string().contains(&answer), "{plain}");
    assert!(!plain.to_string().contains("10.210.1.2:80"), "{plain}");
    for refused in [
        "acme-challenge/*",
        "{http.request.uri}.",
        "mismatch",
        "ployz-verify.",
        "unpublished",
    ] {
        assert!(!file.contains(refused), "{refused}");
    }

    // An HTTP-only hostname is never issued for, so it answers nothing either.
    let copies = vec![copy(1, machine('a'), CopyRotation::In)];
    harness
        .apply(&local(), copies, &[caddy_container(0xc)])
        .await
        .unwrap();
    assert!(!harness.file().contains("acme-challenge/good_token-1"));
}
