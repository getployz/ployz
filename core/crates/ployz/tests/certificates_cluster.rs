use ployz::connect::Call;
use std::{
    net::IpAddr,
    process::{self, Command},
    time::Duration,
};

use crate::support::containers;

use ployz_core::{
    CertificateHost, CertificateMaterialChange, ContainerKind, Machine, MachineUpdate, Namespace,
    PublicIpUpdate, PublishCertificateMaterialRequest, ResolvedServiceSpec, ServiceId, op,
};
use ployz_testkit::{Cluster, ClusterPlan, fake_acme::FakeCa, hold_for, poll_until};

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn custom_https_hostname_obtains_a_certificate_from_a_fake_ca() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme", 1)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);
    point_hostname(&cluster, [0], "app.example.com", &[ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;

    let http_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(http_id, "plain", "plain.example.com", 80, "http"),
    )
    .await;
    wait_running(&mut client, &http_id, 1).await;
    wait_config(&cluster, 0, |config| {
        config.contains("\"plain.example.com\"")
    })
    .await;
    hold_orders(&ca, Duration::from_secs(2), &[]).await;

    point_dns(&cluster, "app.example.com", ip);
    let custom_id = ServiceId::random();
    let custom = create_and_start(
        &mut client,
        &first,
        service(custom_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &custom_id, 1).await;
    wait_config(&cluster, 0, |config| pins_tls(config, "app.example.com")).await;
    assert_eq!(ca.ordered(), vec!["app.example.com".to_owned()]);
    wait_https(&cluster, 0, "app.example.com").await;

    // A stopped Container keeps its site (answering 503 NOT_RUNNING); removal drops the route.
    // The certificate stays pinned, so HTTPS still completes the handshake and answers 404
    // NOT_DEPLOYED like HTTP, until the material is gone.
    containers::remove_routed(&client, first.id, custom)
        .await
        .unwrap();
    poll_until(
        Duration::from_secs(90),
        "HTTPS answers NOT_DEPLOYED",
        async || {
            let answer = https_error(&cluster, 0, "app.example.com");
            if answer == "404 NOT_DEPLOYED" {
                Ok(())
            } else {
                Err(answer)
            }
        },
    )
    .await
    .unwrap();

    // Clearing operator material after the route is gone must not restart issuance.
    let (certificate, private_key) = past_renewal_material("app.example.com");
    publish_material(&mut client, "app.example.com", &certificate, &private_key)
        .await
        .unwrap();
    clear_material(&mut client, "app.example.com").await;
    wait_config(&cluster, 0, |config| !pins_tls(config, "app.example.com")).await;
    let tick_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(tick_id, "tick", "tick.example.com", 80, "http"),
    )
    .await;
    wait_running(&mut client, &tick_id, 1).await;
    hold_orders(&ca, Duration::from_secs(2), &["app.example.com"]).await;
    assert!(!pins_tls(
        &cluster.ingress_proxy_config(0).unwrap(),
        "app.example.com"
    ));
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn several_machines_order_once_and_every_machine_answers() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-multi", 2)).unwrap();
    let [first, second] = cluster.initialize_two().await.unwrap();
    let first_ip = cluster.endpoint(0).unwrap().0.ip();
    let second_ip = cluster.endpoint(1).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, first_ip).await;
    publish_public_ip(&cluster, 0, &second, second_ip).await;
    let other = if first.id < second.id { 1 } else { 0 };
    ca.set_validation(validation_host(cluster.endpoint(other).unwrap().0.ip()), 80);
    point_hostname(&cluster, [0, 1], "app.example.com", &[first_ip, second_ip]);
    point_hostname(&cluster, [0, 1], "web.example.com", &[first_ip, second_ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 2).await;

    let app_id = ServiceId::random();
    let web_id = ServiceId::random();
    let broken_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    create_and_start(
        &mut client,
        &first,
        service(web_id, "www", "web.example.com", 443, "https"),
    )
    .await;
    create_and_start(
        &mut client,
        &first,
        service(broken_id, "bad", "broken.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_running(&mut client, &web_id, 1).await;
    wait_running(&mut client, &broken_id, 1).await;

    wait_config(&cluster, 0, |config| {
        pins_tls(config, "app.example.com") && pins_tls(config, "web.example.com")
    })
    .await;
    wait_config(&cluster, 1, |config| {
        pins_tls(config, "app.example.com") && pins_tls(config, "web.example.com")
    })
    .await;

    let ordered = ca.ordered();
    assert_eq!(count_orders(&ordered, "app.example.com"), 1, "{ordered:?}");
    assert_eq!(count_orders(&ordered, "web.example.com"), 1, "{ordered:?}");
    assert!(
        count_orders(&ordered, "broken.example.com") <= 1,
        "{ordered:?}"
    );
    wait_https(&cluster, 0, "app.example.com").await;
    wait_https(&cluster, 1, "app.example.com").await;
    wait_https(&cluster, 0, "web.example.com").await;
    wait_https(&cluster, 1, "web.example.com").await;
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn down_machine_does_not_block_ordering() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-down", 2)).unwrap();
    let [first, second] = cluster.initialize_two().await.unwrap();
    let (living_index, living, down_index) = if first.id < second.id {
        (1, &second, 0)
    } else {
        (0, &first, 1)
    };
    let direct = cluster.api_address(living_index).unwrap();
    let mut client = connect(&direct).await;
    // Turning ingress on refuses while a Server that still reads up can't list its
    // Containers, so the Ingress Proxy starts on both before the other Server stops.
    cli(&direct, &ingress_role(living));
    wait_service(&mut client, "ingress", 2).await;
    cluster.stop(down_index).unwrap();
    let living_ip = cluster.endpoint(living_index).unwrap().0.ip();
    publish_public_ip(&cluster, living_index, living, living_ip).await;
    ca.set_validation(validation_host(living_ip), 80);
    point_hostname(&cluster, [living_index], "app.example.com", &[living_ip]);

    let app_id = ServiceId::random();
    create_and_start(
        &mut client,
        living,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_config(&cluster, living_index, |config| {
        pins_tls(config, "app.example.com")
    })
    .await;
    assert_eq!(ca.ordered(), vec!["app.example.com".to_owned()]);
    wait_https(&cluster, living_index, "app.example.com").await;
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn machines_holding_the_same_certificate_renew_once() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    ca.set_certificate_lifetime(Duration::from_secs(180));
    let cluster = Cluster::create(plan(&ca, "l3-acme-renew-multi", 2)).unwrap();
    let [first, second] = cluster.initialize_two().await.unwrap();
    let first_ip = cluster.endpoint(0).unwrap().0.ip();
    let second_ip = cluster.endpoint(1).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, first_ip).await;
    publish_public_ip(&cluster, 0, &second, second_ip).await;
    let other = if first.id < second.id { 1 } else { 0 };
    ca.set_validation(validation_host(cluster.endpoint(other).unwrap().0.ip()), 80);
    point_hostname(&cluster, [0, 1], "app.example.com", &[first_ip, second_ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 2).await;
    let app_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_config(&cluster, 0, |config| pins_tls(config, "app.example.com")).await;
    wait_config(&cluster, 1, |config| pins_tls(config, "app.example.com")).await;
    assert_eq!(count_orders(&ca.ordered(), "app.example.com"), 1);
    wait_https(&cluster, 0, "app.example.com").await;
    let issued = served_certificate(&cluster, "app.example.com").unwrap();

    poll_until(Duration::from_secs(180), "a renewal order", async || {
        count_orders(&ca.ordered(), "app.example.com") >= 2
    })
    .await
    .unwrap();
    poll_until(
        Duration::from_secs(60),
        "the proxy serves the renewed certificate",
        async || served_certificate(&cluster, "app.example.com").is_some_and(|cert| cert != issued),
    )
    .await
    .unwrap();
    wait_https(&cluster, 0, "app.example.com").await;
    wait_https(&cluster, 1, "app.example.com").await;
    hold_for(
        Duration::from_secs(35),
        "no order past the renewal",
        async || {
            let ordered = ca.ordered();
            if count_orders(&ordered, "app.example.com") == 2 {
                Ok(())
            } else {
                Err(format!("{ordered:?}"))
            }
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn failed_renewal_keeps_serving_the_existing_certificate() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    // Renewal starts at two thirds of the lifetime, leaving 40s to watch it fail.
    ca.set_certificate_lifetime(Duration::from_secs(120));
    let cluster = Cluster::create(plan(&ca, "l3-acme-renew-fail", 1)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);
    point_hostname(&cluster, [0], "app.example.com", &[ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;
    let app_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_config(&cluster, 0, |config| pins_tls(config, "app.example.com")).await;
    wait_https(&cluster, 0, "app.example.com").await;
    let issued = served_certificate(&cluster, "app.example.com").unwrap();
    ca.set_validation("127.0.0.1", 1);

    poll_until(
        Duration::from_secs(100),
        "a failing renewal order",
        async || ca.ordered().len() >= 2,
    )
    .await
    .unwrap();
    hold_for(
        Duration::from_secs(5),
        "the existing certificate stays",
        async || {
            let current = served_certificate(&cluster, "app.example.com");
            if current.as_ref() == Some(&issued) {
                Ok(())
            } else {
                Err(format!("{current:?}"))
            }
        },
    )
    .await
    .unwrap();
    wait_https(&cluster, 0, "app.example.com").await;

    ca.set_validation(validation_host(ip), 80);
    poll_until(
        Duration::from_secs(180),
        "the proxy serves the renewed certificate",
        async || served_certificate(&cluster, "app.example.com").is_some_and(|cert| cert != issued),
    )
    .await
    .unwrap();
    wait_https(&cluster, 0, "app.example.com").await;
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn joining_machine_serves_existing_certificate() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-join", 2)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);
    point_hostname(&cluster, [0], "app.example.com", &[ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;
    let app_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_config(&cluster, 0, |config| pins_tls(config, "app.example.com")).await;
    assert_eq!(ca.ordered(), vec!["app.example.com".to_owned()]);

    let second = cluster.add_machine(0, 1, "machine-2").await.unwrap();
    cli(&direct, &ingress_role(&second));
    wait_config(&cluster, 1, |config| pins_tls(config, "app.example.com")).await;
    wait_https(&cluster, 1, "app.example.com").await;
    assert_eq!(ca.ordered(), vec!["app.example.com".to_owned()]);
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn published_material_is_served_never_renewed_and_clear_returns_it_to_acme() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-published", 1)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);
    point_hostname(&cluster, [0], "app.example.com", &[ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;

    // Past two thirds of its lifetime: ACME-issued material this old renews at once.
    let (certificate, private_key) = past_renewal_material("app.example.com");
    publish_material(&mut client, "app.example.com", &certificate, &private_key)
        .await
        .unwrap();
    let app_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_https(&cluster, 0, "app.example.com").await;
    let published = served_certificate(&cluster, "app.example.com").unwrap();
    assert!(certificate.contains(&published));
    hold_orders(&ca, Duration::from_secs(5), &[]).await;

    clear_material(&mut client, "app.example.com").await;
    poll_until(
        Duration::from_secs(90),
        "the proxy switches to ACME",
        async || {
            served_certificate(&cluster, "app.example.com").is_some_and(|cert| cert != published)
        },
    )
    .await
    .unwrap();
    assert_eq!(ca.ordered(), vec!["app.example.com".to_owned()]);
    wait_https(&cluster, 0, "app.example.com").await;
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn published_wildcard_covers_hostnames_so_acme_orders_nothing() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-wildcard", 1)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);
    point_hostname(&cluster, [0], "app.example.com", &[ip]);
    point_hostname(&cluster, [0], "web.example.com", &[ip]);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;

    let (certificate, private_key) = past_renewal_material("*.example.com");
    let refused = publish_material(&mut client, "*.other.test", &certificate, &private_key)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("does not cover"), "{refused}");
    publish_material(&mut client, "*.example.com", &certificate, &private_key)
        .await
        .unwrap();

    let app_id = ServiceId::random();
    let web_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(app_id, "api", "app.example.com", 443, "https"),
    )
    .await;
    create_and_start(
        &mut client,
        &first,
        service(web_id, "www", "web.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &app_id, 1).await;
    wait_running(&mut client, &web_id, 1).await;
    wait_config(&cluster, 0, |config| {
        pins_tls(config, "app.example.com") && pins_tls(config, "web.example.com")
    })
    .await;
    wait_https(&cluster, 0, "app.example.com").await;
    wait_https(&cluster, 0, "web.example.com").await;
    hold_orders(&ca, Duration::from_secs(5), &[]).await;
    for hostname in ["app.example.com", "web.example.com"] {
        let leaf = served_certificate(&cluster, hostname).unwrap();
        assert!(
            certificate.contains(&leaf),
            "{hostname} must serve the published wildcard"
        );
    }

    clear_material(&mut client, "*.example.com").await;
    poll_until(
        Duration::from_secs(90),
        "one order per hostname",
        async || {
            let ordered = ca.ordered();
            count_orders(&ordered, "app.example.com") == 1
                && count_orders(&ordered, "web.example.com") == 1
        },
    )
    .await
    .unwrap();
}

pub(super) async fn publish_material(
    client: &mut ployz::connect::Client,
    hostname: &str,
    certificate: &str,
    private_key: &str,
) -> Result<(), ployz::connect::ConnectError> {
    client
        .call::<op::PublishCertificateMaterial>(
            PublishCertificateMaterialRequest {
                hostname: CertificateHost::parse(hostname).unwrap(),
                change: CertificateMaterialChange::Set {
                    certificate_chain_pem: certificate.to_owned(),
                    private_key_pem: private_key.to_owned(),
                },
            },
            Call::converging(),
        )
        .await
        .map(|_| ())
}

async fn clear_material(client: &mut ployz::connect::Client, hostname: &str) {
    client
        .call::<op::PublishCertificateMaterial>(
            PublishCertificateMaterialRequest {
                hostname: CertificateHost::parse(hostname).unwrap(),
                change: CertificateMaterialChange::Clear,
            },
            Call::converging(),
        )
        .await
        .unwrap();
}

fn past_renewal_material(hostname: &str) -> (String, String) {
    let now = std::time::SystemTime::now();
    ployz_testkit::fake_acme::self_signed_material(
        hostname,
        now - Duration::from_secs(10 * 24 * 60 * 60),
        now + Duration::from_secs(24 * 60 * 60),
    )
}

fn plan(ca: &FakeCa, name: &str, machines: usize) -> ClusterPlan {
    ca.set_advertised_host("host.docker.internal");
    let mut plan = ClusterPlan::new(&format!("{name}-{}", process::id()), machines).unwrap();
    for machine in &mut plan.machines {
        machine
            .environment
            .insert("PLOYZ_ACME_DIRECTORY".into(), ca.directory_url());
    }
    plan
}

fn point_hostname(
    cluster: &Cluster,
    indices: impl IntoIterator<Item = usize>,
    hostname: &str,
    ips: &[IpAddr],
) {
    for index in indices {
        for ip in ips {
            cluster
                .machine_shell(
                    index,
                    &format!(
                        "grep -qxF '{ip} {hostname}' /etc/hosts || echo '{ip} {hostname}' >> /etc/hosts"
                    ),
                )
                .unwrap();
        }
    }
}

fn count_orders(ordered: &[String], hostname: &str) -> usize {
    ordered
        .iter()
        .filter(|name| name.as_str() == hostname)
        .count()
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn hostname_resolving_elsewhere_is_refused_then_issues_when_dns_points_here() {
    let ca = FakeCa::bind("0.0.0.0:0").await.unwrap();
    let cluster = Cluster::create(plan(&ca, "l3-acme-refuse", 1)).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    wait_machine_count(&cluster, 0, 1).await;
    let ip = cluster.endpoint(0).unwrap().0.ip();
    publish_public_ip(&cluster, 0, &first, ip).await;
    ca.set_validation(validation_host(ip), 80);

    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;

    point_dns(
        &cluster,
        "outside.example.com",
        "198.51.100.10".parse().unwrap(),
    );
    cluster
        .machine_shell(
            0,
            "iptables -I OUTPUT -d 198.51.100.10 -p tcp --dport 80 -j REJECT",
        )
        .unwrap();
    let outside_id = ServiceId::random();
    create_and_start(
        &mut client,
        &first,
        service(outside_id, "api", "outside.example.com", 443, "https"),
    )
    .await;
    wait_running(&mut client, &outside_id, 1).await;
    // A quiet CA only proves refusal once the verifier has tried the wrong address.
    let probes = r#"iptables -nvxL OUTPUT | awk '$3 == "REJECT" && $9 == "198.51.100.10" && $1 > 0 {print $1}'"#;
    poll_until(
        Duration::from_secs(90),
        "a port 80 probe to the wrong address",
        async || !cluster.machine_shell(0, probes).unwrap().trim().is_empty(),
    )
    .await
    .unwrap();
    wait_config(&cluster, 0, |config| {
        config.contains("\"outside.example.com\"") && !pins_tls(config, "outside.example.com")
    })
    .await;
    hold_orders(&ca, Duration::from_secs(2), &[]).await;
    point_dns(&cluster, "outside.example.com", ip);
    wait_config(&cluster, 0, |config| {
        pins_tls(config, "outside.example.com")
    })
    .await;
    assert_eq!(ca.ordered(), vec!["outside.example.com".to_owned()]);
    wait_https(&cluster, 0, "outside.example.com").await;
}

async fn publish_public_ip(cluster: &Cluster, entry: usize, machine: &Machine, ip: IpAddr) {
    cluster
        .update_machine(
            entry,
            machine.id.as_str(),
            MachineUpdate {
                public_ip: PublicIpUpdate::Set(ip),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

fn point_dns(cluster: &Cluster, hostname: &str, ip: IpAddr) {
    // Docker bind-mounts /etc/hosts, so `sed -i`'s rename fails; rewrite in place.
    let script = format!(
        "if grep -q ' {hostname}$' /etc/hosts; then sed 's/^.* {hostname}$/{ip} {hostname}/' /etc/hosts > /tmp/hosts && cat /tmp/hosts > /etc/hosts; else echo '{ip} {hostname}' >> /etc/hosts; fi"
    );
    cluster.machine_shell(0, &script).unwrap();
}

fn validation_host(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}

fn service(
    service_id: ServiceId,
    name: &str,
    hostname: &str,
    load_balancer_port: u16,
    http_protocol: &str,
) -> ResolvedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "service_id": service_id,
        "name": name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sh", "-c", "nc -lk -p 8080 -e sh -c 'while read -r l && [ ${#l} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nContent-Length: 3\\r\\n\\r\\nok\\n\"'"],
            "pull_policy": "missing"
        },
        "ports": [{
            "mode": "ingress",
            "hostname": hostname,
            "load_balancer_port": load_balancer_port,
            "container_port": 8080,
            "http_protocol": http_protocol
        }]
    }))
    .unwrap()
}

async fn connect(direct: &str) -> ployz::connect::Client {
    ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(direct),
        None,
    )
    .await
    .unwrap()
}

/// Give `server` the ingress role; the Ingress Proxy follows it with the images its daemon pins.
fn ingress_role(server: &Machine) -> [&str; 4] {
    [
        "server",
        "set",
        server.id.as_str(),
        "--accepts-ingress=true",
    ]
}

fn cli(direct: &str, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .args([
            "--connect",
            direct,
            "--ployz-config",
            "/missing-ployz-test-config",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ployz {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn create_and_start(
    client: &mut ployz::connect::Client,
    machine: &Machine,
    spec: ResolvedServiceSpec,
) -> ployz_core::ContainerId {
    containers::run_routed(
        client,
        machine.id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        spec,
    )
    .await
    .unwrap()
}

async fn wait_machine_count(cluster: &Cluster, index: usize, count: usize) {
    poll_until(Duration::from_secs(60), "Machine count", async || {
        cluster
            .machines(index)
            .await
            .is_ok_and(|machines| machines.len() == count)
    })
    .await
    .unwrap();
}

async fn wait_service(client: &mut ployz::connect::Client, name: &str, count: usize) -> ServiceId {
    poll_until(
        Duration::from_secs(60),
        "Service lists its Containers",
        async || {
            let live = client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                .unwrap();
            live.services()
                .into_iter()
                .find(|service| {
                    service.containers.first().is_some_and(|container| {
                        container.as_observation().resolved_spec.name.as_str() == name
                    }) && service.containers.len() == count
                })
                .map(|service| service.service_id)
        },
    )
    .await
    .unwrap()
}

async fn wait_running(client: &mut ployz::connect::Client, service_id: &ServiceId, count: usize) {
    poll_until(
        Duration::from_secs(60),
        "Service becomes ready",
        async || {
            let live = client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                .unwrap();
            live.services()
                .into_iter()
                .find(|service| service.service_id == *service_id)
                .is_some_and(|service| {
                    service
                        .containers
                        .iter()
                        .filter(|container| {
                            matches!(
                                container.as_observation().runtime,
                                ployz_core::ContainerRuntimeObservation::Running {
                                    health: ployz_core::HealthObservation::Healthy
                                        | ployz_core::HealthObservation::NotConfigured
                                }
                            )
                        })
                        .count()
                        == count
                })
        },
    )
    .await
    .unwrap();
}

async fn wait_config(cluster: &Cluster, index: usize, expected: impl Fn(&str) -> bool) -> String {
    poll_until(
        Duration::from_secs(90),
        "Ingress Proxy configuration converges",
        async || match cluster.ingress_proxy_config(index) {
            Ok(config) if expected(&config) => Ok(config),
            Ok(config) => Err(config),
            Err(error) => Err(format!(
                "Ingress Proxy configuration was unavailable: {error}"
            )),
        },
    )
    .await
    .unwrap()
}

async fn wait_https(cluster: &Cluster, index: usize, hostname: &str) {
    poll_until(Duration::from_secs(60), "HTTPS answers ok", async || {
        let body = curl_https(cluster, index, hostname);
        if body.trim() == "ok" {
            Ok(())
        } else {
            Err(body)
        }
    })
    .await
    .unwrap();
}

/// Holds the CA's order log at `expected` for `window`: no order arrives that should not.
async fn hold_orders(ca: &FakeCa, window: Duration, expected: &[&str]) {
    hold_for(window, "ACME order log stays put", async || {
        let ordered = ca.ordered();
        if ordered == expected {
            Ok(())
        } else {
            Err(format!("{ordered:?}"))
        }
    })
    .await
    .unwrap();
}

fn served_certificate(cluster: &Cluster, hostname: &str) -> Option<String> {
    let response = curl_pinned(
        cluster,
        0,
        hostname,
        "-fsS -o /dev/null -w '%{http_code} %{certs}'",
    );
    let chain = response.strip_prefix("200 ")?;
    let (_, leaf) = chain.split_once("-----BEGIN CERTIFICATE-----")?;
    let (pem, _) = leaf.split_once("-----END CERTIFICATE-----")?;
    Some(pem.trim().to_owned())
}

fn curl_https(cluster: &Cluster, index: usize, hostname: &str) -> String {
    curl_pinned(cluster, index, hostname, "-fsS")
}

/// The status and `ployz-error` header HTTPS answers `hostname` with.
fn https_error(cluster: &Cluster, index: usize, hostname: &str) -> String {
    curl_pinned(
        cluster,
        index,
        hostname,
        "-sS -o /dev/null -w '%{http_code} %header{ployz-error}'",
    )
}

/// `curl` over HTTPS to `hostname` through Machine `index`'s Ingress Proxy, trusting the
/// certificate it pins.
fn curl_pinned(cluster: &Cluster, index: usize, hostname: &str, flags: &str) -> String {
    let Some(cert) = cluster
        .ingress_proxy_config(index)
        .ok()
        .and_then(|config| ployz_testkit::pinned_certificate(&config, hostname))
    else {
        return String::new();
    };
    let cert = cert.replacen("/config/caddy", "/var/lib/ployz/ingress/caddy", 1);
    cluster
        .machine_shell(
            index,
            &format!(
                r#"curl {flags} --cacert {cert} --resolve {hostname}:443:127.0.0.1 https://{hostname} || true"#
            ),
        )
        .unwrap_or_default()
}

fn pins_tls(config: &str, hostname: &str) -> bool {
    ployz_testkit::pinned_certificate(config, hostname).is_some()
}
