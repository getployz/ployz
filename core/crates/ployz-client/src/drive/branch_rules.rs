//! Deploy on push as a person sees and stops it: each branch's rule with the Servers that
//! still deploy it, and the signed generation that ends it.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    MachineFailure, MachineId, MachineObservation, Namespace, RequestedServiceSpec, RpcError,
    RuleId, RuleInstall, ServiceName,
    authority::{AutoDeployRule, RuleBasis, Signed, Signer, SignerKey, Timestamp},
};

use super::rules::{self, Answers, RuleHandedOut};
use crate::connect::Client;

/// The newest generation of one branch's rule any Server answered with.
#[derive(Clone, Debug)]
pub struct BranchRule {
    signed: Signed<AutoDeployRule>,
    body: AutoDeployRule,
    templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    /// The Servers it names that answered with a generation that deploys pushes, newest or not.
    pub on: BTreeSet<MachineId>,
}

impl BranchRule {
    #[must_use]
    pub fn id(&self) -> RuleId {
        self.body.rule
    }

    #[must_use]
    pub fn namespace(&self) -> &Namespace {
        &self.body.namespace
    }

    /// `owner/name` and the branch, as the person who signed it read them.
    #[must_use]
    pub fn source(&self) -> (&str, &str) {
        (self.body.source.github()).map_or(("", ""), |source| (&source.repository, &source.branch))
    }

    pub fn services(&self) -> impl Iterator<Item = &ServiceName> {
        self.body.services.iter().map(|service| &service.name)
    }

    #[must_use]
    pub fn ended(&self) -> bool {
        self.body.ended
    }

    #[must_use]
    pub fn names(&self, machine: &MachineId) -> bool {
        self.body.machines.contains(machine)
    }

    /// The generation that ends this rule, signed by `signer`. One that already ended is
    /// handed out as it is, for the Servers that missed it.
    fn ending(&self, signer: &Signer) -> Result<RuleInstall, RpcError> {
        let rule = if self.body.ended {
            self.signed.clone()
        } else {
            let basis = RuleBasis {
                namespace: self.body.namespace.clone(),
                rules: vec![self.signed.clone()],
                sources: Vec::new(),
                images: Vec::new(),
                target: Vec::new(),
                volumes: Default::default(),
                minted: Default::default(),
            };
            let device = SignerKey::Device(signer.public().into());
            AutoDeployRule::ending(&basis, self.body.rule, Timestamp::now(), device)
                .map_err(|error| RpcError::internal(error.to_string()))
                .and_then(|end| {
                    Signed::sign(&end, signer)
                        .map_err(|error| RpcError::internal(error.to_string()))
                })?
        };
        Ok(RuleInstall {
            rule,
            templates: self.templates.clone(),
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
    let Answers {
        machines,
        held,
        failures,
    } = rules::ask_all(client).await?;
    let mut found: BTreeMap<RuleId, BranchRule> = BTreeMap::new();
    for (machine, installs) in held {
        for install in installs {
            let Ok(body) = install.rule.open() else {
                continue;
            };
            if rules::pushed_from(&body).is_none() || body.preview.is_some() {
                continue;
            }
            let on = !body.ended && body.machines.contains(&machine);
            let known = found.entry(body.rule).or_insert_with(|| BranchRule {
                signed: install.rule.clone(),
                body: body.clone(),
                templates: install.templates.clone(),
                on: BTreeSet::new(),
            });
            if body.generation > known.body.generation {
                known.signed = install.rule;
                known.body = body;
                known.templates = install.templates;
            }
            if on {
                known.on.insert(machine);
            }
        }
    }
    Ok(BranchRules {
        rules: found.into_values().collect(),
        machines,
        failures,
    })
}

/// Sign the end of `rule` with `signer`, hand it to every Server it names, then read it back:
/// the answer's rule, and why each Server that still deploys it or didn't answer does.
///
/// # Errors
/// Returns when the end can't be signed, or no Server answers the read.
pub async fn end(
    client: &mut Client,
    rule: &BranchRule,
    signer: &Signer,
) -> Result<BranchRules, RpcError> {
    let handed_out = rules::hand_out(client, vec![rule.ending(signer)?]).await?;
    let mut after = read(client).await?;
    after.rules.retain(|now| now.body.rule == rule.body.rule);
    after
        .failures
        .retain(|failure| rule.names(&failure.machine_id));
    let on: BTreeSet<MachineId> = (after.rules.iter())
        .flat_map(|rule| rule.on.iter().copied())
        .collect();
    after
        .failures
        .extend(on.into_iter().map(|machine_id| MachineFailure {
            machine_id,
            error: still_on(machine_id, &handed_out),
        }));
    Ok(after)
}

/// Why `machine`, which answered, still deploys a rule it was just handed the end of.
fn still_on(machine: MachineId, handed_out: &[RuleHandedOut]) -> RpcError {
    let refusal = (handed_out.iter().flat_map(|rule| &rule.missed))
        .find(|missed| missed.machine == machine)
        .map(|missed| missed.message.trim_end_matches('.').to_owned());
    RpcError::conflict(match refusal {
        Some(refusal) => format!("it still deploys each push: {refusal}"),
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
        assert_eq!(before.rules[0].on, BTreeSet::from([takes, old]));
        let after = end(&mut client, &before.rules[0], &signer).await.unwrap();
        assert!(after.rules[0].ended());
        assert_eq!(after.rules[0].on, BTreeSet::from([old]));
        let named: BTreeMap<MachineId, &str> = (after.failures.iter())
            .map(|failure| (failure.machine_id, failure.error.message.as_str()))
            .collect();
        assert_eq!(named.keys().copied().collect::<Vec<_>>(), [off, old]);
        assert!(named[&old].contains("still deploys each push: "));
        assert!(named[&old].contains("it has ended"));

        let ended = held.lock().await[&takes].rule.clone();
        let mut client = cluster(&servers, Arc::clone(&held), None, None).await;
        let missed = read(&mut client).await.unwrap();
        assert!(missed.rules[0].ended());
        assert_eq!(missed.rules[0].on, BTreeSet::from([off, old]));
        let done = end(&mut client, &missed.rules[0], &signer).await.unwrap();
        assert!(done.rules[0].on.is_empty() && done.failures.is_empty());
        assert!(held.lock().await.values().all(|kept| kept.rule == ended));
    }
}
