//! Deploy warnings for Ingress Hostnames that do not reach this Cluster.

use std::{
    collections::BTreeMap,
    fmt::{self, Display, Formatter},
    net::{IpAddr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use futures_util::future::join_all;
use ployz_core::{
    HostnameProbe, HostnameVerdict, HttpProtocol, IngressHost, MachineId, PortPublication, Refusal,
    VerifyAnswer, generated_refusal_reason, hostname_verdict, refusal_reason,
    resolve_ingress_addresses,
};

/// An Ingress Hostname that does not reach this Cluster.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IngressDnsWarning(String);

impl Display for IngressDnsWarning {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn ingress_targets_from_ports<'a>(
    ports: impl IntoIterator<Item = &'a PortPublication>,
) -> BTreeMap<&'a IngressHost, bool> {
    let mut targets = BTreeMap::new();
    for port in ports {
        let PortPublication::Ingress {
            hostname,
            http_protocol,
            ..
        } = port
        else {
            continue;
        };
        let mentions_certificates = *http_protocol == HttpProtocol::Https;
        targets
            .entry(hostname)
            .and_modify(|mentions| *mentions |= mentions_certificates)
            .or_insert(mentions_certificates);
    }
    targets
}

fn warnings_from_targets<'a>(
    verdicts: impl IntoIterator<Item = (&'a IngressHost, bool, HostnameVerdict)>,
    cluster_addresses: &[IpAddr],
    cluster_domain: Option<&IngressHost>,
    no_ipv6_here: bool,
) -> Vec<IngressDnsWarning> {
    let mut silent = Vec::new();
    let mut warnings: Vec<_> = verdicts
        .into_iter()
        .filter_map(|(hostname, mentions_certificates, verdict)| {
            let HostnameVerdict::Refused(refusal) = verdict else {
                return None;
            };
            if refusal == Refusal::Unreachable {
                silent.push(hostname);
                return None;
            }
            if cluster_domain.is_some_and(|cluster| is_generated(hostname, cluster)) {
                return Some(IngressDnsWarning(generated_refusal_reason(
                    hostname,
                    refusal,
                    cluster_addresses,
                )));
            }
            let body = refusal_reason(hostname, refusal, cluster_addresses);
            Some(IngressDnsWarning(if mentions_certificates {
                format!("{body} A certificate cannot be issued until then.")
            } else {
                body
            }))
        })
        .collect();
    warnings.extend(silence_warning(&silent, no_ipv6_here));
    warnings
}

/// The hostnames a silence warning names before it counts the rest.
const SILENT_NAMED: usize = 3;

/// One warning for every hostname that did not answer on port 80. The probe runs from this
/// computer, not a Server, so the silence may be only this network's: an IPv4-only network
/// can't reach a Server that has only IPv6. `no_ipv6_here` says this computer has no route to
/// the IPv6 addresses they resolve to.
fn silence_warning(silent: &[&IngressHost], no_ipv6_here: bool) -> Option<IngressDnsWarning> {
    let (subject, them) = match silent {
        [] => return None,
        [hostname] => (hostname.to_string(), "it"),
        _ => {
            let named: Vec<_> = silent
                .iter()
                .take(SILENT_NAMED)
                .map(ToString::to_string)
                .collect();
            let named = match silent.len() - named.len() {
                0 => named.join(", "),
                more => format!("{} and {more} more", named.join(", ")),
            };
            (format!("{} domains ({named})", silent.len()), "them")
        }
    };
    Some(IngressDnsWarning(if no_ipv6_here {
        format!(
            "{subject} did not answer on port 80 from this computer, which has no IPv6. \
             Check {them} from a network with IPv6."
        )
    } else {
        format!(
            "{subject} did not answer on port 80 from this computer. \
             If other networks can't reach {them} either, open port 80 to this Cluster."
        )
    }))
}

/// Whether this computer has no route to `address`, as a UDP connect, which sends nothing,
/// finds out.
fn unroutable(address: Ipv6Addr) -> bool {
    std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.connect((address, 80)))
        .is_err()
}

/// Whether `hostname` is one label under `cluster_domain`, where Ployz Cloud publishes it.
fn is_generated(hostname: &IngressHost, cluster_domain: &IngressHost) -> bool {
    hostname
        .as_str()
        .strip_suffix(cluster_domain.as_str())
        .and_then(|label| label.strip_suffix('.'))
        .is_some_and(|label| !label.is_empty() && !label.contains('.'))
}

#[cfg(test)]
pub fn ingress_dns_warnings<'a>(
    specs: impl IntoIterator<Item = &'a ployz_core::RequestedServiceSpec>,
    cluster_addresses: &[IpAddr],
    cluster_domain: Option<&IngressHost>,
    no_ipv6_here: bool,
    mut verdict: impl FnMut(&IngressHost) -> HostnameVerdict,
) -> Vec<IngressDnsWarning> {
    warnings_from_targets(
        ingress_targets_from_ports(specs.into_iter().flat_map(|spec| spec.ports.iter()))
            .into_iter()
            .map(|(hostname, mentions_certificates)| {
                (hostname, mentions_certificates, verdict(hostname))
            }),
        cluster_addresses,
        cluster_domain,
        no_ipv6_here,
    )
}

async fn probe_ingress_hostname(
    probe: &HostnameProbe,
    hostname: &IngressHost,
) -> Vec<(IpAddr, VerifyAnswer)> {
    let addresses = resolve_ingress_addresses(hostname, 0).await;
    join_all(addresses.into_iter().map(|address| async move {
        let answer = probe.answer(hostname, SocketAddr::new(address, 80)).await;
        (address, answer)
    }))
    .await
}

fn judge_answers(
    answers: &[(IpAddr, VerifyAnswer)],
    machine_ids: &[MachineId],
    cluster_addresses: &[IpAddr],
    ingress_returning: &[Option<IpAddr>],
) -> Option<HostnameVerdict> {
    let judged: Vec<_> = answers
        .iter()
        .filter(|(address, answer)| {
            *answer != VerifyAnswer::NoAnswer
                || !(ingress_returning.contains(&Some(*address))
                    || (ingress_returning.contains(&None) && !cluster_addresses.contains(address)))
        })
        .cloned()
        .collect();
    (answers.is_empty() || !judged.is_empty())
        .then(|| hostname_verdict(&judged, machine_ids, cluster_addresses))
}

/// Probe Ingress Hostnames from planned ports and warn when they do not reach this Cluster.
/// `ingress_returning` holds the public address of each Server whose Ingress Proxy this
/// Deploy brings back, `None` when it has none recorded. A silent address that is no
/// Server's recorded one may be such a Server's, so it does not warn either.
pub async fn resolve_ingress_dns_warnings_for_ports<'a>(
    ports: impl IntoIterator<Item = &'a PortPublication>,
    machine_ids: &[MachineId],
    cluster_addresses: &[IpAddr],
    ingress_returning: &[Option<IpAddr>],
    cluster_domain: Option<&IngressHost>,
) -> Vec<IngressDnsWarning> {
    let targets = ingress_targets_from_ports(ports);
    if targets.is_empty() {
        return Vec::new();
    }
    let probe = match HostnameProbe::new(Duration::from_secs(2)) {
        Ok(probe) => probe,
        Err(error) => {
            tracing::warn!(%error, "could not build the hostname probe, so no Ingress Hostname was checked");
            return Vec::new();
        }
    };
    let probed = join_all(
        targets
            .into_iter()
            .map(|(hostname, mentions_certificates)| {
                let probe = &probe;
                async move {
                    let answers = probe_ingress_hostname(probe, hostname).await;
                    (hostname, mentions_certificates, answers)
                }
            }),
    )
    .await;
    let mut verdicts = Vec::with_capacity(probed.len());
    // The IPv6 address each silent hostname resolved to, if any.
    let mut silent_ipv6 = Vec::new();
    for (hostname, mentions_certificates, answers) in probed {
        let Some(verdict) =
            judge_answers(&answers, machine_ids, cluster_addresses, ingress_returning)
        else {
            continue;
        };
        if verdict == HostnameVerdict::Refused(Refusal::Unreachable) {
            silent_ipv6.push(answers.iter().find_map(|(address, _)| match address {
                IpAddr::V6(address) => Some(*address),
                IpAddr::V4(_) => None,
            }));
        }
        verdicts.push((hostname, mentions_certificates, verdict));
    }
    // Every silent hostname has an IPv6 address, and this computer can't route to one.
    let no_ipv6_here = silent_ipv6
        .iter()
        .copied()
        .collect::<Option<Vec<_>>>()
        .and_then(|addresses| addresses.first().copied())
        .is_some_and(unroutable);
    warnings_from_targets(verdicts, cluster_addresses, cluster_domain, no_ipv6_here)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use ployz_core::{
        ClusterRoute, HostnameVerdict, HttpProtocol, IngressHost, MachineId, PortPublication,
        Refusal, RequestedServiceSpec, VerifyAnswer,
    };

    use super::{ingress_dns_warnings, judge_answers};

    fn requested(ports: Vec<PortPublication>) -> RequestedServiceSpec {
        serde_json::from_value(serde_json::json!({
            "name": "web",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "nginx", "pull_policy": "missing" },
            "ports": ports,
        }))
        .unwrap()
    }

    fn explicit(hostname: &str) -> IngressHost {
        IngressHost::parse(hostname).unwrap()
    }

    fn ingress(hostname: IngressHost, http_protocol: HttpProtocol) -> PortPublication {
        PortPublication::Ingress {
            hostname,
            load_balancer_port: NonZeroU16::new(80).unwrap(),
            container_port: NonZeroU16::new(8080).unwrap(),
            http_protocol,
            login: None,
        }
    }

    #[test]
    fn only_hostnames_that_miss_the_cluster_warn_and_only_https_mentions_certificates() {
        let cluster = ["192.0.2.1".parse().unwrap()];
        let spec = requested(vec![
            ingress(explicit("app.example.com"), HttpProtocol::Https),
            ingress(explicit("plain.example.com"), HttpProtocol::Http),
            ingress(explicit("proxied.example.com"), HttpProtocol::Https),
            ingress(explicit("mix.example.com"), HttpProtocol::Http),
            ingress(explicit("mix.example.com"), HttpProtocol::Https),
            PortPublication::Host {
                bind: ployz_core::HostBind::All,
                published_port: NonZeroU16::new(8080).unwrap(),
                container_port: NonZeroU16::new(8080).unwrap(),
                transport_protocol: ployz_core::TransportProtocol::Tcp,
            },
        ]);

        let warnings = ingress_dns_warnings([&spec], &cluster, None, false, |hostname| {
            match hostname.as_str() {
                "app.example.com" => HostnameVerdict::Refused(Refusal::RedirectsToHttps),
                "plain.example.com" => HostnameVerdict::Refused(Refusal::ReachesElsewhere),
                "proxied.example.com" => HostnameVerdict::ReachesCluster(ClusterRoute::ViaProxy),
                "mix.example.com" => HostnameVerdict::Refused(Refusal::DoesNotResolve),
                other => panic!("unexpected {other}"),
            }
        });

        assert_eq!(
            warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "app.example.com redirects HTTP to HTTPS before reaching this Cluster. Exempt /.well-known/acme-challenge/* from HTTPS redirects in your proxy. A certificate cannot be issued until then.",
                "mix.example.com does not resolve. Add a DNS record pointing at 192.0.2.1. A certificate cannot be issued until then.",
                "plain.example.com answers from another server. Point it at 192.0.2.1.",
            ]
        );
    }

    #[test]
    fn silence_is_reported_as_seen_from_this_computer_without_blaming_the_server() {
        let cluster = ["2001:db8::1".parse().unwrap()];
        let cluster_domain = explicit("acme.ployz.app");
        let spec = requested(vec![ingress(
            explicit("web.acme.ployz.app"),
            HttpProtocol::Https,
        )]);

        let warnings =
            ingress_dns_warnings([&spec], &cluster, Some(&cluster_domain), false, |_| {
                HostnameVerdict::Refused(Refusal::Unreachable)
            });

        assert_eq!(
            warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "web.acme.ployz.app did not answer on port 80 from this computer. If other networks can't reach it either, open port 80 to this Cluster.",
            ]
        );
    }

    #[test]
    fn many_silent_domains_are_one_warning_that_names_a_missing_ipv6_route() {
        let cluster = ["2001:db8::1".parse().unwrap()];
        let hostnames: Vec<_> = (0..100)
            .map(|index| explicit(&format!("web-{index:03}.acme.ployz.app")))
            .collect();
        let spec = requested(
            hostnames
                .iter()
                .map(|hostname| ingress(hostname.clone(), HttpProtocol::Https))
                .chain([ingress(explicit("app.example.com"), HttpProtocol::Https)])
                .collect(),
        );
        let verdict = |hostname: &IngressHost| match hostname.as_str() {
            "app.example.com" => HostnameVerdict::Refused(Refusal::RedirectsToHttps),
            _ => HostnameVerdict::Refused(Refusal::Unreachable),
        };

        for (no_ipv6_here, silence) in [
            (
                true,
                "100 domains (web-000.acme.ployz.app, web-001.acme.ployz.app, web-002.acme.ployz.app and 97 more) did not answer on port 80 from this computer, which has no IPv6. Check them from a network with IPv6.",
            ),
            (
                false,
                "100 domains (web-000.acme.ployz.app, web-001.acme.ployz.app, web-002.acme.ployz.app and 97 more) did not answer on port 80 from this computer. If other networks can't reach them either, open port 80 to this Cluster.",
            ),
        ] {
            let warnings = ingress_dns_warnings([&spec], &cluster, None, no_ipv6_here, verdict);
            assert_eq!(
                warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
                [
                    "app.example.com redirects HTTP to HTTPS before reaching this Cluster. Exempt /.well-known/acme-challenge/* from HTTPS redirects in your proxy. A certificate cannot be issued until then.",
                    silence,
                ]
            );
        }
    }

    #[test]
    fn a_generated_domain_waits_for_ployz_cloud_instead_of_asking_for_a_record() {
        let cluster = ["192.0.2.1".parse().unwrap()];
        let spec = requested(vec![
            ingress(explicit("web.acme.ployz.app"), HttpProtocol::Https),
            ingress(explicit("api.acme.ployz.app"), HttpProtocol::Https),
            ingress(explicit("deep.web.acme.ployz.app"), HttpProtocol::Https),
        ]);

        let warnings = ingress_dns_warnings(
            [&spec],
            &cluster,
            Some(&explicit("acme.ployz.app")),
            false,
            |hostname| match hostname.as_str() {
                "web.acme.ployz.app" | "deep.web.acme.ployz.app" => {
                    HostnameVerdict::Refused(Refusal::DoesNotResolve)
                }
                "api.acme.ployz.app" => HostnameVerdict::Refused(Refusal::ReachesElsewhere),
                other => panic!("unexpected {other}"),
            },
        );

        assert_eq!(
            warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "api.acme.ployz.app still points at another server. Ployz Cloud moves it once it reaches port 80 on 192.0.2.1.",
                "deep.web.acme.ployz.app does not resolve. Add a DNS record pointing at 192.0.2.1. A certificate cannot be issued until then.",
                "web.acme.ployz.app is not published yet. Ployz Cloud publishes it once it reaches port 80 on 192.0.2.1.",
            ]
        );
    }

    #[test]
    fn silence_where_this_deploy_brings_ingress_back_is_not_refused_yet() {
        let ([repairing, other], machines) = (
            ["192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap()],
            [MachineId::parse("a".repeat(32)).unwrap()],
        );
        let silent = |addresses: &[std::net::IpAddr]| {
            addresses
                .iter()
                .map(|address| (*address, VerifyAnswer::NoAnswer))
                .collect::<Vec<_>>()
        };
        let cluster = [repairing, other];
        assert_eq!(
            judge_answers(
                &silent(&[repairing]),
                &machines,
                &cluster,
                &[Some(repairing)]
            ),
            None
        );
        assert_eq!(
            judge_answers(&silent(&[repairing]), &machines, &cluster, &[]),
            Some(HostnameVerdict::Refused(Refusal::Unreachable))
        );
        assert_eq!(
            judge_answers(
                &silent(&[repairing, other]),
                &machines,
                &cluster,
                &[Some(repairing)]
            ),
            Some(HostnameVerdict::Refused(Refusal::Unreachable))
        );
    }

    #[test]
    fn an_address_answering_elsewhere_still_warns_while_ingress_comes_back() {
        let (repairing, elsewhere) = (
            "192.0.2.1".parse().unwrap(),
            "198.51.100.7".parse().unwrap(),
        );
        let machines = [MachineId::parse("a".repeat(32)).unwrap()];
        let answers = [
            (repairing, VerifyAnswer::NoAnswer),
            (
                elsewhere,
                VerifyAnswer::Answered {
                    status: 200,
                    location: String::new(),
                    body: "someone else's site".into(),
                },
            ),
        ];
        let elsewhere = Some(HostnameVerdict::Refused(Refusal::ReachesElsewhere));
        assert_eq!(
            judge_answers(&answers, &machines, &[repairing], &[Some(repairing)]),
            elsewhere
        );
        assert_eq!(judge_answers(&answers, &machines, &[], &[None]), elsewhere);
    }

    #[test]
    fn silence_at_an_unrecorded_address_waits_for_a_returning_server_without_one() {
        let (recorded, unrecorded) = (
            "192.0.2.1".parse().unwrap(),
            "198.51.100.7".parse().unwrap(),
        );
        let machines = [MachineId::parse("a".repeat(32)).unwrap()];
        let silent = |address| [(address, VerifyAnswer::NoAnswer)];
        assert_eq!(
            judge_answers(&silent(unrecorded), &machines, &[recorded], &[None]),
            None
        );
        assert_eq!(
            judge_answers(&silent(recorded), &machines, &[recorded], &[None]),
            Some(HostnameVerdict::Refused(Refusal::Unreachable))
        );
        assert_eq!(
            judge_answers(&silent(unrecorded), &machines, &[recorded], &[]),
            Some(HostnameVerdict::Refused(Refusal::Unreachable))
        );
    }
}
