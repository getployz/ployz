//! The hosts a value reaches, as a URL parser reads them, and whether a secret decides one.

use std::fmt;

use serde::Serialize;
use ts_rs::TS;
use url::Url;

use super::rendered;
use crate::{EnvPart, EnvValue};

/// Stands in for a Sealed part while a value is searched for URLs.
const SECRET_MARK: char = '\u{E000}';

/// Why a person can't read which host a value reaches.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HiddenHost {
    /// A secret stands where a URL's host could be.
    Secret,
    /// The value had a host a person could read, and a secret takes its place.
    Replaced,
}

impl fmt::Display for HiddenHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Secret => "its host may be inside a secret",
            Self::Replaced => "its host can no longer be read",
        })
    }
}

/// A value as a person reads it, apart from what the review says of the hosts it reaches.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Said {
    pub text: String,
    /// The host of each URL in it. A masked URL shows its text after the last `@` as if it
    /// were the host, so each real one stands beside it, never its user info.
    pub hosts: Vec<String>,
    pub hidden_host: Option<HiddenHost>,
}

impl Said {
    /// `text`, with the hosts of the URLs in it.
    pub(super) fn text(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            hosts: hosts(text),
            hidden_host: None,
        }
    }

    /// `value` as `text` says it, with the hosts of the URLs in its raw text.
    pub(super) fn of(value: &EnvValue, text: String) -> Self {
        let raw = rendered(value, &|_| SECRET_MARK.to_string());
        Self {
            text,
            hosts: hosts(&raw),
            hidden_host: secret_decides_host(value).then_some(HiddenHost::Secret),
        }
    }

    /// A value that isn't set.
    #[must_use]
    pub fn unset() -> Self {
        Self {
            text: "-".to_owned(),
            ..Self::default()
        }
    }
}

impl fmt::Display for Said {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)?;
        note(formatter, &self.hosts, self.hidden_host)
    }
}

/// ` (host: a, b)` and why another can't be read, or nothing.
pub(super) fn note(
    formatter: &mut fmt::Formatter<'_>,
    hosts: &[String],
    hidden: Option<HiddenHost>,
) -> fmt::Result {
    if !hosts.is_empty() {
        write!(formatter, " (host: {})", hosts.join(", "))?;
    }
    hidden.map_or(Ok(()), |hidden| write!(formatter, " ({hidden})"))
}

/// The host of every URL in `text`, as the WHATWG URL parser the `url` crate implements
/// resolves it once tab, LF and CR are dropped the way it and browsers drop them.
pub(super) fn hosts(text: &str) -> Vec<String> {
    urls(&stripped(text))
        .iter()
        .filter_map(|candidate| {
            let url = Url::parse(candidate).ok()?;
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
        })
        .collect()
}

/// Whether a Sealed part of a template stands where a URL's scheme or host could be: before a
/// URL's authority ends, where a list's next URL starts, after a scheme's letters, or before
/// text that carries a host on. It can then name the host itself. Elsewhere, such as after
/// `Bearer ` or in a JSON string, it is only a secret.
fn secret_decides_host(value: &EnvValue) -> bool {
    let EnvValue::Template(template) = value else {
        return false;
    };
    if let [EnvPart::Sealed(_)] = template.template.as_slice() {
        return false;
    }
    let probe = stripped(&rendered(value, &|_| SECRET_MARK.to_string()));
    let reaches = !urls(&probe).is_empty();
    probe.split(' ').any(|word| {
        word.match_indices(SECRET_MARK).any(|(at, mark)| {
            let before = word.get(..at).unwrap_or_default();
            let after = word.get(at + mark.len()..).unwrap_or_default();
            if let Some(url) = urls(before).last() {
                let authority = (url.split_once(':'))
                    .map_or("", |(_, rest)| rest.trim_start_matches(['/', '\\']));
                return !authority.contains(['/', '?', '#', '\\'])
                    || before.ends_with([',', ';', '|']);
            }
            let start = before
                .rfind(|c: char| !scheme_char(c) && c != ':')
                .map_or(before, |at| before.get(at..).unwrap_or_default());
            let scheme = start.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
            reaches || !scheme.is_empty() || after.starts_with(host_char)
        })
    })
}

fn stripped(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

/// Whether `c` right after a secret can carry on the URL the secret starts.
fn host_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '.' | ':' | '@' | '/' | '\\' | '[')
}

fn scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

/// Each URL in `text`: from a scheme's first letter, where no scheme character comes
/// before it, to the next space. A `scheme:` counts as a URL when a slash follows it or
/// the scheme is one a URL parser reads without slashes.
fn urls(text: &str) -> Vec<&str> {
    const SPECIAL: [&str; 6] = ["http", "https", "ws", "wss", "ftp", "file"];
    let mut found = Vec::new();
    let mut previous = None;
    for (at, c) in text.char_indices() {
        let starts = c.is_ascii_alphabetic() && !previous.is_some_and(scheme_char);
        previous = Some(c);
        if !starts {
            continue;
        }
        let rest = text.get(at..).unwrap_or_default();
        let scheme_end = rest.find(|c: char| !scheme_char(c)).unwrap_or(rest.len());
        let (scheme, after) = rest.split_at(scheme_end);
        let Some(after) = after.strip_prefix(':') else {
            continue;
        };
        let special = SPECIAL.iter().any(|name| scheme.eq_ignore_ascii_case(name));
        if !special && !after.starts_with(['/', '\\']) {
            continue;
        }
        let end = rest.find(' ').unwrap_or(rest.len());
        if let Some(url) = rest.get(..end) {
            found.push(url);
        }
    }
    found
}
