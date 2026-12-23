//! Whose secrets a change opens. A Sealed value in a template opens for any Service of its
//! Environment, and an identity opens every value sealed for it, so each value a change
//! newly opens is named with the Service it belongs to.

use std::collections::{BTreeMap, BTreeSet};

use super::{LineService, SignedLine};
use crate::patch::{Base, Edit, Patch, land_edits};
use crate::{
    EnvValue, PreDeployHook, RequestedServiceSpec, SealedIdentity, SealedScope, SealedValue,
    ServiceId,
};

/// What one change makes a Service open that it didn't before.
pub(super) struct Opened {
    /// The Service, when the Servers run it.
    id: Option<ServiceId>,
    /// The identities it had, and the one it has now.
    was: Vec<SealedIdentity>,
    now: Option<SealedIdentity>,
    /// Whether the change sets the identity.
    adopted: bool,
    values: Vec<SealedValue>,
}

impl Opened {
    pub(super) fn by_new(draft: &RequestedServiceSpec) -> Self {
        Self {
            id: None,
            was: Vec::new(),
            now: draft.container.sealed_identity.clone(),
            adopted: draft.container.sealed_identity.is_some(),
            values: sealed_in(draft).cloned().collect(),
        }
    }

    /// What `edits` make Service `id` open beyond what every copy they land on opens. A copy
    /// they don't land on, such as one that stopped before a later Deploy, says nothing of
    /// what the Service opens now.
    pub(super) fn by_edits(id: ServiceId, edits: &[Edit], base: &Base) -> Self {
        let copies: Vec<(RequestedServiceSpec, RequestedServiceSpec)> = (base.services())
            .filter(|(service, ..)| *service == id)
            .flat_map(|(_, _, specs)| specs)
            .filter_map(|spec| {
                let was = spec.to_requested();
                let mut now = was.clone();
                land_edits(edits, &mut now)
                    .moved
                    .is_empty()
                    .then_some((was, now))
            })
            .collect();
        let identity = edits.iter().find_map(|edit| {
            let Edit::SealedIdentity(change) = edit else {
                return None;
            };
            Some(change)
        });
        let mut was: Vec<SealedIdentity> = Vec::new();
        for held in match identity {
            Some(change) => vec![change.from.as_ref()],
            None => (copies.iter())
                .map(|(was, _)| was.container.sealed_identity.as_ref())
                .collect(),
        } {
            was.extend(held.filter(|held| !was.contains(held)).cloned());
        }
        let now = match identity {
            Some(change) => change.to.clone(),
            None => was.first().cloned(),
        };
        // A value opens only in the Organization and Environment it was sealed in, so an
        // identity in another place opens every value anew.
        let moved = identity.is_some()
            && !was.iter().any(|was| {
                now.as_ref().is_some_and(|now| {
                    (&was.organization, was.environment) == (&now.organization, now.environment)
                })
            });
        let (mut from, mut to) = (Vec::new(), Vec::new());
        for edit in edits {
            let (was, now) = carried(edit);
            from.extend(was);
            to.extend(now);
        }
        if moved {
            to.extend(copies.iter().flat_map(|(_, now)| sealed_in(now)));
        }
        let held = |value: &&SealedValue| {
            !moved
                && !copies.is_empty()
                && (from.contains(value)
                    || (copies.iter()).all(|(was, _)| sealed_in(was).any(|held| held == *value)))
        };
        Self {
            id: Some(id),
            values: to
                .iter()
                .copied()
                .filter(|value| !held(value))
                .cloned()
                .collect(),
            was,
            now,
            adopted: identity.is_some(),
        }
    }

    /// The lines naming what this opens and whose it is. A value of the Service's own makes
    /// none, unless the Service starts with it: nothing tells a value sealed for a new
    /// identity from one sealed for a Service the Servers no longer list.
    pub(super) fn lines(
        &self,
        service: &LineService,
        base: &Base,
        patch: &Patch,
    ) -> Vec<SignedLine> {
        let others: Vec<_> = (base.services())
            .filter(|(id, ..)| Some(*id) != self.id)
            .collect();
        let mut opens = BTreeMap::<ServiceId, BTreeSet<String>>::new();
        let mut reads = BTreeMap::<ServiceId, BTreeSet<String>>::new();
        let mut shares = BTreeMap::<ServiceId, BTreeSet<String>>::new();
        let (mut unlisted, mut unshared) = (BTreeSet::new(), BTreeSet::new());
        let mut saved = BTreeSet::new();
        if let (true, Some(now)) = (self.adopted, &self.now) {
            for (id, _, specs) in &others {
                let mut same = (specs.iter())
                    .filter(|spec| spec.container.sealed_identity.as_ref() == Some(now))
                    .peekable();
                if same.peek().is_some() {
                    let keys = same
                        .flat_map(|spec| {
                            variables(&spec.container.environment, spec.pre_deploy.as_ref())
                        })
                        .filter(|(_, value)| value.is_sealed())
                        .map(|(key, _)| key.clone());
                    opens.entry(*id).or_default().extend(keys);
                }
            }
        }
        for value in &self.values {
            let key = value.key.clone();
            let holders = || {
                (others.iter()).filter_map(|(id, _, specs)| {
                    let keys: BTreeSet<String> = (specs.iter())
                        .flat_map(|spec| {
                            variables(&spec.container.environment, spec.pre_deploy.as_ref())
                        })
                        .filter(|(_, held)| {
                            (held.sealed_parts().iter()).any(|part| part.sealed == value.sealed)
                        })
                        .map(|(key, _)| key.clone())
                        .collect();
                    (!keys.is_empty()).then_some((*id, keys))
                })
            };
            let owner = match value.scope {
                SealedScope::Shared => {
                    let mut held = false;
                    for (id, keys) in holders() {
                        held = true;
                        shares.entry(id).or_default().extend(keys);
                    }
                    if !held {
                        unshared.insert(key);
                    }
                    continue;
                }
                SealedScope::Service(owner) => owner,
            };
            let is_now = self.now.as_ref().is_some_and(|now| now.service == owner);
            if self.adopted && is_now {
                for keys in opens.values_mut() {
                    keys.insert(key.clone());
                }
                if opens.is_empty() {
                    match self.was.is_empty() {
                        true => saved.insert(key),
                        false => unlisted.insert(key),
                    };
                }
            } else if is_now || self.was.iter().any(|was| was.service == owner) {
                for (id, _) in holders() {
                    reads.entry(id).or_default().insert(key.clone());
                }
            } else {
                let mut listed = false;
                for (id, _, specs) in &others {
                    let owns = (specs.iter()).any(|spec| {
                        (spec.container.sealed_identity.as_ref())
                            .is_some_and(|identity| identity.service == owner)
                    });
                    if owns {
                        listed = true;
                        reads.entry(*id).or_default().insert(key.clone());
                    }
                }
                if !listed {
                    unlisted.insert(key);
                }
            }
        }

        let mut lines = Vec::new();
        let named = |id: &ServiceId| {
            (others.iter())
                .find(|(other, ..)| other == id)
                .map_or_else(|| id.to_string(), |(_, name, _)| name.to_string())
        };
        let all = |keys: BTreeSet<String>| keys.into_iter().collect::<Vec<_>>();
        lines.extend(opens.into_iter().map(|(owner, keys)| SignedLine::Opens {
            service: service.clone(),
            owner: named(&owner),
            keys: all(keys),
        }));
        lines.extend(reads.into_iter().map(|(owner, keys)| SignedLine::Reads {
            service: service.clone(),
            owner: named(&owner),
            keys: all(keys),
        }));
        lines.extend(shares.into_iter().map(|(holder, keys)| SignedLine::Shares {
            service: service.clone(),
            holder: named(&holder),
            keys: all(keys),
        }));
        // What the Servers list in this Environment says nothing of another one's Services.
        let foreign = (self.now.as_ref())
            .is_some_and(|now| now.environment != patch.namespace().environment_id());
        if foreign {
            let mut keys = saved;
            keys.extend(unlisted);
            keys.extend(unshared);
            if self.adopted || !keys.is_empty() {
                lines.push(SignedLine::Foreign {
                    service: service.clone(),
                    keys: all(keys),
                });
            }
            return lines;
        }
        for (keys, shared) in [(unlisted, false), (unshared, true)] {
            if !keys.is_empty() {
                lines.push(SignedLine::Unlisted {
                    service: service.clone(),
                    shared,
                    keys: all(keys),
                });
            }
        }
        if !saved.is_empty() {
            lines.push(SignedLine::Saved {
                service: service.clone(),
                keys: all(saved),
            });
        }
        lines
    }
}

/// Every variable a Service's spec holds: its container's, then its pre-deploy command's.
fn variables<'a>(
    container: &'a BTreeMap<String, EnvValue>,
    hook: Option<&'a PreDeployHook>,
) -> impl Iterator<Item = (&'a String, &'a EnvValue)> {
    container
        .iter()
        .chain(hook.into_iter().flat_map(|hook| hook.environment.iter()))
}

fn sealed_in(spec: &RequestedServiceSpec) -> impl Iterator<Item = &SealedValue> {
    variables(&spec.container.environment, spec.pre_deploy.as_ref())
        .flat_map(|(_, value)| value.sealed_parts())
}

/// The Sealed values `edit` moves a Service from, and to.
fn carried(edit: &Edit) -> (Vec<&SealedValue>, Vec<&SealedValue>) {
    fn hook(hook: Option<&PreDeployHook>) -> Vec<&SealedValue> {
        (hook.into_iter())
            .flat_map(|hook| hook.environment.values())
            .flat_map(EnvValue::sealed_parts)
            .collect()
    }
    match edit {
        Edit::Var { from, to, .. } => (
            from.iter().flat_map(EnvValue::sealed_parts).collect(),
            to.iter().flat_map(EnvValue::sealed_parts).collect(),
        ),
        Edit::PreDeploy(change) => (hook(change.from.as_ref()), hook(change.to.as_ref())),
        Edit::Image(_)
        | Edit::Command(_)
        | Edit::Entrypoint(_)
        | Edit::SealedIdentity(_)
        | Edit::Healthcheck(_)
        | Edit::Resources(_)
        | Edit::Restart(_)
        | Edit::StopTimeout(_)
        | Edit::StopSignal(_)
        | Edit::Replicas(_)
        | Edit::Placement(_)
        | Edit::Ports(_)
        | Edit::Update(_)
        | Edit::Config { .. }
        | Edit::ConfigMounts(_) => (Vec::new(), Vec::new()),
    }
}
