//! Where Docker sends a registry login: to the registry's host, and to each address that
//! registry names for its tokens. Ployz Cloud answers for every name under Ployz's own
//! domains, and DNS can hide that a name leads to one, so a login goes to nothing that runs
//! on Ployz.

use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use hickory_server::proto::rr::{Name, RData, RecordType};
use ployz_core::{HOSTNAME_VERIFY_PATH, MachineId, is_ployz_host, without_port};
use reqwest::{Client, Method, Response, StatusCode, Url, header::WWW_AUTHENTICATE};

use super::LoginRefused;
use crate::dns::lookup;

/// Longest chain of names followed, as resolvers bound it.
const MAX_NAMES: usize = 16;
const REGISTRY_ANSWER: Duration = Duration::from_secs(10);
const INGRESS_ANSWER: Duration = Duration::from_secs(3);
/// More than any Machine ID, so a longer answer is something else's.
const VERIFY_ANSWER: usize = 64;

/// How this Server and its Docker find a registry.
#[derive(Clone, Debug)]
pub(crate) struct Route {
    nameservers: Vec<SocketAddr>,
    hosts: PathBuf,
    /// Where Ployz's ingress answers whatever name it is asked by.
    ingress: u16,
    proxies: Proxies,
}

/// The proxies Docker reaches registries through, as it reports them.
#[derive(Clone, Debug, Default)]
pub(super) struct Proxies {
    pub http: Option<String>,
    pub https: Option<String>,
    pub except: Option<String>,
}

/// Why a login goes to no address of one name.
#[derive(Debug)]
enum Stop {
    Ployz,
    Unresolved(io::Error),
    Unanswered(io::Error),
    Redirects,
}

impl Stop {
    fn unanswered(error: reqwest::Error) -> Self {
        Self::Unanswered(io::Error::other(error.without_url()))
    }

    /// Why registry `host` gets no login, `tokens` when it was its token address that
    /// stopped it. What the network said stays in this Server's log: whoever asked for the
    /// pull may be no one a person approved.
    fn refuses(self, host: &str, tokens: Option<&str>) -> LoginRefused {
        let host = host.to_owned();
        if let Self::Unresolved(error) | Self::Unanswered(error) = &self {
            tracing::warn!(registry = %host, tokens, error = %ployz_core::error_chain::inline(error), "could not tell where a registry login would go");
        }
        match (self, tokens.is_some()) {
            (Self::Ployz, false) => LoginRefused::Ployz,
            (Self::Ployz, true) => LoginRefused::TokensFromPloyz,
            (Self::Unresolved(_), false) => LoginRefused::Unresolved(host),
            (Self::Unresolved(_), true) => LoginRefused::TokensUnresolved(host),
            (Self::Unanswered(_), false) => LoginRefused::Unanswered(host),
            (Self::Unanswered(_), true) => LoginRefused::TokensUnanswered(host),
            (Self::Redirects, false) => LoginRefused::Redirects(host),
            (Self::Redirects, true) => LoginRefused::TokensRedirect(host),
        }
    }
}

impl Route {
    /// As the system is set up now, through `proxies`. A Server that names no nameserver
    /// finds nothing.
    pub(super) fn of_this_server(proxies: Proxies) -> Self {
        Self {
            nameservers: lookup::nameservers(Path::new("/etc/resolv.conf")).unwrap_or_default(),
            hosts: PathBuf::from("/etc/hosts"),
            ingress: 80,
            proxies,
        }
    }

    /// Refuse a login for `host` when Docker could send it to something that runs on Ployz,
    /// this Cluster's own domains in `served` included, or this Server can't tell. `image`
    /// is the one about to be pulled: a registry may ask for a login only at an image, and
    /// name another token address there.
    pub(super) async fn check(
        &self,
        host: &str,
        image: Option<&str>,
        served: &BTreeSet<String>,
    ) -> Result<(), LoginRefused> {
        if host == ployz_core::DOCKER_HUB {
            return Ok(());
        }
        let refused = |stop: Stop| stop.refuses(host, None);
        let registry = self.reach(host, served).await.map_err(refused)?;
        let base = format!("https://{host}/v2/");
        let named = image.and_then(|image| Named::of(host, image));
        let (ping, manifest) = tokio::try_join!(ask(&registry, Method::GET, base.clone()), async {
            let Some(Named {
                repository,
                reference,
            }) = &named
            else {
                return Ok(None);
            };
            let at = format!("{base}{repository}/manifests/{reference}");
            ask(&registry, Method::HEAD, at).await.map(Some)
        },)
        .map_err(refused)?;

        let mut issuers = BTreeSet::new();
        for challenge in [Some(ping), manifest]
            .iter()
            .flatten()
            .flat_map(|answer| answer.headers().get_all(WWW_AUTHENTICATE))
        {
            let realms = (challenge.to_str().ok())
                .and_then(bearer_realms)
                .ok_or_else(|| LoginRefused::Unreadable(host.to_owned()))?;
            issuers.extend(realms);
        }
        for issuer in issuers {
            let unreadable = || LoginRefused::Unreadable(host.to_owned());
            let mut issuer = Url::parse(&issuer).map_err(|_| unreadable())?;
            let name = issuer.host_str().ok_or_else(unreadable)?.to_owned();
            if issuer.scheme() != "https" {
                return Err(LoginRefused::InsecureTokens(host.to_owned()));
            }
            let refused = |stop: Stop| stop.refuses(host, Some(&name));
            let at = match issuer.port() {
                Some(port) => format!("{name}:{port}"),
                None => name.clone(),
            };
            let client = if at == host {
                registry.clone()
            } else {
                self.reach(&at, served).await.map_err(refused)?
            };
            if let Some(Named { repository, .. }) = &named {
                (issuer.query_pairs_mut())
                    .append_pair("scope", &format!("repository:{repository}:pull"));
            }
            ask(&client, Method::GET, issuer.to_string())
                .await
                .map_err(refused)?;
        }
        Ok(())
    }

    /// A client that reaches `host` where its names lead now, once none of them is Ployz's
    /// and what answers there isn't a Ployz Server. A host that is an address, or that this
    /// Server's hosts file names, needs no such check: nobody else can point it elsewhere.
    async fn reach(&self, host: &str, served: &BTreeSet<String>) -> Result<Client, Stop> {
        let name = without_port(host);
        let bare = name.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_ok() || self.in_hosts_file(name) {
            return self.client(name, &[]);
        }
        if served.contains(name.trim_end_matches('.')) {
            return Err(Stop::Ployz);
        }
        let client = self.client(name, &self.follow(name).await?)?;
        let verify = format!("https://{host}{HOSTNAME_VERIFY_PATH}");
        if is_ployz_server(client.get(verify))
            .await
            .map_err(Stop::unanswered)?
        {
            return Err(Stop::Ployz);
        }
        if name != host && self.is_beside_ployz(&client, name).await {
            return Err(Stop::Ployz);
        }
        Ok(client)
    }

    /// Whether Ployz's ingress answers plain HTTP at `name`: it takes HTTPS on its own port
    /// alone, so this is what tells a registry on another port of a Ployz Server. Any other
    /// host may have nothing there.
    async fn is_beside_ployz(&self, client: &Client, name: &str) -> bool {
        let ingress = format!("http://{name}:{}{HOSTNAME_VERIFY_PATH}", self.ingress);
        let asked = client.get(ingress).timeout(INGRESS_ANSWER);
        is_ployz_server(asked).await.unwrap_or(false)
    }

    /// The addresses DNS leads `name` to.
    async fn follow(&self, name: &str) -> Result<Vec<IpAddr>, Stop> {
        let refuse_ployz = |seen: &Name| {
            let seen = seen.to_lowercase().to_ascii();
            if is_ployz_host(seen.trim_end_matches('.')) {
                Err(Stop::Ployz)
            } else {
                Ok(())
            }
        };
        let mut start =
            Name::from_ascii(name).map_err(|e| Stop::Unresolved(io::Error::other(e)))?;
        start.set_fqdn(true);
        refuse_ployz(&start)?;

        let mut next = Some(start.clone());
        for _ in 0..MAX_NAMES {
            let Some(at) = next.take() else { break };
            let answer = lookup::ask(&self.nameservers, &at, RecordType::CNAME)
                .await
                .map_err(Stop::Unresolved)?;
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
            return Err(Stop::Unresolved(io::Error::other("its names never end")));
        }

        let mut addresses = Vec::new();
        for kind in [RecordType::A, RecordType::AAAA] {
            let answer = lookup::ask(&self.nameservers, &start, kind)
                .await
                .map_err(Stop::Unresolved)?;
            for record in &answer.answers {
                if let RData::CNAME(target) = &record.data {
                    refuse_ployz(&target.0)?;
                }
                addresses.extend(record.data.ip_addr());
            }
        }
        if addresses.is_empty() {
            return Err(Stop::Unresolved(io::Error::other("it has no address")));
        }
        Ok(addresses)
    }

    fn in_hosts_file(&self, name: &str) -> bool {
        let text = std::fs::read_to_string(&self.hosts).unwrap_or_default();
        text.lines().any(|line| {
            let entry = line.split('#').next().unwrap_or_default();
            (entry.split_whitespace().skip(1)).any(|named| named.eq_ignore_ascii_case(name))
        })
    }

    /// Asks `name` at `addresses`, through a proxy only where Docker does. No question holds
    /// a login and no answer can do more than refuse one, so any certificate will do here:
    /// Docker checks it by its own rules, self-signed ones included, before it sends a login.
    fn client(&self, name: &str, addresses: &[IpAddr]) -> Result<Client, Stop> {
        let mut client = ployz_core::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .danger_accept_invalid_certs(true)
            .timeout(REGISTRY_ANSWER)
            .no_proxy();
        if !addresses.is_empty() {
            let at: Vec<_> = (addresses.iter())
                .map(|ip| SocketAddr::new(*ip, 0))
                .collect();
            client = client.resolve_to_addrs(name, &at);
        }
        let Proxies {
            http,
            https,
            except,
        } = &self.proxies;
        let set = |url: &Option<String>| url.clone().filter(|url| !url.is_empty());
        let except = || reqwest::NoProxy::from_string(except.as_deref().unwrap_or_default());
        if let Some(url) = set(http) {
            let proxy = reqwest::Proxy::http(url).map_err(Stop::unanswered)?;
            client = client.proxy(proxy.no_proxy(except()));
        }
        if let Some(url) = set(https) {
            let proxy = reqwest::Proxy::https(url).map_err(Stop::unanswered)?;
            client = client.proxy(proxy.no_proxy(except()));
        }
        client.build().map_err(Stop::unanswered)
    }
}

/// What a pull of one image asks its registry for.
#[derive(Debug)]
struct Named {
    repository: String,
    reference: String,
}

impl Named {
    fn of(host: &str, image: &str) -> Option<Self> {
        let pulled = super::pulled_name(image);
        let path = pulled.strip_prefix(host)?.strip_prefix('/')?;
        let (repository, reference) = path.split_once('@').or_else(|| path.rsplit_once(':'))?;
        Some(Self {
            repository: repository.to_owned(),
            reference: reference.to_owned(),
        })
    }
}

/// What answers at `url` itself: Docker may carry a login along a redirect.
async fn ask(client: &Client, method: Method, url: String) -> Result<Response, Stop> {
    let answer = (client.request(method, url).send().await).map_err(Stop::unanswered)?;
    if answer.status().is_redirection() {
        return Err(Stop::Redirects);
    }
    Ok(answer)
}

/// Whether a Ployz Server's ingress answers `asked`, a request for [`HOSTNAME_VERIFY_PATH`]:
/// with its Machine ID and nothing else.
async fn is_ployz_server(asked: reqwest::RequestBuilder) -> reqwest::Result<bool> {
    let mut answer = asked.send().await?;
    if answer.status() != StatusCode::OK {
        return Ok(false);
    }
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > VERIFY_ANSWER {
            return Ok(false);
        }
    }
    Ok(std::str::from_utf8(&body).is_ok_and(|id| MachineId::parse(id.trim()).is_ok()))
}

/// Every token address the `Bearer` challenges in one `WWW-Authenticate` header name, or
/// `None` when the header can't be read or one of them names none.
fn bearer_realms(header: &str) -> Option<Vec<String>> {
    let gap = |c: char| c.is_ascii_whitespace() || c == ',';
    let mut realms = Vec::new();
    let (mut in_bearer, mut realm_owed) = (false, false);
    let mut rest = header.trim_start_matches(gap);
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| gap(c) || c == '=' || c == '"')
            .unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        if word.is_empty() {
            return None;
        }
        let Some(value) = after.trim_start().strip_prefix('=') else {
            if realm_owed {
                return None;
            }
            in_bearer = word.eq_ignore_ascii_case("bearer");
            realm_owed = in_bearer;
            rest = after.trim_start_matches(gap);
            continue;
        };
        let (value, after) = parameter(value.trim_start())?;
        if in_bearer && word.eq_ignore_ascii_case("realm") {
            realms.push(value);
            realm_owed = false;
        }
        rest = after.trim_start_matches(gap);
    }
    (!realm_owed).then_some(realms)
}

/// The value `text` starts with, quoted or not, and what follows it.
fn parameter(text: &str) -> Option<(String, &str)> {
    let Some(quoted) = text.strip_prefix('"') else {
        let end = text
            .find(|c: char| c.is_ascii_whitespace() || c == ',')
            .unwrap_or(text.len());
        let (value, after) = text.split_at(end);
        return Some((value.to_owned(), after));
    };
    let mut value = String::new();
    let mut chars = quoted.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((value, &quoted[at + 1..])),
            '\\' => value.push(chars.next()?.1),
            _ => value.push(c),
        }
    }
    None
}

#[cfg(test)]
#[path = "route_tests.rs"]
pub(super) mod tests;
