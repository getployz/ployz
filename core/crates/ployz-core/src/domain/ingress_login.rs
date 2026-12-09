use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ValueError, value::validated_string_newtype};

const MAX_PATHS: usize = 32;

validated_string_newtype!(
    LoginPath,
    "login path",
    "a path such as /api/send, or a prefix such as /webhook/*",
    |value| is_login_path(value)
);

validated_string_newtype!(
    UserHeader,
    "user header",
    "an HTTP header name such as X-WEBAUTH-USER",
    |value| is_user_header(value)
);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "IngressLoginWire", into = "IngressLoginWire")]
#[ts(as = "IngressLoginWire")]
pub struct IngressLogin {
    pub paths: LoginPaths,
    pub user_header: Option<UserHeader>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoginPaths {
    All,
    Open(Vec<LoginPath>),
    Only(Vec<LoginPath>),
}

#[derive(Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "IngressLogin")]
struct IngressLoginWire {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<LoginPath>>")]
    open: Vec<LoginPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<LoginPath>>")]
    only: Vec<LoginPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    user_header: Option<UserHeader>,
}

impl IngressLogin {
    /// # Errors
    /// Refuses both `open` and `only`, or more than 32 paths.
    pub fn new(
        open: Vec<LoginPath>,
        only: Vec<LoginPath>,
        user_header: Option<UserHeader>,
    ) -> Result<Self, ValueError> {
        if open.len() > MAX_PATHS || only.len() > MAX_PATHS {
            return Err(ValueError::new(
                "login paths",
                format!("{} paths", open.len().max(only.len())),
                "at most 32 paths",
            ));
        }
        let paths = match (open.is_empty(), only.is_empty()) {
            (true, true) => LoginPaths::All,
            (false, true) => LoginPaths::Open(open),
            (true, false) => LoginPaths::Only(only),
            (false, false) => {
                return Err(ValueError::new(
                    "login paths",
                    "open and only",
                    "open paths or only paths, not both",
                ));
            }
        };
        Ok(Self { paths, user_header })
    }

    /// Whether a request for `raw_path`, as the visitor sent it before any decoding, needs
    /// the login. A path the proxy and the app could read differently is refused.
    ///
    /// # Errors
    /// Returns [`AmbiguousPath`] for an encoded slash or backslash, a bad escape, a NUL, a
    /// doubled slash or a dot segment.
    pub fn gates(&self, raw_path: &str) -> Result<bool, AmbiguousPath> {
        let path = plain_path(raw_path)?;
        if !matches!(self.paths, LoginPaths::All) && path.contains(';') {
            return Err(AmbiguousPath);
        }
        Ok(match &self.paths {
            LoginPaths::All => true,
            LoginPaths::Open(open) => !open.iter().any(|pattern| pattern.covers(&path)),
            LoginPaths::Only(only) => {
                let lower = path.to_ascii_lowercase();
                only.iter()
                    .any(|pattern| pattern.covers_any_case_or_bare_directory(&lower))
            }
        })
    }

    #[must_use]
    pub fn shown(&self) -> String {
        let list = |paths: &[LoginPath]| {
            paths
                .iter()
                .map(LoginPath::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut shown = "requires Ployz login".to_owned();
        match &self.paths {
            LoginPaths::All => {}
            LoginPaths::Open(open) => shown.push_str(&format!(", except {}", list(open))),
            LoginPaths::Only(only) => shown.push_str(&format!(", only {}", list(only))),
        }
        if let Some(header) = &self.user_header {
            shown.push_str(&format!(", and sends who signed in as {header}"));
        }
        shown
    }

    #[must_use]
    pub fn open(&self) -> &[LoginPath] {
        match &self.paths {
            LoginPaths::Open(paths) => paths,
            LoginPaths::All | LoginPaths::Only(_) => &[],
        }
    }

    #[must_use]
    pub fn only(&self) -> &[LoginPath] {
        match &self.paths {
            LoginPaths::Only(paths) => paths,
            LoginPaths::All | LoginPaths::Open(_) => &[],
        }
    }
}

impl TryFrom<IngressLoginWire> for IngressLogin {
    type Error = ValueError;

    fn try_from(wire: IngressLoginWire) -> Result<Self, Self::Error> {
        Self::new(wire.open, wire.only, wire.user_header)
    }
}

impl From<IngressLogin> for IngressLoginWire {
    fn from(login: IngressLogin) -> Self {
        let (open, only) = match login.paths {
            LoginPaths::All => (Vec::new(), Vec::new()),
            LoginPaths::Open(open) => (open, Vec::new()),
            LoginPaths::Only(only) => (Vec::new(), only),
        };
        Self {
            open,
            only,
            user_header: login.user_header,
        }
    }
}

impl LoginPath {
    fn prefix(&self) -> Option<&str> {
        self.0.strip_suffix('*')
    }

    fn covers(&self, path: &str) -> bool {
        match self.prefix() {
            Some(prefix) => path.starts_with(prefix),
            None => path == self.0,
        }
    }

    fn covers_any_case_or_bare_directory(&self, lower_path: &str) -> bool {
        let pattern = self.0.to_ascii_lowercase();
        match pattern.strip_suffix('*') {
            Some(prefix) => {
                lower_path.starts_with(prefix)
                    || prefix
                        .strip_suffix('/')
                        .is_some_and(|directory| lower_path == directory)
            }
            None => without_trailing_slash(lower_path) == without_trailing_slash(&pattern),
        }
    }
}

fn without_trailing_slash(path: &str) -> &str {
    match path.strip_suffix('/') {
        Some(trimmed) if !trimmed.is_empty() => trimmed,
        _ => path,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("this path can be read more than one way")]
pub struct AmbiguousPath;

fn plain_path(raw: &str) -> Result<String, AmbiguousPath> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let escape = bytes.get(index + 1..index + 3).ok_or(AmbiguousPath)?;
            let text = std::str::from_utf8(escape).map_err(|_| AmbiguousPath)?;
            let value = u8::from_str_radix(text, 16).map_err(|_| AmbiguousPath)?;
            if matches!(value, b'/' | b'\\' | b'%') {
                return Err(AmbiguousPath);
            }
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    let path = String::from_utf8(decoded).map_err(|_| AmbiguousPath)?;
    if !path.starts_with('/')
        || path.contains(['\\', '\0'])
        || path.contains("//")
        || path
            .split('/')
            .any(|segment| segment == "." || segment == "..")
    {
        return Err(AmbiguousPath);
    }
    Ok(path)
}

fn is_login_path(value: &str) -> bool {
    let body = value.strip_suffix("/*").unwrap_or(value);
    value.len() <= 256
        && value.starts_with('/')
        && value != "/*"
        && !body.contains('*')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'%' | b'\\' | b'?' | b'#'))
        && plain_path(body).is_ok()
}

const MAX_USER_HEADER_HYPHENS: usize = 4;

fn is_user_header(value: &str) -> bool {
    const RESERVED: [&str; 13] = [
        "host",
        "cookie",
        "authorization",
        "connection",
        "content-length",
        "content-type",
        "transfer-encoding",
        "te",
        "upgrade",
        "proxy-authorization",
        "forwarded",
        "x-real-ip",
        "ployz-user",
    ];
    let lower = value.to_ascii_lowercase();
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && value.bytes().filter(|byte| *byte == b'-').count() <= MAX_USER_HEADER_HYPHENS
        && !RESERVED.contains(&lower.as_str())
        && !lower.starts_with("x-forwarded-")
        && !lower.starts_with("ployz-")
}

#[cfg(test)]
mod tests {
    use super::{AmbiguousPath, IngressLogin, LoginPath, UserHeader};

    fn paths(list: &[&str]) -> Vec<LoginPath> {
        list.iter()
            .map(|path| LoginPath::parse(*path).unwrap())
            .collect()
    }

    #[test]
    fn open_paths_stay_open_by_exact_case_and_everything_else_is_gated() {
        let login = IngressLogin::new(paths(&["/webhook/*", "/api/send"]), vec![], None).unwrap();
        for (path, gated) in [
            ("/webhook/abc", false),
            ("/webhook/", false),
            ("/api/send", false),
            ("/webhook", true),
            ("/WEBHOOK/abc", true),
            ("/api/send/x", true),
            ("/api/sendx", true),
            ("/admin", true),
            ("/%77ebhook/abc", false),
        ] {
            assert_eq!(login.gates(path), Ok(gated), "{path}");
        }
    }

    #[test]
    fn only_paths_gate_every_spelling_of_them() {
        let login = IngressLogin::new(vec![], paths(&["/ghost/*"]), None).unwrap();
        for (path, gated) in [
            ("/ghost/api", true),
            ("/ghost", true),
            ("/GHOST/", true),
            ("/%67host/", true),
            ("/blog/post", false),
            ("/ghostly", false),
        ] {
            assert_eq!(login.gates(path), Ok(gated), "{path}");
        }
        let exact = IngressLogin::new(vec![], paths(&["/admin"]), None).unwrap();
        for (path, gated) in [
            ("/admin", Ok(true)),
            ("/Admin/", Ok(true)),
            ("/admin/x", Ok(false)),
        ] {
            assert_eq!(exact.gates(path), gated, "{path}");
        }
        let exact_directory = IngressLogin::new(vec![], paths(&["/admin/"]), None).unwrap();
        for path in ["/admin", "/admin/", "/ADMIN"] {
            assert_eq!(exact_directory.gates(path), Ok(true), "{path}");
        }
        let open = IngressLogin::new(paths(&["/public/*"]), vec![], None).unwrap();
        for path in ["/admin;jsessionid=1", "/ghost;x/api", "/public/..;/admin"] {
            assert_eq!(exact.gates(path), Err(AmbiguousPath), "{path}");
            assert_eq!(login.gates(path), Err(AmbiguousPath), "{path}");
            assert_eq!(open.gates(path), Err(AmbiguousPath), "{path}");
        }
    }

    #[test]
    fn a_path_the_app_could_read_another_way_is_refused() {
        let login = IngressLogin::new(paths(&["/webhook/*"]), vec![], None).unwrap();
        for path in [
            "/webhook/../admin",
            "/webhook/%2e%2e/admin",
            "/webhook/%2fadmin",
            "/webhook/..%5cadmin",
            "/webhook//x",
            "/webhook/./x",
            "/webhook/%zz",
            "/webhook/%2",
            "/webhook/%00",
            "/webhook\\x",
            "/%25",
        ] {
            assert_eq!(login.gates(path), Err(AmbiguousPath), "{path}");
        }
    }

    #[test]
    fn paths_and_headers_take_only_unambiguous_shapes() {
        for good in ["/api/send", "/webhook/*", "/a.b/c-d_e~"] {
            assert!(LoginPath::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "", "api", "/*", "/a*/b", "/a/*/b", "/a?x", "/a%2f", "/a/../b", "//a", "/a b",
        ] {
            assert!(LoginPath::parse(bad).is_err(), "{bad}");
        }
        for good in ["X-WEBAUTH-USER", "Remote-User", "X-Email"] {
            assert!(UserHeader::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Host",
            "cookie",
            "Authorization",
            "X-Forwarded-User",
            "X-Real-IP",
            "Ployz-User",
            "Ployz-Anything",
            "X_User",
            "X User",
            "A-B-C-D-E-F",
        ] {
            assert!(UserHeader::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_wire_takes_open_or_only_and_nothing_else() {
        let open: IngressLogin =
            serde_json::from_str(r#"{"open":["/webhook/*"],"user_header":"X-User"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"open":["/webhook/*"],"user_header":"X-User"}"#
        );
        let all: IngressLogin = serde_json::from_str("{}").unwrap();
        assert_eq!(serde_json::to_string(&all).unwrap(), "{}");
        for refused in [
            r#"{"open":["/a"],"only":["/b"]}"#,
            r#"{"public":["/a"]}"#,
            r#"{"open":["a"]}"#,
        ] {
            assert!(
                serde_json::from_str::<IngressLogin>(refused).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_login_domain_travels_under_a_mode_an_older_server_refuses() {
        let plain = r#"{"mode":"ingress","hostname":"a.example.com","load_balancer_port":443,"container_port":80,"http_protocol":"https"}"#;
        let publication: crate::PortPublication = serde_json::from_str(plain).unwrap();
        assert_eq!(serde_json::to_string(&publication).unwrap(), plain);
        let crate::PortPublication::Ingress {
            hostname,
            load_balancer_port,
            container_port,
            http_protocol,
            ..
        } = publication
        else {
            panic!("an ingress publication")
        };
        let gated = crate::PortPublication::Ingress {
            hostname,
            load_balancer_port,
            container_port,
            http_protocol,
            login: Some(IngressLogin::new(paths(&["/webhook/*"]), vec![], None).unwrap()),
        };
        let wire = serde_json::to_string(&gated).unwrap();
        assert_eq!(
            wire,
            r#"{"mode":"ingress_login","hostname":"a.example.com","load_balancer_port":443,"container_port":80,"http_protocol":"https","login":{"open":["/webhook/*"]}}"#
        );
        assert_eq!(
            serde_json::from_str::<crate::PortPublication>(&wire).unwrap(),
            gated
        );
    }
}
