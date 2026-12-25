use std::{collections::BTreeMap, sync::Arc};

use hickory_server::proto::{
    op::{Message, ResponseCode},
    rr::{
        Record,
        rdata::{A, CNAME, SOA},
    },
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, UdpSocket},
};

use super::*;

/// A registry reached over TLS at `reg.acme.test`, and the only nameserver that knows it.
pub(in crate::docker_image) struct Lab {
    pub route: Route,
    pub host: String,
    _dir: tempfile::TempDir,
}

fn named(name: &str) -> Name {
    Name::from_ascii(format!("{name}.")).unwrap()
}

fn cname(target: &str) -> RData {
    RData::CNAME(CNAME(named(target)))
}

fn here() -> RData {
    RData::A(A(std::net::Ipv4Addr::LOCALHOST))
}

fn root() -> RData {
    let zone = named("acme.test");
    RData::SOA(SOA::new(zone.clone(), zone, 1, 60, 60, 60, 60))
}

/// Answer from `zone` as a recursive resolver does, following each CNAME it holds.
fn answer(query: &Message, zone: &BTreeMap<&str, Vec<RData>>) -> Message {
    let asked = query.queries.first().unwrap();
    let mut reply = Message::response(query.metadata.id, query.metadata.op_code);
    reply.add_query(asked.clone());
    let mut name = asked.name().to_lowercase();
    for _ in 0..4 {
        let text = name.to_ascii();
        let Some(rows) = zone.get(text.trim_end_matches('.')) else {
            reply.metadata.response_code = ResponseCode::NXDomain;
            break;
        };
        if rows.is_empty() {
            reply.metadata.response_code = ResponseCode::ServFail;
            break;
        }
        let mut next = None;
        for row in rows {
            let is_alias = row.record_type() == RecordType::CNAME;
            if is_alias || row.record_type() == asked.query_type() {
                reply.add_answer(Record::from_rdata(name.clone(), 0, row.clone()));
            }
            if let (RData::CNAME(target), true) = (row, asked.query_type() != RecordType::CNAME) {
                next = Some(target.0.to_lowercase());
            }
        }
        let Some(target) = next else { break };
        name = target;
    }
    reply
}

pub(in crate::docker_image) async fn lab(
    zone: BTreeMap<&'static str, Vec<RData>>,
    reply: &'static str,
) -> Lab {
    let dns = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let nameserver = dns.local_addr().unwrap();
    tokio::spawn(async move {
        let mut bytes = [0; 512];
        while let Ok((length, from)) = dns.recv_from(&mut bytes).await {
            let query = Message::from_vec(&bytes[..length]).unwrap();
            let reply = answer(&query, &zone).to_vec().unwrap();
            dns.send_to(&reply, from).await.unwrap();
        }
    });

    let names = ["reg.acme.test".to_owned(), "127.0.0.1".to_owned()];
    let certificate = rcgen::generate_simple_self_signed(names).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let key = rustls::pki_types::PrivateKeyDer::try_from(certificate.signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.cert.der().clone()], key.unwrap())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let Ok(mut stream) = acceptor.accept(stream).await else {
                continue;
            };
            let mut request = [0; 2048];
            let length = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..length]).to_lowercase();
            assert!(!request.contains("authorization"), "{request}");
            let reply =
                format!("HTTP/1.1 {reply}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n");
            stream.write_all(reply.as_bytes()).await.unwrap();
            let _ = stream.shutdown().await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let certs = dir.path().join("certs.d");
    for host in ["reg.acme.test", "127.0.0.1"] {
        let at = certs.join(format!("{host}:{port}"));
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("ca.crt"), certificate.cert.pem()).unwrap();
    }
    let hosts = dir.path().join("hosts");
    std::fs::write(
        &hosts,
        "127.0.0.1 localhost # reg.acme.test\n10.0.0.7 nas NAS.lan\n",
    )
    .unwrap();
    Lab {
        route: Route {
            nameservers: vec![nameserver],
            hosts,
            certs,
        },
        host: format!("reg.acme.test:{port}"),
        _dir: dir,
    }
}

/// A registry that takes a login itself.
pub(in crate::docker_image) const BASIC: &str = "401 U\r\nwww-authenticate: Basic realm=\"r\"";

pub(in crate::docker_image) fn direct() -> BTreeMap<&'static str, Vec<RData>> {
    BTreeMap::from([("reg.acme.test", vec![here()])])
}

// Catches a login that Ployz Cloud's own DNS could send elsewhere, and one sent where this
// Server couldn't tell.
#[tokio::test]
async fn a_login_leaves_only_for_a_registry_no_ployz_name_leads_to() {
    #[derive(Debug, Eq, PartialEq)]
    enum Sent {
        Yes,
        Ployz,
        Unresolved,
    }
    use Sent::{Ployz, Unresolved, Yes};
    for (zone, sent) in [
        (vec![("reg.acme.test", vec![here()])], Yes),
        (
            vec![
                ("reg.acme.test", vec![cname("lb.host.test")]),
                ("lb.host.test", vec![here()]),
            ],
            Yes,
        ),
        (
            vec![
                ("reg.acme.test", vec![cname("Acme-x7q2.PLOYZ.app")]),
                ("acme-x7q2.ployz.app", vec![here()]),
            ],
            Ployz,
        ),
        (
            vec![
                ("reg.acme.test", vec![cname("lb.host.test")]),
                ("lb.host.test", vec![cname("acme-x7q2.ployz.app")]),
                ("acme-x7q2.ployz.app", vec![cname("elsewhere.test")]),
                ("elsewhere.test", vec![here()]),
            ],
            Ployz,
        ),
        // The name behind it is gone for now, and still Ployz's to bring back.
        (
            vec![("reg.acme.test", vec![cname("acme-x7q2.ployz.app")])],
            Ployz,
        ),
        (
            vec![("reg.acme.test", vec![cname("gone.test")])],
            Unresolved,
        ),
        (
            vec![
                ("reg.acme.test", vec![cname("loop.test")]),
                ("loop.test", vec![cname("reg.acme.test")]),
            ],
            Unresolved,
        ),
        (vec![("reg.acme.test", vec![root()])], Unresolved),
        // A nameserver that fails, and a name nobody knows.
        (vec![("reg.acme.test", vec![])], Unresolved),
        (vec![], Unresolved),
    ] {
        let shown = format!("{zone:?}");
        let lab = lab(zone.into_iter().collect(), BASIC).await;
        let got = match lab.route.check(&lab.host, None).await {
            Ok(()) => Yes,
            Err(LoginRefused::Ployz(_)) => Ployz,
            Err(LoginRefused::Unresolved(..)) => Unresolved,
            Err(other) => panic!("{shown}: {other:?}"),
        };
        assert_eq!(got, sent, "{shown}");
    }
}

// Docker sends the login to whatever address the registry names for its tokens.
#[tokio::test]
async fn a_login_follows_the_token_address_its_registry_names() {
    let zone = || {
        BTreeMap::from([
            ("reg.acme.test", vec![here()]),
            ("auth.acme.test", vec![here()]),
            ("git.acme.test", vec![cname("acme-x7q2.ployz.app")]),
        ])
    };
    let check = async |reply: &'static str| {
        let lab = lab(zone(), reply).await;
        lab.route.check(&lab.host, None).await
    };
    check("200 OK").await.unwrap();
    check("401 U\r\nwww-authenticate: Bearer realm=\"https://auth.acme.test/token\",service=\"r\"")
        .await
        .unwrap();
    check("401 U\r\nwww-authenticate: Basic realm=\"r\"\r\nwww-authenticate: bearer service=\"r\",realm=https://Auth.acme.test")
        .await
        .unwrap();
    let refused =
        check("401 U\r\nwww-authenticate: Bearer realm=\"https://git.acme.test/jwt/auth\"");
    assert!(matches!(refused.await, Err(LoginRefused::Ployz(_))));
    let refused = check("401 U\r\nwww-authenticate: Bearer realm=\"http://auth.acme.test/token\"");
    assert!(matches!(refused.await, Err(LoginRefused::Insecure(_))));
    for reply in [
        "401 U\r\nwww-authenticate: Bearer service=\"r\"",
        "401 U\r\nwww-authenticate: Bearer realm=\"/token\"",
        "307 T\r\nlocation: https://auth.acme.test/v2/",
    ] {
        let refused = check(reply).await;
        assert!(
            matches!(refused, Err(LoginRefused::Unanswered(..))),
            "{reply}: {refused:?}"
        );
    }
}

#[tokio::test]
async fn a_registry_named_without_dns_has_no_names_to_follow() {
    let lab = lab(BTreeMap::new(), BASIC).await;
    let port = without_port(&lab.host).len();
    let address = format!("127.0.0.1{}", &lab.host[port..]);
    lab.route.check(&address, None).await.unwrap();
    for name in ["nas.lan", "[fd00::7]", "10.0.0.7"] {
        let followed = lab.route.follow(name, None).await.unwrap();
        assert!(followed.is_empty(), "{name}");
    }
    // A comment names nothing.
    assert!(lab.route.follow("reg.acme.test", None).await.is_err());
}

// DNS providers can answer a CNAME's addresses as the name's own, so for a registry this
// Cluster runs, only a subdomain that leads straight to its Servers is taken.
#[tokio::test]
async fn saving_a_login_refuses_a_name_that_could_hide_a_ployz_one() {
    let subdomain = lab(direct(), BASIC).await;
    let apex = lab(
        BTreeMap::from([("reg.acme.test", vec![here(), root()])]),
        BASIC,
    )
    .await;
    let served = |servers: &str| Served {
        domains: BTreeSet::from(["reg.acme.test".to_owned()]),
        servers: BTreeSet::from([servers.parse().unwrap()]),
    };
    let elsewhere = Served {
        domains: BTreeSet::from(["shop.acme.test".to_owned()]),
        ..served("192.0.2.1")
    };
    for (lab, served, saved) in [
        (&subdomain, served("127.0.0.1"), true),
        (&subdomain, served("192.0.2.1"), false),
        (&apex, served("127.0.0.1"), false),
        (&apex, elsewhere, true),
    ] {
        let answer = lab.route.check(&lab.host, Some(&served)).await;
        assert_eq!(answer.is_ok(), saved, "{served:?}: {answer:?}");
        assert!(saved || matches!(answer, Err(LoginRefused::Hidden(_))));
    }
}
