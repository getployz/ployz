use std::collections::BTreeSet;

use base64::Engine as _;
use ployz_core::{INGRESS_RUNTIME_MOUNT, IngressHost, IngressLogin, UserHeader};
use serde_json::{Value, json};

use super::subroute;
use crate::ingress::login::{
    APP_COOKIES_WITHOUT_LOGIN_HEADER, CHECK_PATH, HEALTH_HEADER, HOST_HEADER, LOGIN_HEADER,
    METHOD_HEADER, REQUEST_HEADER, SOCKET, UPTIME_PASS_HEADER, URI_HEADER, USER_HEADER,
};
use crate::ingress::projection::IngressSite;

pub(super) struct LoginSite<'a> {
    pub(super) host: &'a IngressHost,
    pub(super) login: &'a IngressLogin,
    pub(super) health_path: Option<&'a str>,
}

pub(super) fn strip_user_headers(site: &IngressSite) -> Option<Value> {
    let publication = site.publication.as_ref()?;
    let login_header = publication
        .login
        .as_ref()
        .map(|login| login.user_header.as_ref());
    if login_header.is_none() && publication.user_headers.is_empty() {
        return None;
    }
    let headers = std::iter::once(USER_HEADER)
        .chain(login_header.flatten().map(UserHeader::as_str))
        .chain(publication.user_headers.iter().map(UserHeader::as_str))
        .flat_map(every_spelling)
        .collect::<BTreeSet<_>>();
    Some(json!({"handle": [{"handler": "headers", "request": {"delete": headers}}]}))
}

fn every_spelling(name: &str) -> Vec<String> {
    name.split('-').fold(Vec::new(), |spellings, part| {
        if spellings.is_empty() {
            return vec![part.to_owned()];
        }
        spellings
            .into_iter()
            .flat_map(|head| [format!("{head}-{part}"), format!("{head}_{part}")])
            .collect()
    })
}

impl LoginSite<'_> {
    pub(super) fn reserved(&self) -> Value {
        json!({
            "match": [{"path": ["/.ployz/*"]}],
            "handle": [subroute(vec![json!({"handle": [{
                "handler": "reverse_proxy",
                "upstreams": [{"dial": gate_dial()}],
                "headers": {"request": self.gate_headers()},
            }]})])],
        })
    }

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
            "headers": {"request": self.gate_headers()},
            "handle_response": [{
                "match": {"status_code": [2]},
                "routes": [
                    {"handle": [{"handler": "headers", "request": {"delete": ["Cookie", UPTIME_PASS_HEADER]}}]},
                    {
                        "match": when_answered(APP_COOKIES_WITHOUT_LOGIN_HEADER),
                        "handle": [{"handler": "headers", "request": {"set": {"Cookie": [answered(APP_COOKIES_WITHOUT_LOGIN_HEADER)]}}}],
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

    fn gate_headers(&self) -> Value {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let login = serde_json::to_vec(self.login).expect("a login serializes");
        let mut set = serde_json::Map::from_iter([
            (HOST_HEADER.to_owned(), json!([self.host.as_str()])),
            (LOGIN_HEADER.to_owned(), json!([encode(&login)])),
            (URI_HEADER.to_owned(), json!(["{http.request.orig_uri}"])),
            (REQUEST_HEADER.to_owned(), json!(["{http.request.uuid}"])),
            (METHOD_HEADER.to_owned(), json!(["{http.request.method}"])),
        ]);
        match self.health_path {
            Some(health) => {
                set.insert(HEALTH_HEADER.to_owned(), json!([encode(health.as_bytes())]));
                json!({"set": set})
            }
            None => json!({"set": set, "delete": [HEALTH_HEADER]}),
        }
    }
}

fn gate_dial() -> String {
    format!("unix/{INGRESS_RUNTIME_MOUNT}/{SOCKET}")
}
