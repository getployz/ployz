//! Deploy on push as a person sees and stops it: each branch's rule with what every Server it
//! names said of it, and the signed generation that ends it.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    MachineFailure, MachineId, MachineObservation, Namespace, RpcError, RuleId, RuleInstall,
    ServiceName,
    authority::{AutoDeployRule, RuleBasis, Signed, Signer, SignerKey, Timestamp},
};

use super::rules::{self, Answers, RuleHandedOut};
use crate::connect::Client;

/// One generation of a branch's rule.
#[derive(Clone, Debug)]
struct Generation {
    install: RuleInstall,
    body: AutoDeployRule,
    /// The Server that answered with it, or `None` for one known from before the read.
    holder: Option<MachineId>,
}

/// What a Server a rule names said of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Said {
    /// It holds a generation that deploys pushes, newest or not.
    On,
    /// It holds the newest generation, and that one ends the rule.
    Ended,
    /// It didn't answer, or answered without the rule.
    Nothing,
}

/// Whether pushes to a branch deploy, by what its Servers said.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BranchState {
    /// No Server is known to hold an end of the rule.
    On,
    /// A Server took the end, and another the rule names hasn't said that it holds it.
    TurningOff,
    /// Every Server the rule names said that it holds the end.
    Off,
}

/// One branch's rule, and what every Server it names said of it.
#[derive(Clone, Debug)]
pub struct BranchRule {
    known: Vec<Generation>,
    newest: Generation,
    servers: BTreeMap<MachineId, Said>,
}

impl BranchRule {
    /// What `known` says of one rule, `None` when it is empty. A Server the Cluster no longer
    /// lists has nothing to confirm.
    fn told(known: Vec<Generation>, listed: &BTreeSet<MachineId>) -> Option<Self> {
        let newest = (known.iter())
            .max_by_key(|one| (one.body.generation, !one.body.ended))?
            .clone();
        let said = |machine: MachineId| {
            let held = || (known.iter()).filter(move |one| one.holder == Some(machine));
            if held().any(|one| !one.body.ended && one.body.machines.contains(&machine)) {
                Said::On
            } else if held()
                .any(|one| one.body.ended && one.body.generation == newest.body.generation)
            {
                Said::Ended
            } else {
                Said::Nothing
            }
        };
        let servers = (known.iter())
            .flat_map(|one| &one.body.machines)
            .filter(|machine| listed.contains(machine))
            .map(|machine| (*machine, said(*machine)))
            .collect();
        Some(Self {
            known,
            newest,
            servers,
        })
    }

    #[must_use]
    pub fn state(&self) -> BranchState {
        match self.newest.body.ended {
            false => BranchState::On,
            true if self.servers.values().all(|said| *said == Said::Ended) => BranchState::Off,
            true => BranchState::TurningOff,
        }
    }

    /// The Servers that still deploy each push.
    pub fn on(&self) -> impl Iterator<Item = MachineId> {
        self.that_said(Said::On)
    }

    /// The Servers that didn't say whether they still deploy it.
    pub fn silent(&self) -> impl Iterator<Item = MachineId> {
        self.that_said(Said::Nothing)
    }

    fn that_said(&self, wanted: Said) -> impl Iterator<Item = MachineId> {
        (self.servers.iter())
            .filter(move |(_, said)| **said == wanted)
            .map(|(machine, _)| *machine)
    }

    /// Whether someone signed this on again after `earlier` was read.
    #[must_use]
    pub fn on_again_since(&self, earlier: &Self) -> bool {
        self.state() == BranchState::On
            && self.newest.body.generation > earlier.newest.body.generation
    }

    #[must_use]
    pub fn namespace(&self) -> &Namespace {
        &self.newest.body.namespace
    }

    /// `owner/name` and the branch, as the person who signed it read them.
    #[must_use]
    pub fn source(&self) -> (&str, &str) {
        (self.newest.body.source.github())
            .map_or(("", ""), |source| (&source.repository, &source.branch))
    }

    pub fn services(&self) -> impl Iterator<Item = &ServiceName> {
        (self.newest.body.services.iter()).map(|service| &service.name)
    }

    /// The generation that ends this rule, signed by `signer`. One that already ended is
    /// handed out as it is, for the Servers that missed it.
    fn ending(&self, signer: &Signer) -> Result<Generation, RpcError> {
        let Generation { install, body, .. } = &self.newest;
        if body.ended {
            return Ok(self.newest.clone());
        }
        let basis = RuleBasis {
            namespace: body.namespace.clone(),
            rules: vec![install.rule.clone()],
            sources: Vec::new(),
            images: Vec::new(),
            target: Vec::new(),
            volumes: Default::default(),
            minted: Default::default(),
        };
        let device = SignerKey::Device(signer.public().into());
        let end = AutoDeployRule::ending(&basis, body.rule, Timestamp::now(), device)
            .map_err(|error| RpcError::internal(error.to_string()))?;
        let rule =
            Signed::sign(&end, signer).map_err(|error| RpcError::internal(error.to_string()))?;
        Ok(Generation {
            install: RuleInstall {
                rule,
                templates: install.templates.clone(),
            },
            body: end,
            holder: None,
        })
    }
}

/// Every branch rule the Servers that answered hold, ended or not, and those that didn't.
#[derive(Clone, Debug)]
pub struct BranchRules {
    pub rules: Vec<BranchRule>,
    pub machines: Vec<MachineObservation>,
    pub failures: Vec<MachineFailure<RpcError>>,
}

/// Read every branch rule from every Server.
///
/// # Errors
/// Returns when no Server lists its rules.
pub async fn read(client: &mut Client) -> Result<BranchRules, RpcError> {
    read_knowing(client, Vec::new()).await
}

/// [`read`], where a rule in `before` stays though no Server answers with it.
async fn read_knowing(
    client: &mut Client,
    before: Vec<Generation>,
) -> Result<BranchRules, RpcError> {
    let Answers {
        machines,
        held,
        failures,
    } = rules::ask_all(client).await?;
    let mut known: BTreeMap<RuleId, Vec<Generation>> = BTreeMap::new();
    let answered = held.into_iter().flat_map(|(machine, installs)| {
        installs.into_iter().filter_map(move |install| {
            Some(Generation {
                body: install.rule.open().ok()?,
                install,
                holder: Some(machine),
            })
        })
    });
    for one in before.into_iter().chain(answered) {
        if rules::pushed_from(&one.body).is_some() && one.body.preview.is_none() {
            known.entry(one.body.rule).or_default().push(one);
        }
    }
    let listed = machines.iter().map(|machine| machine.machine.id).collect();
    Ok(BranchRules {
        rules: (known.into_values())
            .filter_map(|known| BranchRule::told(known, &listed))
            .collect(),
        machines,
        failures,
    })
}

/// A branch's rule read back once its end was handed out.
#[derive(Clone, Debug)]
pub struct TurnedOff {
    pub rule: BranchRule,
    pub machines: Vec<MachineObservation>,
    /// Why each Server it names isn't known to hold the end.
    pub failures: Vec<MachineFailure<RpcError>>,
}

/// Sign the end of `rule` with `signer`, hand it to every Server it names, then read it back.
///
/// # Errors
/// Returns when the end can't be signed, or no Server answers the read.
pub async fn end(
    client: &mut Client,
    rule: &BranchRule,
    signer: &Signer,
) -> Result<TurnedOff, RpcError> {
    let ending = rule.ending(signer)?;
    let id = ending.body.rule;
    let handed_out = rules::hand_out(client, vec![ending.install.clone()]).await?;
    let mut before: Vec<Generation> = (rule.known.iter().cloned())
        .map(|one| Generation {
            holder: None,
            ..one
        })
        .collect();
    if handed_out.iter().any(|end| !end.held.is_empty()) {
        before.push(Generation {
            holder: None,
            ..ending
        });
    }
    let BranchRules {
        rules,
        machines,
        failures,
    } = read_knowing(client, before).await?;
    let after = (rules.into_iter())
        .find(|now| now.newest.body.rule == id)
        .ok_or_else(|| RpcError::internal("the rule just handed out is gone"))?;
    let again = after.on_again_since(rule);
    let failures = (after.on())
        .map(|machine_id| MachineFailure {
            machine_id,
            error: still_on(machine_id, again, &handed_out),
        })
        .chain(after.silent().map(|machine_id| {
            (failures.iter())
                .find(|failure| failure.machine_id == machine_id)
                .cloned()
                .unwrap_or_else(|| MachineFailure {
                    machine_id,
                    error: RpcError::conflict("it answered without this branch; run this again"),
                })
        }))
        .collect();
    Ok(TurnedOff {
        rule: after,
        machines,
        failures,
    })
}

/// Why `machine`, which answered, still deploys a rule it was just handed the end of.
fn still_on(machine: MachineId, again: bool, handed_out: &[RuleHandedOut]) -> RpcError {
    let refusal = (handed_out.iter().flat_map(|rule| &rule.missed))
        .find(|missed| missed.machine == machine)
        .filter(|_| !again);
    RpcError::conflict(match refusal {
        Some(missed) => format!(
            "it still deploys each push: {}",
            missed.message.trim_end_matches('.')
        ),
        None => "it still deploys each push, as someone turned this on again".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use ployz_core::{
        HeldRules, Machine, MachineList, MembershipObservation, RpcRequestBody, RpcResponse,
        RuleHeld, SealingPublicKey,
        authority::rule::{Builder, GithubSource, RuleEvent, RuleSource, Runner},
    };
    use tokio::sync::Mutex;

    use super::*;
    use crate::global_fixtures::machine;

    fn install(machines: Vec<MachineId>, signer: &Signer) -> RuleInstall {
        let rule = AutoDeployRule {
            cluster: SealingPublicKey::from_bytes([9; 32]),
            rule: RuleId::from_bytes([5; 16]),
            generation: 3,
            namespace: Namespace::parse("app").unwrap(),
            machines,
            source: RuleSource::Github(GithubSource {
                repository_id: 42,
                owner_id: 7,
                repository: "acme/web".into(),
                branch: "main".into(),
                workflow: ".github/workflows/ployz-build.yml".into(),
                events: vec![RuleEvent::Push],
                builder: Builder::pinned(),
                runner: Runner::GithubHosted,
            }),
            services: Vec::new(),
            issued_at: Timestamp::now(),
            ended: false,
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            preview: None,
        };
        RuleInstall {
            rule: Signed::sign(&rule, signer).unwrap(),
            templates: BTreeMap::new(),
        }
    }

    /// A Cluster whose Servers keep the rule they are handed, except `off`, which never
    /// answers, and `old`, which refuses the end of a rule.
    async fn cluster(
        servers: &[Machine],
        held: Arc<Mutex<HashMap<MachineId, RuleInstall>>>,
        off: Option<MachineId>,
        old: Option<MachineId>,
    ) -> Client {
        let machines: Vec<_> = (servers.iter().cloned())
            .map(|server| MachineObservation::new(server, MembershipObservation::Up))
            .collect();
        crate::connect::test_support::fleet_client(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &servers.iter().map(|server| server.id).collect::<Vec<_>>(),
            move |target, rpc: tonic::Request<ployz_core::OpaquePayload>| {
                let (machines, held) = (machines.clone(), Arc::clone(&held));
                async move {
                    #[expect(clippy::wildcard_enum_match_arm, reason = "only rules are asked for")]
                    let response = match rpc.into_inner().decode_request().unwrap().body {
                        RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                            enrollment: None,
                            machines,
                        }),
                        _ if off == Some(target) => std::future::pending().await,
                        RpcRequestBody::HoldRule(_) if old == Some(target) => {
                            RpcResponse::from(RpcError::invalid_argument("it has ended"))
                        }
                        RpcRequestBody::HoldRule(request) => {
                            let generation = request.install.rule.open().unwrap().generation;
                            held.lock().await.insert(target, request.install);
                            RpcResponse::from(RuleHeld { generation })
                        }
                        RpcRequestBody::ListRules(_) => RpcResponse::from(HeldRules {
                            rules: held
                                .lock()
                                .await
                                .get(&target)
                                .cloned()
                                .into_iter()
                                .collect(),
                        }),
                        other => panic!("unexpected on {target}: {other:?}"),
                    };
                    Ok(tonic::Response::new(response.encode().unwrap()))
                }
            },
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn turning_off_names_each_server_that_still_deploys_and_a_second_time_reaches_it() {
        let servers = [('a', "s1"), ('b', "s2"), ('c', "s3")].map(|(hex, name)| machine(hex, name));
        let [takes, off, old] = [servers[0].id, servers[1].id, servers[2].id];
        let signer = Signer::from_seed(&[7; 32]);
        let live = install(vec![takes, off, old], &signer);
        let held = Arc::new(Mutex::new(HashMap::from([
            (takes, live.clone()),
            (off, live.clone()),
            (old, live),
        ])));

        let mut client = cluster(&servers, Arc::clone(&held), Some(off), Some(old)).await;
        let before = read(&mut client).await.unwrap();
        assert_eq!(before.rules[0].on().collect::<Vec<_>>(), [takes, old]);
        let after = end(&mut client, &before.rules[0], &signer).await.unwrap();
        assert_eq!(after.rule.state(), BranchState::TurningOff);
        assert_eq!(after.rule.on().collect::<Vec<_>>(), [old]);
        let named: BTreeMap<MachineId, &str> = (after.failures.iter())
            .map(|failure| (failure.machine_id, failure.error.message.as_str()))
            .collect();
        assert_eq!(named.keys().copied().collect::<Vec<_>>(), [off, old]);
        assert!(named[&old].contains("still deploys each push: "));
        assert!(named[&old].contains("it has ended"));

        let ended = held.lock().await[&takes].rule.clone();
        let mut client = cluster(&servers, Arc::clone(&held), Some(off), None).await;
        let waiting = end(&mut client, &after.rule, &signer).await.unwrap();
        assert_eq!(waiting.rule.state(), BranchState::TurningOff);
        assert_eq!(waiting.rule.silent().collect::<Vec<_>>(), [off]);

        let mut client = cluster(&servers, Arc::clone(&held), None, None).await;
        let missed = read(&mut client).await.unwrap();
        assert_eq!(missed.rules[0].state(), BranchState::TurningOff);
        assert_eq!(missed.rules[0].on().collect::<Vec<_>>(), [off]);
        let done = end(&mut client, &missed.rules[0], &signer).await.unwrap();
        assert_eq!(done.rule.state(), BranchState::Off);
        assert!(done.failures.is_empty());
        assert!(held.lock().await.values().all(|kept| kept.rule == ended));
    }

    /// The Server that answers isn't named by the rule, whether or not it heard of it.
    #[tokio::test(start_paused = true)]
    async fn a_branch_stays_on_while_the_only_server_it_names_is_silent() {
        let servers = [('a', "s1"), ('b', "s2")].map(|(hex, name)| machine(hex, name));
        let [bystander, holder] = [servers[0].id, servers[1].id];
        let signer = Signer::from_seed(&[7; 32]);
        let live = install(vec![holder], &signer);
        for heard in [true, false] {
            let held = Arc::new(Mutex::new(HashMap::from([(holder, live.clone())])));
            if heard {
                held.lock().await.insert(bystander, live.clone());
            }
            let mut up = cluster(&servers, Arc::clone(&held), None, None).await;
            let before = read(&mut up).await.unwrap().rules.remove(0);

            let mut client = cluster(&servers, Arc::clone(&held), Some(holder), None).await;
            let after = end(&mut client, &before, &signer).await.unwrap();
            assert_eq!(after.rule.state(), BranchState::On, "heard: {heard}");
            assert_eq!(after.rule.silent().collect::<Vec<_>>(), [holder]);
            assert_eq!(after.failures.len(), 1);

            let done = end(&mut up, &after.rule, &signer).await.unwrap();
            assert_eq!(done.rule.state(), BranchState::Off);
        }
    }
}
