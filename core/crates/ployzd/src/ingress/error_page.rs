//! The error page every Ployz site answers with, and the two failures Ployz raises itself.

use ployz_core::MachineId;
use serde_json::{Value, json};

use super::caddy::{headers_response, log_append, ployz_headers, static_response, subroute};

/// Browsers get this page; other clients get JSON or plain text with the same code.
const ERROR_PAGE: &str = include_str!("error_page.html");

/// A failure Ployz answers itself. Its code is the error message Caddy hands to the
/// error route, and the `data-error` and `data-for` selectors of `error_page.html`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ErrorPage {
    /// Nothing is deployed at the hostname.
    NotDeployed,
    /// The hostname is published but has no endpoint to proxy to.
    NotRunning,
}

/// The error page's `<style>` element, which the login gate's pages share.
pub(super) fn stylesheet() -> &'static str {
    let start = ERROR_PAGE
        .find("<style>")
        .expect("the error page has a stylesheet");
    let end = ERROR_PAGE
        .find("</style>")
        .expect("the error page has a stylesheet")
        + "</style>".len();
    ERROR_PAGE
        .get(start..end)
        .expect("the stylesheet lies within the page")
}

impl ErrorPage {
    const ALL: [Self; 2] = [Self::NotRunning, Self::NotDeployed];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::NotDeployed => "NOT_DEPLOYED",
            Self::NotRunning => "NOT_RUNNING",
        }
    }

    pub(super) const fn status(self) -> u16 {
        match self {
            Self::NotDeployed => 404,
            Self::NotRunning => 503,
        }
    }

    /// The route that answers with this page.
    pub(super) fn route(self) -> Value {
        json!({"handle": [{"handler": "error", "error": self.as_str(), "status_code": self.status()}]})
    }

    fn message(self) -> &'static str {
        match self {
            Self::NotDeployed => "Nothing is deployed at this domain.",
            Self::NotRunning => "The app isn't running.",
        }
    }

    fn docs(self) -> &'static str {
        match self {
            Self::NotDeployed => "#nothing-is-deployed-here",
            Self::NotRunning => "#this-app-isnt-running",
        }
    }
}

/// The server's error route: one code per failure, negotiated as HTML, JSON or plain text.
/// Every site on a listener answers its errors alike, so one route serves them all.
///
/// Ployz's own errors carry their code as the message. Any proxy failure is `NO_RESPONSE`: a
/// refused or timed-out dial is 502, then passive health empties the pool and the rest are 503.
pub(super) fn errors_route(machine: &MachineId) -> Value {
    let mut mappings: Vec<Value> = ErrorPage::ALL
        .iter()
        .map(|page| {
            json!({
                "input": format!("{} {}", page.status(), page.as_str()),
                "outputs": [page.as_str(), page.message(), page.docs()],
            })
        })
        .collect();
    mappings.push(json!({
        "input_regexp": "^50[234]",
        "outputs": ["NO_RESPONSE", "The app didn't respond.", "#this-app-didnt-respond"],
    }));
    let respond = |content_type: &str, body: String| {
        subroute(vec![json!({"handle": [
            headers_response(json!({"Content-Type": [content_type]}), false),
            static_response(&body, json!("{http.error.status_code}")),
        ]})])
    };
    let docs = |medium: &str| {
        format!(
            "https://ployz.dev/docs/troubleshooting/app-not-reachable?utm_source=error-page&utm_medium={medium}&utm_campaign={{ployz_error}}&utm_content=docs{{ployz_docs}}"
        )
    };
    let json_body = format!(
        r#"{{"error":{{"status":{{http.error.status_code}},"code":"{{ployz_error}}","message":"{{ployz_message}}","request_id":"{{http.request.uuid}}","docs":"{}"}}}}"#,
        docs("json")
    );
    let text_body = format!(
        "{{http.error.status_code}} {{ployz_error}}: {{ployz_message}}\nRequest: {{http.request.uuid}}\n{}\n",
        docs("text")
    );
    json!({
        "handle": [subroute(vec![json!({"handle": [subroute(vec![
            json!({"handle": [
                {
                    "handler": "map",
                    "source": "{http.error.status_code} {http.error.message}",
                    "destinations": ["{ployz_error}", "{ployz_message}", "{ployz_docs}"],
                    "mappings": mappings,
                    "defaults": ["INTERNAL_ERROR", "Something went wrong.", ""],
                },
                {
                    "handler": "map",
                    "source": "{http.request.host}",
                    "destinations": ["{ployz_host}"],
                    "mappings": [{"input_regexp": "^([a-zA-Z0-9.:-]+)$", "outputs": ["${1}"]}],
                    "defaults": ["this domain"],
                },
                log_append("request_id", "{http.request.uuid}"),
            ]}),
            // An HTTP/2 connection that finishes its handshake during a reload never gets the
            // old config's GOAWAY and keeps routing to removed containers (caddy#8078). Closing
            // the connection on any error moves the client onto the current config. HTTP/3
            // forbids the header, and a client rejects the response that carries it.
            json!({
                "match": [{"not": [{"protocol": "http/3"}]}],
                "handle": [headers_response(json!({"Connection": ["close"]}), false)],
            }),
            json!({
                "match": [{"vars": {"{ployz_error}": [ErrorPage::NotRunning.as_str()]}}],
                "handle": [headers_response(json!({"Retry-After": ["10"], "Refresh": ["10"]}), false)],
            }),
            // Headers set on the failed route do not reach this response.
            json!({"handle": [
                ployz_headers(machine),
                headers_response(json!({"Ployz-Error": ["{ployz_error}"], "Cache-Control": ["no-store"]}), false),
            ]}),
            json!({
                "group": "negotiate",
                "match": [{"header": {"Accept": ["*json*"]}}],
                "handle": [respond("application/json", json_body)],
            }),
            json!({
                "group": "negotiate",
                "match": [{"header": {"Accept": ["*text/html*"]}}],
                // The Caddyfile's heredoc left out the file's last newline.
                "handle": [respond(
                    "text/html; charset=utf-8",
                    ERROR_PAGE.strip_suffix('\n').unwrap_or(ERROR_PAGE).to_owned(),
                )],
            }),
            json!({"group": "negotiate", "handle": [respond("text/plain; charset=utf-8", text_body)]}),
        ])]})])],
        "terminal": true,
    })
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
mod tests {
    use super::{ERROR_PAGE, ErrorPage, errors_route};
    use ployz_core::MachineId;

    #[test]
    fn the_route_maps_each_page_and_retries_only_a_stopped_app() {
        let route = errors_route(&MachineId::parse("a".repeat(32)).unwrap());
        let steps = &route["handle"][0]["routes"][0]["handle"][0]["routes"];
        let codes = &steps[0]["handle"][0];
        assert_eq!(
            codes["source"],
            "{http.error.status_code} {http.error.message}"
        );
        let mappings = codes["mappings"].as_array().unwrap();
        for (mapping, page) in mappings.iter().zip(ErrorPage::ALL) {
            assert_eq!(
                mapping["input"],
                format!("{} {}", page.status(), page.as_str())
            );
            assert_eq!(mapping["outputs"][0], page.as_str());
        }
        assert_eq!(mappings[2]["input_regexp"], "^50[234]");
        let retry = steps
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["handle"][0]["response"]["set"]["Retry-After"].is_array())
            .expect("a retry step");
        assert_eq!(
            retry["match"][0]["vars"]["{ployz_error}"],
            serde_json::json!([ErrorPage::NotRunning.as_str()])
        );
        assert!(
            route
                .to_string()
                .contains(&serde_json::to_string(ERROR_PAGE.strip_suffix('\n').unwrap()).unwrap())
        );
    }

    #[test]
    fn the_html_shows_each_page() {
        for page in ErrorPage::ALL {
            let code = page.as_str();
            assert!(
                ERROR_PAGE.contains(&format!("[data-error=\"{code}\"]")),
                "{code}"
            );
            assert!(
                ERROR_PAGE.contains(&format!("data-for=\"{code}\"")),
                "{code}"
            );
        }
    }
}
