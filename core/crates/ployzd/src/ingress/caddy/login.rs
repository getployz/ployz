//! The Caddy routes that put a site behind its Ployz login: every request asks the gate
//! first, and the paths under `/.ployz/` go to the gate itself.

use base64::Engine as _;
use ployz_core::{INGRESS_RUNTIME_MOUNT, IngressHost, IngressLogin};
use serde_json::{Value, json};

use super::subroute;
use crate::ingress::login::{
    CHECK_PATH, COOKIE_ANSWER, HOST_HEADER, LOGIN_HEADER, REQUEST_HEADER, SOCKET, URI_HEADER,
    USER_HEADER,
};

pub(super) struct LoginSite<'a> {
    pub(super) host: &'a IngressHost,
    pub(super) login: &'a IngressLogin,
}

impl LoginSite<'_> {
    /// Removes every copy of the headers that name who signed in, before anything else on
    /// the site reads the request.
    pub(super) fn strip(&self) -> Value {
        json!({"handle": [{"handler": "headers", "request": {"delete": self.user_headers()}}]})
    }

    /// The `handle` route that sends `/.ployz/*` to the gate as the visitor sent it.
    pub(super) fn reserved(&self) -> Value {
        json!({
            "match": [{"path": ["/.ployz/*"]}],
            "handle": [subroute(vec![json!({"handle": [{
                "handler": "reverse_proxy",
                "upstreams": [{"dial": gate_dial()}],
                "headers": {"request": {"set": self.gate_headers()}},
            }]})])],
        })
    }

    /// Asks the gate about the request. A 2xx answer hands the app the gate's cookies and
    /// who signed in, and the request goes on; any other answer is the visitor's.
    pub(super) fn check(&self) -> Value {
        let answered = |header: &str| format!("{{http.reverse_proxy.header.{header}}}");
        let when_answered = |header: &str| json!([{"not": [{"vars": {answered(header): [""]}}]}]);
        let user = answered(USER_HEADER);
        let mut users = serde_json::Map::new();
        for header in self.user_headers() {
            users.insert(header, json!([user]));
        }
        json!({
            "handler": "reverse_proxy",
            "upstreams": [{"dial": gate_dial()}],
            "rewrite": {"method": "GET", "uri": CHECK_PATH},
            "headers": {"request": {"set": self.gate_headers()}},
            "handle_response": [{
                "match": {"status_code": [2]},
                "routes": [
                    {"handle": [{"handler": "headers", "request": {"delete": ["Cookie"]}}]},
                    {
                        "match": when_answered(COOKIE_ANSWER),
                        "handle": [{"handler": "headers", "request": {"set": {"Cookie": [answered(COOKIE_ANSWER)]}}}],
                    },
                    {
                        "match": when_answered(USER_HEADER),
                        "handle": [{"handler": "headers", "request": {"set": users}}],
                    },
                ],
            }],
        })
    }

    fn user_headers(&self) -> Vec<String> {
        std::iter::once(USER_HEADER.to_owned())
            .chain(
                self.login
                    .user_header
                    .as_ref()
                    .map(|header| header.as_str().to_owned()),
            )
            .collect()
    }

    /// What the gate knows of the request only from Caddy, which replaces any copy the
    /// visitor sent.
    fn gate_headers(&self) -> Value {
        let login = serde_json::to_vec(self.login).expect("a login serializes");
        json!({
            HOST_HEADER: [self.host.as_str()],
            LOGIN_HEADER: [base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(login)],
            URI_HEADER: ["{http.request.orig_uri}"],
            REQUEST_HEADER: ["{http.request.uuid}"],
        })
    }
}

fn gate_dial() -> String {
    format!("unix/{INGRESS_RUNTIME_MOUNT}/{SOCKET}")
}
