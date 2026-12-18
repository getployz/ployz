//! A domain's status: Ready, Setting up or Needs attention, with at most one
//! action, projected from what Cloud, or a standalone CLI, observed of DNS,
//! certificates and Servers.

use super::*;

/// Whether `service` in `intent` has `domain`.
fn holds(intent: &SavedEnvironmentIntent, service: &str, domain: &Domain) -> bool {
    intent
        .services
        .iter()
        .filter(|node| node.id == service)
        .any(|node| match &domain.name {
            DomainName::Custom { hostname } => node
                .config
                .routes
                .iter()
                .any(|route| route.hostname == hostname.as_str()),
            DomainName::Generated { prefix, .. } => node
                .config
                .managed_hostnames
                .iter()
                .any(|managed| managed.prefix == *prefix),
        })
}

pub(super) fn row(
    domain: Domain,
    working: &SavedEnvironmentIntent,
    head: &crate::review::Head,
    trusted: &Trusted,
) -> DomainRow {
    let id = working
        .services
        .iter()
        .find(|service: &&SavedServiceIntent| service.slug == domain.service.as_str())
        .map(|service| service.id.clone())
        .unwrap_or_default();
    let deployed = if holds(&head.applied, &id, &domain) {
        Deployed::Yes
    } else if holds(&head.intent, &id, &domain) {
        Deployed::Deploying
    } else {
        Deployed::No
    };
    let (status, reason, action) = status(&domain, deployed, &trusted.domains);
    let records = match &domain.name {
        DomainName::Custom { hostname } => dns_records(hostname, &trusted.domains),
        DomainName::Generated { .. } => Vec::new(),
    };
    DomainRow {
        domain,
        status,
        reason,
        action,
        records,
    }
}

/// Whether Applied State serves a domain yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Deployed {
    Yes,
    /// A Deployment in flight ships it.
    Deploying,
    No,
}

const PORT_80_HINT: &str = "Open port 80 in the Server's firewall (for example ufw allow 80/tcp)";

type Status = (DomainStatus, Option<String>, Option<DomainAction>);

fn setting_up(reason: impl Into<String>) -> Status {
    (DomainStatus::SettingUp, Some(reason.into()), None)
}

fn attention(reason: impl Into<String>, action: Option<DomainAction>) -> Status {
    (DomainStatus::NeedsAttention, Some(reason.into()), action)
}

/// A domain's status: only what its user can act on needs attention; what Ployz or
/// time fixes is setting up.
fn status(domain: &Domain, deployed: Deployed, evidence: &DomainEvidence) -> Status {
    match deployed {
        Deployed::Yes => {}
        Deployed::Deploying => return setting_up("Deploying"),
        Deployed::No => {
            return (
                DomainStatus::SettingUp,
                Some("Live after your next deploy".into()),
                Some(DomainAction::Deploy),
            );
        }
    }
    // Every domain lands on the same ingress Servers. Without a Cluster Domain, whose
    // status says it, the Runtime Watch's ingress Servers do.
    let standalone = match evidence.ingress_servers {
        Some(0) => Some(ClusterDomainStatus::NoServers),
        Some(_) if evidence.ingress_addresses.is_empty() => Some(ClusterDomainStatus::NoPublicIp),
        _ => None,
    };
    let cluster = evidence
        .cluster_domain
        .as_ref()
        .map(|cluster| &cluster.status)
        .or(standalone.as_ref());
    match cluster {
        Some(ClusterDomainStatus::NoServers) => {
            return attention("No Server receives traffic", Some(DomainAction::AddServer));
        }
        Some(ClusterDomainStatus::NoPublicIp) => {
            return attention("No ingress Server has a public IP", None);
        }
        Some(ClusterDomainStatus::IngressDown { servers }) => {
            return attention(
                format!(
                    "Ingress isn't running on {}. Deploy to bring it back.",
                    servers.join(", ")
                ),
                Some(DomainAction::Deploy),
            );
        }
        _ => {}
    }
    let port_80 = match cluster {
        Some(ClusterDomainStatus::Port80 { addresses }) => Some(attention(
            format!(
                "Port 80 is closed on {}. {PORT_80_HINT}",
                addresses.join(", ")
            ),
            None,
        )),
        Some(ClusterDomainStatus::Port80Taken { addresses }) => Some(attention(
            format!(
                "Something else answers on port 80 of {}",
                addresses.join(", ")
            ),
            None,
        )),
        _ => None,
    };
    let hostname = match &domain.name {
        DomainName::Generated { .. } => {
            if let Some(blocked) = port_80 {
                return blocked;
            }
            return match cluster {
                Some(ClusterDomainStatus::Ready) => (DomainStatus::Ready, None, None),
                Some(ClusterDomainStatus::HttpsDown) => {
                    setting_up("HTTPS is down; Ployz is fixing it")
                }
                _ => setting_up("Setting up"),
            };
        }
        DomainName::Custom { hostname } => hostname,
    };
    if let Some(tunnel) = &evidence.tunnel {
        return tunnel_status(hostname, tunnel, evidence);
    }
    let observed = observed_certificate(hostname, evidence);
    let certificate = observed.flatten();
    // DNS points at Cloudflare and port 80 is closed on purpose, so neither applies.
    if certificate.is_some_and(|certificate| {
        certificate.hold() == Some(ployz_core::CertificateHold::TunnelServes)
    }) {
        return (DomainStatus::Ready, Some("via tunnel".to_owned()), None);
    }
    let ready = certificate
        .is_some_and(|certificate| certificate.status == CertificateAvailability::Available);
    let lookup = evidence
        .lookups
        .iter()
        .find(|lookup| lookup.hostname == *hostname);
    let points_here = lookup.and_then(|lookup| points_here(lookup, evidence));
    let failure = certificate
        .filter(|certificate| certificate.status == CertificateAvailability::Failure)
        .and_then(|certificate| certificate.backoff.as_ref())
        .map(|backoff| &backoff.failure_kind);
    // DNS sent elsewhere comes before the Servers' port 80: that port is not what fails.
    let misdirected = match (points_here, failure) {
        _ if ready => None,
        (Some(false), _) if lookup.is_some_and(|lookup| !lookup.addresses.is_empty()) => {
            Some("DNS points to another server")
        }
        (Some(false), _) => Some("DNS doesn't point here yet"),
        (Some(true), _) => None,
        (None, Some(CertificateFailureKind::DoesNotResolve)) => Some("Waiting for DNS"),
        (None, Some(CertificateFailureKind::ReachesElsewhere)) => {
            Some("DNS points to another server")
        }
        (None, _) => None,
    };
    if let Some(reason) = misdirected {
        return attention(reason, dns_action(hostname, evidence));
    }
    if let Some(blocked) = port_80 {
        return blocked;
    }
    if observed.is_none() {
        return setting_up("Ployz can't see the Servers right now");
    }
    if ready {
        let proxy = certificate.is_some_and(|certificate| certificate.via_proxy);
        return (
            DomainStatus::Ready,
            proxy.then(|| "via proxy".to_owned()),
            None,
        );
    }
    let retry = || {
        certificate
            .and_then(|certificate| certificate.backoff.as_ref())
            .map(|backoff| backoff.next_attempt_at.as_str())
            .map_or_else(|| "shortly".to_owned(), |at| format!("at {at}"))
    };
    let Some(failure) = failure else {
        return if certificate
            .is_some_and(|certificate| certificate.status == CertificateAvailability::Failure)
        {
            setting_up(format!("Certificate failed; retrying {}", retry()))
        } else {
            setting_up("Issuing certificate")
        };
    };
    match failure {
        CertificateFailureKind::DoesNotResolve | CertificateFailureKind::ReachesElsewhere => {
            setting_up(format!(
                "DNS points here now; the certificate is retried {}",
                retry()
            ))
        }
        CertificateFailureKind::Unreachable => {
            attention(format!("Port 80 is closed. {PORT_80_HINT}"), None)
        }
        CertificateFailureKind::RedirectsToHttps => attention(
            "Your proxy redirects to HTTPS: exempt /.well-known/acme-challenge/* from it",
            None,
        ),
        CertificateFailureKind::Authority | CertificateFailureKind::Unrecognized(_) => {
            setting_up(format!("Certificate failed; retrying {}", retry()))
        }
    }
}

/// How a custom hostname reaches the tunnel when Cloudflare serves the Cluster. One label
/// under the Cluster Domain's zone, the `*.zone` record setup wrote covers it. Deeper, the
/// record covers it but the free certificate doesn't. Anywhere else, its own CNAME to the
/// tunnel does.
enum TunnelPath<'zone> {
    Wildcard,
    TooDeep(&'zone Hostname),
    OwnRecord,
}

fn tunnel_path<'zone>(hostname: &Hostname, evidence: &'zone DomainEvidence) -> TunnelPath<'zone> {
    let Some(zone) = evidence
        .cluster_domain
        .as_ref()
        .map(|cluster| &cluster.name)
    else {
        return TunnelPath::OwnRecord;
    };
    match hostname
        .as_str()
        .strip_suffix(zone.as_str())
        .and_then(|prefix| prefix.strip_suffix('.'))
    {
        Some(prefix) if prefix.contains('.') => TunnelPath::TooDeep(zone),
        Some(_) => TunnelPath::Wildcard,
        None => TunnelPath::OwnRecord,
    }
}

/// A custom domain's status while Cloudflare serves the Cluster: the Servers' public
/// addresses and port 80 don't apply, so only whether the hostname reaches the tunnel does.
/// Inside the zone a record of the name's own overrides the wildcard, so a fetch judges
/// every name alike; only a name the free certificate can't cover is told from its path.
fn tunnel_status(
    hostname: &Hostname,
    tunnel: &TunnelEvidence,
    evidence: &DomainEvidence,
) -> Status {
    if let TunnelPath::TooDeep(zone) = tunnel_path(hostname, evidence) {
        return attention(
            format!("The free certificate covers one level under {zone}"),
            None,
        );
    }
    let answer = tunnel
        .reached
        .iter()
        .find(|seen| seen.hostname == *hostname)
        .map(|seen| seen.answer);
    match answer {
        Some(TunnelAnswer::Cluster) => (DomainStatus::Ready, Some("via tunnel".to_owned()), None),
        Some(TunnelAnswer::Elsewhere) => {
            attention("Not reaching your tunnel", dns_action(hostname, evidence))
        }
        Some(TunnelAnswer::Unanswered) => {
            attention("No answer over HTTPS", dns_action(hostname, evidence))
        }
        None => setting_up("Checking DNS"),
    }
}

/// Show the records that point a custom domain here, when the evidence names them.
fn dns_action(hostname: &Hostname, evidence: &DomainEvidence) -> Option<DomainAction> {
    let records = dns_records(hostname, evidence);
    (!records.is_empty()).then_some(DomainAction::Dns { records })
}

/// A custom hostname's certificate: its own, else the `*.parent` wildcard that serves it.
/// None when it can't be told: the Servers couldn't be seen, or the row of the certificate
/// that would serve it couldn't be read.
fn observed_certificate<'evidence>(
    hostname: &Hostname,
    evidence: &'evidence DomainEvidence,
) -> Option<Option<&'evidence CertificateObservation>> {
    let certificates = evidence.certificates.as_deref()?;
    let Ok(host) = IngressHost::parse(hostname.as_str()) else {
        return Some(None);
    };
    let covers = |certificate: &CertificateHost, wildcard: bool| {
        certificate.is_wildcard() == wildcard && certificate.covers(&host)
    };
    let unread = |wildcard| {
        evidence
            .incomplete_certificates
            .iter()
            .any(|certificate| covers(certificate, wildcard))
    };
    let find = |wildcard| {
        certificates
            .iter()
            .find(|certificate| covers(&certificate.hostname, wildcard))
    };
    if let Some(own) = find(false) {
        return Some(Some(own));
    }
    if unread(false) {
        return None;
    }
    match find(true) {
        None if unread(true) => None,
        wildcard => Some(wildcard),
    }
}

/// Whether DNS sends `lookup`'s hostname to these Servers; none when the evidence
/// can't tell.
fn points_here(lookup: &DnsLookup, evidence: &DomainEvidence) -> Option<bool> {
    let cluster = evidence
        .cluster_domain
        .as_ref()
        .map(|cluster| &cluster.name);
    if let (Some(cname), Some(cluster)) = (&lookup.cname, cluster)
        && cname
            .trim_end_matches('.')
            .eq_ignore_ascii_case(cluster.as_str())
    {
        return Some(true);
    }
    if lookup.addresses.is_empty() {
        return lookup.cname.is_none().then_some(false);
    }
    if evidence.ingress_addresses.is_empty() {
        return None;
    }
    Some(
        lookup
            .addresses
            .iter()
            .any(|address| evidence.ingress_addresses.contains(address)),
    )
}

/// The records that point `hostname` here: a CNAME to the Cluster Domain, which
/// follows the ingress Servers, or A/AAAA records to their addresses at an apex or
/// without a Cluster Domain. Behind a Cloudflare Tunnel, a CNAME to the tunnel: inside
/// the zone the wildcard supplies it unless a record of the name's own stands in its way,
/// and none helps a name the free certificate can't cover.
fn dns_records(hostname: &Hostname, evidence: &DomainEvidence) -> Vec<DnsRecord> {
    let name = record_name(hostname);
    if let Some(tunnel) = &evidence.tunnel {
        return match tunnel_path(hostname, evidence) {
            TunnelPath::OwnRecord | TunnelPath::Wildcard => vec![DnsRecord {
                kind: DnsRecordKind::Cname,
                name,
                value: tunnel.target.to_string(),
            }],
            TunnelPath::TooDeep(_) => Vec::new(),
        };
    }
    if let Some(cluster) = &evidence.cluster_domain
        && name != "@"
    {
        return vec![DnsRecord {
            kind: DnsRecordKind::Cname,
            name,
            value: cluster.name.to_string(),
        }];
    }
    evidence
        .ingress_addresses
        .iter()
        .map(|address| DnsRecord {
            kind: if address.contains(':') {
                DnsRecordKind::Aaaa
            } else {
                DnsRecordKind::A
            },
            name: name.clone(),
            value: address.clone(),
        })
        .collect()
}

/// The name of `hostname`'s record in the zone of its registrable domain, `@` at the
/// zone's apex: `app` for both `app.example.com` and `app.example.co.uk`.
fn record_name(hostname: &Hostname) -> String {
    let hostname = hostname.as_str();
    psl::domain_str(hostname)
        .and_then(|zone| hostname.strip_suffix(zone)?.strip_suffix('.'))
        .unwrap_or("@")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> Hostname {
        Hostname::parse(name).unwrap()
    }

    fn custom(name: &str) -> Domain {
        Domain {
            service: ServiceName::parse("web").unwrap(),
            name: DomainName::Custom {
                hostname: host(name),
            },
            port: None,
            login: None,
        }
    }

    fn evidence(certificate: Option<(&str, Option<&str>)>) -> DomainEvidence {
        DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: host("acme.ployz.app"),
                status: ClusterDomainStatus::Ready,
            }),
            certificates: Some(
                certificate
                    .map(|(status, failure)| {
                        serde_json::from_value(serde_json::json!({
                            "hostname": "app.example.com",
                            "status": status,
                            "backoff": failure.map(|kind| serde_json::json!({
                                "failure_kind": kind,
                                "next_attempt_at": "2026-09-29T12:00:00Z",
                                "failures": 1,
                            })),
                        }))
                        .unwrap()
                    })
                    .into_iter()
                    .collect(),
            ),
            ingress_addresses: vec!["203.0.113.7".into()],
            lookups: Vec::new(),
            published: Vec::new(),
            ..DomainEvidence::default()
        }
    }

    fn certificate_host(name: &str) -> CertificateHost {
        serde_json::from_value(serde_json::json!(name)).unwrap()
    }

    #[test]
    fn a_certificate_whose_row_is_unread_reads_unobserved_not_absent() {
        let domain = custom("app.example.com");
        let unobserved = setting_up("Ployz can't see the Servers right now");
        let mut own = evidence(None);
        own.incomplete_certificates = vec![certificate_host("app.example.com")];
        assert_eq!(status(&domain, Deployed::Yes, &own), unobserved);
        let mut wildcard = evidence(None);
        wildcard.incomplete_certificates = vec![certificate_host("*.example.com")];
        assert_eq!(status(&domain, Deployed::Yes, &wildcard), unobserved);
        // Its own certificate serves it, whatever the wildcard's row says.
        let mut issued = evidence(Some(("available", None)));
        issued.incomplete_certificates = vec![certificate_host("*.example.com")];
        assert_eq!(
            status(&domain, Deployed::Yes, &issued).0,
            DomainStatus::Ready
        );
        // Its own unread row may hold the certificate that serves it, ahead of the wildcard.
        let mut shadowed = evidence(None);
        shadowed.certificates = Some(vec![
            serde_json::from_value(serde_json::json!({
                "hostname": "*.example.com",
                "status": "available",
                "backoff": null,
            }))
            .unwrap(),
        ]);
        shadowed.incomplete_certificates = vec![certificate_host("app.example.com")];
        assert_eq!(status(&domain, Deployed::Yes, &shadowed), unobserved);
        shadowed.incomplete_certificates.clear();
        assert_eq!(
            status(&domain, Deployed::Yes, &shadowed).0,
            DomainStatus::Ready
        );
        // Another hostname's unread row says nothing about this one.
        let mut other = evidence(None);
        other.incomplete_certificates = vec![certificate_host("shop.example.org")];
        assert_eq!(
            status(&domain, Deployed::Yes, &other),
            setting_up("Issuing certificate")
        );
    }

    #[test]
    fn without_a_cluster_domain_the_ingress_servers_say_whether_traffic_lands() {
        let domain = custom("app.example.com");
        let standalone = |servers: Option<u32>, addresses: &[&str]| {
            let mut evidence = evidence(Some(("available", None)));
            evidence.cluster_domain = None;
            evidence.ingress_servers = servers;
            evidence.ingress_addresses = addresses.iter().map(|&address| address.into()).collect();
            status(&domain, Deployed::Yes, &evidence)
        };
        assert_eq!(
            standalone(Some(0), &[]),
            attention("No Server receives traffic", Some(DomainAction::AddServer))
        );
        assert_eq!(
            standalone(Some(1), &[]),
            attention("No ingress Server has a public IP", None)
        );
        assert_eq!(standalone(Some(1), &["203.0.113.7"]).0, DomainStatus::Ready);
        // Unobserved Servers say nothing, as before.
        assert_eq!(standalone(None, &[]).0, DomainStatus::Ready);
        // Cloud's Cluster Domain status speaks for the Servers when there is one.
        let mut cloud = evidence(Some(("available", None)));
        cloud.ingress_servers = Some(0);
        assert_eq!(
            status(&domain, Deployed::Yes, &cloud).0,
            DomainStatus::Ready
        );
    }

    #[test]
    fn a_dns_refusal_needs_attention_until_a_fresh_lookup_points_here() {
        let domain = custom("app.example.com");
        let mut evidence = evidence(Some(("failure", Some("does_not_resolve"))));
        let (seen, _, action) = status(&domain, Deployed::Yes, &evidence);
        assert_eq!(seen, DomainStatus::NeedsAttention);
        assert_eq!(
            action,
            Some(DomainAction::Dns {
                records: vec![DnsRecord {
                    kind: DnsRecordKind::Cname,
                    name: "app".into(),
                    value: "acme.ployz.app".into(),
                }]
            })
        );
        evidence.lookups.push(DnsLookup {
            hostname: host("app.example.com"),
            cname: Some("acme.ployz.app.".into()),
            addresses: vec!["203.0.113.7".into()],
        });
        let (seen, reason, action) = status(&domain, Deployed::Yes, &evidence);
        assert_eq!(seen, DomainStatus::SettingUp);
        assert_eq!(
            reason.as_deref(),
            Some("DNS points here now; the certificate is retried at 2026-09-29T12:00:00Z")
        );
        assert_eq!(action, None);
    }

    #[test]
    fn records_are_named_in_the_registrable_domains_zone() {
        let evidence = evidence(None);
        for (hostname, kind, name) in [
            ("example.com", DnsRecordKind::A, "@"),
            ("app.example.com", DnsRecordKind::Cname, "app"),
            ("example.co.uk", DnsRecordKind::A, "@"),
            ("app.example.co.uk", DnsRecordKind::Cname, "app"),
            ("api.eu.example.co.uk", DnsRecordKind::Cname, "api.eu"),
        ] {
            let first = records(&custom(hostname), &evidence)
                .first()
                .map(|record| (record.kind, record.name.clone()));
            assert_eq!(first, Some((kind, name.to_owned())), "{hostname}");
        }
    }

    #[test]
    fn a_fresh_lookup_elsewhere_needs_dns_even_while_issuing() {
        let domain = custom("example.com");
        let mut evidence = evidence(None);
        evidence.lookups.push(DnsLookup {
            hostname: host("example.com"),
            cname: None,
            addresses: vec!["198.51.100.1".into()],
        });
        let (seen, _, action) = status(&domain, Deployed::Yes, &evidence);
        assert_eq!(seen, DomainStatus::NeedsAttention);
        let Some(DomainAction::Dns { records }) = action else {
            panic!("expected DNS records");
        };
        assert_eq!(
            records.first().map(|record| record.kind),
            Some(DnsRecordKind::A)
        );
        assert_eq!(
            records.first().map(|record| record.name.as_str()),
            Some("@")
        );
    }

    #[test]
    fn a_domain_the_tunnel_serves_is_ready_via_tunnel_whatever_dns_and_port_80_say() {
        let domain = custom("app.example.com");
        let mut evidence = evidence(None);
        evidence.certificates = Some(vec![
            serde_json::from_value(serde_json::json!({
                "hostname": "app.example.com",
                "status": "failure",
                "last_error": ployz_core::CertificateHold::TunnelServes.sentence(),
                "backoff": null,
            }))
            .unwrap(),
        ]);
        evidence.cluster_domain = Some(ClusterDomain {
            name: host("acme.ployz.app"),
            status: ClusterDomainStatus::Port80 {
                addresses: vec!["203.0.113.7".into()],
            },
        });
        evidence.lookups.push(DnsLookup {
            hostname: host("app.example.com"),
            cname: None,
            addresses: vec!["104.16.0.1".into()],
        });
        let ready_via_tunnel = (DomainStatus::Ready, Some("via tunnel".into()), None);
        assert_eq!(status(&domain, Deployed::Yes, &evidence), ready_via_tunnel);
        // Back on the Public Door, a certificate it still holds serves it, whatever reason lingers.
        let mut public = evidence.clone();
        public.cluster_domain = None;
        public.lookups.clear();
        if let Some(certificate) = public.certificates.as_mut().and_then(|all| all.first_mut()) {
            certificate.status = CertificateAvailability::Available;
        }
        assert_eq!(
            status(&domain, Deployed::Yes, &public),
            (DomainStatus::Ready, None, None)
        );
        assert_eq!(
            status(&domain, Deployed::No, &evidence),
            (
                DomainStatus::SettingUp,
                Some("Live after your next deploy".into()),
                Some(DomainAction::Deploy)
            )
        );
    }

    #[test]
    fn only_a_failed_certificate_with_the_exact_tunnel_sentence_is_ready_via_tunnel() {
        const SENTENCE: &str =
            "Cloudflare serves the certificate while every Server uses the Tunnel Door";
        let domain = custom("app.example.com");
        let via_tunnel = (DomainStatus::Ready, Some("via tunnel".to_owned()), None);
        let read =
            |availability: &str, last_error: serde_json::Value, backoff: serde_json::Value| {
                let mut evidence = evidence(None);
                evidence.certificates = Some(vec![
                    serde_json::from_value(serde_json::json!({
                        "hostname": "app.example.com",
                        "status": availability,
                        "last_error": last_error,
                        "backoff": backoff,
                    }))
                    .unwrap(),
                ]);
                status(&domain, Deployed::Yes, &evidence)
            };
        let clock = serde_json::json!({
            "failure_kind": "authority",
            "next_attempt_at": "2026-09-29T12:00:00Z",
            "failures": 2,
        });
        let null = serde_json::Value::Null;
        // A row an older daemon wrote can carry a clock beside the sentence.
        for backoff in [null.clone(), clock] {
            assert_eq!(read("failure", SENTENCE.into(), backoff), via_tunnel);
        }
        // A certificate still held serves, so the sentence it lingers with names no hold.
        assert_eq!(
            read("available", SENTENCE.into(), null.clone()),
            (DomainStatus::Ready, None, None)
        );
        for availability in ["pending", "unknown", "renewing"] {
            assert_ne!(
                read(availability, SENTENCE.into(), null.clone()),
                via_tunnel
            );
        }
        let near_misses = [
            serde_json::Value::Null,
            "".into(),
            SENTENCE.to_lowercase().into(),
            format!("{SENTENCE} ").into(),
            format!("{SENTENCE}.").into(),
            format!("{SENTENCE}; stored HTTP-01 challenge is invalid").into(),
            "stored HTTP-01 challenge is invalid".into(),
            "Cloudflare serves the certificate".into(),
        ];
        for last_error in near_misses {
            assert_ne!(
                read("failure", last_error.clone(), null.clone()),
                via_tunnel,
                "{last_error}"
            );
        }
    }

    #[test]
    fn statuses_follow_deploys_certificates_and_the_cluster_domain() {
        let domain = custom("app.example.com");
        let ready = evidence(Some(("available", None)));
        assert_eq!(
            status(&domain, Deployed::No, &ready),
            (
                DomainStatus::SettingUp,
                Some("Live after your next deploy".into()),
                Some(DomainAction::Deploy)
            )
        );
        assert_eq!(
            status(&domain, Deployed::Deploying, &ready).0,
            DomainStatus::SettingUp
        );
        assert_eq!(
            status(&domain, Deployed::Yes, &ready).0,
            DomainStatus::Ready
        );
        let pending = evidence(Some(("pending", None)));
        assert_eq!(
            status(&domain, Deployed::Yes, &pending).0,
            DomainStatus::SettingUp
        );
        let authority = evidence(Some(("failure", Some("authority"))));
        assert_eq!(
            status(&domain, Deployed::Yes, &authority).0,
            DomainStatus::SettingUp
        );
        let unreachable = evidence(Some(("failure", Some("unreachable"))));
        assert_eq!(
            status(&domain, Deployed::Yes, &unreachable),
            (
                DomainStatus::NeedsAttention,
                Some(
                    "Port 80 is closed. Open port 80 in the Server's firewall (for example ufw allow 80/tcp)"
                        .into()
                ),
                None
            )
        );
        let mut offline = ready.clone();
        offline.cluster_domain = offline.cluster_domain.map(|cluster| ClusterDomain {
            status: ClusterDomainStatus::NoServers,
            ..cluster
        });
        assert_eq!(
            status(&domain, Deployed::Yes, &offline),
            (
                DomainStatus::NeedsAttention,
                Some("No Server receives traffic".into()),
                Some(DomainAction::AddServer)
            )
        );
        for (port_80, reason) in [
            (
                ClusterDomainStatus::Port80 {
                    addresses: vec!["203.0.113.7".into()],
                },
                "Port 80 is closed on 203.0.113.7. Open port 80 in the Server's firewall (for example ufw allow 80/tcp)",
            ),
            (
                ClusterDomainStatus::Port80Taken {
                    addresses: vec!["203.0.113.7".into(), "2001:db8::1".into()],
                },
                "Something else answers on port 80 of 203.0.113.7, 2001:db8::1",
            ),
        ] {
            let mut blocked = ready.clone();
            blocked.cluster_domain = blocked.cluster_domain.map(|cluster| ClusterDomain {
                status: port_80,
                ..cluster
            });
            assert_eq!(
                status(&domain, Deployed::Yes, &blocked),
                (DomainStatus::NeedsAttention, Some(reason.into()), None)
            );
        }
        let mut down = ready;
        down.cluster_domain = down.cluster_domain.map(|cluster| ClusterDomain {
            status: ClusterDomainStatus::IngressDown {
                servers: vec!["web-1".into()],
            },
            ..cluster
        });
        assert_eq!(
            status(&domain, Deployed::Yes, &down),
            (
                DomainStatus::NeedsAttention,
                Some("Ingress isn't running on web-1. Deploy to bring it back.".into()),
                Some(DomainAction::Deploy)
            )
        );
    }

    #[test]
    fn dns_sent_elsewhere_shows_before_a_closed_port_80_with_its_records() {
        let domain = custom("app.example.com");
        let records = Some(DomainAction::Dns {
            records: vec![DnsRecord {
                kind: DnsRecordKind::Cname,
                name: "app".into(),
                value: "acme.ployz.app".into(),
            }],
        });
        let closed = |certificate| {
            let mut evidence = evidence(certificate);
            evidence.cluster_domain = evidence.cluster_domain.map(|cluster| ClusterDomain {
                status: ClusterDomainStatus::Port80 {
                    addresses: vec!["203.0.113.7".into()],
                },
                ..cluster
            });
            evidence
        };
        let mut looked_up = closed(None);
        looked_up.lookups.push(DnsLookup {
            hostname: host("app.example.com"),
            cname: Some("redirect.example.net.".into()),
            addresses: vec!["202.58.206.59".into()],
        });
        assert_eq!(
            status(&domain, Deployed::Yes, &looked_up),
            (
                DomainStatus::NeedsAttention,
                Some("DNS points to another server".into()),
                records.clone()
            )
        );
        let refused = closed(Some(("failure", Some("reaches_elsewhere"))));
        assert_eq!(
            status(&domain, Deployed::Yes, &refused),
            (
                DomainStatus::NeedsAttention,
                Some("DNS points to another server".into()),
                records
            )
        );
        let pending = closed(Some(("pending", None)));
        assert_eq!(
            status(&domain, Deployed::Yes, &pending).1.as_deref(),
            Some(
                "Port 80 is closed on 203.0.113.7. Open port 80 in the Server's firewall (for example ufw allow 80/tcp)"
            )
        );
    }

    fn behind_a_tunnel(reached: &[(&str, TunnelAnswer)]) -> DomainEvidence {
        let mut evidence = evidence(None);
        evidence.cluster_domain = Some(ClusterDomain {
            name: host("acme-apps.com"),
            status: ClusterDomainStatus::Ready,
        });
        evidence.ingress_addresses.clear();
        evidence.tunnel = Some(TunnelEvidence {
            target: host("0a1b2c.cfargotunnel.com"),
            reached: reached
                .iter()
                .map(|&(name, answer)| TunnelReach {
                    hostname: host(name),
                    answer,
                })
                .collect(),
        });
        evidence
    }

    fn tunnel_cname(name: &str) -> Vec<DnsRecord> {
        vec![DnsRecord {
            kind: DnsRecordKind::Cname,
            name: name.into(),
            value: "0a1b2c.cfargotunnel.com".into(),
        }]
    }

    fn records(domain: &Domain, evidence: &DomainEvidence) -> Vec<DnsRecord> {
        let DomainName::Custom { hostname } = &domain.name else {
            panic!("expected a custom domain");
        };
        dns_records(hostname, evidence)
    }

    #[test]
    fn behind_a_tunnel_a_name_one_level_under_the_zone_is_judged_by_what_answers_through_it() {
        // The zone's wildcard covers it, unless a record of its own sends it elsewhere: only a
        // fetch through it tells.
        let domain = custom("shop.acme-apps.com");
        let unlooked = behind_a_tunnel(&[]);
        assert_eq!(
            status(&domain, Deployed::Yes, &unlooked),
            setting_up("Checking DNS")
        );
        let reached = behind_a_tunnel(&[("shop.acme-apps.com", TunnelAnswer::Cluster)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &reached),
            (DomainStatus::Ready, Some("via tunnel".into()), None)
        );
        assert_eq!(records(&domain, &reached), tunnel_cname("shop"));
        let overridden = behind_a_tunnel(&[("shop.acme-apps.com", TunnelAnswer::Elsewhere)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &overridden),
            attention(
                "Not reaching your tunnel",
                Some(DomainAction::Dns {
                    records: tunnel_cname("shop")
                })
            )
        );
        // A suffix that only looks like the zone is another domain.
        let lookalike = custom("shopacme-apps.com");
        assert_eq!(
            status(&lookalike, Deployed::Yes, &unlooked).0,
            DomainStatus::SettingUp
        );
    }

    #[test]
    fn behind_a_tunnel_a_name_two_levels_under_the_zone_warns_about_the_certificate() {
        let domain = custom("a.shop.acme-apps.com");
        let evidence = behind_a_tunnel(&[]);
        assert_eq!(
            status(&domain, Deployed::Yes, &evidence),
            attention(
                "The free certificate covers one level under acme-apps.com",
                None
            )
        );
        assert_eq!(records(&domain, &evidence), Vec::new());
    }

    #[test]
    fn behind_a_tunnel_a_name_elsewhere_is_ready_once_the_tunnel_answers_through_it() {
        let domain = custom("shop.example.org");
        let cname = tunnel_cname("shop");
        let reached = behind_a_tunnel(&[("shop.example.org", TunnelAnswer::Cluster)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &reached),
            (DomainStatus::Ready, Some("via tunnel".into()), None)
        );
        assert_eq!(records(&domain, &reached), cname);
        let missed = behind_a_tunnel(&[("shop.example.org", TunnelAnswer::Elsewhere)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &missed),
            attention(
                "Not reaching your tunnel",
                Some(DomainAction::Dns {
                    records: cname.clone()
                })
            )
        );
        // A fetch that found nobody listening is a finished check, not one still to come.
        let refused = behind_a_tunnel(&[("shop.example.org", TunnelAnswer::Unanswered)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &refused),
            attention(
                "No answer over HTTPS",
                Some(DomainAction::Dns { records: cname })
            )
        );
        // A name nobody fetched through says nothing either way, and a Server's address never matters.
        let unseen = behind_a_tunnel(&[("other.example.org", TunnelAnswer::Cluster)]);
        assert_eq!(
            status(&domain, Deployed::Yes, &unseen),
            setting_up("Checking DNS")
        );
        // The zone's own name has no wildcard record, so it needs one like any other name.
        let apex = custom("acme-apps.com");
        assert_eq!(
            records(&apex, &unseen)
                .first()
                .map(|record| record.name.as_str()),
            Some("@")
        );
        assert_eq!(
            status(&apex, Deployed::Yes, &unseen),
            setting_up("Checking DNS")
        );
        // Not deployed yet reads as before.
        assert_eq!(
            status(&domain, Deployed::No, &missed).1.as_deref(),
            Some("Live after your next deploy")
        );
    }

    #[test]
    fn free_prefixes_count_up_and_stay_labels() {
        assert_eq!(free_prefix("web", &[]), "web");
        assert_eq!(free_prefix("web", &["web", "web-2"]), "web-3");
        let long = "a".repeat(63);
        let next = free_prefix(&long, &[long.as_str()]);
        assert_eq!(next.len(), 63);
        assert!(next.ends_with("-2"));
    }
}
