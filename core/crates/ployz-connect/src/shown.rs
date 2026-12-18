//! What output may repeat of a value typed. A hint, an error or `--json` repeats one only
//! as a [`Shown`], built from a value already parsed into a [`Public`] type, or as a named
//! placeholder. Text is never shown because of the argument it was typed for: it shows only
//! once it parsed as that argument's kind, and the parse refused every other shape.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use ployz_core::{
    ClusterName, ConfigFileName, ConfigName, DomainPrefix, IngressHost, MachineId, MachineLabelKey,
    MachineRelease, Namespace, ServiceName, StorageChoice, StoragePreparation, TrashId,
};
use serde::Serialize;
use url::Url;

/// A value typed, as output may repeat it.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Shown(String);

/// A parsed type whose every value output may repeat: its parse refuses any text but a
/// number, a choice, a name, an ID Ployz printed, or a path or URL with nothing in it but
/// where it points.
pub trait Public: fmt::Display {}

impl Shown {
    /// A value withheld whole, named for what goes there: `<VALUE>`. The command line
    /// refuses a value that holds one ([`placeholder_in`]), so a line that shows one never
    /// runs as printed.
    #[must_use]
    pub fn placeholder(name: &'static str) -> Self {
        Self(format!("<{name}>"))
    }

    /// A placeholder built from an uppercase argument or value name, as `<CLOUD_URL>`.
    #[must_use]
    pub fn placeholder_owned(name: String) -> Self {
        Self(format!("<{}>", name.to_ascii_uppercase()))
    }

    /// A fixed word compiled into Ployz, such as `tcp` or `none`.
    #[must_use]
    pub fn word(word: &'static str) -> Self {
        Self(word.to_owned())
    }

    /// `value`, which parsed into a type output may repeat.
    #[must_use]
    pub fn of(value: &impl Public) -> Self {
        Self(value.to_string())
    }

    /// Build a [`Shown`] from a value already vetted by a caller's sealed `Public` type.
    #[doc(hidden)]
    #[must_use]
    pub fn from_vetted(value: String) -> Self {
        Self(value)
    }

    /// `left`, `between` and `right`, as `SERVICE=IMAGE` or `OWNER/REPO@BRANCH` joins them.
    #[must_use]
    pub fn joined(left: Self, between: &'static str, right: Self) -> Self {
        Self(format!("{}{between}{}", left.0, right.0))
    }

    /// `url` whole, when it is a scheme of `schemes`, a host and a port alone; none when it
    /// has user info, a path, a query or a fragment, which output never repeats, so a
    /// command that showed the rest would reach somewhere else.
    #[must_use]
    pub fn url(url: &Url, schemes: &[&str]) -> Option<Self> {
        let shown = Self::url_redacted(url, schemes);
        (shown.0 == origin(url)).then_some(shown)
    }

    /// `url` as an error names it: its scheme, host and port, with each other part it has
    /// named in its place, as in
    /// `https://<USER>:<PASSWORD>@cloud.example/<PATH>?<QUERY>#<FRAGMENT>`. A scheme not in
    /// `schemes` shows as `<SCHEME>`. When an `@` follows the authority, user info may have
    /// held a `/`, so what parsed as the host and port shows as `<HOST>`.
    #[must_use]
    pub fn url_redacted(url: &Url, schemes: &[&str]) -> Self {
        let scheme = url.scheme();
        let mut shown = match schemes.contains(&scheme) {
            true => format!("{scheme}://"),
            false => "<SCHEME>://".to_owned(),
        };
        match (url.username().is_empty(), url.password().is_some()) {
            (_, true) => shown.push_str("<USER>:<PASSWORD>@"),
            (false, false) => shown.push_str("<USER>@"),
            (true, false) => {}
        }
        match url[url::Position::BeforePath..].contains('@') {
            true => shown.push_str("<HOST>"),
            false => shown.push_str(&host_and_port(url)),
        }
        if !matches!(url.path(), "" | "/") {
            shown.push_str("/<PATH>");
        }
        if url.query().is_some() {
            shown.push_str("?<QUERY>");
        }
        if url.fragment().is_some() {
            shown.push_str("#<FRAGMENT>");
        }
        Self(shown)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `typed` holds a placeholder output printed in place of a value, such as `<VALUE>`
/// in `web.env.KEY=<VALUE>`: `<`, an uppercase letter, then uppercase letters, digits or
/// `_/[]@=.:-`, then `>`.
#[must_use]
pub fn placeholder_in(typed: &str) -> bool {
    typed.split('<').skip(1).any(|after| {
        after.split_once('>').is_some_and(|(name, _)| {
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.chars().all(|c| {
                    c.is_ascii_uppercase() || c.is_ascii_digit() || "_/[]@=.:-".contains(c)
                })
        })
    })
}

/// Whether `typed` may hold URL user info: it holds `://`, or an `@` before its first `/`.
/// Such text never shows as a path, whatever it ends with.
#[must_use]
pub fn may_hold_user_info(typed: &str) -> bool {
    typed.contains("://")
        || typed
            .split('/')
            .next()
            .is_some_and(|head| head.contains('@'))
}

/// Whether `typed` is one placeholder whole, `<COMMAND>`.
#[must_use]
pub fn is_placeholder(typed: &str) -> bool {
    typed
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|name| !name.contains(['<', '>']))
        && placeholder_in(typed)
}

/// `scheme://host[:port]`, the parts of `url` a person reads as where it points.
fn origin(url: &Url) -> String {
    format!("{}://{}", url.scheme(), host_and_port(url))
}

fn host_and_port(url: &Url) -> String {
    let host = url.host_str().unwrap_or("HOST");
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

impl fmt::Debug for Shown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, formatter)
    }
}

impl fmt::Display for Shown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One lowercase DNS label: the rule Ployz names Servers, Contexts, Organizations,
/// Containers and Branch nodes by, where no narrower type parses the argument.
#[derive(Clone, Debug)]
pub struct Label(ServiceName);

impl Label {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        ServiceName::parse(text).ok().map(Self)
    }
}

impl fmt::Display for Label {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A path that names a file or directory on this machine, as a command reads one, or `-`
/// for stdin. Ployz names the files it reads in its own errors.
#[derive(Clone, Debug)]
pub struct ExistingPath(PathBuf);

impl ExistingPath {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let path = Path::new(text);
        let exists = text == "-" || path.try_exists().is_ok_and(|exists| exists);
        (exists && !may_hold_user_info(text)).then(|| Self(path.to_owned()))
    }
}

impl fmt::Display for ExistingPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(formatter)
    }
}

macro_rules! public {
    ($($kind:ty),+ $(,)?) => {
        $(impl Public for $kind {})+
    };
}

public!(
    Label,
    ExistingPath,
    u16,
    u32,
    u64,
    usize,
    i64,
    IpAddr,
    SocketAddr,
    ServiceName,
    ClusterName,
    ConfigName,
    ConfigFileName,
    DomainPrefix,
    IngressHost,
    MachineId,
    MachineLabelKey,
    Namespace,
    MachineRelease,
    StorageChoice,
    StoragePreparation,
    TrashId,
    ployz_core::first_key::LineKey,
);
