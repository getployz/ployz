use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use ployz_core::authority::Signer;
use ployz_core::authority::fill_mount::{FillMount, FillMountTerms};
use ployz_core::authority::{RuleInstall, Signed, SignerKey};
use ployz_core::patch::{Base, Change, Edit, MountedVolume, Patch, overlay};
use ployz_core::{
    AcquireDeployLeaseRequest, CopyRotation, DeployIntent, DeployLeaseAcquired, DeployLeaseId,
    DeployLeaseReleased, DeployLeaseRenewed, DeployOutcome, DeploymentLogId, DockerVolumeName,
    ExecutionError, Gen, MachineId, Namespace, RequestedServiceSpec, ResolvedUpdateConfig,
    RpcError, SealingPublicKey, SeedCopyRequest, ServiceMode, ServiceName, VolumeCopyView,
    VolumeOrigin,
};
use tokio_util::sync::CancellationToken;

use super::{
    Approval, Beside, FirstCopies, Fleet, PatchDeployError, Planned, Unwell, current, fill_and_run,
    plan, run,
};
use crate::deploy::Approvals;
use crate::deploy::lease::{Held, LeaseCalls};
use crate::drive::rules::{HeldRules, RuleHandedOut, RuleMissed};
use crate::global_fixtures::{covering, machine as fixture, requested, running_on, service_id};
use crate::image::PinError;

/// A Cluster that answers each plan with the next Servers in `plans`, and records what the
/// run asked of it.
#[derive(Default)]
struct Fake {
    plans: Mutex<VecDeque<BTreeSet<MachineId>>>,
    /// Place by the plan's seed instead of `plans`: each seed draws its own Server.
    drawn: bool,
    births: bool,
    down: BTreeSet<MachineId>,
    /// Servers whose lease a renewal finds gone.
    lapse: BTreeSet<MachineId>,
    log: Mutex<Vec<String>>,
    /// Each Server a confirmed step went to, and whether the run sent it.
    steps: Mutex<Vec<(MachineId, bool)>>,
    touched: Mutex<BTreeSet<MachineId>>,
    /// Every Server the Cluster lists.
    servers: BTreeSet<MachineId>,
    /// The Volume copies each Server holds; a Server missing here fails its listing.
    copies: BTreeMap<MachineId, Vec<DockerVolumeName>>,
    /// What each read finds running, the last one again after it; the plain Service when empty.
    runs: Mutex<VecDeque<RequestedServiceSpec>>,
    /// Only a Server that is gone ran it, so no read finds it.
    lost: bool,
    ruled: BTreeSet<ServiceName>,
    /// The rules the Servers hold, and those the run handed them.
    held: Vec<RuleInstall>,
    handed: Mutex<Vec<RuleInstall>>,
    moves: BTreeSet<ServiceName>,
    /// What the Server answers each ask to fill a Volume.
    fills: Mutex<VecDeque<Result<VolumeCopyView, RpcError>>>,
}

impl Fake {
    fn with_plans(plans: &[&[MachineId]]) -> Self {
        Self {
            plans: Mutex::new(
                plans
                    .iter()
                    .map(|plan| plan.iter().copied().collect())
                    .collect(),
            ),
            ..Self::default()
        }
    }

    fn note(&self, entry: String) {
        self.log.lock().unwrap().push(entry);
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn count(&self, prefix: &str) -> usize {
        self.log()
            .iter()
            .filter(|entry| entry.starts_with(prefix))
            .count()
    }
}

impl LeaseCalls for Fake {
    async fn acquire(
        &self,
        machine: MachineId,
        _request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        self.note(format!("acquire {}", &machine.to_string()[..1]));
        if self.down.contains(&machine) {
            return Err(RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "Server did not answer".to_owned(),
            ));
        }
        Ok(DeployLeaseAcquired::Granted {
            lease_id: DeployLeaseId::random(),
            epoch: 1,
            expires_in_seconds: 60,
        })
    }

    async fn renew(
        &self,
        machine: MachineId,
        _lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        Ok(if self.lapse.contains(&machine) {
            DeployLeaseRenewed::Lost
        } else {
            DeployLeaseRenewed::Renewed {
                expires_in_seconds: 60,
            }
        })
    }

    async fn release(
        &self,
        machine: MachineId,
        _lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        self.note(format!("release {}", &machine.to_string()[..1]));
        Ok(DeployLeaseReleased::Released {
            held_throughout: true,
        })
    }
}

impl Fleet for Fake {
    type Plan = ();

    async fn cluster(&mut self) -> Result<SealingPublicKey, PatchDeployError> {
        Ok(SealingPublicKey::from_bytes([1; 32]))
    }

    async fn read(&mut self, _namespace: &Namespace) -> Result<Base, RpcError> {
        self.note("read".into());
        if self.lost {
            return Ok(Base::of(&[], true));
        }
        let mut runs = self.runs.lock().unwrap();
        let spec = match runs.len() {
            0 => requested(ServiceMode::Global),
            1 => runs[0].clone(),
            _ => runs.pop_front().unwrap(),
        };
        let running = spec
            .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
            .unwrap();
        Ok(Base::of(&[running], true))
    }

    async fn pin(&self, image: &str) -> Result<String, PinError> {
        Ok(format!("{image}@sha256:{}", "2".repeat(64)))
    }

    fn every(&self) -> BTreeSet<MachineId> {
        self.servers.clone()
    }

    fn unread(&self) -> super::Unread {
        super::Unread {
            failures: Vec::new(),
            omitted: self.down.iter().copied().collect(),
            short: BTreeSet::new(),
        }
    }

    async fn copies(
        &self,
        machine: MachineId,
        _lease: ployz_core::DeployLease,
    ) -> Result<ployz_core::VolumeInventory, RpcError> {
        let Some(names) = self.copies.get(&machine) else {
            return Err(RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "Server did not list its Volumes".to_owned(),
            ));
        };
        // A copy listed by name alone, as a Server lists one it couldn't inspect.
        let failures = (names.iter())
            .map(|name| ployz_core::VolumeObservationFailure {
                id: ployz_core::DockerVolumeId {
                    machine_id: machine,
                    name: name.clone(),
                },
                error: RpcError::unanswered_target(
                    ployz_core::RpcErrorCode::Unavailable,
                    "inspect failed".to_owned(),
                ),
            })
            .collect();
        Ok(ployz_core::VolumeInventory {
            volumes: Vec::new(),
            failures,
            incarnations: Vec::new(),
        })
    }

    async fn ruled(&mut self, _namespace: &Namespace) -> Result<BTreeSet<ServiceName>, RpcError> {
        Ok(self.ruled.clone())
    }

    async fn rules(&self) -> Result<HeldRules, RpcError> {
        Ok(HeldRules {
            rules: self.held.clone(),
            silent: BTreeSet::new(),
        })
    }

    async fn hold(&self, rules: Vec<RuleInstall>) -> Result<Vec<RuleHandedOut>, RpcError> {
        let mut handed_out = Vec::new();
        for install in rules {
            self.note("hold".into());
            let body = install.rule.open().unwrap();
            let (missed, held): (BTreeSet<_>, _) =
                (body.machines.iter().copied()).partition(|machine| self.down.contains(machine));
            handed_out.push(RuleHandedOut {
                rule: body.rule,
                generation: body.generation,
                branch: None,
                held,
                missed: (missed.into_iter())
                    .map(|machine| RuleMissed {
                        machine,
                        name: None,
                        message: "no answer".into(),
                    })
                    .collect(),
            });
            self.handed.lock().unwrap().push(install);
        }
        Ok(handed_out)
    }

    async fn fill(
        &self,
        machine: MachineId,
        _request: SeedCopyRequest,
    ) -> Result<VolumeCopyView, RpcError> {
        self.note(format!("fill {}", &machine.to_string()[..1]));
        (self.fills.lock().unwrap().pop_front()).expect("an answer for each ask to fill")
    }

    async fn plan(
        &mut self,
        intent: &DeployIntent,
    ) -> Result<Planned<()>, crate::deploy::DeployError> {
        self.note("plan".into());
        let touched = if self.drawn {
            let seed = intent.options.placement_seed;
            BTreeSet::from([MachineId::parse(format!("{seed:032x}")).unwrap()])
        } else {
            self.plans.lock().unwrap().pop_front().unwrap_or_default()
        };
        self.touched.lock().unwrap().clone_from(&touched);
        Ok(Planned {
            plan: (),
            touched,
            births: if self.births {
                vec![DockerVolumeName::parse("shop--production_data").unwrap()]
            } else {
                Vec::new()
            },
            moves: self.moves.clone(),
        })
    }

    async fn confirm(
        &self,
        (): (),
        approvals: Approvals,
        _run: DeploymentLogId,
        _cancellation: &CancellationToken,
        _progress: Option<tokio::sync::mpsc::UnboundedSender<ployz_core::DeployEvent>>,
    ) -> DeployOutcome<ExecutionError> {
        self.note("confirm".into());
        let touched = self.touched.lock().unwrap().clone();
        let mut steps = self.steps.lock().unwrap();
        for machine in touched {
            steps.push((machine, approvals.lease(&machine).is_ok()));
        }
        DeployOutcome::Success {
            completed: Vec::new(),
            services: Vec::new(),
        }
    }
}

fn machine(digit: char) -> MachineId {
    MachineId::parse(digit.to_string().repeat(32)).unwrap()
}

fn bump() -> Patch {
    image_to("ghcr.io/getployz/api:2")
}

/// The running Service's image changed to `to`.
fn image_to(to: &str) -> Patch {
    let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
    patch.stage(
        service_id('a'),
        ServiceName::parse("api").unwrap(),
        Edit::Image(Change {
            from: "ghcr.io/getployz/api:1".into(),
            to: to.into(),
        }),
    );
    patch
}

async fn deploy(fake: &mut Fake) -> Result<Option<super::Deployed>, PatchDeployError> {
    deploy_patch(fake, &bump()).await
}

async fn deploy_patch(
    fake: &mut Fake,
    patch: &Patch,
) -> Result<Option<super::Deployed>, PatchDeployError> {
    deploy_beside(fake, patch, &Beside::default()).await
}

async fn deploy_beside(
    fake: &mut Fake,
    patch: &Patch,
    beside: &Beside,
) -> Result<Option<super::Deployed>, PatchDeployError> {
    let signer = Signer::from_seed(&[7; 32]);
    run(
        fake,
        patch,
        Approval::Key(&signer),
        &CancellationToken::new(),
        None,
        &super::FirstCopies::new(),
        beside,
    )
    .await
}

#[tokio::test]
async fn a_run_plans_again_under_the_leases_it_took_before_any_step() {
    let mut fake =
        Fake::with_plans(&[&[machine('1'), machine('2')], &[machine('1'), machine('2')]]);
    let deployed = deploy(&mut fake).await.unwrap().unwrap();
    assert_eq!(
        fake.log(),
        [
            "read",
            "plan",
            "acquire 1",
            "acquire 2",
            "read",
            "plan",
            "confirm",
            "release 1",
            "release 2"
        ]
    );
    assert_eq!(
        *fake.steps.lock().unwrap(),
        [(machine('1'), true), (machine('2'), true)]
    );
    assert_eq!(
        deployed.held,
        BTreeMap::from([
            (machine('1'), Held::Throughout),
            (machine('2'), Held::Throughout)
        ])
    );
}

fn colour(to: &str) -> Patch {
    let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
    patch.stage(
        service_id('a'),
        ServiceName::parse("api").unwrap(),
        Edit::Var {
            key: "COLOUR".into(),
            from: None,
            to: Some(ployz_core::EnvValue::Text(to.into())),
        },
    );
    patch
}

/// The next push deploys the settings of the rule the Servers hold, so they hold the ones a
/// person just signed before anything rolls out, and a new image alone changes none.
#[tokio::test]
async fn a_settings_deploy_keeps_what_the_next_push_ships_in_step() {
    let on_both = [machine('1'), machine('2')];
    let fake = |down: &[MachineId], servers: &[MachineId]| Fake {
        held: vec![covering("shop--production")],
        servers: servers.iter().copied().collect(),
        down: down.iter().copied().collect(),
        ..Fake::with_plans(&[&[machine('1')], &[machine('1')]])
    };
    let mut one_off = fake(&[machine('2')], &on_both);
    let deployed = (deploy_patch(&mut one_off, &colour("blue")).await)
        .unwrap()
        .unwrap();
    let [signed] = &deployed.rules[..] else {
        panic!("one rule covers it: {:?}", deployed.rules);
    };
    assert!(
        signed.handed_out.generation > covering("shop--production").rule.open().unwrap().generation
    );
    assert_eq!(signed.handed_out.held, BTreeSet::from([machine('1')]));
    assert_eq!(signed.handed_out.missed[0].machine, machine('2'));
    let handed = one_off.handed.lock().unwrap()[0].clone();
    let ships = &handed.templates[&ServiceName::parse("api").unwrap()];
    assert_eq!(
        ships.container.environment.get("COLOUR"),
        Some(&ployz_core::EnvValue::Text("blue".into()))
    );
    let log = one_off.log();
    let at = |entry: &str| log.iter().position(|logged| logged == entry);
    assert!(at("hold") < at("confirm"), "{log:?}");

    let mut image = fake(&[], &on_both);
    let deployed = deploy(&mut image).await.unwrap().unwrap();
    assert!(deployed.rules.is_empty(), "{:?}", deployed.rules);

    let mut none_took_it = fake(&[machine('3')], &[machine('3')]);
    assert!(matches!(
        deploy_patch(&mut none_took_it, &colour("blue")).await,
        Err(PatchDeployError::RuleUnheld { .. })
    ));
    assert_eq!(none_took_it.count("confirm"), 0);
    assert_eq!(none_took_it.count("acquire"), none_took_it.count("release"));
}

/// Someone else can sign the rule between what a person read of it and their yes.
#[tokio::test]
async fn a_deploy_signs_only_the_rules_its_person_was_shown() {
    let fake = || Fake {
        held: vec![covering("shop--production")],
        servers: BTreeSet::from([machine('1')]),
        ..Fake::with_plans(&[&[machine('1')], &[machine('1')]])
    };
    let shown = |rules| {
        let mut beside = Beside::default();
        beside.push.shown = Some(rules);
        beside
    };
    let mut changed = fake();
    assert!(matches!(
        deploy_beside(&mut changed, &colour("blue"), &shown(Vec::new())).await,
        Err(PatchDeployError::RulesChanged)
    ));
    assert_eq!((changed.count("hold"), changed.count("confirm")), (0, 0));
    assert_eq!(changed.count("acquire"), changed.count("release"));

    let mut read = fake();
    let unread = deploy_patch(&mut read, &colour("blue")).await;
    let rules = unread.unwrap().unwrap().rules;
    let shown = shown(rules.into_iter().map(|rule| rule.summary).collect());
    let deployed = deploy_beside(&mut fake(), &colour("blue"), &shown).await;
    assert_eq!(deployed.unwrap().unwrap().rules.len(), 1);
}

/// A new Service goes to a Server drawn at random, so a second draw under the leases would
/// ask for a Server they don't cover.
#[tokio::test]
async fn a_new_service_stays_on_the_server_its_run_leased() {
    let mut fake = Fake {
        drawn: true,
        ..Fake::default()
    };
    deploy(&mut fake).await.unwrap().unwrap();
    assert_eq!(fake.count("acquire"), 1);
    assert!(matches!(fake.steps.lock().unwrap().as_slice(), [(_, true)]));
}

/// A built image's name binds the signature to nothing until it names its digest: a
/// staged `ployz-build/api:pending` would approve whatever later lands under that name.
#[tokio::test]
async fn a_built_image_is_signed_only_when_named_by_digest() {
    let mut fake = Fake::with_plans(&[&[machine('1')], &[machine('1')]]);
    let refused = deploy_patch(&mut fake, &image_to("ployz-build/api:pending")).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::UnboundBuild { image, .. }) if image.to_string() == "ployz-build/api:pending"),
        "{refused:?}"
    );
    assert_eq!(fake.count("acquire"), 0);
    assert_eq!(fake.count("confirm"), 0);

    let bound = format!("ployz-build/api@sha256:{}", "3".repeat(64));
    let mut fake = Fake::with_plans(&[&[machine('1')], &[machine('1')]]);
    let deployed = deploy_patch(&mut fake, &image_to(&bound))
        .await
        .unwrap()
        .unwrap();
    let images: Vec<&str> = (deployed.overlay.targets.iter())
        .map(|target| target.spec.container.image.as_str())
        .collect();
    assert_eq!(images, [bound.as_str()]);
    assert_eq!(fake.count("confirm"), 1);
}

#[tokio::test]
async fn a_patch_that_would_start_a_managed_volume_is_refused_before_any_lease() {
    let mut fake = Fake {
        births: true,
        ..Fake::with_plans(&[&[machine('1')]])
    };
    assert!(matches!(
        deploy(&mut fake).await,
        Err(PatchDeployError::Births { .. })
    ));
    assert_eq!(fake.count("acquire"), 0);
    assert_eq!(fake.count("confirm"), 0);
}

#[tokio::test]
async fn a_plan_that_keeps_growing_gives_up_with_every_lease_released() {
    let mut fake = Fake::with_plans(&[
        &[machine('1')],
        &[machine('1'), machine('2')],
        &[machine('1'), machine('2'), machine('3')],
        &[machine('1'), machine('2'), machine('3'), machine('4')],
    ]);
    assert!(matches!(
        deploy(&mut fake).await,
        Err(PatchDeployError::Unsettled)
    ));
    assert_eq!(fake.count("acquire"), fake.count("release"));
    assert_eq!(fake.count("confirm"), 0);
    // Every lease taken is planned under: the run never takes one it then drops unread.
    assert_eq!(fake.count("plan"), 3);
    assert_eq!(fake.count("acquire"), 3);
    assert_eq!(fake.log().last().map(String::as_str), Some("release 2"));
}

#[tokio::test]
async fn a_server_skipped_at_lease_time_gets_no_step() {
    let mut fake = Fake {
        down: BTreeSet::from([machine('2')]),
        ..Fake::with_plans(&[&[machine('1'), machine('2')], &[machine('1'), machine('2')]])
    };
    let deployed = deploy(&mut fake).await.unwrap().unwrap();
    assert_eq!(
        *fake.steps.lock().unwrap(),
        [(machine('1'), true), (machine('2'), false)]
    );
    assert_eq!(deployed.unreached, BTreeSet::from([machine('2')]));
}

/// A Server the plan couldn't read gets no step, so the run says which it was.
#[tokio::test]
async fn a_server_the_plan_could_not_read_is_reported_beside_a_success() {
    let mut fake = Fake {
        down: BTreeSet::from([machine('2')]),
        ..Fake::with_plans(&[&[machine('1')], &[machine('1')]])
    };
    let deployed = deploy(&mut fake).await.unwrap().unwrap();
    assert!(deployed.unreached.is_empty());
    assert_eq!(deployed.unread.omitted, [machine('2')]);
}

/// Only a Server that runs a copy of what changed can be on an old one, and a Service that
/// starts again elsewhere keeps the ID it has there.
#[test]
fn an_unread_server_counts_unless_its_record_shows_no_changed_service() {
    use ployz_core::{Row, RowOp, RuntimeChange, RuntimeRows};
    let server = crate::global_fixtures::machine('2', "machine-2");
    let copy = crate::global_fixtures::running_on(&server, 'c');
    let read = |ops| {
        let mut rows = RuntimeRows::new();
        for change in [
            RuntimeChange::Snapshot {
                entry: machine('1'),
            },
            RuntimeChange::Rows {
                ops,
                at: String::new(),
            },
            RuntimeChange::Ready,
        ] {
            rows.apply(change).unwrap();
        }
        rows.view().clone()
    };
    let id = copy.resolved_spec.service_id;
    let row = Row::Container(copy);
    let stopped = RowOp::Incomplete {
        kind: row.kind(),
        key: row.key(),
    };
    let known = Row::Machine(ployz_core::MachineRow {
        machine: server,
        membership: ployz_core::MembershipObservation::Up,
        membership_evidence: None,
        heard: None,
        joined_at: None,
    });
    let unread = RowOp::Incomplete {
        kind: known.kind(),
        key: known.key(),
    };
    let clear_of = |short: &BTreeSet<_>, ops, namespace: &str, service: Option<&str>| {
        let namespace = Namespace::parse(namespace).unwrap();
        super::clear(&read(ops), short, &namespace, |_, name| {
            service.is_none_or(|service| name.as_str() == service)
        })
        .contains(&machine('2'))
    };
    let clear = |ops, namespace: &str, service| clear_of(&BTreeSet::new(), ops, namespace, service);
    // A Server whose daemon stopped keeps its last rows, each marked incomplete.
    for ops in [
        vec![RowOp::Put(known.clone()), RowOp::Put(row.clone())],
        vec![
            RowOp::Put(known.clone()),
            RowOp::Put(row),
            stopped.clone(),
            unread.clone(),
        ],
    ] {
        assert!(!clear(ops.clone(), "app", Some("api")));
        assert!(!clear(ops.clone(), "app", None));
        assert!(clear(ops.clone(), "app", Some("web")));
        assert!(clear(ops.clone(), "shop", Some("api")));
        let ran_on = |server: char, namespace: &str| {
            let names = ["api", "web"].map(|name| ServiceName::parse(name).unwrap());
            super::ran_under(
                &read(ops.clone()),
                &BTreeSet::from([machine(server)]),
                &Namespace::parse(namespace).unwrap(),
                &BTreeSet::from(names),
            )
        };
        let api = ServiceName::parse("api").unwrap();
        assert_eq!(ran_on('2', "app"), BTreeMap::from([(api, id)]));
        assert_eq!(ran_on('2', "shop"), BTreeMap::new());
        // A Server that answered says itself what it runs, and its record can be older.
        assert_eq!(ran_on('3', "app"), BTreeMap::new());
    }
    // An entry that restarted since has none of its copies, and one that never decoded could
    // be any Service's.
    assert!(!clear(
        vec![RowOp::Put(known.clone()), unread],
        "app",
        Some("api")
    ));
    assert!(!clear(vec![], "app", Some("api")));
    assert!(!clear(
        vec![RowOp::Put(known.clone()), stopped],
        "app",
        Some("web")
    ));
    assert!(clear(vec![RowOp::Put(known.clone())], "app", Some("api")));
    // Its record can lag behind a copy it just got, which the Service is short of elsewhere.
    let answers = crate::global_fixtures::machine('1', "machine-1");
    let short_of = |asked| {
        let mut copy = crate::global_fixtures::running_on(&answers, 'd');
        copy.try_update(|parts| {
            parts.resolved_spec = crate::global_fixtures::replicated_copy(asked).1;
        })
        .unwrap();
        super::short(&ployz_core::derive_live_services(
            ployz_core::PartialResult {
                successes: vec![ployz_core::MachineSuccess {
                    machine_id: answers.id,
                    value: vec![copy],
                }],
                failures: Vec::new(),
                omissions: vec![machine('2')],
            },
        ))
    };
    assert!(short_of(1).is_empty());
    let short = short_of(2);
    let record = vec![RowOp::Put(known)];
    assert!(!clear_of(&short, record.clone(), "app", Some("api")));
    assert!(clear_of(&short, record.clone(), "app", Some("web")));
    assert!(clear_of(&short, record, "shop", Some("api")));
}

/// A new Service goes live while a Server is silent, unless that Server last ran its name or
/// its domain, or nobody knows what it ran.
#[test]
fn a_new_service_waits_only_for_a_silent_server_that_may_hold_its_name_or_domain() {
    use ployz_core::{HttpProtocol, IngressHost, PortPublication, Row, RowOp, RuntimeChange};
    let silent = crate::global_fixtures::machine('2', "machine-2");
    let public = |host: &str| PortPublication::Ingress {
        hostname: IngressHost::parse(host).unwrap(),
        load_balancer_port: std::num::NonZeroU16::new(443).unwrap(),
        container_port: std::num::NonZeroU16::new(80).unwrap(),
        http_protocol: HttpProtocol::Https,
        login: None,
    };
    let mut copy = crate::global_fixtures::running_on(&silent, 'c');
    copy.try_update(|parts| parts.resolved_spec.ports = vec![public("shop.example.com")])
        .unwrap();
    let ran = Row::Container(copy.clone());
    let unread = RowOp::Incomplete {
        kind: ran.kind(),
        key: ran.key(),
    };
    let record = vec![RowOp::Put(ran), unread];
    let kept = std::cell::RefCell::new(None);
    let ships = |ops: Option<Vec<RowOp>>, namespace: &str, name: &str, host: Option<&str>| {
        let rows = ops.map(|ops| {
            let mut rows = ployz_core::RuntimeRows::new();
            for change in [
                RuntimeChange::Snapshot {
                    entry: machine('1'),
                },
                RuntimeChange::Rows {
                    ops,
                    at: String::new(),
                },
                RuntimeChange::Ready,
            ] {
                rows.apply(change).unwrap();
            }
            rows.view().clone()
        });
        let mut live = super::Observed::of(
            Vec::new(),
            ployz_core::derive_live_services(ployz_core::PartialResult {
                successes: Vec::new(),
                failures: Vec::new(),
                omissions: vec![silent.id],
            }),
            rows,
        );
        live.kept.clone_from(&kept.borrow());
        let namespace = Namespace::parse(namespace).unwrap();
        let mut draft = copy.resolved_spec.to_requested();
        draft.name = ServiceName::parse(name).unwrap();
        draft.ports = host.map(public).into_iter().collect();
        let mut patch = Patch::empty(namespace.clone());
        patch.put_new(draft);
        let landed = ployz_core::patch::overlay(&patch, &live.base(&namespace));
        match landed.conflicts.as_slice() {
            [] => landed.targets.len() == 1,
            [conflict] => {
                assert_eq!(conflict.kind, ployz_core::patch::ConflictKind::Unread);
                false
            }
            more => panic!("one draft, one conflict: {more:?}"),
        }
    };
    let known = || Some(record.clone());
    assert!(ships(known(), "app", "web", None));
    assert!(ships(known(), "app", "web", Some("new.example.com")));
    assert!(
        ships(known(), "shop", "api", None),
        "names are per Namespace"
    );
    assert!(!ships(known(), "app", "api", None));
    assert!(!ships(known(), "shop", "web", Some("shop.example.com")));
    assert!(
        !ships(Some(vec![]), "app", "web", None),
        "the entry restarted"
    );
    assert!(!ships(None, "app", "web", None), "the entry can't be read");

    // The copies kept of what it ran outlive the entry's restart.
    let spec = ployz_core::PeerSpec {
        machine_id: silent.id,
        machine_name: silent.name.clone(),
        namespace: Namespace::parse("app").unwrap(),
        r#gen: Gen::FIRST,
        stopped: false,
        spec: copy.resolved_spec.clone(),
        copied_at: ployz_core::authority::Timestamp::now(),
    };
    let keeping = |whole| {
        let specs = vec![spec.clone()];
        let answer = ployz_core::PeerSpecs { specs, whole };
        *kept.borrow_mut() = Some(vec![answer].into());
    };
    keeping(vec![]);
    assert!(!ships(Some(vec![]), "app", "web", None), "one is missing");
    keeping(vec![silent.id]);
    for restarted in [Some(vec![]), None] {
        assert!(ships(restarted.clone(), "app", "web", None));
        assert!(!ships(restarted.clone(), "app", "api", None));
        assert!(!ships(restarted, "shop", "web", Some("shop.example.com")));
    }
}

#[tokio::test]
async fn a_lease_that_lapsed_while_the_run_planned_again_gets_no_step() {
    let mut fake = Fake {
        lapse: BTreeSet::from([machine('1')]),
        ..Fake::with_plans(&[&[machine('1'), machine('2')], &[machine('1'), machine('2')]])
    };
    let deployed = deploy(&mut fake).await.unwrap().unwrap();
    assert_eq!(
        *fake.steps.lock().unwrap(),
        [(machine('1'), false), (machine('2'), true)]
    );
    assert_eq!(deployed.held.get(&machine('1')), Some(&Held::Partial));
}

#[tokio::test]
async fn a_plan_with_nothing_to_do_signs_and_confirms_nothing() {
    let mut fake = Fake::with_plans(&[&[]]);
    assert!(deploy(&mut fake).await.unwrap().is_none());
    assert_eq!(fake.count("acquire"), 0);
    assert_eq!(fake.count("confirm"), 0);
}

/// A run leases every Server its plan sends to, not only those its operations run on: a
/// pre-start snapshot of another Service's Volume goes to that Volume's Server, which
/// refuses an unleased step from a run that holds others.
#[test]
fn a_run_leases_the_server_a_pre_start_snapshot_is_taken_on() {
    use crate::global_fixtures::running_on;
    let namespace = Namespace::parse("app").unwrap();
    let edge = crate::global_fixtures::machine('1', "edge");
    let data = crate::global_fixtures::machine('2', "data");
    let mut db: ployz_core::RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "db",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "postgres:18", "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {"kind": "provisioned", "name": "data", "maximum_bytes": 1_073_741_824}}],
        "mounts": [{"volume": "data", "target": "/var/lib/postgresql"}],
    }))
    .unwrap();
    db.mount_graph = db.mount_graph.scope_to_namespace(&namespace).unwrap();
    let db = db
        .to_resolved(service_id('d'), ResolvedUpdateConfig::default())
        .unwrap();
    let mut web = requested(ServiceMode::Replicated {
        replicas: std::num::NonZeroU32::new(1).unwrap(),
    });
    web.name = ServiceName::parse("web").unwrap();
    let web = web
        .to_resolved(
            service_id('a'),
            ResolvedUpdateConfig {
                snapshot_before_start: vec![db.name.clone()],
                ..ResolvedUpdateConfig::default()
            },
        )
        .unwrap();
    let copy =
        |machine: &ployz_core::Machine, hex: char, spec: &ployz_core::ResolvedServiceSpec| {
            let mut copy = running_on(machine, hex);
            copy.try_update(|parts| parts.resolved_spec = spec.clone())
                .unwrap();
            copy
        };
    let snapshot = crate::deploy::DeploySnapshot {
        machines: [&edge, &data]
            .into_iter()
            .map(|machine| {
                ployz_core::MachineObservation::new(
                    machine.clone(),
                    ployz_core::MembershipObservation::Up,
                )
            })
            .collect(),
        containers: vec![copy(&edge, '1', &web), copy(&data, '2', &db)],
        ..Default::default()
    };
    let mut patch = Patch::empty(namespace.clone());
    patch.stage(
        service_id('a'),
        web.name.clone(),
        Edit::Image(Change {
            from: web.container.image.clone(),
            to: "ghcr.io/getployz/api:2".into(),
        }),
    );
    let base = Base::of([&web, &db], true);
    let intent = ployz_core::patch::overlay(&patch, &base)
        .intent(
            &base,
            &BTreeSet::new(),
            namespace,
            ployz_core::PlanOptions::default(),
        )
        .unwrap()
        .unwrap();
    let plan = crate::deploy::plan_deploy(&intent, &snapshot).unwrap();
    let operated: BTreeSet<MachineId> = (plan.preview().operations.iter())
        .map(|row| row.machine_id)
        .collect();
    assert_eq!(operated, BTreeSet::from([edge.id]));
    let planned = super::planned(plan, crate::deploy::pipeline::CensusTail::default());
    assert_eq!(planned.touched, BTreeSet::from([edge.id, data.id]));
}

/// A new pre-deploy container clears the last one, which stays on the Server it ran on.
#[test]
fn a_run_leases_the_server_the_last_pre_deploy_container_is_on() {
    let namespace = Namespace::parse("app").unwrap();
    let runs = fixture('1', "runs");
    let mut ran = fixture('2', "ran");
    ran.accepts_services = false;
    let mut web = requested(ServiceMode::Global);
    web.pre_deploy = Some(ployz_core::PreDeployHook {
        command: vec!["migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let web = web
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let mut copy = running_on(&runs, '1');
    copy.try_update(|parts| parts.resolved_spec = web.clone())
        .unwrap();
    let mut hook = running_on(&ran, '2');
    hook.try_update(|parts| {
        parts.resolved_spec = web.clone();
        parts.kind = ployz_core::ContainerKind::PreDeployHook;
        parts.runtime = ployz_core::ContainerRuntimeObservation::Exited { code: 0 };
    })
    .unwrap();
    let snapshot = crate::deploy::DeploySnapshot {
        machines: [&runs, &ran]
            .map(|machine| {
                ployz_core::MachineObservation::new(
                    machine.clone(),
                    ployz_core::MembershipObservation::Up,
                )
            })
            .into(),
        containers: vec![copy, hook],
        ..Default::default()
    };
    let mut patch = Patch::empty(namespace.clone());
    patch.stage(
        service_id('a'),
        web.name.clone(),
        Edit::Image(Change {
            from: web.container.image.clone(),
            to: "ghcr.io/getployz/api:2".into(),
        }),
    );
    let base = Base::of([&web], true);
    let intent = ployz_core::patch::overlay(&patch, &base)
        .intent(
            &base,
            &BTreeSet::new(),
            namespace,
            ployz_core::PlanOptions::default(),
        )
        .unwrap()
        .unwrap();
    let plan = crate::deploy::plan_deploy(&intent, &snapshot).unwrap();
    assert_eq!(plan.servers(), BTreeSet::from([runs.id, ran.id]));
}

fn data() -> DockerVolumeName {
    DockerVolumeName::parse("shop--production_data").unwrap()
}

/// Two Servers, the plan touching only the first and making `data`'s first copy there,
/// each holding the copies `copies` gives it.
fn first_copy_on_one_of_two(copies: &[(char, &[DockerVolumeName])]) -> Fake {
    Fake {
        births: true,
        servers: BTreeSet::from([machine('1'), machine('2')]),
        copies: (copies.iter())
            .map(|(server, names)| (machine(*server), names.to_vec()))
            .collect(),
        ..Fake::with_plans(&[&[machine('1')], &[machine('1')]])
    }
}

async fn deploy_first_copy(fake: &mut Fake) -> Result<Option<super::Deployed>, PatchDeployError> {
    let signer = Signer::from_seed(&[7; 32]);
    let first = super::FirstCopies::from([(data(), machine('1'))]);
    run(
        fake,
        &bump(),
        Approval::Key(&signer),
        &CancellationToken::new(),
        None,
        &first,
        &super::Beside::default(),
    )
    .await
}

#[tokio::test]
async fn a_first_copy_leases_every_server_though_the_plan_touches_one() {
    let mut fake = first_copy_on_one_of_two(&[('1', &[]), ('2', &[])]);
    let deployed = deploy_first_copy(&mut fake).await.unwrap().unwrap();
    assert_eq!(
        deployed.held.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([machine('1'), machine('2')])
    );
    assert_eq!(fake.count("confirm"), 1);
}

#[tokio::test]
async fn a_first_copy_is_refused_when_another_server_already_holds_the_volume() {
    let mut fake = first_copy_on_one_of_two(&[('1', &[]), ('2', &[data()])]);
    let refused = deploy_first_copy(&mut fake).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::CopyElsewhere { volume, machines })
            if *volume == data() && *machines == [machine('2')]),
        "{refused:?}"
    );
    assert_eq!(fake.count("confirm"), 0);
    assert_eq!(fake.count("release"), fake.count("acquire"));
}

#[tokio::test]
async fn a_first_copy_is_refused_when_a_server_that_could_hold_it_lists_nothing() {
    let mut fake = first_copy_on_one_of_two(&[('1', &[])]);
    let refused = deploy_first_copy(&mut fake).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::FirstCopyUnread { machines })
            if *machines == [machine('2')]),
        "{refused:?}"
    );
    assert_eq!(fake.count("confirm"), 0);
    assert_eq!(fake.count("release"), fake.count("acquire"));
}

/// A Service whose running copy dropped a secret its stopped copy still holds, and another
/// Service given that secret.
#[test]
fn a_secret_only_a_stopped_copy_holds_is_still_named_as_its_service_s() {
    let namespace = Namespace::parse("app").unwrap();
    let owner = uuid::Uuid::from_u128(2);
    let identity = |service| ployz_core::SealedIdentity {
        organization: "standalone".into(),
        environment: namespace.environment_id(),
        service,
    };
    let password = ployz_core::SealedValue {
        sealed: ployz_core::Ciphertext::from_bytes(vec![7; 64]),
        scope: ployz_core::SealedScope::Service(owner),
        key: "DB_PASSWORD".into(),
    };
    let spec = |id, name: &str| {
        let mut spec = requested(ServiceMode::Global);
        spec.name = ServiceName::parse(name).unwrap();
        spec.to_resolved(service_id(id), ResolvedUpdateConfig::default())
            .unwrap()
    };
    let mut held = spec('b', "db");
    held.container.sealed_identity = Some(identity(owner));
    held.container.environment.insert(
        "DB_PASSWORD".into(),
        ployz_core::EnvValue::Sealed(password.clone()),
    );
    let on = crate::global_fixtures::machine('1', "one");
    let copy = |hex, spec: &ployz_core::ResolvedServiceSpec, stopped: bool| {
        let mut copy = crate::global_fixtures::running_on(&on, hex);
        copy.try_update(|parts| {
            parts.resolved_spec = spec.clone();
            if stopped {
                parts.runtime = ployz_core::ContainerRuntimeObservation::Exited { code: 0 };
            }
        })
        .unwrap();
        copy
    };
    let live = super::Observed::of(
        Vec::new(),
        ployz_core::derive_live_services(ployz_core::PartialResult {
            successes: vec![ployz_core::MachineSuccess {
                machine_id: on.id,
                value: vec![
                    copy('1', &spec('a', "web"), false),
                    copy('2', &spec('b', "db"), false),
                    copy('3', &held, true),
                ],
            }],
            failures: Vec::new(),
            omissions: Vec::new(),
        }),
        None,
    );
    let mut patch = Patch::empty(namespace.clone());
    patch.stage(
        service_id('a'),
        ServiceName::parse("web").unwrap(),
        Edit::Var {
            key: "URL".into(),
            from: None,
            to: Some(ployz_core::EnvValue::Template(ployz_core::Template {
                template: vec![ployz_core::EnvPart::Sealed(password)],
            })),
        },
    );
    let said: Vec<String> =
        ployz_core::patch::confirm::signed_lines(&patch, &live.base(&namespace), &BTreeSet::new())
            .iter()
            .map(ToString::to_string)
            .collect();
    assert!(
        (said.iter()).any(|line| line.ends_with("reads db's secrets: DB_PASSWORD")),
        "{said:?}"
    );
    // The Patch itself still lands on what runs.
    let base = live.base(&namespace);
    assert!((base.services()).all(|(_, _, specs)| specs.len() == 1));
}

/// Which images say what a Service is now, and whether it runs a replaced copy beside them,
/// from each routed copy's `(Server, image, gen)`, an image ending in `?` not routed yet and
/// one ending in `!` out of rotation.
fn images(mode: ServiceMode, copies: &[(char, &str, u64)]) -> (BTreeSet<String>, bool) {
    let copies: Vec<_> = (copies.iter().zip('0'..))
        .map(|((server, image, made), id)| {
            let mut copy = running_on(&fixture(*server, "s"), id);
            copy.try_update(|parts| {
                let mut spec = requested(mode.clone());
                spec.container.image = image.trim_end_matches(['?', '!']).into();
                parts.resolved_spec = spec
                    .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
                    .unwrap();
                parts.rotation = match image.chars().last() {
                    Some('?') => None,
                    Some('!') => Some(CopyRotation::Out),
                    _ => Some(CopyRotation::In),
                };
                parts.r#gen = Some(Gen::new(*made));
            })
            .unwrap();
            copy
        })
        .collect();
    let copies: Vec<_> = copies.iter().collect();
    let replaced = super::runs_a_replaced_copy(&copies);
    let now = (current(copies))
        .map(|copy| copy.resolved_spec.container.image.clone())
        .collect();
    (now, replaced)
}

#[test]
fn a_version_that_serves_whole_is_what_its_service_is_beside_the_old_copies_kept() {
    let three = ServiceMode::Replicated {
        replicas: 3.try_into().unwrap(),
    };
    let one = ServiceMode::Replicated {
        replicas: 1.try_into().unwrap(),
    };
    for (why, mode, copies, expected, replaced) in [
        (
            "a Deploy kept old copies for a Server that is off",
            &three,
            &[
                ('1', "a", 1),
                ('3', "a", 1),
                ('1', "b", 2),
                ('1', "b", 2),
                ('3', "b", 2),
            ][..],
            &["b"][..],
            true,
        ),
        (
            "and the next one replaced only its copies",
            &one,
            &[('1', "a", 1), ('1', "c", 3)],
            &["c"],
            true,
        ),
        (
            "the Server came back with its old copy",
            &one,
            &[('1', "b", 2), ('2', "a", 1)],
            &["b"],
            true,
        ),
        (
            "a Deploy stopped partway",
            &three,
            &[('1', "b", 2), ('3', "b", 2), ('2', "a", 1)],
            &["a", "b"],
            false,
        ),
        (
            "the new copy isn't routed",
            &one,
            &[('1', "a", 1), ('1', "b?", 2)],
            &["a", "b"],
            false,
        ),
        (
            "two versions are as new",
            &one,
            &[('1', "b", 2), ('2', "c", 2)],
            &["b", "c"],
            false,
        ),
        (
            "a Server of a Global Service came back and took its old copy out",
            &ServiceMode::Global,
            &[('1', "b", 2), ('1', "a!", 1), ('2', "a!", 1)],
            &["b"],
            true,
        ),
        (
            "a Server of a Global Service runs only the old one",
            &ServiceMode::Global,
            &[('1', "b", 2), ('2', "a", 1)],
            &["a", "b"],
            false,
        ),
        (
            "every Server of a Global Service runs the new one",
            &ServiceMode::Global,
            &[('1', "b", 2), ('2', "b", 2), ('2', "a", 1)],
            &["b"],
            true,
        ),
        (
            "a Deploy kept its own version's older copy out of rotation",
            &one,
            &[('1', "a!", 1), ('1', "a", 3)],
            &["a"],
            true,
        ),
        (
            "nothing is left over",
            &one,
            &[('1', "a", 1)],
            &["a"],
            false,
        ),
    ] {
        let expected: BTreeSet<String> = expected.iter().map(ToString::to_string).collect();
        assert_eq!(images(mode.clone(), copies), (expected, replaced), "{why}");
    }
}

/// A replaced copy that never held db's password still runs beside the newest, which does. Each
/// deploy that keeps the password gives it to a Service one running copy of which couldn't open it.
#[test]
fn a_replaced_copy_that_still_runs_counts_as_running_for_what_a_deploy_opens() {
    let namespace = Namespace::parse("app").unwrap();
    let identity = |service: u128| ployz_core::SealedIdentity {
        organization: "standalone".into(),
        environment: namespace.environment_id(),
        service: uuid::Uuid::from_u128(service),
    };
    let password = ployz_core::EnvValue::Template(ployz_core::Template {
        template: vec![ployz_core::EnvPart::Sealed(ployz_core::SealedValue {
            sealed: ployz_core::Ciphertext::from_bytes(vec![7; 64]),
            scope: ployz_core::SealedScope::Service(uuid::Uuid::from_u128(2)),
            key: "DB_PASSWORD".into(),
        })],
    });
    let one = ServiceMode::Replicated {
        replicas: 1.try_into().unwrap(),
    };
    let spec = |id, name: &str, service, holds: bool| {
        let mut spec = requested(one.clone());
        spec.name = ServiceName::parse(name).unwrap();
        spec.container.sealed_identity = Some(identity(service));
        if holds {
            (spec.container.environment).insert("URL".into(), password.clone());
        }
        spec.to_resolved(service_id(id), ResolvedUpdateConfig::default())
            .unwrap()
    };
    let on = crate::global_fixtures::machine('1', "one");
    let copy = |hex, spec: &ployz_core::ResolvedServiceSpec, made| {
        let mut copy = running_on(&on, hex);
        copy.try_update(|parts| {
            parts.resolved_spec = spec.clone();
            parts.rotation = Some(CopyRotation::In);
            parts.r#gen = Some(Gen::new(made));
        })
        .unwrap();
        copy
    };
    let said = |older: bool| {
        let mut value = vec![
            copy('2', &spec('a', "web", 1, true), 2),
            copy('3', &spec('b', "db", 2, false), 1),
        ];
        if older {
            value.push(copy('1', &spec('a', "web", 1, false), 1));
        }
        let live = super::Observed::of(
            Vec::new(),
            ployz_core::derive_live_services(ployz_core::PartialResult {
                successes: vec![ployz_core::MachineSuccess {
                    machine_id: on.id,
                    value,
                }],
                failures: Vec::new(),
                omissions: Vec::new(),
            }),
            None,
        );
        let mut patch = Patch::empty(namespace.clone());
        patch.stage(
            service_id('a'),
            ServiceName::parse("web").unwrap(),
            Edit::Var {
                key: "LOG_LEVEL".into(),
                from: None,
                to: Some(ployz_core::EnvValue::Text("debug".into())),
            },
        );
        ployz_core::patch::confirm::signed_lines(&patch, &live.base(&namespace), &BTreeSet::new())
            .iter()
            .any(|line| {
                line.to_string()
                    .ends_with("reads db's secrets: DB_PASSWORD")
            })
    };
    assert!(said(true), "the older copy couldn't open it");
    assert!(!said(false), "every running copy opened it already");
}

/// Volume `name` on Server 1, restored when `restored`.
fn mounted(name: &str, restored: bool) -> MountedVolume {
    let mut birth = serde_json::json!({
        "namespace": "shop--production", "name": name, "made_at": 1000, "nonce": "0".repeat(32),
    });
    if restored {
        birth["restored"] = true.into();
        birth["first_on"] = "1".repeat(32).into();
    }
    serde_json::from_value(serde_json::json!({"name": name, "maximum_bytes": 1024, "birth": birth}))
        .unwrap()
}

/// The Service, one copy of it, on `volume`.
fn on(volume: &MountedVolume, image: &str) -> RequestedServiceSpec {
    let mut spec = serde_json::to_value(requested(ServiceMode::Replicated {
        replicas: std::num::NonZeroU32::MIN,
    }))
    .unwrap();
    spec["container"]["image"] = format!("{image}@sha256:{}", "2".repeat(64)).into();
    spec["volumes"] = serde_json::json!([{"reference": "data", "source": {
        "kind": "provisioned", "name": volume.name, "maximum_bytes": volume.maximum_bytes,
        "birth": volume.birth,
    }}]);
    spec["mounts"] = serde_json::json!([{"volume": "data", "target": "/data"}]);
    let mut spec: RequestedServiceSpec = serde_json::from_value(spec).unwrap();
    let namespace = Namespace::parse("shop--production").unwrap();
    spec.mount_graph = spec.mount_graph.scope_to_namespace(&namespace).unwrap();
    spec
}

fn switch() -> Patch {
    let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
    patch.stage(
        service_id('a'),
        ServiceName::parse("api").unwrap(),
        Edit::Volume {
            target: ployz_core::ContainerPath::parse("/data").unwrap(),
            from: Box::new(mounted("data", false)),
            to: Box::new(mounted("data-2", true)),
        },
    );
    patch
}

/// A copy into the new Volume and [`switch`] of what runs, under one signature.
fn signed_switch() -> FillMount {
    let copy = serde_json::from_value(serde_json::json!({
        "cluster": SealingPublicKey::from_bytes([1; 32]),
        "namespace": "shop--production",
        "machine": "1".repeat(32),
        "source": "shop--production_data",
        "point": "42",
        "taken_at": 900,
        "into": "shop--production_data-2",
        "birth": mounted("data-2", true).birth,
        "operation": "0f8fad5bd9cb469fa16570867728950e",
        "issued_at": 1000,
        "expires_at": 601_000,
    }))
    .unwrap();
    let running = on(&mounted("data", false), "db")
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let landed = overlay(&switch(), &Base::of(&[running], true));
    assert!(landed.conflicts.is_empty(), "{landed:?}");
    let terms = FillMountTerms {
        copy,
        specs: (landed.targets.into_iter())
            .map(|target| target.spec)
            .collect(),
    };
    let signer = Signer::from_seed(&[7; 32]);
    let draft = terms.draft(SignerKey::from(signer.public())).unwrap();
    let bundle = Signed::sign(&draft.bundle, &signer).unwrap();
    draft.signed(&bundle).unwrap()
}

/// The answer of a Server whose new Volume is whole.
fn filled() -> Result<VolumeCopyView, RpcError> {
    let origin = VolumeOrigin::of(&mounted("data-2", true).birth).unwrap();
    Ok(VolumeCopyView::of(Some(ployz_core::VolumeCopy::Root {
        readonly: false,
        newest: None,
        origin: Some(origin),
    })))
}

async fn fill_and_switch(fake: &mut Fake) -> Result<Option<super::Deployed>, PatchDeployError> {
    let cancellation = CancellationToken::new();
    let beside = (&switch(), &Beside::default());
    fill_and_run(fake, beside, &signed_switch(), &cancellation, None).await
}

fn on_old_volume(plans: usize) -> Fake {
    let one: &[MachineId] = &[machine('1')];
    Fake {
        runs: Mutex::new([on(&mounted("data", false), "db")].into()),
        ..Fake::with_plans(&vec![one; plans])
    }
}

#[tokio::test(start_paused = true)]
async fn a_service_switches_only_once_its_new_volume_is_whole_and_a_second_run_does_nothing() {
    let mut fake = on_old_volume(3);
    fake.fills = Mutex::new([Ok(VolumeCopyView::of(None)), filled()].into());
    fill_and_switch(&mut fake).await.unwrap().unwrap();
    assert_eq!(
        fake.log(),
        [
            "read",
            "plan",
            "fill 1",
            "fill 1",
            "read",
            "plan",
            "acquire 1",
            "read",
            "plan",
            "confirm",
            "release 1"
        ]
    );

    let mut again = on_old_volume(0);
    again.runs = Mutex::new([on(&mounted("data-2", true), "db")].into());
    assert!(fill_and_switch(&mut again).await.unwrap().is_none());
    assert_eq!(again.count("fill") + again.count("confirm"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_service_keeps_running_when_its_new_volume_does_not_fill() {
    let mut fake = on_old_volume(1);
    let full = RpcError::invalid_argument("the disk is full");
    fake.fills = Mutex::new([Ok(VolumeCopyView::of(None)), Err(full)].into());
    let refused = fill_and_switch(&mut fake).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::Fill { volume, .. }) if volume == "data-2"),
        "{refused:?}"
    );
    assert_eq!(fake.count("acquire") + fake.count("confirm"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_service_changed_after_the_signature_keeps_running_as_it_was_changed() {
    let changed = || on(&mounted("data", false), "db-changed");
    for (why, runs, fills) in [
        ("before the fill", vec![changed()], 0),
        (
            "while it filled",
            vec![on(&mounted("data", false), "db"), changed()],
            1,
        ),
    ] {
        let mut fake = on_old_volume(3);
        fake.runs = Mutex::new(runs.into());
        fake.fills = Mutex::new([filled()].into());
        let refused = fill_and_switch(&mut fake).await;
        assert!(
            matches!(&refused, Err(PatchDeployError::Changed { .. })),
            "{why}: {refused:?}"
        );
        assert_eq!(fake.count("fill"), fills, "{why}");
        assert_eq!(fake.count("confirm"), 0, "{why}");
        assert_eq!(fake.count("acquire"), fake.count("release"), "{why}");
    }
}

/// What a lost Server ran is in no read, so both what a person signs and what runs after the
/// fill come from the kept spec: the same Service, on the new Volume.
#[tokio::test]
async fn a_service_only_a_lost_server_ran_lands_on_the_volume_its_backup_fills() {
    let kept = on(&mounted("data", false), "db")
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let returning = Beside {
        returning: vec![kept.clone()],
        ..Beside::default()
    };
    let lost = || Fake {
        lost: true,
        ..on_old_volume(1)
    };
    let filling = FirstCopies::from([(mounted("data-2", true).name, machine('1'))]);
    let beside = (&returning, Unwell::LeftOut);
    let planned = plan(&mut lost(), &switch(), &filling, beside, 1).await;
    let (landed, ..) = planned.unwrap().unwrap();
    let [target] = &landed.targets[..] else {
        panic!("{landed:?}");
    };
    let mut expected = kept.to_requested();
    let edit = Edit::Volume {
        target: ployz_core::ContainerPath::parse("/data").unwrap(),
        from: Box::new(mounted("data", false)),
        to: Box::new(mounted("data-2", true)),
    };
    edit.land(&mut expected).unwrap();
    assert_eq!(target.service_id, Some(kept.service_id));
    assert_eq!(target.spec, expected);

    let copy = serde_json::json!({
        "cluster": SealingPublicKey::from_bytes([1; 32]),
        "namespace": "shop--production",
        "proposal": { "operation": "0f8fad5bd9cb469fa16570867728950e", "index": 0 },
        "signer": SignerKey::Device(ployz_core::DeviceKey::from_bytes([7; 32])),
        "machine": machine('1'),
        "source": "shop--production_data",
        "origin": VolumeOrigin::of(&mounted("data", false).birth).unwrap(),
        "point": "42",
        "taken_at": 900,
        "into": "shop--production_data-2",
        "birth": mounted("data-2", true).birth,
    });
    let step = serde_json::json!({ "body": copy.to_string(), "signatures": [] });
    let unsigned = FillMount {
        copy: serde_json::from_value(copy).unwrap(),
        step: serde_json::from_value(step).unwrap(),
        versions: Vec::new(),
    };
    let mut fake = lost();
    let onto = (&switch(), &returning);
    let refused = fill_and_run(&mut fake, onto, &unsigned, &CancellationToken::new(), None).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::Changed { .. })),
        "nobody signed for it: {refused:?}"
    );
    assert_eq!(fake.count("fill") + fake.count("acquire"), 0);
}

#[tokio::test]
async fn a_volume_change_is_refused_under_a_rule_or_across_servers_before_any_change() {
    let api = || BTreeSet::from([ServiceName::parse("api").unwrap()]);
    let mut ruled = on_old_volume(2);
    ruled.ruled = api();
    let refused = deploy_patch(&mut ruled, &switch()).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::AutoDeploys { service }) if api().contains(service)),
        "{refused:?}"
    );
    let mut elsewhere = on_old_volume(2);
    elsewhere.moves = api();
    let refused = deploy_patch(&mut elsewhere, &switch()).await;
    assert!(
        matches!(&refused, Err(PatchDeployError::VolumeElsewhere { service }) if api().contains(service)),
        "{refused:?}"
    );
    for fake in [&ruled, &elsewhere] {
        assert_eq!(fake.count("acquire") + fake.count("confirm"), 0);
    }

    let mut bumped = Fake::with_plans(&[&[machine('1')], &[machine('1')]]);
    bumped.ruled = api();
    bumped.moves = api();
    assert!(
        deploy(&mut bumped).await.unwrap().is_some(),
        "any other change deploys as before"
    );
}

/// What the Servers run of `api` from its copies' `(volume, rotation, held for a stopped run)`,
/// oldest first, each one replaced by the next.
fn copies_on(copies: &[(&str, CopyRotation, bool)]) -> super::Observed {
    let server = fixture('1', "s");
    let value = (copies.iter().zip('1'..))
        .map(|((volume, rotation, held), hex)| {
            let mut copy = running_on(&server, hex);
            copy.try_update(|parts| {
                parts.namespace = Namespace::parse("shop--production").unwrap();
                parts.resolved_spec = on(&mounted(volume, false), "db")
                    .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
                    .unwrap();
                parts.rotation = Some(rotation.clone());
                if *held {
                    parts.runtime = ployz_core::ContainerRuntimeObservation::Exited { code: 0 };
                    parts.handed_off = Some(DeploymentLogId::parse("cut-short").unwrap());
                    parts.replaced_by =
                        Some(ployz_core::ContainerId::parse("2".repeat(64)).unwrap());
                }
            })
            .unwrap();
            copy
        })
        .collect();
    super::Observed::of(
        Vec::new(),
        ployz_core::derive_live_services(ployz_core::PartialResult {
            successes: vec![ployz_core::MachineSuccess {
                machine_id: server.id,
                value,
            }],
            failures: Vec::new(),
            omissions: Vec::new(),
        }),
        None,
    )
}

/// A switch cut short after its new copy started reads as on the new Volume, though nothing
/// reaches that copy and the next Deploy brings the old one back.
#[test]
fn a_switch_is_finished_only_once_its_new_copy_is_in_service() {
    use super::Stand;
    let namespace = Namespace::parse("shop--production").unwrap();
    let held = CopyRotation::Held(DeploymentLogId::parse("cut-short").unwrap());
    let old = ("data", held, true);
    let new = |rotation| ("data-2", rotation, false);
    let name = |spec: &ployz_core::ResolvedServiceSpec| {
        let source = &spec.volume_graph().mounted_volumes().next().unwrap().source;
        source.declared_name().map(ToString::to_string)
    };
    let onto = mounted("data-2", false).birth;
    for (why, copies, still_on, stand, put_back) in [
        (
            "cut before the new copy",
            vec![old.clone()],
            Some("data"),
            Stand::Down,
            true,
        ),
        (
            "cut before the new copy is in service",
            vec![old.clone(), new(CopyRotation::Pending)],
            Some("data"),
            Stand::Unreached,
            true,
        ),
        (
            "cut before the old copy is removed",
            vec![old, new(CopyRotation::In)],
            None,
            Stand::Switched,
            false,
        ),
        (
            "finished",
            vec![new(CopyRotation::In)],
            None,
            Stand::Switched,
            true,
        ),
        (
            "put back",
            vec![("data", CopyRotation::In, false)],
            None,
            Stand::Back,
            true,
        ),
        (
            "put back, and not reached yet",
            vec![("data", CopyRotation::Pending, false)],
            None,
            Stand::Unsettled,
            true,
        ),
    ] {
        let live = copies_on(&copies);
        let on = (live.handed_off(&namespace, service_id('a'))).and_then(name);
        assert_eq!(on.as_deref(), still_on, "{why}");
        assert_eq!(
            live.waits_for_deploy(&namespace, service_id('a')),
            copies.iter().any(|copy| copy.1 == CopyRotation::Pending),
            "{why}"
        );
        assert_eq!(
            live.stand(&namespace, service_id('a'), &onto),
            stand,
            "{why}"
        );
        assert_eq!(
            live.base(&namespace).placeable().count() == 1,
            put_back,
            "{why}"
        );
    }
}
