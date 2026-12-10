//! Sending a request to Cloud and reading what comes back: the one client builder, the
//! request every call starts from, and the manifest revision Cloud names on a reply.

use std::time::Duration;

use ployz_core::cloud_contract::{self, AGENT_HEADER};
use reqwest::{Method, StatusCode};

use super::account::Credential;
use crate::cloud;
use crate::cloud::login::LoginError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a best-effort report may take. Cloud answers at once; anything slower is dropped.
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a call Cloud answers only after reading the Servers waits for that answer.
/// Cloud may spend up to 50s reading them to plan a clean, so the client's 15s default
/// would give up on a run Cloud goes on to start.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);

/// Outlasts the longest wait a tool may ask for and matches the default build limit. A
/// Deployment or a Cloud operation goes on after ployz mcp stops waiting for it.
pub const CALL_DEADLINE: Duration = Duration::from_secs(30 * 60);

/// What a request changes in Cloud, which says how it failed in flight.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Read,
    Write,
}

impl Effect {
    /// Why a request that failed in flight failed: a read never reached Cloud's answer, so
    /// it is unreachable. A write that left this device may have applied though its answer
    /// never came: [`cloud::login::lost`].
    #[must_use]
    pub fn failed(self, cloud: &str, error: reqwest::Error) -> LoginError {
        match self {
            Self::Read => cloud::login::unreachable(cloud, error),
            Self::Write => cloud::login::lost(cloud, error),
        }
    }
}

/// A Cloud client with this CLI's User-Agent and connect timeout, for a request that
/// takes at most `request_timeout`.
pub fn builder(request_timeout: Duration) -> reqwest::ClientBuilder {
    ployz_core::http_client_builder()
        .user_agent(concat!("ployz-cli/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(request_timeout)
}

tokio::task_local! {
    static PERSON: ();
}

pub async fn as_person<T>(call: impl Future<Output = T>) -> T {
    PERSON.scope((), call).await
}

/// Cloud's client; its User-Agent marks the sessions it starts as signed-in devices,
/// and `X-Ployz-Agent` names a detected coding agent: Cloud treats a session's call that
/// carries it as an agent's, so the agent settings apply. A CI key stays a CI key.
pub fn client() -> Result<reqwest::Client, LoginError> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(agent) = crate::ui::coding_agent()
        .filter(|_| PERSON.try_with(|()| ()).is_err())
        .and_then(|agent| reqwest::header::HeaderValue::from_str(agent).ok())
    {
        headers.insert(AGENT_HEADER, agent);
        if ployz_ui::serving_mcp() {
            headers.insert(
                cloud_contract::SURFACE_HEADER,
                reqwest::header::HeaderValue::from_static(cloud_contract::SURFACE_MCP),
            );
        }
    }
    builder(REQUEST_TIMEOUT)
        .default_headers(headers)
        .build()
        .map_err(|error| LoginError::Reply(error.to_string()))
}

pub fn request(
    credential: &Credential,
    method: Method,
    url: &str,
    body: Option<&serde_json::Value>,
) -> Result<reqwest::RequestBuilder, LoginError> {
    let mut request = client()?
        .request(method, url)
        .bearer_auth(credential.bearer());
    if let Some(parent) = crate::trace::traceparent() {
        request = request.header("traceparent", parent);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    Ok(request)
}

/// [`request`] to `/api/cli/<path>` that waits [`OPERATION_TIMEOUT`] rather than the
/// client's default.
pub fn operation_request(
    credential: &Credential,
    method: Method,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<reqwest::RequestBuilder, LoginError> {
    let url = format!("{}/api/cli/{path}", credential.cloud());
    Ok(request(credential, method, &url, body)?.timeout(OPERATION_TIMEOUT))
}

/// What a call carries beside its body: the key a retry of it sends again so it runs
/// once, and the digest of the plan a person said yes to once Cloud asked.
#[derive(Clone, Copy, Debug, Default)]
pub struct Carried<'a> {
    pub key: Option<&'a str>,
    pub approval: Option<&'a str>,
}

impl<'a> Carried<'a> {
    #[must_use]
    pub const fn key(key: &'a str) -> Self {
        Self {
            key: Some(key),
            approval: None,
        }
    }
}

/// [`request`] with a JSON body that waits [`OPERATION_TIMEOUT`], with what it
/// `carried`.
pub fn keyed_request(
    credential: &Credential,
    method: Method,
    url: &str,
    body: &serde_json::Value,
    carried: Carried<'_>,
) -> Result<reqwest::RequestBuilder, LoginError> {
    let mut request = request(credential, method, url, Some(body))?.timeout(OPERATION_TIMEOUT);
    if let Some(key) = carried.key {
        request = request.header(cloud_contract::REQUEST_KEY_HEADER, key);
    }
    if let Some(approval) = carried.approval {
        request = request.header(cloud_contract::APPROVAL_HEADER, approval);
    }
    Ok(request)
}

pub struct Reply {
    pub status: StatusCode,
    pub body: Vec<u8>,
}

pub async fn dispatch(
    cloud: &str,
    request: reqwest::RequestBuilder,
    effect: Effect,
) -> Result<reqwest::Response, LoginError> {
    request
        .send()
        .await
        .map_err(|error| effect.failed(cloud, error))
}

/// Read `response`'s body, whose status is the caller's to have looked at.
pub async fn read_body(
    cloud: &str,
    response: reqwest::Response,
    effect: Effect,
) -> Result<Vec<u8>, LoginError> {
    response
        .bytes()
        .await
        .map(|body| body.to_vec())
        .map_err(|error| effect.failed(cloud, error))
}

/// Read `response` whole, keeping the manifest revision it names.
pub async fn read_reply(
    cloud: &str,
    response: reqwest::Response,
    effect: Effect,
) -> Result<Reply, LoginError> {
    let status = response.status();
    notice_revision(&response);
    let body = read_body(cloud, response, effect).await?;
    Ok(Reply { status, body })
}

/// Send `request` to `cloud` and read the reply whole.
pub async fn exchange(
    cloud: &str,
    request: reqwest::RequestBuilder,
    effect: Effect,
) -> Result<Reply, LoginError> {
    read_reply(cloud, dispatch(cloud, request, effect).await?, effect).await
}

/// The manifest revision each Cloud named on its latest `/api/cli` reply, by origin.
static REVISION: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Keep the revision a reply names, so a command can refresh the published
/// commands after it prints when Cloud moved on.
pub fn notice_revision(response: &reqwest::Response) {
    if let Some(revision) = revision_of(response.headers()) {
        REVISION
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(response.url().origin().ascii_serialization(), revision);
    }
}

pub fn revision_of(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get(cloud_contract::REVISION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

/// The revision `cloud`'s latest `/api/cli` reply named, if one did.
pub fn revision_seen(cloud: &str) -> Option<String> {
    let origin = reqwest::Url::parse(cloud)
        .ok()?
        .origin()
        .ascii_serialization();
    REVISION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&origin)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::account::testing::token;

    #[test]
    fn a_clean_preview_waits_past_the_cluster_time_cloud_may_spend_on_it() {
        // Cloud's clean plan may spend a connect (30s), a Data Loss read (10s) and a frame (10s).
        let cloud_bound = Duration::from_secs(50);
        let preview = operation_request(
            &token("https://cloud.test"),
            Method::GET,
            "namespaces/app/clean",
            None,
        )
        .unwrap()
        .build()
        .unwrap();
        assert!(
            preview
                .timeout()
                .is_some_and(|waits| *waits >= cloud_bound + Duration::from_secs(5)),
            "{:?}",
            preview.timeout()
        );
    }
}
