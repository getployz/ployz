use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    time::{Duration, SystemTime},
};

use ployz_core::CertificateHost;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};

use super::{
    Expect, Installed, Installs, Material, MaterialError, Source, Trust, install::ReadError,
};

const DAY: Duration = Duration::from_secs(86_400);

struct Ca {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let pem = params.self_signed(&key).unwrap().pem();
    Ca {
        pem,
        issuer: Issuer::new(params, key),
    }
}

struct Leaf {
    chain: String,
    key: String,
}

fn leaf(ca: &Ca, names: &[&str], valid: (SystemTime, SystemTime)) -> Leaf {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    leaf_with_key(ca, names, valid, &key)
}

fn leaf_with_key(ca: &Ca, names: &[&str], valid: (SystemTime, SystemTime), key: &KeyPair) -> Leaf {
    let mut params = CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    params.not_before = valid.0.into();
    params.not_after = valid.1.into();
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    Leaf {
        chain: params.signed_by(key, &ca.issuer).unwrap().pem(),
        key: key.serialize_pem(),
    }
}

fn now() -> SystemTime {
    SystemTime::now()
}

fn current() -> (SystemTime, SystemTime) {
    (now() - DAY, now() + 30 * DAY)
}

fn host(name: &str) -> CertificateHost {
    CertificateHost::parse(name).unwrap()
}

fn expect(host: &CertificateHost) -> Expect<'_> {
    Expect {
        host,
        source: Source::Acme,
        generation: 7,
        fingerprint: None,
    }
}

fn validate(leaf: &Leaf, host: &CertificateHost, trust: &Trust) -> Result<Material, MaterialError> {
    Material::validate(
        leaf.chain.as_bytes(),
        leaf.key.as_bytes(),
        &expect(host),
        trust,
        now(),
    )
}

#[test]
fn admits_only_complete_trusted_current_material_for_the_host() {
    let root = ca("local acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let good = leaf(&root, &["app.example.com"], current());

    let material = validate(&good, &app, &trust).unwrap();
    assert_eq!(material.host(), &app);
    assert_eq!(material.generation(), 7);
    assert!(material.not_before() < now() && now() < material.not_after());

    let other_root = ca("someone else");
    let cases: [(&str, Leaf, &CertificateHost, Trust, MaterialError); 5] = [
        (
            "untrusted root",
            leaf(&other_root, &["app.example.com"], current()),
            &app,
            trust.clone(),
            MaterialError::Untrusted,
        ),
        (
            "public roots alone do not trust a local CA",
            good_clone(&good),
            &app,
            Trust::public(),
            MaterialError::Untrusted,
        ),
        (
            "other host",
            leaf(&root, &["other.example.com"], current()),
            &app,
            trust.clone(),
            MaterialError::HostnameNotCovered,
        ),
        (
            "expired",
            leaf(&root, &["app.example.com"], (now() - 30 * DAY, now() - DAY)),
            &app,
            trust.clone(),
            MaterialError::NotValidNow,
        ),
        (
            "not yet valid",
            leaf(&root, &["app.example.com"], (now() + DAY, now() + 30 * DAY)),
            &app,
            trust,
            MaterialError::NotValidNow,
        ),
    ];
    for (name, leaf, host, trust, error) in cases {
        assert_eq!(validate(&leaf, host, &trust).unwrap_err(), error, "{name}");
    }
}

fn good_clone(leaf: &Leaf) -> Leaf {
    Leaf {
        chain: leaf.chain.clone(),
        key: leaf.key.clone(),
    }
}

#[test]
fn operator_roots_add_to_the_trusted_set() {
    let operator = ca("operator");
    let acme = ca("acme");
    let trust = Trust::public()
        .with_roots_pem(acme.pem.as_bytes())
        .unwrap()
        .with_roots_pem(operator.pem.as_bytes())
        .unwrap();
    let app = host("app.example.com");
    for root in [&operator, &acme] {
        validate(&leaf(root, &["app.example.com"], current()), &app, &trust).unwrap();
    }
    assert_eq!(
        Trust::public().with_roots_pem(b"not pem").unwrap_err(),
        MaterialError::InvalidRoots
    );
}

#[test]
fn refuses_a_key_from_other_material() {
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let mut mixed = leaf(&root, &["app.example.com"], current());
    mixed.key = leaf(&root, &["app.example.com"], current()).key;
    assert_eq!(
        validate(&mixed, &app, &trust).unwrap_err(),
        MaterialError::KeyMismatch
    );
}

#[test]
fn refuses_malformed_mixed_and_oversize_input() {
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let good = leaf(&root, &["app.example.com"], current());
    let cases = [
        (
            "empty chain",
            String::new(),
            good.key.clone(),
            MaterialError::InvalidChain,
        ),
        (
            "key inside the chain",
            format!("{}{}", good.chain, good.key),
            good.key.clone(),
            MaterialError::InvalidChain,
        ),
        (
            "two keys",
            good.chain.clone(),
            format!("{}{}", good.key, good.key),
            MaterialError::InvalidPrivateKey,
        ),
        (
            "certificate as key",
            good.chain.clone(),
            good.chain.clone(),
            MaterialError::InvalidPrivateKey,
        ),
        (
            "oversize chain",
            good.chain.repeat(64 * 1024 / good.chain.len() + 1),
            good.key.clone(),
            MaterialError::TooLarge,
        ),
        (
            "too many certificates",
            good.chain.repeat(9),
            good.key.clone(),
            MaterialError::InvalidChain,
        ),
    ];
    for (name, chain, key, error) in cases {
        let refused = Material::validate(
            chain.as_bytes(),
            key.as_bytes(),
            &expect(&app),
            &trust,
            now(),
        )
        .unwrap_err();
        assert_eq!(refused, error, "{name}");
        assert!(!refused.to_string().contains("PRIVATE"), "{name}");
    }
}

#[test]
fn a_wildcard_host_needs_the_wildcard_name_itself() {
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let wildcard = host("*.example.com");
    validate(
        &leaf(&root, &["*.example.com"], current()),
        &wildcard,
        &trust,
    )
    .unwrap();
    assert_eq!(
        validate(
            &leaf(&root, &["ployz-wildcard-probe.example.com"], current()),
            &wildcard,
            &trust
        )
        .unwrap_err(),
        MaterialError::HostnameNotCovered
    );
    // A wildcard certificate serves a host one label under it.
    validate(
        &leaf(&root, &["*.example.com"], current()),
        &host("app.example.com"),
        &trust,
    )
    .unwrap();
}

#[test]
fn a_transfer_carries_only_the_offered_material() {
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let material = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();
    let bytes = material.to_transfer();
    let offered = Expect {
        fingerprint: Some(material.fingerprint()),
        ..expect(&app)
    };

    let received = Material::from_transfer(&bytes, &offered, &trust, now()).unwrap();
    assert_eq!(received.fingerprint(), material.fingerprint());
    assert_eq!(received.chain_pem(), material.chain_pem());
    assert!(!format!("{received:?}").contains("PRIVATE"));
    // An upload is checked before its policy is signed, so the round its holders offer is a
    // later revision than the one it was checked at. The receiver holds it at the offer's.
    let signed = Expect {
        generation: 8,
        ..offered
    };
    let received = Material::from_transfer(&bytes, &signed, &trust, now()).unwrap();
    assert_eq!(received.generation(), 8);

    let other = host("other.example.com");
    let stale = leaf(&root, &["app.example.com"], current());
    let stale = validate(&stale, &app, &trust).unwrap().fingerprint();
    let refusals = [
        (
            "no offered fingerprint",
            expect(&app),
            MaterialError::TransferMismatch,
        ),
        (
            "other host",
            Expect {
                host: &other,
                ..offered
            },
            MaterialError::TransferMismatch,
        ),
        (
            "other source",
            Expect {
                source: Source::Manual,
                ..offered
            },
            MaterialError::TransferMismatch,
        ),
        (
            "other leaf",
            Expect {
                fingerprint: Some(stale),
                ..offered
            },
            MaterialError::FingerprintMismatch,
        ),
    ];
    for (name, expect, error) in refusals {
        assert_eq!(
            Material::from_transfer(&bytes, &expect, &trust, now()).unwrap_err(),
            error,
            "{name}"
        );
    }
    assert_eq!(
        Material::from_transfer(&vec![b' '; 128 * 1024], &offered, &trust, now()).unwrap_err(),
        MaterialError::TooLarge
    );
}

#[test]
fn installs_immutable_private_pairs_and_reads_them_back() {
    let data = tempfile::tempdir().unwrap();
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let first = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();
    let second = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();

    let mut installs = Installs::under(data.path());
    let old = installs.install(&first).unwrap();
    assert_eq!(installs.install(&first).unwrap(), old);
    let new = installs.install(&second).unwrap();
    assert_ne!(old, new);
    assert_eq!(new.certificate_file(), format!("{}.crt", new.tag()));

    let directory = data.path().join("ingress/caddy/certs");
    let files = || {
        fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<BTreeSet<_>>()
    };
    let pair = |installed: &Installed| [installed.certificate_file(), installed.key_file()];
    let mode = |name: String| {
        fs::metadata(directory.join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(String::new()), 0o750);
    assert_eq!(mode(format!("{}.key", new.tag())), 0o600);
    assert_eq!(mode(format!("{}.crt", new.tag())), 0o640);

    assert_eq!(
        files(),
        BTreeSet::from_iter(pair(&old).into_iter().chain(pair(&new)))
    );
    let read = installs
        .read(
            &Installed::from_tag(new.tag()).unwrap(),
            &expect(&app),
            &trust,
            now(),
        )
        .unwrap();
    assert_eq!(read.fingerprint(), second.fingerprint());
    assert!(Installed::from_tag("../etc/passwd").is_none());

    // Pruning keeps what the serving config names and foreign files, and removes the
    // other pair and a write a crash left.
    fs::write(directory.join("notes.txt"), "keep").unwrap();
    fs::write(
        directory.join(format!(".{}.crt.1.0.tmp", old.tag())),
        "torn",
    )
    .unwrap();
    installs.prune(&BTreeSet::from([new.clone()])).unwrap();
    assert_eq!(
        files(),
        BTreeSet::from_iter(pair(&new).into_iter().chain(["notes.txt".to_owned()]))
    );
}

#[test]
fn reading_refuses_swapped_symlinked_or_changed_files() {
    let data = tempfile::tempdir().unwrap();
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let one = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();
    let two = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();
    let mut installs = Installs::under(data.path());
    let a = installs.install(&one).unwrap();
    let b = installs.install(&two).unwrap();
    let directory = data.path().join("ingress/caddy/certs");
    let path = |installed: &Installed, suffix: &str| {
        directory.join(format!("{}{suffix}", installed.tag()))
    };

    // Another pair's chain and key under this name: valid material, wrong name.
    fs::copy(path(&b, ".crt"), path(&a, ".crt")).unwrap();
    fs::copy(path(&b, ".key"), path(&a, ".key")).unwrap();
    assert!(matches!(
        installs.read(&a, &expect(&app), &trust, now()),
        Err(ReadError::Changed)
    ));

    fs::remove_file(path(&a, ".key")).unwrap();
    symlink(path(&b, ".key"), path(&a, ".key")).unwrap();
    assert!(matches!(
        installs.read(&a, &expect(&app), &trust, now()),
        Err(ReadError::Io(_))
    ));

    // A reinstall replaces the planted symlink with the real key.
    installs.install(&one).unwrap();
    assert!(
        fs::symlink_metadata(path(&a, ".key"))
            .unwrap()
            .file_type()
            .is_file()
    );
    installs.read(&a, &expect(&app), &trust, now()).unwrap();
}

#[test]
fn refuses_a_symlinked_certificate_directory() {
    let data = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::create_dir_all(data.path().join("ingress/caddy")).unwrap();
    symlink(elsewhere.path(), data.path().join("ingress/caddy/certs")).unwrap();
    let root = ca("acme");
    let trust = Trust::public().with_roots_pem(root.pem.as_bytes()).unwrap();
    let app = host("app.example.com");
    let material = validate(&leaf(&root, &["app.example.com"], current()), &app, &trust).unwrap();
    let mut installs = Installs::under(data.path());
    assert!(installs.install(&material).is_err());
    assert!(installs.prune(&BTreeSet::new()).is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
