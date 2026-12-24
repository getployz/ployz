//! Whose secrets a change opens.
//!
//! The promise: once a Patch lands, a Service it deploys opens no other Service's secret that
//! any running copy of it couldn't, unless a line names that other Service. A Service's
//! secrets are the values sealed for an identity it has: on a running copy, on a stopped one,
//! or once this same Patch lands. A Shared value belongs to every Service that holds it.
//!
//! What a Service opened before comes only from its own running copies or, when none runs, its
//! stopped ones, never from what an edit says it replaces. Everything else can only add a line.
//!
//! All of this is of the Servers that answered. Only when every Server did can a line say that
//! no Service has an identity or holds a value. Otherwise the line is `unanswered`, and says
//! that a Service on a Server that didn't answer may.

use std::collections::BTreeSet;

use super::{LineService, SignedLine};
use crate::patch::overlay::same_draft;
use crate::patch::{Base, Patch, ServiceChange, land_edits};
use crate::{
    EnvValue, RequestedServiceSpec, ResolvedServiceSpec, SealedIdentity, SealedScope, SealedValue,
    ServiceId, ServiceName,
};

/// One Service as the Servers hold it and as a Patch leaves it.
struct Service {
    /// `None` for one the Patch adds.
    id: Option<ServiceId>,
    /// The Service an earlier Deploy of this Patch already started of a new one, if any.
    started: Option<ServiceId>,
    name: ServiceName,
    /// Its running copies, replaced ones too, or its stopped ones when none runs.
    running: Vec<RequestedServiceSpec>,
    stopped: Vec<RequestedServiceSpec>,
    /// What the Patch deploys of it.
    landed: Option<RequestedServiceSpec>,
}

impl Service {
    fn every(&self) -> impl Iterator<Item = &RequestedServiceSpec> {
        (self.running.iter())
            .chain(&self.stopped)
            .chain(&self.landed)
    }

    fn has(&self, identity: &SealedIdentity) -> bool {
        self.every().any(|spec| identity_of(spec) == Some(identity))
    }

    /// Whether every running copy has `identity`, and there is one.
    fn had(&self, identity: &SealedIdentity) -> bool {
        !self.running.is_empty()
            && (self.running.iter()).all(|spec| identity_of(spec) == Some(identity))
    }

    /// Whether the Patch gives it `identity`.
    fn gets(&self, identity: &SealedIdentity) -> bool {
        self.landed.as_ref().and_then(identity_of) == Some(identity) && !self.had(identity)
    }

    /// Whether every running copy opened `value` as a spec with the identity `now` does.
    fn opened(&self, value: &SealedValue, now: Option<&SealedIdentity>) -> bool {
        !self.running.is_empty()
            && (self.running.iter()).all(|copy| {
                same_place(identity_of(copy), now) && opened_in(copy).any(|held| held == value)
            })
    }

    /// The variables holding a secret `of` accepts, in the specs with `identity` when given.
    fn keys(&self, identity: Option<&SealedIdentity>, of: impl Fn(&SealedValue) -> bool) -> Keys {
        self.every()
            .filter(|spec| identity.is_none() || identity_of(spec) == identity)
            .flat_map(variables)
            .filter(|(_, value)| value.sealed_parts().into_iter().any(&of))
            .map(|(key, _)| key.clone())
            .collect()
    }
}

type Keys = BTreeSet<String>;

/// Every Service of a Patch's Namespace, those the Patch adds too.
pub(super) struct Services<'a> {
    patch: &'a Patch,
    services: Vec<Service>,
    /// Whether a Server didn't answer, so there may be more Services than these.
    unanswered: bool,
}

impl<'a> Services<'a> {
    pub(super) fn of(patch: &'a Patch, base: &Base) -> Self {
        let held = base.services().map(|(id, name, specs)| {
            let mut running: Vec<_> = (specs.iter())
                .map(ResolvedServiceSpec::to_requested)
                .collect();
            let landed = match patch.services().get(&id) {
                Some(ServiceChange::Edit { edits, .. }) => running.iter().find_map(|spec| {
                    let mut spec = spec.clone();
                    (land_edits(edits, &mut spec).moved.is_empty()).then_some(spec)
                }),
                Some(ServiceChange::Remove { .. }) | None => None,
            };
            running.extend((base.replaced(&id).iter()).map(ResolvedServiceSpec::to_requested));
            Service {
                id: Some(id),
                started: None,
                name: name.clone(),
                running,
                stopped: (base.stopped(&id).iter())
                    .map(ResolvedServiceSpec::to_requested)
                    .collect(),
                landed,
            }
        });
        let new = (patch.new_services().iter()).map(|draft| Service {
            id: None,
            started: (base.services())
                .find(|(_, name, specs)| {
                    **name == draft.name && specs.iter().all(|spec| same_draft(draft, spec))
                })
                .map(|(id, ..)| id),
            name: draft.name.clone(),
            running: Vec::new(),
            stopped: Vec::new(),
            landed: Some(draft.clone()),
        });
        Self {
            patch,
            services: held.chain(new).collect(),
            unanswered: !base.is_complete(),
        }
    }

    /// The lines naming whose secrets the Service `id` opens anew, said of it as `line`.
    pub(super) fn opened_by(&self, id: &ServiceId, line: &LineService) -> Vec<SignedLine> {
        self.lines(|service| service.id.as_ref() == Some(id), line)
    }

    /// As [`Self::opened_by`], for the new Service `name`.
    pub(super) fn opened_by_new(&self, name: &ServiceName, line: &LineService) -> Vec<SignedLine> {
        self.lines(
            |service| service.id.is_none() && service.name == *name,
            line,
        )
    }

    fn lines(&self, is: impl Fn(&Service) -> bool, line: &LineService) -> Vec<SignedLine> {
        let Some((service, landed)) = (self.services.iter())
            .find(|service| is(service))
            .and_then(|service| Some((service, service.landed.as_ref()?)))
        else {
            return Vec::new();
        };
        let others: Vec<&Service> = (self.services.iter())
            .filter(|other| !is(other) && (other.id.is_none() || other.id != service.started))
            .collect();
        let now = identity_of(landed);
        let gets_identity = now.is_some_and(|now| service.gets(now));
        let opens: Vec<Option<Keys>> = (others.iter())
            .map(|other| {
                let now = now.filter(|now| other.has(now) && (gets_identity || other.gets(now)))?;
                Some(other.keys(Some(now), |_| true))
            })
            .collect();
        let mut found = Found {
            opens,
            reads: vec![Keys::new(); others.len()],
            shares: vec![Keys::new(); others.len()],
            ..Found::default()
        };
        for value in sealed_in(landed).filter(|value| !service.opened(value, now)) {
            found.add(value, now, service, &others);
        }
        let elsewhere = (now.map(|now| now.environment))
            .filter(|environment| *environment != self.patch.namespace().environment_id());
        found.said(
            line,
            &others,
            elsewhere.is_some(),
            gets_identity,
            self.unanswered,
        )
    }
}

/// The keys of the secrets one Service opens anew, each list in the order of the others.
#[derive(Default)]
struct Found {
    /// Of each Service with the identity it now has too, when that is new.
    opens: Vec<Option<Keys>>,
    reads: Vec<Keys>,
    shares: Vec<Keys>,
    /// Its own first ones.
    saved: Keys,
    unlisted: Keys,
    unshared: Keys,
}

impl Found {
    fn add(
        &mut self,
        value: &SealedValue,
        now: Option<&SealedIdentity>,
        service: &Service,
        others: &[&Service],
    ) {
        let key = || value.key.clone();
        let mut listed = false;
        let owner = match (value.scope, now) {
            (SealedScope::Shared, _) => {
                for (other, shares) in others.iter().zip(&mut self.shares) {
                    let keys = other.keys(None, |held| held.sealed == value.sealed);
                    listed |= !keys.is_empty();
                    shares.extend(keys);
                }
                if !listed {
                    self.unshared.insert(key());
                }
                return;
            }
            (SealedScope::Service(owner), Some(now)) => SealedIdentity {
                service: owner,
                ..now.clone()
            },
            (SealedScope::Service(owner), None) => {
                let theirs = (others.iter().flat_map(|other| other.every()))
                    .filter_map(identity_of)
                    .find(|identity| identity.service == owner);
                let Some(theirs) = theirs else {
                    self.unlisted.insert(key());
                    return;
                };
                theirs.clone()
            }
        };
        for ((other, opens), reads) in others.iter().zip(&mut self.opens).zip(&mut self.reads) {
            if !other.has(&owner) {
                continue;
            }
            listed = true;
            match opens {
                Some(opens) if now == Some(&owner) => opens.insert(key()),
                Some(_) | None => reads.insert(key()),
            };
        }
        if listed || service.had(&owner) {
            return;
        }
        let first =
            (service.running.iter()).all(|copy| identity_of(copy).is_none_or(|had| *had == owner));
        match now == Some(&owner) && first {
            true => self.saved.insert(key()),
            false => self.unlisted.insert(key()),
        };
    }

    fn said(
        self,
        line: &LineService,
        others: &[&Service],
        elsewhere: bool,
        gets_identity: bool,
        unanswered: bool,
    ) -> Vec<SignedLine> {
        let all = |keys: Keys| keys.into_iter().collect::<Vec<_>>();
        let service = || line.clone();
        let names = || others.iter().map(|other| other.name.to_string());
        let some = |(owner, keys): (String, Keys)| (!keys.is_empty()).then(|| (owner, all(keys)));
        let mut lines = Vec::new();
        lines.extend((names().zip(self.opens)).filter_map(|(owner, keys)| {
            Some(SignedLine::Opens {
                service: service(),
                owner,
                keys: all(keys?),
            })
        }));
        lines.extend(
            (names().zip(self.reads).filter_map(some)).map(|(owner, keys)| SignedLine::Reads {
                service: service(),
                owner,
                keys,
            }),
        );
        lines.extend(
            (names().zip(self.shares).filter_map(some)).map(|(holder, keys)| SignedLine::Shares {
                service: service(),
                holder,
                keys,
            }),
        );
        if elsewhere {
            let mut keys = self.saved;
            keys.extend(self.unlisted);
            keys.extend(self.unshared);
            if gets_identity || !keys.is_empty() {
                lines.push(SignedLine::Foreign {
                    service: service(),
                    keys: all(keys),
                });
            }
            return lines;
        }
        for (keys, shared) in [(self.unlisted, false), (self.unshared, true)] {
            if !keys.is_empty() {
                lines.push(SignedLine::Unlisted {
                    service: service(),
                    shared,
                    unanswered,
                    keys: all(keys),
                });
            }
        }
        if !self.saved.is_empty() {
            lines.push(SignedLine::Saved {
                service: service(),
                unanswered,
                keys: all(self.saved),
            });
        }
        lines
    }
}

fn identity_of(spec: &RequestedServiceSpec) -> Option<&SealedIdentity> {
    spec.container.sealed_identity.as_ref()
}

/// Whether a value sealed in `now`'s Organization and Environment opened under `was` too. A
/// spec with no identity opens nothing, so any earlier one counts.
fn same_place(was: Option<&SealedIdentity>, now: Option<&SealedIdentity>) -> bool {
    now.is_none_or(|now| {
        was.is_some_and(|was| {
            was.organization == now.organization && was.environment == now.environment
        })
    })
}

/// Every variable a Service's spec holds: its container's, then its pre-deploy command's.
fn variables(spec: &RequestedServiceSpec) -> impl Iterator<Item = (&String, &EnvValue)> {
    let hook = spec.pre_deploy.iter().flat_map(|hook| &hook.environment);
    spec.container.environment.iter().chain(hook)
}

fn sealed_in(spec: &RequestedServiceSpec) -> impl Iterator<Item = &SealedValue> {
    variables(spec).flat_map(|(_, value)| value.sealed_parts())
}

/// The Sealed values a Server opens for `spec`: a template's, and a whole one under its own
/// name that is Shared or sealed for the identity `spec` has.
fn opened_in(spec: &RequestedServiceSpec) -> impl Iterator<Item = &SealedValue> {
    let identity = identity_of(spec);
    variables(spec)
        .filter(move |(name, value)| match value {
            EnvValue::Sealed(value) => {
                value.key == **name
                    && match value.scope {
                        SealedScope::Shared => true,
                        SealedScope::Service(owner) => {
                            identity.is_some_and(|identity| identity.service == owner)
                        }
                    }
            }
            EnvValue::Text(_) | EnvValue::Template(_) => true,
        })
        .filter(move |_| identity.is_some())
        .flat_map(|(_, value)| value.sealed_parts())
}
