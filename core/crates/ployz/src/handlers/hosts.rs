//! The host each URL in a value reaches, as a URL parser resolves it. Masking shows a URL's
//! text after its last `@` as if it were the host, so what a person confirms or reviews
//! names every URL's real host beside it, never its user info.

use ployz_core::EnvValue;
use url::Url;

/// Stands in for a Sealed part while a value is searched for URLs.
const SECRET: char = '\u{E000}';

/// ` (host: a, b)` naming the host of every URL in `text`, as the `url` crate resolves it
/// once tab, LF and CR are dropped the way it and browsers drop them; empty without one.
pub(super) fn note(text: &str) -> String {
    let hosts: Vec<String> = urls(&stripped(text))
        .iter()
        .filter_map(|candidate| {
            let url = Url::parse(candidate).ok()?;
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
        })
        .collect();
    match hosts.is_empty() {
        true => String::new(),
        false => format!(" (host: {})", hosts.join(", ")),
    }
}

/// Whether a Sealed part of `value` falls in the authority of one of its URLs, where it
/// can name the host itself.
pub(super) fn secret_in_authority(value: &EnvValue) -> bool {
    let EnvValue::Template(template) = value else {
        return false;
    };
    let probe: String = (template.template.iter())
        .map(|part| match part {
            ployz_core::EnvPart::Text(text) => text.clone(),
            ployz_core::EnvPart::Sealed(_) => SECRET.to_string(),
        })
        .collect();
    urls(&stripped(&probe)).iter().any(|candidate| {
        let Some((_, rest)) = candidate.split_once(':') else {
            return false;
        };
        let rest = rest.trim_start_matches(['/', '\\']);
        let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
        rest.get(..end)
            .is_some_and(|authority| authority.contains(SECRET))
    })
}

fn stripped(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

/// Each URL in `text`: from a scheme's first letter, where no scheme character comes
/// before it, to the next space. A `scheme:` counts as a URL when a slash follows it or
/// the scheme is one a URL parser reads without slashes.
fn urls(text: &str) -> Vec<&str> {
    const SPECIAL: [&str; 6] = ["http", "https", "ws", "wss", "ftp", "file"];
    let scheme_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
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
