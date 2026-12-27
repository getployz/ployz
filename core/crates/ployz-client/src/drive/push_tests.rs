//! What a push ships and leaves alone, and the ID a drive starts a Service under.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};

use ployz_build::{
    BuiltImage,
    remote::{Event, Input, Outcome, RuleBuilt, SourceAuthority, SourceBuild},
};
use ployz_core::{
    BridgeEndpointCapacity, ContainerList, ContainerObservation, ContainerRuntimeObservation,
    ContainerWant, DeployLeaseAcquired, DeployLeaseId, DeploymentLogId, HeldRules,
    LIST_PEER_SPECS_CAPABILITY, LocalMachinePhase, Machine, MachineDetails, MachineList,
    MachineObservation, MembershipObservation, Namespace, OpaquePayload, PeerSpec, PeerSpecs, Row,
    RowOp, RpcError, RpcRequestBody, RpcResponse, RuleInstall, RunTarget, RuntimeChange, ServiceId,
    ServiceMode, ServiceName, TelemetryObservation,
    authority::{
        AttestKey, AutoDeployRule, BuildClaim, BuildStage, BuiltImageDigest, CommitAuthority,
        CommitSha, PolicyDigest, Signed, Signer, Timestamp,
    },
    op,
};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};

use super::super::{Drive, DriveDeploy, Ended, LeftOut, drive};
use crate::global_fixtures::{covering, machine, requested, running_on, service_id};

/// Server `s1`, which answers, and `s2`, which doesn't.
#[derive(Default)]
struct Shop {
    /// What each read of the rules finds, the last one again after it.
    rules: Mutex<VecDeque<RuleInstall>>,
    runs: Vec<ContainerObservation>,
    /// What `s2` last ran, by `s1`'s record.
    last_ran: Vec<ContainerObservation>,
    /// `s1` started again since `s2` went off, and has no record of it.
    forgot: bool,
    /// What `s1` keeps of what other Servers ran.
    kept: Vec<PeerSpec>,
    /// What `s1` runs once a build is done. Without it, every build fails.
    after_build: Option<Vec<ContainerObservation>>,
    /// The generation each build was asked under.
    built: Mutex<Vec<u64>>,
    /// The IDs copies were started under.
    started: Mutex<BTreeSet<ServiceId>>,
}

fn servers() -> [Machine; 2] {
    [machine('1', "s1"), machine('2', "s2")]
}

impl Shop {
    fn ruled(rules: impl IntoIterator<Item = RuleInstall>) -> Self {
        Self {
            rules: Mutex::new(rules.into_iter().collect()),
            ..Self::default()
        }
    }

    fn answer(&self, asked: RpcRequestBody) -> Option<RpcResponse> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "an older daemon answers the rest"
        )]
        Some(match asked {
            RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                enrollment: None,
                machines: (servers().into_iter())
                    .map(|mut server| {
                        if !self.kept.is_empty() {
                            server.runtime.capabilities =
                                [LIST_PEER_SPECS_CAPABILITY.into()].into();
                        }
                        MachineObservation::new(server, MembershipObservation::Up)
                    })
                    .collect(),
            }),
            RpcRequestBody::ListPeerSpecs(_) => RpcResponse::from(PeerSpecs {
                specs: self.kept.clone(),
                whole: Vec::new(),
            }),
            RpcRequestBody::Inspect(_) => {
                let [up, _] = servers();
                RpcResponse::from(MachineDetails {
                    devices: Vec::new(),
                    removed_keys: Vec::new(),
                    removed_grants: Vec::new(),
                    id: up.id,
                    phase: LocalMachinePhase::Participating,
                    public_key: up.public_key,
                    advertised_endpoints: Vec::new(),
                    machine: Some(up),
                    rtts: Vec::new(),
                    passkeys: Vec::new(),
                    grants: Vec::new(),
                    founding: Default::default(),
                    recovery_holders: None,
                    management_clients: Vec::new(),
                    telemetry: Some(TelemetryObservation::BridgeCapacity {
                        bridge: BridgeEndpointCapacity::new(10, 0),
                    }),
                    storage: None,
                    upgrade: None,
                    token: None,
                    sealing: None,
                })
            }
            RpcRequestBody::PullImage(_) => RpcResponse::from(ployz_core::ImagePulled::default()),
            RpcRequestBody::ListContainers(_) => RpcResponse::from(ContainerList {
                containers: match &self.after_build {
                    Some(runs) if !self.built().is_empty() => runs.clone(),
                    Some(_) | None => self.runs.clone(),
                },
            }),
            RpcRequestBody::ListRules(_) => {
                let mut rules = self.rules.lock().unwrap();
                let now = match rules.len() {
                    0 | 1 => rules.front().cloned(),
                    _ => rules.pop_front(),
                };
                RpcResponse::from(HeldRules {
                    rules: now.into_iter().collect(),
                })
            }
            RpcRequestBody::AcquireDeployLease(_) => {
                RpcResponse::from(DeployLeaseAcquired::Granted {
                    lease_id: DeployLeaseId::random(),
                    epoch: 1,
                    expires_in_seconds: 60,
                })
            }
            RpcRequestBody::EnsureContainer(asked) => {
                if let ContainerWant::Running {
                    container: RunTarget::New(new),
                    ..
                } = asked.want
                {
                    let id = new.resolved_spec.service_id;
                    self.started.lock().unwrap().insert(id);
                }
                RpcResponse::from(RpcError::docker_down())
            }
            _ => return None,
        })
    }

    async fn drive(self: &Arc<Self>, asked: Drive) -> Vec<DriveDeploy> {
        let [up, off] = servers().map(|server| server.id);
        let (shop, streamed) = (Arc::clone(self), Arc::clone(self));
        let mut client = crate::connect::test_support::fleet_routes(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &[up, off],
            &[],
            move |target, rpc: Request<OpaquePayload>| {
                let shop = Arc::clone(&shop);
                async move {
                    if target == off {
                        std::future::pending::<()>().await;
                    }
                    let asked = rpc.into_inner().decode_request().unwrap().body;
                    let answer = shop.answer(asked);
                    let answer = answer.ok_or_else(|| Status::unimplemented("an older daemon"))?;
                    Ok(Response::new(answer.encode().unwrap()))
                }
            },
            &[op::RuntimeChanges::PATH, op::BuildSource::PATH],
            move |_, mut rpc: Request<Streaming<OpaquePayload>>| {
                let shop = Arc::clone(&streamed);
                async move {
                    let first = rpc.get_mut().message().await?.unwrap();
                    if let Ok(Input::Source(build)) = ployz_build::remote::decode(&first) {
                        let SourceAuthority::Rule { rule, .. } = &build.authority else {
                            panic!("a push builds under a rule");
                        };
                        let rule = rule.open().unwrap();
                        shop.built.lock().unwrap().push(rule.generation);
                        if shop.after_build.is_none() {
                            return Err(Status::unavailable("the build failed"));
                        }
                        let events: Vec<_> =
                            (finished(up, &build, &rule).into_iter()).map(Ok).collect();
                        return Ok(Response::new(tokio_stream::iter(events)));
                    }
                    let ops = (shop.last_ran.iter().cloned())
                        .map(|copy| RowOp::Put(Row::Container(copy)))
                        .chain(
                            (servers().into_iter())
                                .filter(|server| !shop.forgot || server.id == up)
                                .map(|machine| {
                                    RowOp::Put(Row::Machine(ployz_core::MachineRow {
                                        machine,
                                        membership: MembershipObservation::Up,
                                        membership_evidence: None,
                                        heard: None,
                                        joined_at: None,
                                    }))
                                }),
                        )
                        .collect();
                    let changes = [
                        RuntimeChange::Snapshot { entry: up },
                        RuntimeChange::Rows {
                            ops,
                            at: String::new(),
                        },
                        RuntimeChange::Ready,
                    ]
                    .map(|change| OpaquePayload::from_json(&change).unwrap());
                    let changes: Vec<_> = changes.into_iter().map(Ok).collect();
                    Ok(Response::new(tokio_stream::iter(changes)))
                }
            },
        )
        .await;
        Box::pin(drive(&mut client, asked, &CancellationToken::new()))
            .await
            .unwrap()
            .deploys
    }

    fn built(&self) -> Vec<u64> {
        self.built.lock().unwrap().clone()
    }
}

/// The digest every build answers with.
const BUILT: &str = "sha256:4444444444444444444444444444444444444444444444444444444444444444";

/// What a Server streams for a build that succeeds.
fn finished(
    on: ployz_core::MachineId,
    build: &SourceBuild,
    rule: &AutoDeployRule,
) -> Vec<OpaquePayload> {
    let covered = rule.service(&build.service).unwrap();
    let built = RuleBuilt {
        claim: BuildClaim {
            cluster: rule.cluster,
            rule: rule.rule,
            generation: rule.generation,
            service: build.service.clone(),
            policy: PolicyDigest::of(covered.policy.as_ref().unwrap()).unwrap(),
            commit: commit(),
            authority: CommitAuthority::Head,
            stage: BuildStage::Built {
                image: BuiltImageDigest::parse(BUILT).unwrap(),
                attest: AttestKey::from_bytes([1; 32]),
            },
        },
        verified: serde_json::from_value(serde_json::json!("0".repeat(64))).unwrap(),
    };
    let image = BuiltImage {
        reference: BUILT.into(),
        tags: Vec::new(),
        platforms: vec!["linux/amd64".into()],
        location: String::new(),
    };
    [
        Event::Admitted {
            machine_id: on,
            active_timeout: std::time::Duration::from_mins(1),
        },
        Event::Finished(Outcome::RuleBuilt {
            machine_id: on,
            image,
            built: Box::new(built),
        }),
    ]
    .iter()
    .map(|event| ployz_build::remote::encode(event).unwrap())
    .collect()
}

fn commit() -> CommitSha {
    CommitSha::parse(&"c".repeat(40)).unwrap()
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn api() -> ServiceName {
    ServiceName::parse("api").unwrap()
}

fn web() -> ServiceName {
    ServiceName::parse("web").unwrap()
}

/// A push to the branch [`covering`] deploys, while `staged` is staged in its Environment.
fn push(staged: Option<&[ServiceName]>) -> Drive {
    Drive::Push {
        repository_id: 7,
        branch: "main".into(),
        commit: commit(),
        reader: None,
        staged: staged.map(|names| BTreeMap::from([(app(), names.iter().cloned().collect())])),
        only: None,
    }
}

/// [`covering`]'s rule, signed again as `changed` leaves it.
fn signed_again(changed: impl Fn(&mut AutoDeployRule)) -> RuleInstall {
    let install = covering("app");
    let mut rule = install.rule.open().unwrap();
    changed(&mut rule);
    RuleInstall {
        rule: Signed::sign(&rule, &Signer::from_seed(&[7; 32])).unwrap(),
        ..install
    }
}

/// Started under another ID, the Service runs twice once its Server is back, one copy on the
/// old settings.
#[tokio::test(start_paused = true)]
async fn a_service_whose_server_is_off_starts_elsewhere_under_its_own_id() {
    let [_, off] = servers();
    let shop = Arc::new(Shop {
        last_ran: vec![running_on(&off, 'c')],
        ..Shop::default()
    });
    let mut changed = requested(ServiceMode::Replicated {
        replicas: std::num::NonZeroU32::MIN,
    });
    changed.container.image = format!("nginx@sha256:{}", "2".repeat(64));
    let deploys = shop
        .drive(Drive::Signed {
            namespace: app(),
            specs: vec![changed],
            versions: Vec::new(),
            removals: Vec::new(),
            first_copies: BTreeMap::new(),
            patch: None,
            after: Vec::new(),
        })
        .await;
    assert_eq!(
        *shop.started.lock().unwrap(),
        BTreeSet::from([service_id('a')]),
        "{deploys:?}"
    );
}

/// A signed spec is whole, so one worked out before another Deploy landed would take that
/// Deploy's settings back out. The person who signed is told instead, and nothing starts.
#[tokio::test(start_paused = true)]
async fn a_signed_change_never_takes_back_a_setting_deployed_since() {
    use ployz_core::{
        RequestedServiceSpec, RestartPolicy,
        patch::{Base, Change, Edit, Patch, overlay},
    };
    let [up, _] = servers();
    let read = || {
        requested(ServiceMode::Replicated {
            replicas: std::num::NonZeroU32::MIN,
        })
    };
    let slower: fn(&mut RequestedServiceSpec) = |spec| spec.container.stop_timeout_secs = Some(30);
    let twice: fn(&mut RequestedServiceSpec) = |spec| {
        spec.mode = ServiceMode::Replicated {
            replicas: std::num::NonZeroU32::new(2).unwrap(),
        };
    };
    let another: fn(&mut RequestedServiceSpec) =
        |spec| spec.container.stop_signal = Some("SIGINT".into());
    let as_read: fn(&mut RequestedServiceSpec) = |_| {};
    let mut patch = Patch::empty(app());
    patch.stage(
        service_id('a'),
        api(),
        Edit::Restart(Change {
            from: read().container.restart,
            to: RestartPolicy::Always,
        }),
    );
    let set_before: fn(&mut RequestedServiceSpec) =
        |spec| spec.container.restart = RestartPolicy::No;
    let mut before = Patch::empty(app());
    let mut own = read();
    set_before(&mut own);
    before.stage(
        service_id('a'),
        api(),
        Edit::Restart(Change {
            from: read().container.restart,
            to: own.container.restart,
        }),
    );
    let told = vec![before.to_json()];
    for (case, signed_on, runs, after, ships) in [
        ("nothing deployed since", as_read, as_read, &[][..], true),
        (
            "the change before it landed first",
            slower,
            slower,
            &[],
            true,
        ),
        ("a limit deployed since", as_read, slower, &[], false),
        (
            "the same setting's earlier value landed first",
            as_read,
            set_before,
            &told,
            true,
        ),
        (
            "someone else set the same setting since",
            as_read,
            set_before,
            &[],
            false,
        ),
        (
            "a scale deployed since, which no version covers",
            as_read,
            twice,
            &told,
            false,
        ),
        (
            "another change taken back since",
            another,
            as_read,
            &[],
            false,
        ),
    ] {
        let mut running = read();
        runs(&mut running);
        let mut copy = running_on(&up, 'c');
        copy.try_update(|parts| {
            parts.resolved_spec = running
                .to_resolved(service_id('a'), Default::default())
                .unwrap();
        })
        .unwrap();
        let shop = Arc::new(Shop {
            runs: vec![copy],
            ..Shop::default()
        });
        let mut signed = read();
        signed_on(&mut signed);
        let signed = (signed.to_resolved(service_id('a'), Default::default())).unwrap();
        let signed = overlay(&patch, &Base::of([&signed], true))
            .targets
            .remove(0);
        // As a browser hands it over, its tag pinned.
        let mut signed = serde_json::to_value(&signed).unwrap()["spec"].take();
        signed["container"]["image"] =
            format!("ghcr.io/getployz/api:1@sha256:{}", "2".repeat(64)).into();
        let deploys = shop
            .drive(Drive::Signed {
                namespace: app(),
                specs: vec![serde_json::from_value(signed).unwrap()],
                versions: Vec::new(),
                removals: Vec::new(),
                first_copies: BTreeMap::new(),
                patch: Some(patch.to_json()),
                after: after.to_vec(),
            })
            .await;
        let started = !shop.started.lock().unwrap().is_empty();
        assert_eq!(started, ships, "{case}: {deploys:?}");
        let [DriveDeploy { ended, .. }] = &deploys[..] else {
            panic!("one deploy: {deploys:?}");
        };
        assert_eq!(!matches!(ended, Ended::Refused { .. }), ships, "{case}");
    }
}

/// The Servers refuse what was built under settings a person has replaced since, and nobody
/// pushes the commit again.
#[tokio::test(start_paused = true)]
async fn a_push_builds_again_when_its_rule_is_signed_again_meanwhile() {
    let signed = |generation| signed_again(|rule| rule.generation = generation);
    let shop = Arc::new(Shop::ruled([signed(1), signed(2)]));
    shop.drive(push(None)).await;
    assert_eq!(shop.built(), [1, 2]);

    let ended = || {
        signed_again(|rule| {
            rule.generation = 2;
            rule.ended = true;
        })
    };
    let shop = Arc::new(Shop::ruled([signed(1), ended()]));
    shop.drive(push(None)).await;
    assert_eq!(shop.built(), [1], "ended while it built");

    let shop = Arc::new(Shop::ruled([ended()]));
    assert!(shop.drive(push(None)).await.is_empty());
    assert_eq!(shop.built(), [0; 0]);
}

/// Only a person starts what a person stopped, and nothing starts what they discarded before
/// it ever ran. Anything else its rule covers ships, wherever it last ran.
#[tokio::test(start_paused = true)]
async fn a_push_leaves_alone_only_what_a_person_stopped_or_discarded() {
    let [up, off] = servers();
    let stopped = |handed_off: Option<DeploymentLogId>| {
        let mut copy = running_on(&up, 'c');
        copy.try_update(|parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
            parts.stopped = true;
            parts.handed_off = handed_off;
            parts.created_at_unix_nanos = 1;
        })
        .unwrap();
        copy
    };
    let cut_short = DeploymentLogId::parse("d".repeat(32)).unwrap();
    let left = machine('3', "s3");
    let kept = PeerSpec {
        machine_id: left.id,
        machine_name: left.name.clone(),
        namespace: app(),
        r#gen: serde_json::from_value(1.into()).unwrap(),
        stopped: false,
        spec: running_on(&left, 'c').resolved_spec.clone(),
        copied_at: Timestamp::now(),
    };
    let staged = [api()];
    let nothing = Some(&[][..]);
    let runs = |runs| Shop {
        runs,
        ..Shop::default()
    };
    for (case, shop, staged, left) in [
        ("it runs", runs(vec![running_on(&up, 'c')]), nothing, None),
        (
            "a person stopped it",
            runs(vec![stopped(None)]),
            None,
            Some(LeftOut::Stopped),
        ),
        (
            "a person stopped its newest copy and an older one runs",
            runs(vec![stopped(None), running_on(&up, 'e')]),
            None,
            None,
        ),
        (
            "a deploy cut short stopped it",
            runs(vec![stopped(Some(cut_short))]),
            None,
            None,
        ),
        (
            "its Server is off",
            Shop {
                last_ran: vec![running_on(&off, 'c')],
                ..Shop::default()
            },
            nothing,
            None,
        ),
        (
            "nobody knows what the Server that is off ran",
            Shop {
                forgot: true,
                ..Shop::default()
            },
            nothing,
            None,
        ),
        (
            "its Server left",
            Shop {
                kept: vec![kept],
                ..Shop::default()
            },
            nothing,
            None,
        ),
        (
            "it waits for its first build",
            Shop::default(),
            Some(&staged[..]),
            None,
        ),
        (
            "it was discarded",
            Shop::default(),
            nothing,
            Some(LeftOut::Discarded),
        ),
        ("nobody says what is staged", Shop::default(), None, None),
    ] {
        let shop = Arc::new(Shop {
            rules: Mutex::new([covering("app")].into()),
            ..shop
        });
        let deploys = shop.drive(push(staged)).await;
        let [deploy] = &deploys[..] else {
            panic!("{case}: one rule covers it: {deploys:?}");
        };
        let expected: BTreeMap<_, _> = left.into_iter().map(|why| (api(), why)).collect();
        assert_eq!(deploy.left_out, expected, "{case}");
        assert_eq!(shop.built().len(), usize::from(left.is_none()), "{case}");
        assert_eq!(
            matches!(deploy.ended, Ended::Unchanged { .. }),
            left.is_some(),
            "{case}: {:?}",
            deploy.ended
        );
    }
}

/// [`covering`]'s rule with a second Service, `web`.
fn covering_two() -> RuleInstall {
    let mut install = signed_again(|rule| {
        let mut second = rule.services[0].clone();
        second.name = web();
        rule.services.push(second);
    });
    let mut template = install.templates[&api()].clone();
    template.name = web();
    install.templates.insert(web(), template);
    install
}

/// A copy of `name` on `s1` that runs the image `image` with `setting`.
fn runs(name: ServiceName, image: char, setting: &str) -> ContainerObservation {
    let [up, _] = servers();
    let hex = if name == api() { 'a' } else { 'b' };
    let mut copy = running_on(&up, hex);
    copy.try_update(|parts| {
        let spec = &mut parts.resolved_spec;
        spec.name = name.clone();
        spec.service_id = service_id(hex);
        spec.container.image = format!("nginx@sha256:{}", image.to_string().repeat(64));
        (spec.container.environment).insert("SETTING".into(), setting.into());
    })
    .unwrap();
    copy
}

/// A person who rolls a Service back while a push builds stays on what they picked. Anything
/// else of the branch ships, and so does a Service whose settings alone changed.
#[tokio::test(start_paused = true)]
async fn a_push_leaves_alone_a_service_rolled_back_while_it_built() {
    let before = || vec![runs(api(), '1', "old"), runs(web(), '1', "old")];
    for (case, after, left, first) in [
        ("nothing changed", before(), vec![], 'a'),
        (
            "a setting changed",
            vec![runs(api(), '1', "new"), runs(web(), '1', "old")],
            vec![],
            'a',
        ),
        (
            "api was rolled back",
            vec![runs(api(), '2', "old"), runs(web(), '1', "old")],
            vec![api()],
            'b',
        ),
    ] {
        let shop = Arc::new(Shop {
            runs: before(),
            after_build: Some(after),
            ..Shop::ruled([covering_two()])
        });
        let deploys = shop.drive(push(None)).await;
        let left = (left.into_iter()).map(|name| (name, LeftOut::RolledBack));
        assert_eq!(deploys[0].left_out, left.collect(), "{case}: {deploys:?}");
        assert_eq!(
            shop.started.lock().unwrap().first(),
            Some(&service_id(first)),
            "{case}: {deploys:?}"
        );
    }
}

/// A new Service's first build starts that Service, not a newer commit of its neighbours.
#[tokio::test(start_paused = true)]
async fn a_drive_for_some_services_leaves_the_rest_of_their_branch_alone() {
    let only = |names: &[ServiceName]| {
        let Drive::Push {
            repository_id,
            branch,
            commit,
            ..
        } = push(None)
        else {
            unreachable!("a push");
        };
        Drive::Push {
            repository_id,
            branch,
            commit,
            reader: None,
            staged: None,
            only: Some(BTreeMap::from([(app(), names.iter().cloned().collect())])),
        }
    };
    let shop = || {
        Arc::new(Shop {
            runs: vec![runs(api(), '1', "old")],
            after_build: Some(vec![runs(api(), '1', "old")]),
            ..Shop::ruled([covering_two()])
        })
    };
    let first_build = shop();
    let deploys = first_build.drive(only(&[web()])).await;
    assert_eq!(first_build.built().len(), 1);
    assert_eq!(first_build.started.lock().unwrap().len(), 1, "{deploys:?}");
    assert!(!(first_build.started.lock().unwrap()).contains(&service_id('a')));

    let nothing = shop();
    assert!(nothing.drive(only(&[])).await.is_empty());
    assert!(nothing.built().is_empty());
}
