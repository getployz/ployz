//! How changes move between two Environments: a Sync moves through [`Move`] and a
//! Copy through [`copy`]; nothing else lands one Environment's rows in another.

use super::*;
use crate::Trusted;
use crate::settings::{SecretCell, ServiceSetting};

/// One way changes move into one receiver, ready to plan against its Working State.
pub(crate) struct Move {
    /// The Environment `from` belongs to: what arriving nodes carry comes from it.
    source: EnvironmentId,
    /// The receiver: where the rows land.
    receiver: EnvironmentId,
    pub(crate) from: SavedEnvironmentIntent,
    pub(crate) hostnames: Hostnames,
    pub(crate) rules: Rules,
}

impl Move {
    /// A Sync: `from`'s Working State into `into`.
    pub(crate) fn sync(
        tx: &mut dyn Tx,
        from: &Environment,
        into: &Environment,
    ) -> Result<Self, RpcError> {
        Ok(Self {
            source: from.summary.id.clone(),
            receiver: into.summary.id.clone(),
            from: from.working.clone(),
            hostnames: Hostnames {
                from: suffix(tx, from)?,
                into: suffix(tx, into)?,
            },
            rules: Rules::new(Way::Sync),
        })
    }

    /// The rows from `from` into `into`.
    pub(crate) fn plan(&self, into: &SavedEnvironmentIntent) -> Plan {
        let plan = plan(
            Sides {
                from: &self.from,
                into,
                hostnames: self.hostnames.clone(),
            },
            &self.rules,
        );
        landing_in(plan, &self.receiver)
    }

    /// Land `picks` of `plan` in `into`, `values` filling the secrets that need one.
    /// Returns the nodes staged.
    pub(crate) fn apply(
        &self,
        tx: &mut dyn Tx,
        who: &Actor,
        into: &mut Environment,
        (plan, picks, values): (&Plan, &BTreeSet<RowId>, &BTreeMap<RowId, SealedCell>),
        trusted: &Trusted,
    ) -> Result<Vec<NodeName>, RpcError> {
        crate::domain::refuse_long_subdomains(plan, picks)?;
        let applied = plan.apply(picks, values).map_err(config)?;
        let carried = Carried::of(tx, &self.source, &self.from)?;
        let read = crate::rules::removed_lineages(&applied.next);
        let source_removed = scope::removed_of(tx, &self.source)?;
        into.removed
            .append(&source_removed, |lineage| read.contains(lineage));
        land(
            tx,
            who,
            into,
            (&self.from, &carried),
            applied.next,
            picks,
            trusted,
        )
    }
}

/// Land a Copy of `source`'s Working State in `into`, an Environment just made empty:
/// every Service, Volume and Config with its settings and plain variables, staged for a
/// person to review and deploy. A sealed value arrives Not set, never its bytes, and a
/// generated one makes its own value. Returns the nodes staged.
pub(crate) fn copy(
    tx: &mut dyn Tx,
    who: &Actor,
    source: &Environment,
    into: &mut Environment,
    trusted: &Trusted,
) -> Result<Vec<NodeName>, RpcError> {
    let from = source.working.clone();
    let plan = landing_in(
        plan(
            Sides {
                from: &from,
                into: &into.working,
                hostnames: Hostnames {
                    from: suffix(tx, source)?,
                    into: format!("-{}", into.summary.name),
                },
            },
            &Rules::new(Way::Copy),
        ),
        &into.summary.id,
    );
    let picks: BTreeSet<RowId> = plan
        .rows()
        .iter()
        .filter(|row| matches!(row.verdict, Verdict::Moves(_)))
        .map(|row| row.id.clone())
        .collect();
    crate::domain::refuse_long_subdomains(&plan, &picks)?;
    let applied = plan.apply(&picks, &BTreeMap::new()).map_err(config)?;
    let carried = Carried::of(tx, &source.summary.id, &from)?;
    land(
        tx,
        who,
        into,
        (&from, &carried),
        applied.next,
        &picks,
        trusted,
    )
}

/// `plan` landing in Environment `environment`, so a value the browser sealed for
/// another Environment arrives Not set.
pub(crate) fn landing_in(plan: Plan, environment: &EnvironmentId) -> Plan {
    plan.receiving(environment.uuid())
}

/// The row a table keys by `lineage` and `at`.
pub(crate) fn row_id(lineage: &str, at: &str) -> Result<RowId, RpcError> {
    format!("{lineage}:{at}")
        .parse()
        .map_err(|_| error::corrupt("Sync row"))
}

/// `row` named in the first of `intents` that has it: its node, and where in it as
/// the catalog says it (`image`, `env.KEY`, `mounts.VOLUME`).
pub(crate) fn named(intents: &[&SavedEnvironmentIntent], row: &RowId) -> Option<NamedRow> {
    intents.iter().find_map(|intent| {
        let (node, at) = ployz_core::config::name_of(intent, row)?;
        let (node, kind) = match node {
            NodeRef::Service(service) => (
                NodeName::Service(ServiceName::parse(service.slug.as_str()).ok()?),
                EnvironmentNodeType::Service,
            ),
            NodeRef::Volume(volume) => (
                NodeName::Volume(VolumeName::parse(volume.name.as_str()).ok()?),
                EnvironmentNodeType::Volume,
            ),
            NodeRef::Config(config) => (
                NodeName::Config(config.name.clone().into()),
                EnvironmentNodeType::Config,
            ),
        };
        let name = match row.at() {
            At::Node => None,
            At::Variable(key) => Some(format!("env.{key}")),
            At::Setting(setting) => {
                Some(ServiceSetting::of(*setting).map_or(at, |setting| setting.name().to_owned()))
            }
            At::Data | At::Name | At::Storage | At::Mount(_) | At::File(_) | At::ConfigMount(_) => {
                Some(at)
            }
        };
        Some(NamedRow {
            row: row.clone(),
            node,
            kind,
            name,
        })
    })
}

/// `cell`, `intent`'s at `row`, as reads show it: text for a variable with references
/// by `names`, `${{ secret(…) }}` for a generated one, `{"secret": true}`, or
/// `{"secret": false}` for one without a value.
pub(crate) fn shown(
    intent: &SavedEnvironmentIntent,
    names: &BTreeMap<String, String>,
    row: &RowId,
    cell: &Cell,
) -> Value {
    match cell {
        Cell::Absent => Value::Null,
        Cell::Secret { .. } => SecretCell::Set.to_value(),
        Cell::SecretWithoutValue => SecretCell::NotSet.to_value(),
        // Each Environment makes its own value: a row moves the generator, never a value.
        Cell::Value(_) if let Some(generator) = ployz_core::config::cell_generator(cell) => {
            json!(generator.to_string())
        }
        Cell::Value(value) => match row.at() {
            At::Variable(key) => Some(key),
            At::File(_) => {
                return crate::config_item::shown_file(value.clone(), names);
            }
            At::Node
            | At::Data
            | At::Name
            | At::Storage
            | At::Setting(_)
            | At::Mount(_)
            | At::ConfigMount(_) => None,
        }
        .and_then(|key| {
            intent
                .services
                .iter()
                .find(|service| service.lineage_id == row.lineage())?
                .variables
                .iter()
                .find(|variable| variable.key == *key)
        })
        .map_or_else(
            || crate::settings::shown(&row.at().to_string(), value.clone()),
            |variable| crate::variables::shown(&variable.value, names),
        ),
    }
}

/// What the Services of one side of a Sync carry besides their configuration, by
/// Service ID: their sealed registry credentials and their Deployment Policies.
/// Captured when the Sync is made, so landing never reads a side that may be gone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Carried {
    credentials: BTreeMap<String, ployz_core::SealedLogin>,
    policies: BTreeMap<String, Policy>,
}

impl Carried {
    /// What the Services of `from`, as Environment `source` holds them, carry.
    pub(crate) fn of(
        tx: &mut dyn Tx,
        source: &EnvironmentId,
        from: &SavedEnvironmentIntent,
    ) -> Result<Self, RpcError> {
        let mut carried = Self::default();
        for service in &from.services {
            if let Some(sealed) = registry::stored(tx, source, &service.id)? {
                carried.credentials.insert(service.id.clone(), sealed);
            }
            if let Some(policy) = policy::stored(tx, source, &service.id)? {
                carried.policies.insert(service.id.clone(), policy);
            }
        }
        Ok(carried)
    }
}

/// Whether `service` pulls its image with a registry credential.
const fn credentialed(service: &SavedServiceIntent) -> bool {
    matches!(
        service.config.source,
        ServiceSource::Image {
            credentials: ServiceImageCredentials::Configured { .. },
            ..
        }
    )
}

/// Land `next` as `branch`'s Working State: the nodes arriving from `from` bring
/// their registry credentials and Deployment Policies (`carried`) and get their Node
/// Introductions, and a picked credential row brings its credential to the Service
/// already there. Returns the nodes staged.
pub(crate) fn land(
    tx: &mut dyn Tx,
    who: &Actor,
    branch: &mut Environment,
    (from, carried): (&SavedEnvironmentIntent, &Carried),
    next: SavedEnvironmentIntent,
    picks: &BTreeSet<RowId>,
    trusted: &Trusted,
) -> Result<Vec<NodeName>, RpcError> {
    crate::domain::refuse_too_long_copies(trusted.cluster_domain(), (&branch.working, &next))?;
    let before = std::mem::replace(&mut branch.working, next);
    // What arrives from `from` may bring a rule it already broke; that's not new.
    scope::save_working_from(tx, branch, scope::Write::arriving(Some(from)), trusted)?;
    let id = branch.summary.id.clone();
    let source_of = |lineage: &str| {
        from.services
            .iter()
            .find(|service| service.lineage_id == lineage)
            .map(|service| service.id.clone())
    };
    let mut staged = Vec::new();
    for service in &branch.working.services {
        let old = before.services.iter().find(|old| old.id == service.id);
        if old == Some(service) {
            continue;
        }
        staged.push(NodeName::Service(crate::scope::service_name(service)?));
        if old.is_some() {
            continue;
        }
        if let Some(source) = source_of(&service.lineage_id) {
            if credentialed(service)
                && let Some(sealed) = carried.credentials.get(&source)
            {
                registry::store(tx, who, &id, &service.id, sealed)?;
            }
            if let Some(policy) = carried.policies.get(&source) {
                policy::store(tx, who, &id, &service.id, policy)?;
            }
        }
        scope::introduce(tx, who, &id, scope::Node::Service(service))?;
    }
    // A picked source that turns credentials on brings the credential; one already on
    // keeps the receiver's own.
    for pick in picks
        .iter()
        .filter(|pick| *pick.at() == At::Setting(Setting::Source))
    {
        let lineage = pick.lineage();
        let on =
            |service: &&SavedServiceIntent| service.lineage_id == lineage && credentialed(service);
        let receiver = branch.working.services.iter().find(on);
        let was_on = before.services.iter().any(|service| on(&service));
        let sealed = source_of(lineage).and_then(|source| carried.credentials.get(&source));
        if let (Some(receiver), false, Some(sealed)) = (receiver, was_on, sealed) {
            registry::store(tx, who, &id, &receiver.id, sealed)?;
        }
    }
    for volume in &branch.working.volumes {
        if !before
            .volumes
            .iter()
            .any(|old| old.resource_id == volume.resource_id)
        {
            staged.push(NodeName::Volume(
                VolumeName::parse(volume.name.as_str())
                    .map_err(|_| error::corrupt("Volume name"))?,
            ));
            scope::introduce(tx, who, &id, scope::Node::Volume(volume))?;
        }
    }
    for config in &branch.working.configs {
        if !before
            .configs
            .iter()
            .any(|old| old.resource_id == config.resource_id)
        {
            staged.push(NodeName::Config(config.name.clone().into()));
            scope::introduce(tx, who, &id, scope::Node::Config(config))?;
        }
    }
    // A removed node keeps its credential, policy and Introduction: Undo brings it
    // back by ID.
    for service in &before.services {
        if !branch.working.services.iter().any(|s| s.id == service.id) {
            staged.push(NodeName::Service(crate::scope::service_name(service)?));
        }
    }
    for config in &before.configs {
        if !branch
            .working
            .configs
            .iter()
            .any(|c| c.resource_id == config.resource_id)
        {
            staged.push(NodeName::Config(config.name.clone().into()));
        }
    }
    staged.sort();
    Ok(staged)
}
