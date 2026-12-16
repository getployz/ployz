use std::{
    collections::HashMap,
    future::Future,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ployz_core::{
    IngressHost, IngressLogin,
    authority::{
        Approver, AuthorityRefusal, LoginAccepted, LoginApproval, LoginNonce, PasskeyAccount,
        Signed, Timestamp, TrustedKeys, validity::CLOCK_SKEW_MILLIS,
    },
};
use tokio_util::sync::CancellationToken;

mod cookie;
mod page;
mod pass;

pub(crate) use cookie::CookieMac;
pub(crate) use pass::{PassMac, mint as mint_uptime_pass};
use cookie::{Pass, SignedIn};
use page::Page;

pub const SOCKET: &str = "login/gate.sock";
pub(crate) const CHECK_PATH: &str = "/check";
pub(crate) const HOST_HEADER: &str = "Ployz-Login-Host";
pub(crate) const LOGIN_HEADER: &str = "Ployz-Login";
pub(crate) const URI_HEADER: &str = "Ployz-Login-Uri";
pub(crate) const REQUEST_HEADER: &str = "Ployz-Request-Id";
pub(crate) const USER_HEADER: &str = "Ployz-User";
pub(crate) const APP_COOKIES_WITHOUT_LOGIN_HEADER: &str = "Ployz-Cookie";
pub(crate) const HEALTH_HEADER: &str = "Ployz-Login-Health";
pub(crate) const METHOD_HEADER: &str = "Ployz-Login-Method";
pub(crate) const UPTIME_PASS_HEADER: &str = "Ployz-Uptime-Pass";

pub trait Authority: Send + Sync + 'static {
    fn trusted(&self) -> TrustedKeys;
    fn cookie_mac(&self) -> Option<CookieMac>;
    fn uptime_mac(&self) -> Option<PassMac>;
    fn now(&self) -> Timestamp;
    fn admit(
        &self,
        approval: &Signed<LoginApproval>,
        hostname: &IngressHost,
    ) -> impl Future<Output = Result<LoginAccepted, Refused>> + Send;
}

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error(transparent)]
    Authority(#[from] AuthorityRefusal),
    #[error("could not read this Server's approval clock")]
    Clock(#[source] Box<dyn std::error::Error + Send + Sync>),
}

#[derive(Debug, thiserror::Error)]
enum SignInRefused {
    #[error("this Server holds no Sealing Key yet")]
    Unkeyed,
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error("this sign-in was already used")]
    Replayed,
    #[error("a Device has no email to send the app")]
    DeviceOnUserHeader,
}

struct Gate<A> {
    authority: A,
    taken: Mutex<HashMap<LoginNonce, Timestamp>>,
}

pub async fn run<A: Authority>(
    socket: PathBuf,
    authority: A,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let directory = socket
        .parent()
        .ok_or_else(|| io::Error::other("the login gate socket has no parent"))?;
    super::projection::prepare_directory(directory)?;
    match std::fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(&socket)?;
    axum::serve(listener, router(authority))
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

pub(crate) fn router<A: Authority>(authority: A) -> Router {
    let gate = Arc::new(Gate {
        authority,
        taken: Mutex::new(HashMap::new()),
    });
    Router::new()
        .route(CHECK_PATH, get(check::<A>))
        .route("/.ployz/login", get(login::<A>))
        .route("/.ployz/callback", get(callback_page).post(callback::<A>))
        .route("/.ployz/logout", get(logout))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::map_response(no_store))
        .with_state(gate)
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

struct Site {
    host: IngressHost,
    login: IngressLogin,
    health: Option<String>,
    request: String,
    html: bool,
}

impl Site {
    fn of(headers: &HeaderMap) -> Option<Self> {
        let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let login = URL_SAFE_NO_PAD.decode(text(LOGIN_HEADER)?).ok()?;
        let health = text(HEALTH_HEADER)
            .and_then(|health| URL_SAFE_NO_PAD.decode(health).ok())
            .and_then(|health| String::from_utf8(health).ok());
        Some(Self {
            host: IngressHost::parse(text(HOST_HEADER)?).ok()?,
            login: serde_json::from_slice(&login).ok()?,
            health,
            request: text(REQUEST_HEADER).unwrap_or_default().to_owned(),
            html: text(header::ACCEPT.as_str()).is_some_and(|accept| accept.contains("text/html")),
        })
    }

    fn show(&self, page: Page<'_>) -> Response {
        page.respond(&self.host, &self.request, self.html)
    }
}

fn unwired() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "This request didn't come through the Ingress Proxy.\n",
    )
        .into_response()
}

async fn check<A: Authority>(State(gate): State<Arc<Gate<A>>>, headers: HeaderMap) -> Response {
    let Some(site) = Site::of(&headers) else {
        return unwired();
    };
    let uri = headers
        .get(URI_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let path = uri.split_once('?').map_or(uri, |(path, _)| path);
    let Ok(gated) = site.login.gates(path) else {
        return site.show(Page::BadRequest);
    };
    if names_user_another_way(&headers, &site.login) {
        return site.show(Page::BadRequest);
    }
    let cookies = Cookies::of(&headers);
    if !gated || gate.uptime_probe(&site, &headers, uri) {
        return passed(None, &cookies.rest);
    }
    let to = same_site_path(uri).unwrap_or("/");
    match gate.visitor(&site, &cookies.passes) {
        Visitor::Member(user) => passed(user.as_ref(), &cookies.rest),
        Visitor::Anonymous => site.show(gate.sign_in_page(&site, to, false)),
        Visitor::Removed => site.show(Page::NoAccess { to }),
    }
}

/// A header that an app might read as `Ployz-User` or the site's user header, such as
/// `X_WEBAUTH_USER`. Caddy removed the exact names, so any left is a visitor's forgery.
fn names_user_another_way(headers: &HeaderMap, login: &IngressLogin) -> bool {
    let user = USER_HEADER.to_ascii_lowercase();
    let custom = login
        .user_header
        .as_ref()
        .map(|header| header.as_str().to_ascii_lowercase());
    headers.keys().any(|name| {
        let name = name.as_str().replace('_', "-");
        name == user || custom.as_ref() == Some(&name)
    })
}

fn passed(user: Option<&PasskeyAccount>, cookies: &str) -> Response {
    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    if let Some(user) = user.and_then(|user| HeaderValue::from_bytes(user.as_str().as_bytes()).ok())
    {
        headers.insert(HeaderName::from_static("ployz-user"), user);
    }
    if let Ok(cookies) = HeaderValue::from_str(cookies)
        && !cookies.is_empty()
    {
        headers.insert(HeaderName::from_static("ployz-cookie"), cookies);
    }
    response
}

struct Cookies<'a> {
    passes: Vec<&'a str>,
    rest: String,
}

impl<'a> Cookies<'a> {
    fn of(headers: &'a HeaderMap) -> Self {
        let mut passes = Vec::new();
        let mut rest = Vec::new();
        for pair in headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
        {
            match pair.split_once('=') {
                Some((cookie::NAME, value)) => passes.push(value),
                _ => rest.push(pair),
            }
        }
        Self {
            passes,
            rest: rest.join("; "),
        }
    }
}

enum Visitor {
    Member(Option<PasskeyAccount>),
    Anonymous,
    Removed,
}

impl<A: Authority> Gate<A> {
    /// Ployz's own uptime check: a GET or HEAD for exactly the health check path the
    /// Service's signed spec names, carrying this host's uptime pass.
    fn uptime_probe(&self, site: &Site, headers: &HeaderMap, uri: &str) -> bool {
        let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let (Some(health), Some(presented)) = (site.health.as_deref(), text(UPTIME_PASS_HEADER))
        else {
            return false;
        };
        matches!(text(METHOD_HEADER), Some("GET" | "HEAD"))
            && uri == health
            && self
                .authority
                .uptime_mac()
                .is_some_and(|mac| pass::admits(&mac, &site.host, presented))
    }

    fn visitor(&self, site: &Site, passes: &[&str]) -> Visitor {
        let Some(mac) = self.authority.cookie_mac() else {
            return Visitor::Anonymous;
        };
        let now = self.authority.now();
        let Some(pass) = passes
            .iter()
            .find_map(|value| Pass::open(&mac, value, &site.host, now))
        else {
            return Visitor::Anonymous;
        };
        let trusted = self.authority.trusted();
        match pass.by {
            SignedIn::Device(key) if trusted.devices().any(|device| device == key) => {
                match site.login.user_header {
                    Some(_) => Visitor::Anonymous,
                    None => Visitor::Member(None),
                }
            }
            SignedIn::Device(_) => Visitor::Removed,
            SignedIn::Passkey(code) => trusted
                .passkeys()
                .find(|held| held.passkey.code() == code)
                .map_or(Visitor::Removed, |held| {
                    Visitor::Member(Some(held.passkey.account.clone()))
                }),
        }
    }

    fn sign_in_page<'a>(&self, site: &Site, to: &'a str, device_refused: bool) -> Page<'a> {
        let trusted = self.authority.trusted();
        let link = trusted.passkeys().next().and_then(|held| {
            let mut link = held.passkey.relying_party.origin.join("login-gate").ok()?;
            link.query_pairs_mut()
                .append_pair("host", site.host.as_str())
                .append_pair("to", to);
            Some(link.to_string())
        });
        Page::SignIn {
            link,
            device_refused,
        }
    }

    async fn sign_in(
        &self,
        site: &Site,
        approval: &Signed<LoginApproval>,
    ) -> Result<String, SignInRefused> {
        let mac = self.authority.cookie_mac().ok_or(SignInRefused::Unkeyed)?;
        let accepted = self.authority.admit(approval, &site.host).await?;
        let by = match accepted.by {
            Approver::Signing(key) => SignedIn::Device(key.into()),
            Approver::Passkey(code) => SignedIn::Passkey(code),
            Approver::Session(session) => SignedIn::Passkey(session.passkey),
        };
        if matches!(by, SignedIn::Device(_)) && site.login.user_header.is_some() {
            return Err(SignInRefused::DeviceOnUserHeader);
        }
        let now = self.authority.now();
        self.take(accepted.nonce, accepted.expires_at, now)?;
        tracing::info!(host = %site.host, by = ?by, "signed in to a login domain");
        Ok(Pass::new(site.host.clone(), by, now).seal(&mac))
    }

    fn take(
        &self,
        nonce: LoginNonce,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), SignInRefused> {
        let mut taken = self
            .taken
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        taken.retain(|_, expiry| now <= *expiry);
        if taken
            .insert(nonce, expires_at.plus(CLOCK_SKEW_MILLIS))
            .is_some()
        {
            return Err(SignInRefused::Replayed);
        }
        Ok(())
    }
}

fn same_site_path(to: &str) -> Option<&str> {
    let mut bytes = to.bytes();
    (to.len() <= 4096
        && bytes.next() == Some(b'/')
        && !matches!(bytes.next(), Some(b'/' | b'\\'))
        && to
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'\\'))
    .then_some(to)
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    url::form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

async fn login<A: Authority>(
    State(gate): State<Arc<Gate<A>>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(site) = Site::of(&headers) else {
        return unwired();
    };
    let to = query(&uri, "to");
    let to = to.as_deref().and_then(same_site_path).unwrap_or("/");
    site.show(gate.sign_in_page(&site, to, false))
}

async fn callback<A: Authority>(
    State(gate): State<Arc<Gate<A>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(site) = Site::of(&headers) else {
        return unwired();
    };
    let field = |key: &str| {
        url::form_urlencoded::parse(&body)
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    };
    let to = field("to");
    let Some(to) = to.as_deref().and_then(same_site_path) else {
        return site.show(Page::BadRequest);
    };
    let Some(approval) = field("approval")
        .and_then(|approval| serde_json::from_str::<Signed<LoginApproval>>(&approval).ok())
    else {
        return site.show(Page::BadRequest);
    };
    match gate.sign_in(&site, &approval).await {
        Ok(pass) => see_other(
            to,
            &format!(
                "{}={pass}; Path=/; Max-Age={}; Secure; HttpOnly; SameSite=Lax",
                cookie::NAME,
                cookie::LIFETIME_MILLIS / 1000
            ),
        ),
        Err(SignInRefused::DeviceOnUserHeader) => site.show(gate.sign_in_page(&site, to, true)),
        Err(refused) => {
            tracing::warn!(host = %site.host, error = %ployz_core::error_chain::inline(&refused), "refused a sign-in to a login domain");
            site.show(Page::NoAccess { to })
        }
    }
}

async fn logout() -> Response {
    see_other(
        "/",
        &format!(
            "{}=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Lax",
            cookie::NAME
        ),
    )
}

fn see_other(to: &str, cookie: &str) -> Response {
    match (HeaderValue::from_str(to), HeaderValue::from_str(cookie)) {
        (Ok(location), Ok(cookie)) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, location), (header::SET_COOKIE, cookie)],
        )
            .into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn callback_page() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        page::CALLBACK,
    )
        .into_response()
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
