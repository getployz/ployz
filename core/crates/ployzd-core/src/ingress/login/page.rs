use std::fmt::Write as _;

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use ployz_core::IngressHost;
use serde_json::json;
use url::{Position, Url};

pub(super) enum Page<'a> {
    /// `links` holds one sign-in for each site whose passkeys this Server trusts, since a
    /// browser offers a passkey only to the site it was made on.
    SignIn {
        links: Vec<Url>,
        device_refused: bool,
    },
    NoAccess {
        to: &'a str,
    },
    BadRequest,
    CrossSite,
}

struct Shown {
    status: StatusCode,
    code: &'static str,
    title: &'static str,
    lede: String,
    actions: Vec<(String, String)>,
    own: &'static str,
}

impl Page<'_> {
    fn shown(&self, host: &str) -> Shown {
        let private = format!("{host} is private to your organization.");
        match self {
            Self::SignIn {
                links,
                device_refused,
            } => Shown {
                status: StatusCode::UNAUTHORIZED,
                code: "LOGIN_REQUIRED",
                title: "Sign in to continue",
                lede: match (links.as_slice(), device_refused) {
                    (_, true) => format!("<code>ployz open</code> can't sign in to {host}."),
                    ([], false) => {
                        format!("{private} Open it with <code>ployz open {host}</code>.")
                    }
                    ([_], false) => private,
                    (_, false) => format!("{private} Choose where you made your passkey."),
                },
                actions: links
                    .iter()
                    .map(|link| {
                        let site = match links.as_slice() {
                            [_] => "Ployz",
                            _ => &link[Position::BeforeHost..Position::AfterPort],
                        };
                        (
                            escape(link.as_str()),
                            format!("Continue with {}", escape(site)),
                        )
                    })
                    .collect(),
                own: "<p>Is this your app?</p><p><b>Its domain requires a Ployz login.</b></p><p>Turn it off in the service's domain settings.</p>",
            },
            Self::NoAccess { to } => {
                let mut retry = String::from("/.ployz/login?to=");
                retry.extend(url::form_urlencoded::byte_serialize(to.as_bytes()));
                Shown {
                    status: StatusCode::FORBIDDEN,
                    code: "NO_ACCESS",
                    title: "You don't have access",
                    lede: private,
                    actions: vec![(escape(&retry), "Try again".to_owned())],
                    own: "<p>Ask an owner or admin to trust your passkey in <b>Settings → Security</b>.</p>",
                }
            }
            Self::BadRequest => Shown {
                status: StatusCode::BAD_REQUEST,
                code: "BAD_REQUEST",
                title: "This link isn't valid",
                lede: "Check the address and try again.".to_owned(),
                actions: Vec::new(),
                own: "",
            },
            Self::CrossSite => Shown {
                status: StatusCode::FORBIDDEN,
                code: "CROSS_SITE",
                title: "This request came from another site",
                lede: format!("{host} only accepts changes sent from its own pages."),
                actions: Vec::new(),
                own: "",
            },
        }
    }

    pub(super) fn respond(&self, host: &IngressHost, request: &str, html: bool) -> Response {
        let host = escape(host.as_str());
        let request = escape(request);
        let shown = self.shown(&host);
        if !html {
            let body = json!({"error": {
                "status": shown.status.as_u16(),
                "code": shown.code,
                "message": format!("{}.", shown.title),
                "request_id": request,
            }});
            return (
                shown.status,
                [(header::CONTENT_TYPE, "application/json")],
                body.to_string(),
            )
                .into_response();
        }
        let status = shown.status.as_u16();
        let mut body = format!(
            "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"robots\" content=\"noindex\">\n<title>{status} · {host}</title>\n<style>\n{}</style>\n</head>\n<body data-error=\"{code}\">\n<main>\n  <div class=\"code\"><span class=\"dot\"></span>{status} · {code}</div>\n  <h1>{title}</h1>\n  <p class=\"lede\">{lede}</p>\n",
            include_str!("page.css"),
            code = shown.code,
            title = shown.title,
            lede = shown.lede,
        );
        for (href, label) in &shown.actions {
            let _ = writeln!(body, "  <a class=\"btn\" href=\"{href}\">{label}</a>");
        }
        if !shown.own.is_empty() {
            let _ = writeln!(body, "  <div class=\"own\">{}</div>", shown.own);
        }
        let _ = write!(
            body,
            "</main>\n<footer>\n  <dl>\n    <div><dt>Request</dt><dd>{request}</dd></div>\n    <div><dt>Time</dt><dd>{}</dd></div>\n  </dl>\n  <span>Served by <a href=\"https://ployz.dev/?utm_source=login-page&amp;utm_medium=html&amp;utm_content=served-by\"><b>Ployz</b></a></span>\n</footer>\n</body>\n</html>\n",
            chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT"),
        );
        (
            shown.status,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            body,
        )
            .into_response()
    }
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Posts the sign-in `ployz open` puts in the fragment, which never reaches a server's log.
pub(super) const CALLBACK: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="robots" content="noindex">
<title>Signing in</title>
</head>
<body>
<form method="post" action="/.ployz/callback"><input type="hidden" name="approval"><input type="hidden" name="to"></form>
<script>
const fragment = new URLSearchParams(location.hash.slice(1));
history.replaceState(null, "", location.pathname);
const encoded = (fragment.get("approval") || "").replace(/-/g, "+").replace(/_/g, "/");
const form = document.forms[0];
form.approval.value = new TextDecoder().decode(Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0)));
form.to.value = fragment.get("to") || "/";
form.submit();
</script>
</body>
</html>
"#;
