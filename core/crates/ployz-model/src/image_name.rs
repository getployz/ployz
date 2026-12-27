//! How the client and every daemon read an image name. A retention name the client writes,
//! the pinned reference a destination pulls and the tag a lookup matches must agree, so
//! they come from here.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ValueError, is_lower_hex, value::validated_string_newtype};

/// What follows a repository in the tag that keeps a pinned image from being pruned. A
/// daemon of another version reads these tags, so the text does not change.
pub const RETENTION_TAG: &str = ":ployz-sha256-";

/// An image reference split where Docker splits it: the name before its first `@`, and the
/// digest after. Docker allows one `@`, so a digest that holds another names no content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageRef<'image> {
    /// The repository and tag, as written.
    pub name: &'image str,
    /// The text after the first `@`, unchecked.
    pub digest: Option<&'image str>,
}

impl<'image> ImageRef<'image> {
    #[must_use]
    pub fn new(image: &'image str) -> Self {
        match image.split_once('@') {
            Some((name, digest)) => Self {
                name,
                digest: Some(digest),
            },
            None => Self {
                name: image,
                digest: None,
            },
        }
    }

    /// The text that names this reference's content, unchecked: the digest after a
    /// nonempty name, or the whole reference when it is a bare `sha256:` image ID.
    #[must_use]
    pub fn content_text(self) -> Option<&'image str> {
        match self.digest {
            Some(digest) if !self.name.is_empty() => Some(digest),
            Some(_) => None,
            None => self.name.starts_with("sha256:").then_some(self.name),
        }
    }

    /// The content this reference names: `name@sha256:<64 lowercase hex>`, or a bare
    /// `sha256:<64 lowercase hex>` image ID. Any other reference resolves through a tag the
    /// image store's writers choose.
    #[must_use]
    pub fn content(self) -> Option<ImageDigest> {
        ImageDigest::parse(self.content_text()?).ok()
    }
}

/// `image` without its tag or digest, as written, registry and port kept:
/// `registry:5000/api` of `registry:5000/api:v1@sha256:…`.
#[must_use]
pub fn image_repository(image: &str) -> &str {
    let name = ImageRef::new(image).name;
    match name.rsplit_once(':') {
        Some((repository, tag)) if !tag.contains('/') => repository,
        _ => name,
    }
}

/// The tag a pinned `image` is kept under, `repository:ployz-sha256-<hex>`. A pin that also
/// names a tag (`redis:7-alpine@sha256:…`) drops it, since a Docker reference holds one tag.
/// A daemon prunes only these names, and a drain delivers a copied image under one.
#[must_use]
pub fn retention_tag(image: &str) -> Option<String> {
    let hex = ImageRef::new(image).digest?.strip_prefix("sha256:")?;
    Some(format!("{}{RETENTION_TAG}{hex}", image_repository(image)))
}

/// The content retention name `tag` keeps, or `None` when `tag` only looks like one: an
/// ordinary tag such as `repo:ployz-sha256-staging` is not a retention name.
#[must_use]
pub fn retained_digest(tag: &str) -> Option<ImageDigest> {
    let (_, hex) = tag.split_once(RETENTION_TAG)?;
    ImageDigest::parse(format!("sha256:{hex}")).ok()
}

/// The host and port of the registry Docker pulls `image` from, as written, or `None`
/// for Docker Hub. Docker takes the first part for a host when it holds a dot, a colon or
/// a capital letter, or is `localhost`.
#[must_use]
pub fn image_registry(image: &str) -> Option<&str> {
    let (first, _) = image.split_once('/')?;
    (first == "localhost" || first.contains(['.', ':']) || first.to_lowercase() != first)
        .then_some(first)
}

/// The reference that pulls `image` from the Machine image server at `server`. Whatever
/// pulls from one, a destination or BuildKit, asks for this.
///
/// The server reads the path after its address as the name its image store holds, so an
/// image keeps its whole name there. A path can't hold a registry's port or an IPv6
/// address, so an image from such a registry goes by its repository path and digest
/// alone: the server finds a digest by content, whatever the path. A tag from such a
/// registry has no path the server would read as its name, so it gets `None`.
#[must_use]
pub fn image_server_reference(server: std::net::SocketAddr, image: &str) -> Option<String> {
    let path_safe = |host: &str| {
        host.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
    };
    let Some(host) = image_registry(image).filter(|host| !path_safe(host)) else {
        return Some(format!("{server}/{image}"));
    };
    let digest = ImageRef::new(image).digest?;
    let path = &image_repository(image)[host.len() + 1..];
    Some(format!("{server}/{path}@{digest}"))
}

/// Docker Hub's host, as a login for it is sealed.
pub const DOCKER_HUB: &str = "docker.io";

/// The registry host a login for `image` is sealed for and sent to: [`image_registry`],
/// with Docker Hub as [`DOCKER_HUB`], which Docker also reads `index.docker.io` as.
///
/// # Errors
/// [`UppercaseHost`] when the host holds a capital letter. Docker reads one as a host
/// while hosts match whatever their case, so no spelling of it names one login.
pub fn login_host(image: &str) -> Result<&str, UppercaseHost> {
    match image_registry(image) {
        None | Some("index.docker.io") => Ok(DOCKER_HUB),
        Some(host) if host.chars().any(char::is_uppercase) => Err(UppercaseHost),
        Some(host) => Ok(host),
    }
}

/// An image whose registry host holds a capital letter.
#[derive(Debug, thiserror::Error)]
#[error("write the image's registry in lowercase, like ghcr.io")]
pub struct UppercaseHost;

/// An image named the way a registry rule names its repository: the host a login is
/// sealed for, the path on it, and the digest the reference pins, if any.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryImage {
    /// As [`login_host`] reads it.
    pub host: String,
    /// The path Docker pulls from `host`, `library/` added for a Docker Hub official image.
    pub repository: String,
    pub digest: Option<ImageDigest>,
}

/// Why a registry rule can't name an image's repository.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum RegistryName {
    #[error("write the image's registry in lowercase, like ghcr.io")]
    Uppercase,
    #[error("Docker can't read {0} as an image")]
    Unreadable(String),
    #[error("an automatic deploy rule needs a registry named by its host, not {0}")]
    Address(String),
    #[error("an automatic deploy rule can't deploy images from {0}, which Ployz runs")]
    Ployz(String),
}

/// Hosts under these names are Ployz's own, never a customer's registry.
const PLOYZ_HOSTS: [&str; 3] = ["ployz.app", "ployz.dev", "ployz.sh"];

/// Registries only their own company runs, which sign people in on that company's hosts too.
/// One belongs here only when no Ployz user could be the one who runs it.
const HOSTED_REGISTRIES: [&str; 14] = [
    DOCKER_HUB,
    "ghcr.io",
    "quay.io",
    "registry.gitlab.com",
    "gcr.io",
    "pkg.dev",
    "azurecr.io",
    "registry.digitalocean.com",
    "registry.fly.io",
    "registry.heroku.com",
    "registry.redhat.io",
    "docker.cloudsmith.io",
    "icr.io",
    "nvcr.io",
];

/// Whether lowercase `name` is one of `domains` or under one.
fn is_under(domains: &[&str], name: &str) -> bool {
    domains.iter().any(|domain| {
        name.strip_suffix(domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

/// Whether `name`, a DNS name in lowercase, is under one of Ployz's own domains, whose
/// records Ployz Cloud controls.
#[must_use]
pub fn is_ployz_host(name: &str) -> bool {
    is_under(&PLOYZ_HOSTS, name.strip_suffix('.').unwrap_or(name))
}

/// Whether `host`, as [`registry_host`] names it, is a registry known not to run on Ployz.
/// Before a login is saved for any other, a person says that it doesn't.
#[must_use]
pub fn is_hosted_registry(host: &str) -> bool {
    is_under(&HOSTED_REGISTRIES, host)
}

/// `host` without the port it names, if any: `ghcr.io` of `ghcr.io:443`, `[::1]` of `[::1]:5000`.
#[must_use]
pub fn without_port(host: &str) -> &str {
    host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.bytes().all(|byte| byte.is_ascii_digit()) {
            name
        } else {
            host
        }
    })
}

/// Longest DNS name plus a port.
const MAX_REGISTRY_HOST: usize = 253 + 6;

/// Why what a person typed names no registry a login can be kept for.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum NotARegistry {
    #[error("{0:?} isn't a registry. Give its host, such as ghcr.io or docker.io")]
    Unreadable(String),
    #[error("{0} is Ployz's own, so it takes no registry login")]
    Ployz(String),
}

/// The host a login for the registry a person typed is kept under, as [`login_host`] reads
/// it from an image on that registry. Every name of Docker Hub is [`DOCKER_HUB`].
///
/// # Errors
/// Returns a [`NotARegistry`] for a name no image reference could start with, and for a
/// host of Ployz's own.
pub fn registry_host(typed: &str) -> Result<String, NotARegistry> {
    let unreadable = || NotARegistry::Unreadable(typed.to_owned());
    let lower = typed.trim().to_lowercase();
    let host = lower.strip_prefix("https://").unwrap_or(&lower);
    let host = host.strip_suffix('/').unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    if matches!(
        host,
        "index.docker.io/v1"
            | "index.docker.io"
            | "registry-1.docker.io"
            | "registry.hub.docker.com"
            | "hub.docker.com"
    ) {
        return Ok(DOCKER_HUB.to_owned());
    }
    let image = format!("{host}/image");
    let port = host.strip_prefix(without_port(host)).unwrap_or_default();
    if host.len() > MAX_REGISTRY_HOST
        || (port.strip_prefix(':'))
            .is_some_and(|port| !port.parse().is_ok_and(|port: u16| port > 0))
        || image_registry(&image) != Some(host)
        || !is_image_reference(&image)
    {
        return Err(unreadable());
    }
    if is_ployz_host(without_port(host)) {
        return Err(NotARegistry::Ployz(host.to_owned()));
    }
    Ok(host.to_owned())
}

/// `image` as a registry rule reads it, the signer and every Server alike: its host as
/// [`login_host`] reads it, its repository path, and its digest. A host that is an IP
/// address, `localhost`, or Ployz's own is refused: a rule names a registry anyone can
/// check, and never the image server inside a Cluster. A digest that names no content is
/// left out.
///
/// # Errors
/// Returns a [`RegistryName`] naming what the reference lacks.
pub fn registry_image(image: &str) -> Result<RegistryImage, RegistryName> {
    let host = login_host(image).map_err(|_| RegistryName::Uppercase)?;
    if !is_image_reference(image) {
        return Err(RegistryName::Unreadable(image.to_owned()));
    }
    let name = without_port(host);
    let bracketed = name.starts_with('[');
    if bracketed || name == "localhost" || name.parse::<std::net::IpAddr>().is_ok() {
        return Err(RegistryName::Address(host.to_owned()));
    }
    if is_ployz_host(name) {
        return Err(RegistryName::Ployz(host.to_owned()));
    }
    let written = image_repository(image);
    let path = match image_registry(image) {
        Some(registry) => written
            .strip_prefix(registry)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(written),
        None => written,
    };
    let repository = if host == DOCKER_HUB && !path.contains('/') {
        format!("library/{path}")
    } else {
        path.to_owned()
    };
    Ok(RegistryImage {
        host: host.to_owned(),
        repository,
        digest: ImageRef::new(image).content(),
    })
}

/// Whether two tags name the same thing once Docker fills in what each leaves out:
/// `app:v1` is `docker.io/library/app:v1`, and `app` is `app:latest`. `team/app:v1` and
/// `ghcr.io/app:v1` are other repositories. A name Docker can't parse matches nothing.
#[must_use]
pub fn same_image_name(left: &str, right: &str) -> bool {
    matches!((whole_image_name(left), whole_image_name(right)), (Some(left), Some(right)) if left == right)
}

/// `name` as Docker reads it, so two spellings of one reference are one string: Docker
/// Hub's host and `library/` filled in, and `latest` when it names no tag or digest.
/// `None` when Docker can't parse it.
#[must_use]
pub fn whole_image_name(name: &str) -> Option<String> {
    name.parse::<oci_spec::distribution::Reference>()
        .ok()
        .map(|reference| reference.whole())
}

/// Whether `value` is an image reference Docker can pull, like `nginx:1.27` or `ghcr.io/acme/web@sha256:…`.
/// The Store and the dashboard both check this one rule.
// ponytail: oci-spec's parser refuses an IPv6-literal registry (`[::1]:5000/api`) that Docker accepts; widen here if anyone needs one.
#[must_use]
pub fn is_image_reference(value: &str) -> bool {
    value.parse::<oci_spec::distribution::Reference>().is_ok()
}

validated_string_newtype!(
    /// An image reference pinned to a SHA-256 digest, preserving its raw repository path.
    ImageDigestReference, "image digest reference", "an image repository pinned to a SHA-256 digest",
    |value| value.parse::<oci_spec::distribution::Reference>().is_ok_and(|reference| {
        reference.digest().and_then(|digest| digest.strip_prefix("sha256:")).is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    })
);

/// An image Ployz runs on its own, such as a helper container or BuildKit, named by
/// its content. A Machine's image store holds tags anyone with an image route can
/// write, so a tag cannot say what one of these runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PinnedImage(&'static str);

impl PinnedImage {
    /// Panics unless `reference` ends in `@sha256:` and 64 lowercase hex digits after
    /// a repository, so a `const` built from a tag alone fails to compile.
    #[must_use]
    pub const fn new(reference: &'static str) -> Self {
        const MARKER: &[u8] = b"@sha256:";
        let bytes = reference.as_bytes();
        assert!(
            bytes.len() > MARKER.len() + 64,
            "a pinned image names a repository and a sha256 digest"
        );
        let (_, tail) = bytes.split_at(bytes.len() - MARKER.len() - 64);
        let (mut marker, mut digest) = tail.split_at(MARKER.len());
        let mut expected = MARKER;
        while let ([byte, rest @ ..], [want, wanted @ ..]) = (marker, expected) {
            assert!(*byte == *want, "a pinned image ends in @sha256:<digest>");
            marker = rest;
            expected = wanted;
        }
        while let [byte, rest @ ..] = digest {
            assert!(
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'),
                "a pinned image's digest is 64 lowercase hex digits"
            );
            digest = rest;
        }
        Self(reference)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for PinnedImage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

validated_string_newtype!(
    /// A manifest digest as the Machine stored it: `sha256:` and 64 lowercase hex.
    ImageDigest, "image digest", "`sha256:` followed by 64 lowercase hexadecimal characters",
    |value| value.strip_prefix("sha256:").is_some_and(|hex| is_lower_hex(hex, 64))
);

impl ImageDigest {
    /// The digest without its `sha256:` algorithm prefix.
    #[must_use]
    pub fn hex(&self) -> &str {
        &self.as_str()["sha256:".len()..]
    }
}

validated_string_newtype!(
    /// An image digest as a builder, Docker or regctl reported it: `sha256:` and 64 hex digits
    /// of either case, kept exactly as given. The Build boundaries that took either case before
    /// ask this; [`ImageDigest`], lowercase only, is what a Machine stores and approvals name.
    ReportedImageDigest, "reported image digest", "`sha256:` followed by 64 hexadecimal characters",
    |value| value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
);

validated_string_newtype!(
    /// The one repository a Build Grant may push into, in Docker's short form:
    /// lowercase path components and no registry or tag (`ployz-build/web`).
    BuildGrantRepository, "Build Grant repository", "a Docker repository path without a registry or tag",
    |value| (1..=255).contains(&value.len())
        && value.split('/').all(|component| {
            component.bytes().next().is_some_and(|byte| byte.is_ascii_alphanumeric())
                && component.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
        })
);

/// The repository path every built Service's image and Build Grant lives under.
pub const BUILD_REPOSITORY_PREFIX: &str = "ployz-build/";

impl BuildGrantRepository {
    /// The one repository a build of the Service named `service` may push into.
    ///
    /// # Errors
    /// Returns an error when `service` is not a repository path component.
    pub fn for_service(service: &impl fmt::Display) -> Result<Self, ValueError> {
        Self::parse(format!("{BUILD_REPOSITORY_PREFIX}{service}"))
    }
}

/// The image a Service's plan names before its build or upload has made one, which binding
/// replaces with the verified content.
#[must_use]
pub fn pending_image(service: &impl fmt::Display) -> String {
    format!("{BUILD_REPOSITORY_PREFIX}{service}:pending")
}

/// Whether `image` is a built Service's image or its pending placeholder, which no Device
/// can pin by digest before the build exists.
#[must_use]
pub fn is_built_image(image: &str) -> bool {
    image.starts_with(BUILD_REPOSITORY_PREFIX)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PullPolicy {
    Always,
    Missing,
    Never,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_names_the_registry_docker_pulls_from() {
        for (image, host) in [
            ("nginx", "docker.io"),
            ("library/nginx:1.29", "docker.io"),
            ("docker.io/acme/api", "docker.io"),
            ("index.docker.io/acme/api", "docker.io"),
            ("ghcr.io/acme/api:1", "ghcr.io"),
            ("ghcr.io/acme/api@sha256:aa", "ghcr.io"),
            ("localhost/api", "localhost"),
            ("registry:5000/api", "registry:5000"),
            // A Docker Hub account, not a host, however much it looks like one.
            ("ghcr/api", "docker.io"),
        ] {
            assert_eq!(login_host(image).ok(), Some(host), "{image}");
        }
        // Docker reads these first parts as hosts, which match whatever their case.
        for image in ["Registry/api:1", "GHCR.io/acme/api", "ghcr.IO/acme/api"] {
            assert!(login_host(image).is_err(), "{image}");
        }
    }

    /// A destination or BuildKit pulls from a Machine image server by this reference, so
    /// Docker must parse it and the server must find the image by it: a tag by the
    /// image's whole name, a digest by content.
    #[test]
    fn an_image_server_reference_is_one_docker_parses_and_the_server_finds() {
        let server = "127.0.0.1:9".parse().unwrap();
        let digest = format!("sha256:{}", "1".repeat(64));
        let pinned = |path: &str| format!("{path}@{digest}");
        for (image, served) in [
            ("busybox:1.37.0".to_owned(), "busybox:1.37.0".to_owned()),
            ("ghcr.io/acme/web:v1".into(), "ghcr.io/acme/web:v1".into()),
            ("localhost/web:v1".into(), "localhost/web:v1".into()),
            (pinned("busybox"), pinned("busybox")),
            (pinned("ghcr.io/acme/web"), pinned("ghcr.io/acme/web")),
            (pinned("registry.verify:5000/acme/web"), pinned("acme/web")),
            (
                pinned("registry.verify:5000/acme/web:v1"),
                pinned("acme/web"),
            ),
            (pinned("localhost:5000/web"), pinned("web")),
            (pinned("[fd00::1]:5000/acme/web"), pinned("acme/web")),
        ] {
            let reference = image_server_reference(server, &image).unwrap();
            assert!(is_image_reference(&reference), "{image}: {reference}");
            assert_eq!(
                reference.strip_prefix("127.0.0.1:9/"),
                Some(served.as_str()),
                "{image}"
            );
        }
        // The server holds such a tag under a name no path can spell.
        for image in [
            "registry.verify:5000/acme/web:v1",
            "[fd00::1]:5000/acme/web",
        ] {
            assert_eq!(image_server_reference(server, image), None, "{image}");
        }
    }

    #[test]
    fn a_build_grant_repository_is_a_short_docker_repository_path() {
        assert!(BuildGrantRepository::parse("ployz-build/web").is_ok());
        for refused in ["", "registry.example:5000/web", "web:tag", "Web", "a//b"] {
            assert!(BuildGrantRepository::parse(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_reported_image_digest_keeps_either_case_and_an_image_digest_only_lowercase() {
        let upper = format!("sha256:{}", "AB".repeat(32));
        assert_eq!(
            ReportedImageDigest::parse(upper.clone()).unwrap().as_str(),
            upper
        );
        assert!(ReportedImageDigest::parse(format!("sha256:{}", "aB1".repeat(21) + "f")).is_ok());
        assert!(ImageDigest::parse(upper).is_err());
        for refused in [
            "a".repeat(64),
            format!("sha256:{}", "a".repeat(63)),
            format!("sha256:{}g", "a".repeat(63)),
            format!("SHA256:{}", "a".repeat(64)),
            String::new(),
        ] {
            assert!(
                ReportedImageDigest::parse(refused.clone()).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn an_image_digest_is_lowercase_sha256() {
        let digest = ImageDigest::parse(format!("sha256:{}", "a".repeat(64))).unwrap();
        assert_eq!(digest.hex(), "a".repeat(64));
        for refused in [
            "a".repeat(64),
            format!("sha256:{}", "A".repeat(64)),
            "sha256:abc".into(),
        ] {
            assert!(ImageDigest::parse(refused.clone()).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_name_matches_only_its_own_repository() {
        for (left, right) in [
            ("app:v1", "docker.io/library/app:v1"),
            ("app", "app:latest"),
            ("index.docker.io/team/app:v1", "team/app:v1"),
            ("registry:5000/app:v1", "registry:5000/app:v1"),
        ] {
            assert!(same_image_name(left, right), "{left} {right}");
        }
        for (left, right) in [
            ("app:v1", "team/app:v1"),
            ("app:v1", "ghcr.io/app:v1"),
            ("registry:5000/app:v1", "registry:5001/app:v1"),
            ("app:v1", "app:v2"),
            ("Bad Name", "Bad Name"),
        ] {
            assert!(!same_image_name(left, right), "{left} {right}");
        }
    }

    #[test]
    fn a_reference_names_content_only_by_one_lowercase_digest() {
        let hex = "0123456789abcdef".repeat(4);
        let upper = hex.to_uppercase();
        let digest = format!("sha256:{hex}");
        let upper_digest = format!("sha256:{upper}");
        let two_at = format!("b@{digest}");
        let content = ImageDigest::parse(digest.clone()).ok();
        for (image, name, at, repository, named, retained) in [
            ("nginx".to_owned(), "nginx", None, "nginx", None, None),
            ("nginx:1.29".into(), "nginx:1.29", None, "nginx", None, None),
            (
                "registry:5000/web".into(),
                "registry:5000/web",
                None,
                "registry:5000/web",
                None,
                None,
            ),
            (
                format!("registry:5000/web:2@{digest}"),
                "registry:5000/web:2",
                Some(digest.as_str()),
                "registry:5000/web",
                content.clone(),
                Some(format!("registry:5000/web{RETENTION_TAG}{hex}")),
            ),
            (
                format!("web@{digest}"),
                "web",
                Some(digest.as_str()),
                "web",
                content.clone(),
                Some(format!("web{RETENTION_TAG}{hex}")),
            ),
            (
                digest.clone(),
                digest.as_str(),
                None,
                "sha256",
                content,
                None,
            ),
            (
                format!("web@{upper_digest}"),
                "web",
                Some(upper_digest.as_str()),
                "web",
                None,
                Some(format!("web{RETENTION_TAG}{upper}")),
            ),
            (
                format!("a@{two_at}"),
                "a",
                Some(two_at.as_str()),
                "a",
                None,
                None,
            ),
            (
                format!("@{digest}"),
                "",
                Some(digest.as_str()),
                "",
                None,
                Some(format!("{RETENTION_TAG}{hex}")),
            ),
            (
                "web@sha256:abc".into(),
                "web",
                Some("sha256:abc"),
                "web",
                None,
                Some(format!("web{RETENTION_TAG}abc")),
            ),
        ] {
            let reference = ImageRef::new(&image);
            assert_eq!((reference.name, reference.digest), (name, at), "{image}");
            assert_eq!(image_repository(&image), repository, "{image}");
            assert_eq!(reference.content(), named, "{image}");
            assert_eq!(retention_tag(&image), retained, "{image}");
        }
    }

    // The host a person types must be the one an image on that registry is looked up by.
    #[test]
    fn a_typed_registry_is_the_host_its_images_look_up() {
        for (typed, host, image) in [
            ("ghcr.io", "ghcr.io", "ghcr.io/acme/web"),
            (" GHCR.io ", "ghcr.io", "ghcr.io/acme/web"),
            ("https://ghcr.io/", "ghcr.io", "ghcr.io/acme/web"),
            ("ghcr.io.", "ghcr.io", "ghcr.io/acme/web"),
            (
                "reg.acme.com:5000",
                "reg.acme.com:5000",
                "reg.acme.com:5000/web",
            ),
            ("10.0.0.7:5000", "10.0.0.7:5000", "10.0.0.7:5000/web"),
            ("docker.io", DOCKER_HUB, "acme/web"),
            ("https://index.docker.io/v1/", DOCKER_HUB, "nginx"),
            ("registry-1.docker.io", DOCKER_HUB, "docker.io/acme/web"),
            ("hub.docker.com", DOCKER_HUB, "index.docker.io/acme/web"),
        ] {
            assert_eq!(registry_host(typed).as_deref(), Ok(host), "{typed}");
            assert_eq!(login_host(image).unwrap(), host, "{image}");
        }
        for typed in [
            "",
            "ghcr",
            "ghcr.io/acme",
            "http://ghcr.io",
            "a b.io",
            "ghcr.io?x",
            "ghcr.io:99999",
            "ghcr.io:0",
        ] {
            assert!(
                matches!(registry_host(typed), Err(NotARegistry::Unreadable(_))),
                "{typed}"
            );
        }
        for typed in ["ployz.sh", "acme-x7q2.PLOYZ.app.", "acme.ployz.app:443"] {
            assert!(
                matches!(registry_host(typed), Err(NotARegistry::Ployz(_))),
                "{typed}"
            );
        }
        assert!(!is_ployz_host("notployz.app"));
    }

    // Catches a lookalike of a known registry saved without a person saying who runs it.
    #[test]
    fn only_a_known_registry_itself_is_hosted() {
        for host in [
            "docker.io",
            "ghcr.io",
            "eu.gcr.io",
            "europe-west1-docker.pkg.dev",
            "acme.azurecr.io",
        ] {
            assert!(is_hosted_registry(host), "{host}");
        }
        for host in [
            "ghcr.io.acme.test",
            "evilazurecr.io",
            "ghcr.io:5000",
            "reg.acme.com",
            "10.0.0.7:5000",
        ] {
            assert!(!is_hosted_registry(host), "{host}");
        }
    }

    // Catches a registry rule that names an address inside the network, or Ployz's own
    // registry, being approved as a public registry.
    #[test]
    fn a_registry_rule_names_a_public_host_and_its_repository() {
        let digest = format!("sha256:{}", "a".repeat(64));
        for (image, host, repository) in [
            ("nginx", "docker.io", "library/nginx"),
            ("docker.io/acme/web:1", "docker.io", "acme/web"),
            ("index.docker.io/acme/web", "docker.io", "acme/web"),
            ("ghcr.io/acme/web", "ghcr.io", "acme/web"),
            (
                "registry.example.com:5000/team/web",
                "registry.example.com:5000",
                "team/web",
            ),
            ("notployz.app/web", "notployz.app", "web"),
        ] {
            let named = registry_image(&format!("{image}@{digest}")).unwrap();
            assert_eq!(
                (named.host.as_str(), named.repository.as_str()),
                (host, repository),
                "{image}"
            );
            assert_eq!(named.digest.map(|d| d.to_string()), Some(digest.clone()));
        }
        assert_eq!(registry_image("ghcr.io/acme/web:1").unwrap().digest, None);
        for image in [
            "localhost/web",
            "localhost:5000/web",
            "10.0.0.5:5000/web",
            "127.0.0.1/web",
        ] {
            assert!(
                matches!(registry_image(image), Err(RegistryName::Address(_))),
                "{image}"
            );
        }
        for image in [
            "ployz.app/web",
            "registry.ployz.dev/web",
            "a.b.ployz.sh:443/web",
        ] {
            assert!(
                matches!(registry_image(image), Err(RegistryName::Ployz(_))),
                "{image}"
            );
        }
        assert!(registry_image("GHCR.io/Acme/Web").is_err());
    }
}
