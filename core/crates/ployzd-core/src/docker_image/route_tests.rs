use std::{collections::BTreeMap, sync::Arc};

use hickory_server::proto::{
    op::{Message, ResponseCode},
    rr::{
        Record,
        rdata::{A, CNAME, SOA},
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    net::{TcpListener, UdpSocket},
};

use super::*;

/// A registry reached over TLS at `reg.acme.test`, and the only nameserver that knows it.
pub(in crate::docker_image) struct Lab {
    pub route: Route,
    pub host: String,
    _dir: tempfile::TempDir,
}

/// What the lab's one address answers: the first reply whose key the asked URL starts with,
/// its port left out. `PORT` in a reply is the TLS port. Anything else is a 404.
pub(in crate::docker_image) type Replies = &'static [(&'static str, &'static str)];

/// A registry that takes a login itself.
pub(in crate::docker_image) const BASIC: Replies = &[("https://reg.acme.test/v2/", TAKES_LOGIN)];
const TAKES_LOGIN: &str = "401 U\r\nwww-authenticate: Basic realm=\"r\"\r\n\r\n";
/// As a Ployz Server's ingress answers whatever name it is asked by.
const A_SERVER: &str = "200 OK\r\n\r\n0123456789abcdef0123456789abcdef";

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

/// Answer the one request `stream` carries, which holds no login.
async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    scheme: &str,
    port: u16,
    replies: Replies,
) {
    let mut request = [0; 2048];
    let length = stream.read(&mut request).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&request[..length]).to_lowercase();
    assert!(!request.contains("authorization"), "{request}");
    let path = request.split(' ').nth(1).unwrap_or_default();
    let host = (request.lines())
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap_or_default();
    let url = format!("{scheme}://{}{path}", without_port(host));
    let reply = (replies.iter())
        .find(|(at, _)| url.starts_with(at))
        .map_or("404 N\r\n\r\n", |(_, reply)| reply)
        .replace("PORT", &port.to_string());
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    let length = body.len();
    let body = if request.starts_with("head") {
        ""
    } else {
        body
    };
    let reply =
        format!("HTTP/1.1 {head}\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}");
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

pub(in crate::docker_image) async fn lab(
    zone: BTreeMap<&'static str, Vec<RData>>,
    replies: Replies,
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

    let certificate = rcgen::generate_simple_self_signed(["reg.acme.test".to_owned()]).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let key = rustls::pki_types::PrivateKeyDer::try_from(certificate.signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.cert.der().clone()], key.unwrap())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let secure = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let [port, ingress] = [&secure, &plain].map(|at| at.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((stream, _)) = secure.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(stream).await {
                    serve(stream, "https", port, replies).await;
                }
            });
        }
    });
    tokio::spawn(async move {
        while let Ok((stream, _)) = plain.accept().await {
            serve(stream, "http", port, replies).await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let hosts = dir.path().join("hosts");
    std::fs::write(
        &hosts,
        "127.0.0.1 localhost # reg.acme.test\n127.0.0.1 nas NAS.lan\n",
    )
    .unwrap();
    Lab {
        route: Route {
            nameservers: vec![nameserver],
            hosts,
            ingress,
            proxies: Proxies::default(),
        },
        host: format!("reg.acme.test:{port}"),
        _dir: dir,
    }
}

pub(in crate::docker_image) fn direct() -> BTreeMap<&'static str, Vec<RData>> {
    BTreeMap::from([("reg.acme.test", vec![here()])])
}

/// What becomes of a login for `host` as `acme/api:1` is pulled from it, on a Cluster that
/// serves `served`.
async fn sent(lab: &Lab, host: &str, served: &[&str]) -> Result<(), LoginRefused> {
    let served = served.iter().map(ToString::to_string).collect();
    let image = format!("{host}/acme/api:1");
    lab.route.check(host, Some(&image), &served).await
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
    for (zone, expected) in [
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
        let got = match sent(&lab, &lab.host, &[]).await {
            Ok(()) => Yes,
            Err(LoginRefused::Ployz) => Ployz,
            Err(refused @ LoginRefused::Unresolved(_)) => {
                // Whoever asked for the pull may be no one a person approved.
                let told = ployz_core::error_chain::inline(&refused);
                assert_eq!(
                    told,
                    format!("{} doesn't resolve on this Server", lab.host),
                    "{shown}"
                );
                Unresolved
            }
            Err(other) => panic!("{shown}: {other:?}"),
        };
        assert_eq!(got, expected, "{shown}");
    }
}

// Catches a login kept for a registry that runs on Ployz, whose containers and tokens Ployz
// Cloud can reach: on this Cluster, with no network to ask, or on another one.
#[tokio::test]
async fn a_login_never_goes_to_a_registry_that_runs_on_ployz() {
    let dark = lab(BTreeMap::new(), &[]).await;
    let refused = sent(&dark, &dark.host, &["reg.acme.test"]).await;
    assert!(matches!(refused, Err(LoginRefused::Ployz)), "{refused:?}");

    let ordinary = lab(direct(), BASIC).await;
    let refused = sent(&ordinary, &ordinary.host, &["reg.acme.test"]).await;
    assert!(matches!(refused, Err(LoginRefused::Ployz)), "{refused:?}");
    sent(&ordinary, &ordinary.host, &["shop.acme.test"])
        .await
        .unwrap();

    const BEHIND_TLS: Replies = &[
        ("https://reg.acme.test/v2/", TAKES_LOGIN),
        ("https://reg.acme.test/.well-known/", A_SERVER),
    ];
    const ON_ITS_OWN_PORT: Replies = &[
        ("https://reg.acme.test/v2/", TAKES_LOGIN),
        ("http://reg.acme.test/.well-known/", A_SERVER),
    ];
    // A site that answers every path with a page of its own.
    const A_PAGE: Replies = &[
        ("https://reg.acme.test/v2/", TAKES_LOGIN),
        ("https://", "200 OK\r\n\r\n<html>Welcome</html>"),
        ("http://", "200 OK\r\n\r\n"),
    ];
    for (replies, on_ployz) in [(BEHIND_TLS, true), (ON_ITS_OWN_PORT, true), (A_PAGE, false)] {
        let lab = lab(direct(), replies).await;
        let answer = sent(&lab, &lab.host, &[]).await;
        assert_eq!(
            matches!(answer, Err(LoginRefused::Ployz)),
            on_ployz,
            "{replies:?}: {answer:?}"
        );
        assert_eq!(answer.is_err(), on_ployz, "{replies:?}: {answer:?}");
    }
}

// Docker sends the login to whatever address the registry names for its tokens, at the image
// it pulls as well as at the registry's root.
#[tokio::test]
async fn a_login_follows_every_token_address_its_registry_names() {
    let zone = || {
        BTreeMap::from([
            ("reg.acme.test", vec![here()]),
            ("auth.acme.test", vec![here()]),
            ("moved.acme.test", vec![here()]),
            ("box.acme.test", vec![here()]),
            ("shop.acme.test", vec![here()]),
            ("git.acme.test", vec![cname("acme-x7q2.ployz.app")]),
        ])
    };
    macro_rules! replies {
        ($root:literal, $image:literal) => {
            &[
                (
                    "https://reg.acme.test/v2/acme/api/manifests/1",
                    concat!($image, "\r\n\r\n"),
                ),
                ("https://reg.acme.test/v2/", concat!($root, "\r\n\r\n")),
                (
                    "https://moved.acme.test/token",
                    "302 F\r\nlocation: https://git.acme.test/token\r\n\r\n",
                ),
                ("https://box.acme.test/.well-known/", A_SERVER),
                ("https://", "200 OK\r\n\r\n{}"),
            ]
        };
        ($root:literal) => {
            replies!($root, $root)
        };
    }
    for replies in [
        replies!("200 OK"),
        replies!(
            "401 U\r\nwww-authenticate: Bearer realm=\"https://auth.acme.test:PORT/token\",service=\"r\",scope=\"a,b\""
        ),
        replies!(
            "401 U\r\nwww-authenticate: Basic realm=\"r\"\r\nwww-authenticate: bearer service=\"r\", realm=https://Auth.acme.test:PORT"
        ),
        replies!(
            "401 U\r\nwww-authenticate: Basic realm=\"https://git.acme.test\", Bearer realm=\"https://reg.acme.test:PORT/token\""
        ),
        replies!("401 U\r\nwww-authenticate: Negotiate"),
    ] as [Replies; 5]
    {
        let lab = lab(zone(), replies).await;
        let answer = sent(&lab, &lab.host, &["shop.acme.test"]).await;
        assert!(answer.is_ok(), "{replies:?}: {answer:?}");
    }

    type Expected = fn(&LoginRefused) -> bool;
    let refusals: [(Replies, Expected); 13] = [
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"https://git.acme.test/jwt/auth\""),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"https://shop.acme.test:PORT/t\""),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"https://box.acme.test:PORT/t\""),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        // Only the image names it.
        (
            replies!(
                "401 U\r\nwww-authenticate: Bearer realm=\"https://auth.acme.test:PORT/token\"",
                "401 U\r\nwww-authenticate: Bearer realm=\"https://git.acme.test/token\""
            ),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        // A second challenge, in the same header and in one of its own.
        (
            replies!(
                "401 U\r\nwww-authenticate: Bearer realm=\"https://auth.acme.test:PORT/token\", Bearer realm=\"https://git.acme.test/token\""
            ),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        (
            replies!(
                "401 U\r\nwww-authenticate: Bearer realm=\"https://auth.acme.test:PORT/token\"\r\nwww-authenticate: Bearer realm=\"https://git.acme.test/token\""
            ),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        // Another parameter that reads like the address.
        (
            replies!(
                "401 U\r\nwww-authenticate: Bearer x-realm=\"https://auth.acme.test:PORT/token\",note=\"realm=https://auth.acme.test:PORT\",realm=\"https://git.acme.test/token\""
            ),
            |refused| matches!(refused, LoginRefused::TokensFromPloyz),
        ),
        (
            replies!(
                "401 U\r\nwww-authenticate: Bearer realm=\"https://moved.acme.test:PORT/token\""
            ),
            |refused| matches!(refused, LoginRefused::TokensRedirect(_)),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"http://auth.acme.test/token\""),
            |refused| matches!(refused, LoginRefused::InsecureTokens(_)),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer service=\"r\""),
            |refused| matches!(refused, LoginRefused::Unreadable(_)),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"/token\""),
            |refused| matches!(refused, LoginRefused::Unreadable(_)),
        ),
        (
            replies!("401 U\r\nwww-authenticate: Bearer realm=\"https://gone.test/token\""),
            |refused| matches!(refused, LoginRefused::TokensUnresolved(_)),
        ),
        (
            replies!("200 OK", "307 T\r\nlocation: https://auth.acme.test/v2/"),
            |refused| matches!(refused, LoginRefused::Redirects(_)),
        ),
    ];
    for (replies, expected) in refusals {
        let lab = lab(zone(), replies).await;
        let answer = sent(&lab, &lab.host, &["shop.acme.test"]).await;
        assert!(
            answer.as_ref().is_err_and(expected),
            "{replies:?}: {answer:?}"
        );
    }
}

// The Server's own operator named these, so neither DNS nor a domain a Service claims can
// point them elsewhere.
#[tokio::test]
async fn a_registry_named_without_dns_has_no_names_to_follow() {
    let lab = lab(BTreeMap::new(), &[("https://127.0.0.1/v2/", TAKES_LOGIN)]).await;
    let port = &lab.host[without_port(&lab.host).len()..];
    sent(&lab, &format!("127.0.0.1{port}"), &[]).await.unwrap();
    // The system's resolver reads the hosts file, so nothing here can ask `nas.lan`.
    let served = BTreeSet::from(["nas.lan".to_owned(), "reg.acme.test".to_owned()]);
    lab.route.reach("nas.lan:5000", &served).await.unwrap();
    // A comment names nothing.
    let refused = lab.route.reach(&lab.host, &served).await;
    assert!(matches!(refused, Err(Stop::Ployz)));
}
