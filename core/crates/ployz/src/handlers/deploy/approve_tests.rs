use std::collections::BTreeMap;

use ployz_core::authority::{ApprovedChange, PayloadDigest};
use ployz_core::{Hint, Namespace, RequestedServiceSpec, ServiceName};
use ployz_store::CommitSha;
use serde_json::json;

use super::{
    Asks, Behind, Enforcing, Probe, Reader, Ruled, admit, asked_for, awaits_recovery,
    commit_prefix, consent, enforced, headless, on_push, outdated, pin_tags, pushes, reader,
    refused, removals_need_yes, signable, signs_unasked, unclaimed, unpinnable,
};
use crate::handlers::permissions::{Decision, Effect};
use crate::image::PinError;
use ployz_store::RuleChange;

const PINNED: &str =
    "nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn spec(image: &str) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": "web",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": image,
            "pull_policy": "missing",
            "privileged": true,
            "cap_add": ["NET_ADMIN"],
            "resources": {"devices": [{"machine_path": "/dev/fuse", "container_path": "/dev/fuse",
                                       "cgroup_permissions": "rwm"}]},
        },
        "ports": [{"mode": "host", "bind": {"kind": "all"}, "published_port": 8080,
                   "container_port": 80, "transport_protocol": "tcp"}],
        "volumes": [{"reference": "root", "source": {"kind": "bind", "machine_path": "/srv"}}],
        "mounts": [{"volume": "root", "target": "/srv"}],
        "pre_deploy": {"command": ["migrate", "--up"]},
    }))
    .unwrap()
}

fn approved(spec: &RequestedServiceSpec) -> ApprovedChange {
    change(spec, &BTreeMap::new())
}

fn change(spec: &RequestedServiceSpec, pins: &BTreeMap<ServiceName, String>) -> ApprovedChange {
    let [change] = ApprovedChange::of(
        std::slice::from_ref(spec),
        &Namespace::parse("app").unwrap(),
        (pins, &BTreeMap::new()),
        &ployz_core::authority::Mounts {
            namespace: &Namespace::parse("app").unwrap(),
            volumes: &BTreeMap::new(),
            minted: &BTreeMap::new(),
            now: ployz_core::authority::Timestamp::now(),
            against: None,
        },
    )
    .unwrap()
    .try_into()
    .unwrap();
    change
}

/// `spec`'s tag as this CLI pins it: the Servers run `PINNED`, the Saved State says `tag`.
fn pinned(tag: &str) -> ApprovedChange {
    let spec = spec(tag);
    change(
        &spec,
        &BTreeMap::from([(spec.name.clone(), PINNED.to_owned())]),
    )
}

#[test]
fn a_pinned_tag_prints_its_tag_and_the_digest_it_resolved_to() {
    assert_eq!(
        pinned("nginx:1.29-alpine").line(),
        "Approved web: nginx:1.29-alpine → @sha256:0123456789ab… (privileged, device \
         /dev/fuse:/dev/fuse, adds NET_ADMIN, host port 8080, binds /srv, hook migrate --up)"
    );
    let value = serde_json::to_value(pinned("nginx:1.29-alpine")).unwrap();
    assert_eq!(value.get("tag"), Some(&json!("nginx:1.29-alpine")));
    assert_eq!(value.get("image"), Some(&json!(PINNED)));
}

#[test]
fn the_approved_lines_name_the_whole_digest_what_the_host_gives_and_every_setting() {
    assert_eq!(
        approved(&spec(PINNED)).lines(),
        [
            "Approved web: nginx@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef \
             (privileged, device /dev/fuse:/dev/fuse, adds NET_ADMIN, host port 8080, binds /srv, \
             hook migrate --up)",
            r#"  pre-deploy ["migrate","--up"]"#,
            r#"  mounts [{"no_copy":false,"read_only":false,"target":"/srv","volume":"root"}]"#,
            r#"  ports [{"bind":{"kind":"all"},"container_port":80,"mode":"host","published_port":8080,"transport_protocol":"tcp"}]"#,
            r#"  volumes [{"reference":"root","source":{"create_machine_path":false,"kind":"bind","machine_path":"/srv"}}]"#,
            r#"  cap_add ["NET_ADMIN"]"#,
            r#"  privileged true"#,
            r#"  resources {"device_reservations":[],"devices":[{"cgroup_permissions":"rwm","container_path":"/dev/fuse","machine_path":"/dev/fuse"}],"ulimits":{}}"#,
        ]
    );
}

#[test]
fn json_carries_what_was_approved() {
    let spec = spec(PINNED);
    let value = serde_json::to_value(approved(&spec)).unwrap();
    let digest = PayloadDigest::of(&spec, &Namespace::parse("app").unwrap()).unwrap();
    assert_eq!(
        value,
        json!({
            "service": "web",
            "image": PINNED,
            "digest": digest.to_string(),
            "host": ["privileged", "device /dev/fuse:/dev/fuse", "adds NET_ADMIN", "host port 8080", "binds /srv",
                     "hook migrate --up"],
            "settings": approved(&spec).settings,
        })
    );
}

fn matches() -> clap::ArgMatches {
    crate::handlers::deploy::deploy_command(clap::Command::new("deploy"))
        .try_get_matches_from(["deploy"])
        .unwrap()
}

fn next_hints(error: &crate::handlers::Error) -> Vec<String> {
    error
        .hints()
        .iter()
        .filter_map(|hint| {
            if let Hint::Next(next) = hint {
                Some(next.clone())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn a_private_image_fails_before_admission_asking_for_a_digest() {
    let error = unpinnable(
        &matches(),
        &spec("ghcr.io/acme/web:1.4"),
        PinError::NeedsCredentials {
            registry: "ghcr.io".to_owned(),
            reference: "ghcr.io/acme/web:1.4".to_owned(),
        },
    );
    let rpc = error.report();
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::InvalidArgument);
    assert_eq!(
        rpc.message,
        "ghcr.io wants credentials to read web's image, so ployz can't pin it. Write its digest."
    );
    assert_eq!(
        next_hints(&error),
        ["ployz set 'web.image=ghcr.io/acme/web@sha256:…'"]
    );
}

#[test]
fn a_registry_that_cannot_be_asked_is_named_with_the_fix() {
    // Nothing listens on this port, so the lookup fails at once, as with no route out.
    let tagged = spec("127.0.0.1:1/acme/web:1.4");
    let error = pin_tags(&matches(), std::slice::from_ref(&tagged)).unwrap_err();
    let rpc = error.report();
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::Unavailable);
    assert_eq!(
        rpc.message,
        "Couldn't ask 127.0.0.1:1 for web's image digest."
    );
    assert!(!error.causes().is_empty());
    assert_eq!(
        next_hints(&error),
        ["ployz set 'web.image=127.0.0.1:1/acme/web@sha256:…'"]
    );
}

#[test]
fn an_image_written_by_digest_is_not_looked_up() {
    assert!(pin_tags(&matches(), &[spec(PINNED)]).unwrap().is_empty());
}

#[test]
fn a_built_service_is_refused_plainly_with_no_pin_hint() {
    let error = signable(Some(vec![spec("ployz-build/web:pending")])).unwrap_err();
    let rpc = error.report();
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::InvalidArgument);
    assert_eq!(
        rpc.message,
        "web builds from source, and servers that enforce device approval can't run a build \
         yet. Deploy it from an image pinned by digest."
    );
    assert!(next_hints(&error).is_empty(), "{:?}", error.hints());
}

/// An automatic deploy rule over web, built from main, ended or not.
fn rule_over_web(ended: bool) -> ployz_core::authority::AutoDeployRule {
    use ployz_core::authority::rule::{
        BuildPolicy, Builder, GithubSource, PolicyCache, PolicyMethod, RuleEvent, RuleSource,
        Runner,
    };
    use ployz_core::authority::{AutoDeployRule, RuleId, RuleService, SignerKey, Timestamp};
    AutoDeployRule {
        proposal: None,
        preview: None,
        cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
        rule: RuleId::from_bytes([0x11; 16]),
        generation: 1,
        namespace: Namespace::parse("app").unwrap(),
        machines: Vec::new(),
        source: RuleSource::Github(GithubSource {
            repository_id: 1,
            owner_id: 1,
            repository: "acme/web".to_owned(),
            branch: "main".to_owned(),
            workflow: ".github/workflows/ployz-build.yml".to_owned(),
            events: vec![RuleEvent::Push],
            builder: Builder::pinned(),
            runner: Runner::GithubHosted,
        }),
        services: vec![RuleService {
            name: ServiceName::parse("web").unwrap(),
            template: PayloadDigest::parse(&"ab".repeat(32)).unwrap(),
            policy: Some(BuildPolicy {
                method: PolicyMethod::Dockerfile {
                    path: "Dockerfile".to_owned(),
                },
                context: ".".to_owned(),
                target: None,
                args: BTreeMap::new(),
                secrets: Default::default(),
                platforms: ["linux/amd64".to_owned()].into(),
                cache: PolicyCache::Off,
            }),
            secrets: None,
            seeded: None,
            image_from: None,
        }],
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended,
        signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes([7; 32])),
    }
}

/// web's source as the review reads it: repository 1, on `branch`.
fn web_on(branch: &str) -> ployz_core::authority::rule_draft::RuleSourceView {
    serde_json::from_value(json!({
        "service": "web", "repository": "acme/web", "repository_id": 1, "branch": branch,
        "root_dir": ".", "build": {"buildMethod": "dockerfile"},
    }))
    .unwrap()
}

/// The kept rule over web, ended or not, with web built from main.
fn kept_over_web(ended: bool) -> Ruled {
    Ruled {
        kept: vec![rule_over_web(ended)],
        sources: vec![web_on("main")],
        ..Ruled::default()
    }
}

/// web built from source beside api, an image by digest.
fn web_and_api() -> Option<Vec<RequestedServiceSpec>> {
    let mut api = spec(PINNED);
    api.name = ServiceName::parse("api").unwrap();
    Some(vec![spec("ployz-build/web:pending"), api])
}

fn refusal(ruled: &Ruled) -> String {
    ruled.building(web_and_api()).unwrap_err().report().message
}

fn signed(ruled: &Ruled, target: Option<Vec<RequestedServiceSpec>>) -> Vec<String> {
    let signed = ruled.building(target).unwrap().unwrap();
    signed.iter().map(|spec| spec.name.to_string()).collect()
}

#[test]
fn a_built_service_the_kept_rule_approves_builds_under_it_and_only_the_rest_is_signed() {
    let signed = kept_over_web(false)
        .building(web_and_api())
        .unwrap()
        .unwrap();

    let names: Vec<&str> = signed.iter().map(|spec| spec.name.as_str()).collect();
    assert_eq!(names, ["api"]);
}

#[test]
fn a_built_service_no_rule_approves_as_it_stands_is_signed_as_its_source() {
    let changed = Ruled {
        changed: vec![ServiceName::parse("web").unwrap()],
        ..kept_over_web(false)
    };
    let moved = Ruled {
        sources: vec![web_on("release")],
        ..kept_over_web(false)
    };

    for ruled in [changed, moved, Ruled::default()] {
        assert_eq!(signed(&ruled, web_and_api()), ["web", "api"]);
    }
}

#[test]
fn a_drafted_rule_that_drops_a_built_service_signs_its_source_though_the_kept_rule_covers_it() {
    let mut rule = rule_over_web(false);
    rule.services.clear();
    let summary = ployz_core::authority::RuleSummary {
        namespace: "app".to_owned(),
        source: ployz_core::authority::SourceSummary::Github {
            repository: "acme/web".to_owned(),
            branch: "main".to_owned(),
            workflow: rule.source.github().unwrap().workflow.clone(),
            builder: String::new(),
            pinned: true,
        },
        servers: 0,
        generation: 2,
        ended: false,
        services: Vec::new(),
        preview: None,
        withdrawn: Vec::new(),
    };
    let ruled = Ruled {
        drafted: Some(super::Drafted {
            rule,
            births: Default::default(),
            prior: None,
            change: ployz_store::RuleChange::Widens,
            summary,
            withdrawals: Vec::new(),
        }),
        ..kept_over_web(false)
    };

    assert_eq!(signed(&ruled, web_and_api()), ["web", "api"]);
}

#[test]
fn a_built_service_whose_rule_was_ended_is_signed_as_its_source() {
    assert_eq!(signed(&kept_over_web(true), web_and_api()), ["web", "api"]);
}

#[test]
fn a_rule_that_couldnt_be_read_says_so_rather_than_that_none_covers() {
    let unread = Ruled {
        unread: Some("Couldn't read the automatic deploy rule"),
        ..Ruled::default()
    };

    assert_eq!(
        refusal(&unread),
        "Couldn't read the automatic deploy rule, so web can't build under it. Nothing deployed."
    );
}

#[test]
fn a_store_that_lowers_no_target_is_refused() {
    let error = signable(None).unwrap_err();
    assert_eq!(error.report().code, ployz_core::RpcErrorCode::Unsupported);
}

#[test]
fn pinned_specs_are_signable() {
    assert_eq!(signable(Some(vec![spec(PINNED)])).unwrap().len(), 1);
}

fn server(seed: u8, enforces: Option<bool>, key: Option<u8>) -> ployz_core::MachineObservation {
    let mut runtime = serde_json::Map::new();
    if let Some(enforces) = enforces {
        runtime.insert("device_enforcement".into(), json!(enforces));
    }
    if let Some(key) = key {
        runtime.insert(
            "sealing".into(),
            json!({"kind": "held", "public_key": base64(&[key; 32])}),
        );
    }
    serde_json::from_value(json!({
        "machine": {
            "id": format!("{seed:02x}").repeat(16),
            "name": format!("machine-{seed}"),
            "subnet": format!("10.210.{seed}.0/24"),
            "public_key": vec![seed; 32],
            "waypost_key": vec![8; 32],
            "labels": {},
            "accepts_builds": true,
            "accepts_services": true,
            "accepts_ingress": true,
            "advertised_endpoints": [],
            "runtime": runtime,
        },
        "membership": "up",
    }))
    .unwrap()
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A Server that says it doesn't enforce runs Ployz 0.3, which refuses every signed
/// Service, so the deploy names it to upgrade before anything is signed, even when it
/// lists every capability.
#[test]
fn a_server_that_does_not_enforce_is_named_to_upgrade() {
    let Probe::Signing(signing) = enforced(
        &[
            server(1, Some(true), Some(9)),
            serving(
                server(2, Some(false), Some(9)),
                &[ployz_core::SIGNED_VERSION_CAPABILITY],
            ),
        ],
        &BTreeMap::new(),
    ) else {
        panic!("expected signing");
    };
    assert_eq!(signing.behind.outdated, ["machine-2"]);
}

#[test]
fn an_enforcing_cluster_with_no_reported_key_is_named() {
    assert_eq!(
        enforced(&[server(1, Some(true), None)], &BTreeMap::new()),
        Probe::NoClusterKey
    );
}

#[test]
fn a_server_waiting_for_the_key_names_recover_over_ssh() {
    let mut waiting = server(1, Some(true), None);
    waiting.machine.runtime.sealing = Some(ployz_core::Sealing::AwaitsRecovery {
        public_key: ployz_core::SealingPublicKey::from_bytes([9; 32]),
    });
    let Probe::AwaitsRecovery(awaiting) = enforced(&[waiting], &BTreeMap::new()) else {
        panic!("expected a Server waiting for the key");
    };
    let refused = awaits_recovery(&awaiting, "the deploy");
    assert!(
        refused
            .to_string()
            .contains("machine-1 is waiting for the cluster's key")
    );
    assert_eq!(
        refused.hints(),
        [Hint::Next("ployz recover --connect ssh://root@HOST".into())]
    );
}

#[test]
fn an_enforcing_cluster_signs_for_every_server_listed() {
    let Probe::Signing(Enforcing {
        cluster, machines, ..
    }) = enforced(
        &[server(2, Some(true), None), server(1, Some(false), Some(9))],
        &BTreeMap::new(),
    )
    else {
        panic!("expected signing");
    };
    assert_eq!(cluster, ployz_core::SealingPublicKey::from_bytes([9; 32]));
    assert_eq!(machines.len(), 2);
    assert!(machines.is_sorted());
}

#[test]
fn fresh_data_prefers_the_entry_unless_placement_selects_another_eligible_server() {
    let mut entry = server(2, Some(true), Some(9));
    let mut other = server(1, Some(true), Some(9));
    let (a, b) = (entry.machine.id, other.machine.id);
    entry.storage = None;
    other.storage = None;
    let mut inventory = [entry, other];
    let namespace = Namespace::parse("app").unwrap();
    let mut spec: RequestedServiceSpec = serde_json::from_value(json!({
        "name": "db",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": PINNED, "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {"kind": "provisioned", "name": "data", "maximum_bytes": 1024}}],
        "mounts": [{"volume": "data", "target": "/data"}]
    })).unwrap();
    assert_eq!(super::first_server(&inventory, &namespace, &spec), None);
    inventory[1].storage = Some(ployz_core::MachineStorageObservation::Ready);
    assert_eq!(super::first_server(&inventory, &namespace, &spec), Some(b));
    inventory[0].storage = Some(ployz_core::MachineStorageObservation::Ready);
    assert_eq!(super::first_server(&inventory, &namespace, &spec), Some(a));
    spec.preferences =
        Some(serde_json::from_value(json!({"prefer": {"servers": ["machine-1"]}})).unwrap());
    assert_eq!(super::first_server(&inventory, &namespace, &spec), Some(b));
    spec.placement
        .constraints
        .insert(ployz_core::PlacementConstraint::parse(format!("node.id == {a}")).unwrap());
    assert_eq!(super::first_server(&inventory, &namespace, &spec), Some(a));
    spec.placement
        .constraints
        .insert(ployz_core::PlacementConstraint::parse(format!("node.id != {a}")).unwrap());
    assert_eq!(super::first_server(&inventory, &namespace, &spec), None);
}

/// `observation` reporting `capabilities`.
fn serving(
    mut observation: ployz_core::MachineObservation,
    capabilities: &[&str],
) -> ployz_core::MachineObservation {
    observation.machine.runtime.capabilities =
        capabilities.iter().map(|name| (*name).to_owned()).collect();
    observation
}

/// A Server that serves a list without signed versions refuses every signed Service, so the
/// deploy names it to upgrade before anything is signed. One seen with an empty list, as
/// through a relay, is asked itself: its answer counts, and no answer leaves it unverified,
/// which refuses too.
#[test]
fn an_enforcing_server_without_signed_versions_is_named_to_upgrade() {
    let old = ["ployz.container.deploy-approval.v1"];
    let answered = BTreeMap::from([
        (server(5, None, None).machine.id, true),
        (server(6, None, None).machine.id, false),
    ]);
    let Probe::Signing(enforcing) = enforced(
        &[
            serving(server(1, Some(true), Some(9)), &old),
            serving(
                server(2, Some(true), Some(9)),
                &[ployz_core::SIGNED_VERSION_CAPABILITY],
            ),
            server(3, Some(true), Some(9)),
            serving(server(4, Some(false), Some(9)), &old),
            server(5, Some(true), Some(9)),
            server(6, Some(true), Some(9)),
        ],
        &answered,
    ) else {
        panic!("expected signing");
    };
    assert_eq!(
        enforcing.behind,
        Behind {
            outdated: vec!["machine-1".into(), "machine-4".into(), "machine-6".into()],
            unverified: vec!["machine-3".into()],
        }
    );
}

/// A Server that doesn't answer, as one stopped, partitioned or still joining, doesn't
/// hold up a deploy to the others: it is named, and checks the signature itself if a copy
/// ever reaches it. One whose row says it can't check still refuses the deploy.
#[test]
fn a_server_that_doesnt_answer_holds_up_no_deploy_to_the_others() {
    let signed = [ployz_core::SIGNED_VERSION_CAPABILITY];
    let up = [
        serving(server(1, Some(true), Some(9)), &signed),
        serving(server(2, Some(true), Some(9)), &signed),
        server(3, None, None),
    ];
    let Probe::Signing(enforcing) = enforced(&up, &BTreeMap::new()) else {
        panic!("expected signing");
    };
    assert_eq!(enforcing.behind.unverified, ["machine-3"]);
    assert_eq!(enforcing.machines.len(), 3);
    admit(
        &matches(),
        &enforcing.behind,
        ployz_core::SIGNED_VERSION_CAPABILITY,
    )
    .unwrap();
    let mut down = server(3, None, None);
    down.membership = ployz_core::MembershipObservation::Down;
    assert!(unclaimed(&[down]).is_empty());

    let old = ["ployz.container.deploy-approval.v1"];
    let mut behind = up;
    behind[1] = serving(server(2, Some(true), Some(9)), &old);
    let Probe::Signing(enforcing) = enforced(&behind, &BTreeMap::new()) else {
        panic!("expected signing");
    };
    let refused = admit(
        &matches(),
        &enforcing.behind,
        ployz_core::SIGNED_VERSION_CAPABILITY,
    )
    .unwrap_err();
    assert_eq!(refused.report().code, ployz_core::RpcErrorCode::Unsupported);
}

/// The upgrade it names reaches the Cluster this deploy went to.
#[test]
fn the_upgrade_named_keeps_the_cluster_the_deploy_was_given() {
    let typed = crate::cli::command()
        .try_get_matches_from([
            "ployz",
            "--connect",
            "ssh://root@entry",
            "deploy",
            "-c",
            "prod",
        ])
        .unwrap();
    let refused = outdated(
        crate::handlers::leaf_matches(&typed),
        &["machine-1".to_owned()],
        ployz_core::SIGNED_VERSION_CAPABILITY,
    );
    assert_eq!(refused.report().code, ployz_core::RpcErrorCode::Unsupported);
    let channel = match ployz_core::MachineVersion::parse(env!("CARGO_PKG_VERSION")) {
        Ok(version) if !version.is_prerelease() => "stable",
        _ => "beta",
    };
    assert_eq!(
        next_hints(&refused),
        [format!(
            "ployz --connect '<CONNECT>' server upgrade {channel} machine-1 --context prod"
        )]
    );
}

/// `ployz deploy web`, again.
fn deploying() -> crate::cli::Rerun {
    let root = crate::cli::command()
        .try_get_matches_from(["ployz", "deploy", "web"])
        .unwrap();
    crate::cli::Rerun::again(&root)
}

/// A run that can't ask signs nothing, and its refusal says why nothing asked.
#[test]
fn no_terminal_refuses_before_signing() {
    let approved = [approved(&spec(PINNED))];
    let error = consent(
        (&Namespace::parse("app").unwrap(), &approved, None, &[]),
        (None, &[]),
        deploying(),
        |question, refusal, declined| crate::ui::confirm(question, refusal, declined),
    )
    .unwrap_err();
    let rpc = error.report();
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::ConfirmationRequired);
    assert!(
        rpc.message.contains("there's no terminal to ask in"),
        "{}",
        rpc.message
    );
    assert!(rpc.message.contains("Nothing deployed."), "{}", rpc.message);
}

/// A person asked names each Service and the Namespace they sign for, and their no fails
/// the deploy before it signs.
#[test]
fn declining_signs_nothing_and_fails() {
    let approved = [approved(&spec(PINNED))];
    let mut asked = None;
    let error = consent(
        (&Namespace::parse("app").unwrap(), &approved, None, &[]),
        (None, &[]),
        deploying(),
        |question, _, declined| {
            asked = Some((question.to_owned(), declined));
            Err(crate::handlers::Error::cancelled())
        },
    )
    .unwrap_err();
    assert_eq!(
        asked,
        Some((
            "Deploy web to app?".to_owned(),
            "Cancelled. Nothing signed or deployed."
        ))
    );
    assert!(error.is_interrupted(), "a no exits 130, not 0");
}

/// A mount that needs a yes is asked about on its own: a person who approves the deploy
/// but says no to the data signs nothing.
#[test]
fn a_no_to_the_marked_data_signs_nothing() {
    let mut change = approved(&spec(PINNED));
    change.confirm = vec!["mounts managed volume app_vol-1 at /srv, read-write: …".to_owned()];
    let error = consent(
        (&Namespace::parse("app").unwrap(), &[change], None, &[]),
        (None, &[]),
        deploying(),
        |question, _, _| match question {
            "Use the data marked above?" => Err(crate::handlers::Error::cancelled()),
            _ => Ok(()),
        },
    )
    .unwrap_err();
    assert!(error.is_interrupted(), "{}", error.report().message);
}

/// The kept rule over web and worker, which runs web's image; only web has a source.
fn kept_over_web_and_its_runner() -> Ruled {
    let mut rule = rule_over_web(false);
    let mut worker = rule.services.first().unwrap().clone();
    worker.name = ServiceName::parse("worker").unwrap();
    worker.policy = None;
    worker.image_from = Some(ServiceName::parse("web").unwrap());
    rule.services.push(worker);
    Ruled {
        kept: vec![rule],
        ..kept_over_web(false)
    }
}

fn web_and_worker() -> Option<Vec<RequestedServiceSpec>> {
    let mut worker = spec("ployz-build/worker:pending");
    worker.name = ServiceName::parse("worker").unwrap();
    Some(vec![spec("ployz-build/web:pending"), worker])
}

#[test]
fn a_service_running_anothers_build_builds_under_the_rule_that_tracks_its_builder() {
    let signed = kept_over_web_and_its_runner()
        .building(web_and_worker())
        .unwrap()
        .unwrap();

    assert!(signed.is_empty());
}

#[test]
fn a_service_running_anothers_build_leaves_the_rule_once_its_own_settings_changed() {
    let changed = Ruled {
        changed: vec![ServiceName::parse("worker").unwrap()],
        ..kept_over_web_and_its_runner()
    };

    assert_eq!(signed(&changed, web_and_worker()), ["worker"]);
}

fn pushes_to_web(confirm: &[&str]) -> ployz_core::authority::RuleSummary {
    ployz_core::authority::RuleSummary {
        namespace: "app".to_owned(),
        source: ployz_core::authority::SourceSummary::Github {
            repository: "acme/web".to_owned(),
            branch: "main".to_owned(),
            workflow: "ployz.yml".to_owned(),
            builder: String::new(),
            pinned: true,
        },
        servers: 1,
        generation: 1,
        ended: false,
        services: vec![ployz_core::authority::rule_draft::RuleServiceSummary {
            name: ServiceName::parse("web").unwrap(),
            builds: String::new(),
            changes: Vec::new(),
            settings: Vec::new(),
            host: Vec::new(),
            confirm: confirm.iter().map(|line| (*line).to_owned()).collect(),
        }],
        preview: None,
        withdrawn: Vec::new(),
    }
}

fn decided(effect: Effect) -> Decision {
    Decision {
        effect,
        reason: "Rule says so.".to_owned(),
        rule: None,
        chosen: false,
    }
}

fn pick(
    commit: &str,
    running: Option<&str>,
    run_services: &[&str],
    auto_deploy: bool,
) -> ployz_store::Pick {
    serde_json::from_value(json!({
        "builder_service": "web",
        "commit": commit.repeat(40 / commit.len()),
        "running": running.map(|running| running.repeat(40 / running.len())),
        "run_services": run_services,
        "signs": true,
        "refresh": false,
        "auto_deploy": auto_deploy,
    }))
    .unwrap()
}

#[test]
fn at_takes_a_commit_or_its_first_digits_in_either_case() {
    assert_eq!(commit_prefix("3F2A91C").unwrap(), "3f2a91c");
    assert_eq!(commit_prefix(&"a".repeat(40)).unwrap(), "a".repeat(40));
    for refused in ["3f2", "main", "3f2a91c!", "a".repeat(41).as_str()] {
        let error = commit_prefix(refused).unwrap_err();
        assert_eq!(
            error.report().code,
            ployz_core::RpcErrorCode::InvalidArgument,
            "{refused}"
        );
    }
}

fn removals_need_yes_in(args: &[&str], agent: bool) -> Result<(), crate::handlers::Error> {
    use ployz_store::testing::{backend, shop};
    let (local, actor) = shop::shop();
    backend::deploy(&local, &actor, "production", 1);
    local
        .write(
            &actor,
            &ployz_store::RemoveService {
                environment: ployz_store::EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
            },
        )
        .unwrap();
    let root = crate::cli::command()
        .try_get_matches_from(args.iter().copied())
        .unwrap();
    let store = crate::handlers::store::Store::for_test(
        crate::handlers::store::Backend::Local(std::sync::Arc::new(local), actor),
        &root,
    );
    removals_need_yes(
        crate::handlers::leaf_matches(&root),
        &store,
        &ployz_store::EnvironmentRef::default(),
        agent,
    )
}

#[test]
fn a_person_without_a_terminal_removes_nothing_without_yes() {
    let refusal = removals_need_yes_in(&["ployz", "deploy"], false)
        .unwrap_err()
        .report();
    assert_eq!(refusal.code.to_string(), crate::ui::ALLOWED_NEEDS_CONFIRM);
    assert_eq!(
        refusal.message,
        "This deploy removes api. Without a terminal, run it again with --yes. Nothing deployed."
    );
    assert!(removals_need_yes_in(&["ployz", "deploy", "--yes"], false).is_ok());
    assert!(removals_need_yes_in(&["ployz", "deploy"], true).is_ok());
}

#[test]
fn a_removal_question_names_what_goes_and_skips_unchanged_services() {
    let mut unchanged = approved(&spec(PINNED));
    unchanged.summary.base = ployz_core::authority::SummaryBase::Update;
    unchanged.summary.rows.clear();
    let changed = approved(&spec(PINNED));
    let removed = ["w3".to_owned()];
    let ask = |approved: &[ApprovedChange], removed: &[String]| {
        let mut asked = None;
        let _ = consent(
            (&Namespace::parse("app").unwrap(), approved, None, &[]),
            (None, removed),
            deploying(),
            |question, _, _| {
                asked = Some(question.to_owned());
                Err(crate::handlers::Error::cancelled())
            },
        );
        asked.unwrap()
    };
    assert_eq!(ask(&[unchanged.clone()], &removed), "Remove w3 from app?");
    assert_eq!(ask(&[], &removed), "Remove w3 from app?");
    assert_eq!(
        ask(&[changed], &removed),
        "Deploy web and remove w3 in app?"
    );
    assert_eq!(ask(&[unchanged], &[]), "Deploy web to app?");
}

#[test]
fn a_run_nobody_is_asked_in_signs_only_a_plain_deploy_cloud_allows() {
    let approved = [approved(&spec(PINNED))];
    let rule = pushes_to_web(&[]);
    assert!(refused(&decided(Effect::Allow)).is_ok());
    assert!(headless((true, true), (&approved, None, None), deploying()).is_ok());
    let default = headless((false, true), (&approved, None, None), deploying())
        .unwrap_err()
        .report();
    assert_eq!(
        default.code.to_string(),
        crate::ui::ALLOWED_NEEDS_CONFIRM,
        "only an allow someone chose signs without --yes"
    );

    let standing = headless(
        (true, true),
        (
            &approved,
            Some((&rule, RuleChange::Creates)),
            Some(pushes(&rule).as_str()),
        ),
        deploying(),
    )
    .unwrap_err()
    .report();
    assert_eq!(standing.code.to_string(), crate::ui::ALLOWED_NEEDS_CONFIRM);
    assert_eq!(
        standing.message,
        "This turns on automatic deploys: every push to main of acme/web builds and runs web \
         on your servers. You're allowed to do this. Continue with --yes if that's what the \
         user wants, or show this to the user first. Nothing deployed."
    );
    assert_eq!(crate::ui::exit_code(&standing.code), 4);
    assert!(
        headless(
            (true, true),
            (
                &approved,
                Some((&rule, RuleChange::Renews)),
                Some(pushes(&rule).as_str())
            ),
            deploying()
        )
        .is_err(),
        "Cloud relays the kept rule unverified, so a renewal confirms too"
    );

    let data = pushes_to_web(&["Storage db at /data, existing data"]);
    let marked = headless(
        (true, true),
        (
            &approved,
            Some((&data, RuleChange::Renews)),
            Some(pushes(&data).as_str()),
        ),
        deploying(),
    )
    .unwrap_err()
    .report();
    assert_eq!(marked.code, ployz_core::RpcErrorCode::ConfirmationRequired);
    assert_eq!(marked.details.get("decision"), Some(&json!("ask")));

    let ask = refused(&decided(Effect::Ask)).unwrap_err().report();
    assert_eq!(ask.code, ployz_core::RpcErrorCode::ConfirmationRequired);

    let deny = refused(&decided(Effect::Deny)).unwrap_err().report();
    assert_eq!(crate::ui::exit_code(&deny.code), crate::ui::DENIED_EXIT);
}

#[test]
fn an_agent_s_deploy_signs_without_a_yes_only_where_allow_was_chosen_and_nothing_is_marked() {
    let approved = [approved(&spec(PINNED))];
    let chosen = |effect| Decision {
        chosen: true,
        ..decided(effect)
    };
    let plain = (&approved[..], None, None);
    assert!(signs_unasked(
        &chosen(Effect::Allow),
        false,
        plain,
        deploying()
    ));
    assert!(!signs_unasked(
        &decided(Effect::Allow),
        false,
        plain,
        deploying()
    ));
    assert!(
        !signs_unasked(&chosen(Effect::Ask), false, plain, deploying()),
        "Agent deploys or Destructive deploys asking first asks the person"
    );
    assert!(!signs_unasked(
        &chosen(Effect::Allow),
        true,
        plain,
        deploying()
    ));
    let data = pushes_to_web(&["Storage db at /data, existing data"]);
    let marked = (
        &approved[..],
        Some((&data, RuleChange::Renews)),
        Some("every push to main of acme/web"),
    );
    assert!(
        !signs_unasked(&chosen(Effect::Allow), false, marked, deploying()),
        "existing data asks the person even under Allow"
    );
}

#[test]
fn at_names_one_service_and_never_rides_with_an_image_or_a_plan() {
    let parse = |args: &[&str]| {
        crate::handlers::deploy::deploy_command(clap::Command::new("deploy"))
            .try_get_matches_from(std::iter::once("deploy").chain(args.iter().copied()))
    };
    assert!(parse(&["web", "--at", "3f2a91c"]).is_ok());
    assert!(parse(&["--at", "3f2a91c"]).is_err());
    assert!(parse(&["web", "--at", "3f2a91c", "--plan"]).is_err());
    assert!(parse(&["web", "--at", "3f2a91c", "--image", "web=nginx"]).is_err());
}

#[test]
fn a_server_that_doesnt_check_picks_is_named() {
    let signed = ployz_core::SIGNED_VERSION_CAPABILITY;
    let picks = ployz_core::SELECTED_COMMIT_CAPABILITY;
    let Probe::Signing(enforcing) = enforced(
        &[
            serving(server(1, Some(true), Some(9)), &[signed, picks]),
            serving(server(2, Some(true), Some(9)), &[signed]),
            server(3, None, None),
        ],
        &BTreeMap::new(),
    ) else {
        panic!("expected signing");
    };
    assert_eq!(enforcing.cannot_check_picks, ["machine-2", "machine-3"]);
}

#[test]
fn only_a_pick_this_device_asked_for_is_signed() {
    let asked = |service: &str, commit: &str| {
        BTreeMap::from([(
            ServiceName::parse(service).unwrap(),
            CommitSha::parse(commit.repeat(40 / commit.len())).unwrap(),
        )])
    };
    let web_and_worker = pick("3f2a91c0", None, &["web", "worker"], true);
    assert!(asked_for(&web_and_worker, &asked("web", "3f2a91c0")));
    assert!(asked_for(&web_and_worker, &asked("worker", "3f2a91c0")));
    assert!(!asked_for(&web_and_worker, &BTreeMap::new()));
    assert!(!asked_for(&web_and_worker, &asked("web", "9c1d0e40")));
    assert!(!asked_for(&web_and_worker, &asked("api", "3f2a91c0")));
    let staged = ployz_store::Pick {
        update: true,
        ..web_and_worker
    };
    assert!(asked_for(&staged, &BTreeMap::new()));
}

#[test]
fn a_rule_with_auto_deploy_off_mentions_no_push() {
    let rule = pushes_to_web(&[]);
    let follows = |on: Option<bool>| {
        let mut web = web_on("main");
        web.auto_deploy = on;
        vec![web]
    };
    assert!(!on_push(&rule, &follows(Some(false))));
    assert!(on_push(&rule, &follows(Some(true))));
    assert!(on_push(&rule, &follows(None)));

    let approved = [approved(&spec(PINNED))];
    let mut asked = None;
    let _ = consent(
        (
            &Namespace::parse("app").unwrap(),
            &approved,
            Some(&rule),
            &[],
        ),
        (None, &[]),
        deploying(),
        |question, _, _| {
            asked = Some(question.to_owned());
            Err(crate::handlers::Error::cancelled())
        },
    );
    assert_eq!(asked.as_deref(), Some("Deploy web to app?"));

    let quiet = headless(
        (true, true),
        (&approved, Some((&rule, RuleChange::Creates)), None),
        deploying(),
    )
    .unwrap_err()
    .report();
    assert_eq!(quiet.code.to_string(), crate::ui::ALLOWED_NEEDS_CONFIRM);
    assert_eq!(
        quiet.message,
        "This approves builds of web from main of acme/web on your servers. You're allowed to \
         do this. Continue with --yes if that's what the user wants, or show this to the user \
         first. Nothing deployed."
    );
}

#[test]
fn only_a_deploy_a_person_reads_weighs_what_servers_say_through_cloud() {
    let decided = |effect| Decision {
        effect,
        reason: String::new(),
        rule: None,
        chosen: true,
    };
    let (allow, ask) = (decided(Effect::Allow), decided(Effect::Ask));
    let cases = [
        ("terminal", false, None, Asks::IfNeeded, Reader::Prompt),
        (
            "unattended under Allow",
            false,
            Some(&allow),
            Asks::IfNeeded,
            Reader::Unread,
        ),
        (
            "form under Ask first",
            true,
            Some(&ask),
            Asks::IfNeeded,
            Reader::Form,
        ),
        (
            "form under Allow",
            true,
            Some(&allow),
            Asks::IfNeeded,
            Reader::Unread,
        ),
        (
            "form under Allow that asks",
            true,
            Some(&allow),
            Asks::Always,
            Reader::Form,
        ),
    ];
    for (case, form, decided, asks, read) in cases {
        assert_eq!(reader(form, decided, asks), read, "{case}");
    }
}
