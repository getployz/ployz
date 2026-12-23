use std::{collections::HashMap, sync::Mutex};

use axum::{
    Router,
    body::Body,
    http::{Request, Response, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::BodyExt as _;
use ployz_core::{
    DeviceKey, IngressHost, IngressLogin, LoginPath, SealingPublicKey, UserHeader,
    authority::{
        LoginAccepted, LoginApproval, LoginFacts, LoginNonce, LoginTerms, Signed, Signer,
        SignerKey, Timestamp, TrustedKeys, keys::OwnPrompt, login, trusted_key::RelyingParty,
    },
};
use tower::ServiceExt as _;

use super::{
    APP_COOKIES_WITHOUT_LOGIN_HEADER, Authority, CLOCK_SKEW_MILLIS, CookieMac, Gate, HOST_HEADER,
    LOGIN_HEADER, METHOD_HEADER, REQUEST_HEADER, Refused, SignInRefused, URI_HEADER, USER_HEADER,
    cookie::{NAME, Pass, SignedIn},
    router,
};
use crate::{machine::local_machine::rule_grant::tests as passkeys, sealing_key::SealingKey};

const ISSUED: u64 = 1_800_000_000_000;
const HOST: &str = "grafana.acme.com";

#[derive(Clone)]
struct Server {
    trusted: TrustedKeys,
    mac: CookieMac,
    now: Timestamp,
}

impl Authority for Server {
    fn trusted(&self) -> TrustedKeys {
        self.trusted.clone()
    }

    fn cluster(&self) -> Option<SealingPublicKey> {
        Some(cluster())
    }

    fn cookie_mac(&self) -> Option<CookieMac> {
        Some(self.mac.clone())
    }

    fn now(&self) -> Timestamp {
        self.now
    }

    async fn admit(
        &self,
        approval: &Signed<LoginApproval>,
        hostname: &IngressHost,
    ) -> Result<LoginAccepted, Refused> {
        Ok(login::verify(
            approval,
            &LoginFacts {
                trusted: &self.trusted,
                cluster: Some(cluster()),
                hostname,
                now: self.now,
            },
        )?)
    }
}

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn host(name: &str) -> IngressHost {
    IngressHost::parse(name).unwrap()
}

fn mac(seed: u8) -> CookieMac {
    SealingKey::from_secret([seed; 32]).login_cookie()
}

fn trusting(device: bool, passkey: bool) -> TrustedKeys {
    TrustedKeys::new(
        device
            .then(|| DeviceKey::from(self::device().public()))
            .into_iter()
            .collect::<Vec<_>>(),
        passkey
            .then(passkeys::passkey)
            .into_iter()
            .collect::<Vec<_>>(),
        [],
    )
}

fn server(trusted: TrustedKeys) -> Server {
    Server {
        trusted,
        mac: mac(1),
        now: at(ISSUED + 30_000),
    }
}

fn approval(hostname: &str, signer: SignerKey, nonce: u8) -> LoginApproval {
    LoginApproval::drafted(&LoginTerms {
        cluster: cluster(),
        hostname: host(hostname),
        nonce: LoginNonce::from_bytes([nonce; 16]),
        issued_at: at(ISSUED),
        signer,
    })
}

fn by_device(hostname: &str, nonce: u8) -> String {
    let signer = SignerKey::Device(device().public().into());
    let signed = Signed::sign(&approval(hostname, signer, nonce), &device()).unwrap();
    serde_json::to_string(&signed).unwrap()
}

fn by_passkey(hostname: &str, nonce: u8) -> String {
    let signed = Signed::unsigned(&approval(
        hostname,
        SignerKey::Passkey(OwnPrompt::Passkey),
        nonce,
    ))
    .unwrap();
    let assertion = passkeys::answer(&signed.challenge());
    serde_json::to_string(&signed.answered(assertion)).unwrap()
}

fn login(open: &[&str], user_header: Option<&str>) -> IngressLogin {
    IngressLogin::new(
        open.iter()
            .map(|path| LoginPath::parse(*path).unwrap())
            .collect(),
        Vec::new(),
        user_header.map(|header| UserHeader::parse(header).unwrap()),
    )
    .unwrap()
}

fn from_caddy(method: &str, path: &str, login: &IngressLogin) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header(HOST_HEADER, HOST)
        .header(
            LOGIN_HEADER,
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(login).unwrap()),
        )
        .header(REQUEST_HEADER, "req-1")
}

fn check(target: &str, login: &IngressLogin) -> axum::http::request::Builder {
    from_caddy("GET", "/check", login).header(URI_HEADER, target)
}

fn callback(approval: &str, to: &str, login: &IngressLogin) -> Request<Body> {
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("approval", approval)
        .append_pair("to", to)
        .finish();
    from_caddy("POST", "/.ployz/callback", login)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap()
}

async fn send(router: &Router, request: Request<Body>) -> Response<Body> {
    router.clone().oneshot(request).await.unwrap()
}

fn header_of<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response
        .headers()
        .get(name)
        .map(|value| value.to_str().unwrap())
}

fn pass_of(response: &Response<Body>) -> String {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let set = header_of(response, "set-cookie").unwrap();
    assert!(
        set.ends_with("; Path=/; Max-Age=86400; Secure; HttpOnly; SameSite=Lax"),
        "{set}"
    );
    set.strip_prefix(&format!("{NAME}="))
        .and_then(|rest| rest.split(';').next())
        .unwrap()
        .to_owned()
}

#[test]
fn a_pass_opens_only_for_its_host_before_it_expires_under_this_clusters_key() {
    let grafana = host(HOST);
    let device = SignedIn::Device(DeviceKey::from(device().public()));
    let pass = Pass::new(grafana.clone(), device, at(ISSUED));
    let sealed = pass.seal(&mac(1));
    let day = 24 * 60 * 60 * 1000;
    assert_eq!(
        Pass::open(&mac(1), &sealed, &grafana, at(ISSUED + day - 1)),
        Some(pass)
    );
    assert_eq!(
        Pass::open(&mac(1), &sealed, &grafana, at(ISSUED + day)),
        None
    );
    assert_eq!(
        Pass::open(&mac(1), &sealed, &host("adminer.acme.com"), at(ISSUED)),
        None
    );
    assert_eq!(Pass::open(&mac(2), &sealed, &grafana, at(ISSUED)), None);
    let (_, tag) = sealed.split_once('.').unwrap();
    let mut forged = Pass::new(grafana.clone(), device, at(ISSUED));
    forged.expires_at = at(ISSUED + 365 * day);
    let forged = format!(
        "{}.{tag}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap())
    );
    assert_eq!(Pass::open(&mac(1), &forged, &grafana, at(ISSUED)), None);
}

#[tokio::test]
async fn a_sign_in_lets_the_app_see_who_until_the_key_is_no_longer_trusted() {
    let all = login(&[], Some("X-WEBAUTH-USER"));
    let gate = router(server(trusting(true, true)));
    let response = send(&gate, callback(&by_passkey(HOST, 1), "/d/abc?x=1", &all)).await;
    assert_eq!(header_of(&response, "location"), Some("/d/abc?x=1"));
    let pass = pass_of(&response);

    let response = send(
        &gate,
        check("/d/abc", &all)
            .header(
                header::COOKIE,
                format!("theme=dark; {NAME}={pass}; grafana_session=s"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_of(&response, USER_HEADER), Some("ada@example.com"));
    assert_eq!(
        header_of(&response, APP_COOKIES_WITHOUT_LOGIN_HEADER),
        Some("theme=dark; grafana_session=s")
    );
    assert_eq!(header_of(&response, "cache-control"), Some("no-store"));

    let removed = router(server(trusting(true, false)));
    let response = send(
        &removed,
        check("/d/abc", &all)
            .header(header::ACCEPT, "text/html")
            .header(header::COOKIE, format!("{NAME}={pass}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(header_of(&response, USER_HEADER), None);
}

#[tokio::test]
async fn a_device_signs_in_where_no_header_names_who_and_nowhere_else() {
    let gate = router(server(trusting(true, false)));
    let all = login(&[], None);
    let pass = pass_of(&send(&gate, callback(&by_device(HOST, 1), "/", &all)).await);
    let response = send(
        &gate,
        check("/", &all)
            .header(header::COOKIE, format!("{NAME}={pass}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_of(&response, USER_HEADER), None);
    assert_eq!(header_of(&response, APP_COOKIES_WITHOUT_LOGIN_HEADER), None);

    let named = login(&[], Some("X-WEBAUTH-USER"));
    let response = send(&gate, callback(&by_device(HOST, 2), "/", &named)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_of(&response, "set-cookie"), None);
    let response = send(
        &gate,
        check("/", &named)
            .header(header::COOKIE, format!("{NAME}={pass}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_sign_in_is_refused_for_another_host_a_second_time_or_to_another_site() {
    let gate = router(server(trusting(true, false)));
    let all = login(&[], None);
    for refused in [
        callback(&by_device("adminer.acme.com", 1), "/", &all),
        callback(&by_device(HOST, 2), "//evil.example", &all),
        callback(&by_device(HOST, 2), "/\\evil.example", &all),
        callback(&by_device(HOST, 2), "https://evil.example/", &all),
        callback(&by_device(HOST, 2), "", &all),
        callback("{}", "/", &all),
    ] {
        let response = send(&gate, refused).await;
        assert!(
            matches!(
                response.status(),
                StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST
            ),
            "{}",
            response.status()
        );
        assert_eq!(header_of(&response, "set-cookie"), None);
    }
    pass_of(&send(&gate, callback(&by_device(HOST, 2), "/", &all)).await);
    let replayed = send(&gate, callback(&by_device(HOST, 2), "/", &all)).await;
    assert_eq!(replayed.status(), StatusCode::FORBIDDEN);
    assert_eq!(header_of(&replayed, "set-cookie"), None);
}

#[test]
fn a_taken_nonce_stays_taken_while_the_verifier_still_accepts_it_for_skew() {
    let gate = Gate {
        authority: server(trusting(true, false)),
        taken: Mutex::new(HashMap::new()),
    };
    let nonce = LoginNonce::from_bytes([3; 16]);
    let expires_at = at(ISSUED + 120_000);
    assert!(gate.take(nonce, expires_at, at(ISSUED)).is_ok());
    assert!(matches!(
        gate.take(nonce, expires_at, expires_at.plus(CLOCK_SKEW_MILLIS)),
        Err(SignInRefused::Replayed)
    ));
    assert!(
        gate.take(nonce, expires_at, expires_at.plus(CLOCK_SKEW_MILLIS + 1))
            .is_ok()
    );
}

#[tokio::test]
async fn the_check_refuses_ambiguous_paths_and_forged_users_even_on_open_paths() {
    let gate = router(server(trusting(true, true)));
    let webhooks = login(&["/webhook/*"], Some("X-WEBAUTH-USER"));
    let response = send(
        &gate,
        check("/webhook/run?id=1", &webhooks)
            .header(header::COOKIE, format!("a=1; {NAME}=junk"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_of(&response, USER_HEADER), None);
    assert_eq!(
        header_of(&response, APP_COOKIES_WITHOUT_LOGIN_HEADER),
        Some("a=1")
    );

    for (target, forged) in [
        ("/webhook/%2e%2e/admin", None),
        ("/webhook/..%2Fadmin", None),
        ("/webhook//admin", None),
        ("http://grafana.acme.com/admin", None),
        ("/webhook/run", Some("X_WEBAUTH_USER")),
        ("/webhook/run", Some("ployz_user")),
    ] {
        let mut request = check(target, &webhooks).header(header::ACCEPT, "application/json");
        if let Some(forged) = forged {
            request = request.header(forged, "admin");
        }
        let response = send(&gate, request.body(Body::empty()).unwrap()).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{target} {forged:?}"
        );
    }

    let response = send(
        &gate,
        check("/admin?tab=users", &webhooks)
            .header(header::ACCEPT, "application/json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        body.pointer("/error/code"),
        Some(&serde_json::json!("LOGIN_REQUIRED"))
    );

    let response = send(
        &gate,
        check("/admin?tab=users", &webhooks)
            .header(header::ACCEPT, "text/html")
            .header(METHOD_HEADER, "GET")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers().get(header::LOCATION).unwrap(),
        "https://ployz.cloud/login-gate#host=grafana.acme.com&cluster=CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk%3D&to=%2Fadmin%3Ftab%3Dusers"
    );

    let response = send(
        &gate,
        check("/admin?tab=users", &webhooks)
            .header(header::ACCEPT, "text/html")
            .header(METHOD_HEADER, "POST")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        body.contains("href=\"https://ployz.cloud/login-gate#host=grafana.acme.com"),
        "{body}"
    );
}

#[tokio::test]
async fn a_visitor_is_only_sent_to_a_site_that_can_ask_for_a_trusted_passkey() {
    let all = login(&[], None);
    let at_origin = |origin: &str| {
        let mut held = passkeys::passkey();
        held.passkey.relying_party = RelyingParty::of(&origin.parse().unwrap()).unwrap();
        held
    };
    let cloud = "https://ployz.cloud";
    let approvals = "https://approve.example:8443";
    let place = "/login-gate#host=grafana.acme.com&cluster=CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk%3D&to=%2F";
    for (trusted, sites) in [
        (vec![cloud, cloud], vec![cloud]),
        (vec![approvals], vec![approvals]),
        (vec![cloud, approvals, cloud], vec![cloud, approvals]),
    ] {
        let gate = router(server(TrustedKeys::new(
            [],
            trusted.iter().map(|origin| at_origin(origin)),
            [],
        )));
        let request = check("/", &all)
            .header(header::ACCEPT, "text/html")
            .header(METHOD_HEADER, "GET")
            .body(Body::empty())
            .unwrap();
        let response = send(&gate, request).await;
        if let [only] = sites.as_slice() {
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{trusted:?}");
            assert_eq!(
                header_of(&response, "location"),
                Some(format!("{only}{place}").as_str())
            );
            continue;
        }
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{trusted:?}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.to_vec()).unwrap();
        let links: Vec<&str> = body
            .split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .filter(|link| link.contains("/login-gate#"))
            .collect();
        let expected: Vec<String> = sites
            .iter()
            .map(|site| format!("{site}{place}").replace('&', "&amp;"))
            .collect();
        assert_eq!(links, expected, "{body}");
    }
}

#[tokio::test]
async fn a_change_reaches_a_signed_in_app_only_from_its_own_pages() {
    let all = login(&["/hooks/*"], None);
    let gate = router(server(trusting(true, true)));
    let pass = pass_of(&send(&gate, callback(&by_passkey(HOST, 1), "/", &all)).await);
    let mine = format!("https://{HOST}");
    for (method, target, fetched_from, origin, passes) in [
        (
            "POST",
            "/api",
            Some("same-origin"),
            Some(mine.as_str()),
            true,
        ),
        ("DELETE", "/api", Some("same-origin"), None, true),
        ("POST", "/api", None, Some(mine.as_str()), true),
        ("PUT", "/api", None, None, true),
        (
            "GET",
            "/api",
            Some("same-site"),
            Some("https://other.acme.com"),
            true,
        ),
        ("HEAD", "/api", Some("cross-site"), None, true),
        (
            "OPTIONS",
            "/api",
            Some("same-site"),
            Some("https://other.acme.com"),
            true,
        ),
        (
            "POST",
            "/hooks/github",
            Some("cross-site"),
            Some("https://evil.example"),
            true,
        ),
        (
            "POST",
            "/api",
            Some("same-site"),
            Some("https://other.acme.com"),
            false,
        ),
        (
            "POST",
            "/api",
            Some("same-site"),
            Some(mine.as_str()),
            false,
        ),
        ("POST", "/api", Some("cross-site"), None, false),
        ("PATCH", "/api", Some("none"), None, false),
        ("POST", "/api", None, Some("https://other.acme.com"), false),
        ("POST", "/api", None, Some("http://grafana.acme.com"), false),
        ("POST", "/api", None, Some("null"), false),
        ("get", "/api", Some("same-site"), None, false),
        (
            "GET",
            "/ws",
            Some("same-site"),
            Some("https://other.acme.com"),
            false,
        ),
        ("GET", "/ws", None, Some("https://other.acme.com"), false),
        ("GET", "/ws", Some("same-origin"), Some(mine.as_str()), true),
    ] {
        let mut request = check(target, &all)
            .header(METHOD_HEADER, method)
            .header(header::ACCEPT, "application/json")
            .header(header::COOKIE, format!("{NAME}={pass}"));
        if let Some(fetched_from) = fetched_from {
            request = request.header("sec-fetch-site", fetched_from);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        if target == "/ws" {
            request = request.header(header::UPGRADE, "websocket");
        }
        let response = send(&gate, request.body(Body::empty()).unwrap()).await;
        let case = format!("{method} {target} {fetched_from:?} {origin:?}");
        if passes {
            assert_eq!(response.status(), StatusCode::OK, "{case}");
        } else {
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{case}");
            assert_eq!(header_of(&response, USER_HEADER), None, "{case}");
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                body.pointer("/error/code"),
                Some(&serde_json::json!("CROSS_SITE")),
                "{case}"
            );
        }
    }
}
