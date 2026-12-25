//! Where Docker sends a registry login: to the registry's host, and to the address that
//! registry names for its tokens. Ployz Cloud answers for every name under Ployz's own
//! domains, so a login goes to neither through one.

use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use hickory_server::proto::rr::{Name, RData, RecordType};
use ployz_core::{is_ployz_host, without_port};
use reqwest::header::WWW_AUTHENTICATE;

use super::LoginRefused;
use crate::dns::lookup;

/// Longest chain of names followed, as resolvers bound it.
const MAX_NAMES: usize = 16;
const REGISTRY_ANSWER: Duration = Duration::from_secs(10);

/// What this Cluster serves, to tell a registry it runs from one it doesn't.
#[derive(Debug, Default)]
pub(crate) struct Served {
    pub domains: BTreeSet<String>,
    pub servers: BTreeSet<IpAddr>,
}

/// How this Server and its Docker find a registry.
#[derive(Clone, Debug)]
pub(crate) struct Route {
    nameservers: Vec<SocketAddr>,
    hosts: PathBuf,
    certs: PathBuf,
}

impl Route {
    /// As the system is set up now. A Server that names no nameserver finds nothing.
    pub(crate) fn of_this_server() -> Self {
        Self {
            nameservers: lookup::nameservers(Path::new("/etc/resolv.conf")).unwrap_or_default(),
            hosts: PathBuf::from("/etc/hosts"),
            certs: PathBuf::from("/etc/docker/certs.d"),
        }
    }

    /// Refuse a login for `host` when Docker could send it through a Ployz name, or this
    /// Server can't tell. Give `saving` when a person saves the login: DNS providers can hide
    /// the chain of a name, which only then can be told apart and explained.
    pub(crate) async fn check(
        &self,
        host: &str,
        saving: Option<&Served>,
    ) -> Result<(), LoginRefused> {
        if host == ployz_core::DOCKER_HUB {
            return Ok(());
        }
        let addresses = self.follow(without_port(host), saving).await?;
        let issuer = self.token_host(host, &addresses).await?;
        if let Some(issuer) = issuer.filter(|issuer| issuer != without_port(host)) {
            self.follow(&issuer, saving).await?;
        }
        Ok(())
    }

    /// The addresses DNS leads `name` to, or none for a name this Server reaches without DNS.
    async fn follow(
        &self,
        name: &str,
        saving: Option<&Served>,
    ) -> Result<Vec<IpAddr>, LoginRefused> {
        let unresolved = |error| LoginRefused::Unresolved(name.to_owned(), error);
        let bare = name.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_ok() || self.in_hosts_file(name) {
            return Ok(Vec::new());
        }
        let refuse_ployz = |seen: &Name| {
            let seen = seen.to_lowercase().to_ascii();
            if is_ployz_host(seen.trim_end_matches('.')) {
                Err(LoginRefused::Ployz(name.to_owned()))
            } else {
                Ok(())
            }
        };
        let mut start = Name::from_ascii(name).map_err(|e| unresolved(io::Error::other(e)))?;
        start.set_fqdn(true);
        refuse_ployz(&start)?;

        let mut next = Some(start.clone());
        for _ in 0..MAX_NAMES {
            let Some(at) = next.take() else { break };
            let answer = lookup::ask(&self.nameservers, &at, RecordType::CNAME)
                .await
                .map_err(unresolved)?;
            for record in &answer.answers {
                if let RData::CNAME(target) = &record.data {
                    refuse_ployz(&target.0)?;
                    if record.name.eq_ignore_root_case(&at) {
                        next = Some(target.0.clone());
                    }
                }
            }
        }
        if next.is_some() {
            return Err(unresolved(io::Error::other("its names never end")));
        }

        let mut addresses = Vec::new();
        for kind in [RecordType::A, RecordType::AAAA] {
            let answer = lookup::ask(&self.nameservers, &start, kind)
                .await
                .map_err(unresolved)?;
            for record in &answer.answers {
                if let RData::CNAME(target) = &record.data {
                    refuse_ployz(&target.0)?;
                }
                addresses.extend(record.data.ip_addr());
            }
        }
        if addresses.is_empty() {
            return Err(unresolved(io::Error::other("it has no address")));
        }
        if let Some(served) = saving.filter(|served| served.domains.contains(name)) {
            let elsewhere = addresses.iter().any(|ip| !served.servers.contains(ip));
            if elsewhere || self.is_root(&start).await.map_err(unresolved)? {
                return Err(LoginRefused::Hidden(name.to_owned()));
            }
        }
        Ok(addresses)
    }

    /// Whether `name` is the root of its DNS zone, where a CNAME can only be a hidden one.
    async fn is_root(&self, name: &Name) -> io::Result<bool> {
        let answer = lookup::ask(&self.nameservers, name, RecordType::SOA).await?;
        Ok(answer.answers.iter().any(|record| {
            record.record_type() == RecordType::SOA && record.name.eq_ignore_root_case(name)
        }))
    }

    fn in_hosts_file(&self, name: &str) -> bool {
        let text = std::fs::read_to_string(&self.hosts).unwrap_or_default();
        text.lines().any(|line| {
            let entry = line.split('#').next().unwrap_or_default();
            (entry.split_whitespace().skip(1)).any(|named| named.eq_ignore_ascii_case(name))
        })
    }

    /// The host registry `host` sends Docker to for a token, or `None` when it takes the
    /// login itself. Asked with no login, at the `addresses` its name led to.
    async fn token_host(
        &self,
        host: &str,
        addresses: &[IpAddr],
    ) -> Result<Option<String>, LoginRefused> {
        let unanswered = |error| LoginRefused::Unanswered(host.to_owned(), error);
        let odd = |why: &str| unanswered(io::Error::other(why.to_owned()));
        let mut client = ployz_core::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REGISTRY_ANSWER);
        if !addresses.is_empty() {
            let at: Vec<_> = (addresses.iter())
                .map(|ip| SocketAddr::new(*ip, 0))
                .collect();
            client = client.resolve_to_addrs(without_port(host), &at);
        }
        for root in self.roots(host) {
            client = client.add_root_certificate(root);
        }
        let answer = client
            .build()
            .map_err(|error| unanswered(io::Error::other(error)))?
            .get(format!("https://{host}/v2/"))
            .send()
            .await
            .map_err(|error| unanswered(io::Error::other(error.without_url())))?;
        if answer.status().is_redirection() {
            return Err(odd("it redirects to another address"));
        }
        for challenge in answer.headers().get_all(WWW_AUTHENTICATE) {
            let challenge = (challenge.to_str())
                .map_err(|_| odd("it asks for a login in a way Docker can't read"))?;
            let Some(realm) = bearer_realm(challenge) else {
                continue;
            };
            let realm = reqwest::Url::parse(realm)
                .map_err(|_| odd("it names no address to get a token from"))?;
            let issuer = realm
                .host_str()
                .ok_or_else(|| odd("it names no address to get a token from"))?;
            if realm.scheme() != "https" {
                return Err(LoginRefused::Insecure(issuer.to_owned()));
            }
            return Ok(Some(issuer.trim_end_matches('.').to_owned()));
        }
        Ok(None)
    }

    /// The certificates Docker trusts for `host` besides the system's.
    fn roots(&self, host: &str) -> Vec<reqwest::Certificate> {
        let Ok(entries) = std::fs::read_dir(self.certs.join(host)) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "crt"))
            .filter_map(|path| std::fs::read(path).ok())
            .filter_map(|pem| reqwest::Certificate::from_pem_bundle(&pem).ok())
            .flatten()
            .collect()
    }
}

/// The token address a `Bearer` challenge names, empty when it names none.
fn bearer_realm(challenge: &str) -> Option<&str> {
    let lower = challenge.to_ascii_lowercase();
    let bearer = lower.find("bearer")?;
    let Some(realm) = lower[bearer..].find("realm=") else {
        return Some("");
    };
    let value = &challenge[bearer + realm + "realm=".len()..];
    Some(match value.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => value.split([',', ' ']).next().unwrap_or_default(),
    })
}

#[cfg(test)]
#[path = "route_tests.rs"]
pub(super) mod tests;
