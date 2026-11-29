//! The plan: what each row's sides hold, its verdict under a policy, and landing
//! the picked rows.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::*;
use crate::config::{
    ConfigError, Link, MountKind, SavedConfigIntent, SavedEnvironmentIntent as Intent,
    SavedServiceIntent, SavedVolumeIntent, ServiceImageCredentials, ServiceSource,
    parse_environment_intent, redact_environment_intent,
};

/// Each side's generated-address suffix, appended to managed hostname prefixes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hostnames {
    /// The sender's.
    pub from: String,
    /// The receiver's.
    pub into: String,
}

/// The two configurations of one move: changes flow from `from` into `into`.
pub struct Sides<'intent> {
    /// The sender.
    pub from: &'intent Intent,
    /// The receiver.
    pub into: &'intent Intent,
    pub hostnames: Hostnames,
}

/// How changes travel; see [`Policy::verdict`] for what each does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Way {
    /// A person's Sync: nothing is removed, the receiver's secrets stay, and a new
    /// secret arrives needing its value.
    Sync,
    /// Everything as it is: a new Branch, an Own Copy.
    Copy,
}

/// The caller's context for a comparison.
pub struct Policy {
    pub way: Way,
    /// Lineages `into` uses live.
    pub live: BTreeSet<String>,
}

/// Why a row never moves.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Its node is in use live.
    Live,
    /// Each Environment sizes its own Services.
    Sizing,
    /// Each Environment keeps its own custom domains.
    CustomDomain,
    /// A generated address names its own Environment.
    GeneratedAddress,
    /// Each Environment builds from its own git branch.
    GitBranch,
    /// A Volume's data stays where it is.
    Data,
}

/// Whether a row moves, and how.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// It moves when picked, landing as `arrives` says.
    Moves(Arrives),
    /// It differs, but never moves.
    Differs(Why),
}

/// How a moving row lands.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Arrives {
    /// With the sender's cell.
    AsIs,
    /// A secret that lands without its value unless [`Plan::apply`] gets one.
    NeedsValue,
}

/// One row that differs between the sides, and what a move does with it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlannedRow {
    pub id: RowId,
    /// The sender's cell; redacted.
    pub from: Cell,
    /// The receiver's cell; redacted.
    pub into: Cell,
    /// The new node's row, which must be picked too.
    pub requires: Option<RowId>,
    pub verdict: Verdict,
}

/// The rows between two configurations, ready to apply.
#[derive(Clone, Debug)]
pub struct Plan {
    rows: Vec<PlannedRow>,
    from: Intent,
    into: Intent,
    hostnames: Hostnames,
    live: BTreeSet<String>,
    /// The Environment `into` is; see [`Self::receiving`].
    receiver: Option<uuid::Uuid>,
}

/// `into` after a Plan's picks landed.
#[derive(Clone, Debug)]
pub struct Applied {
    /// `into` with the picks landed.
    pub next: Intent,
    /// What a new Branch is made with: `from` minus what `into` uses live, redacted.
    pub base: Intent,
    /// `NeedsValue` picks that landed without a value.
    pub waiting: Vec<RowId>,
}

/// `into` with every pick landed but node removals, which land last.
struct PreparedLanding<'plan> {
    next: Intent,
    removals: Vec<&'plan PlannedRow>,
    waiting: Vec<RowId>,
}

impl Policy {
    /// `way` with nothing live.
    #[must_use]
    pub fn new(way: Way) -> Self {
        Self {
            way,
            live: BTreeSet::new(),
        }
    }

    /// The policy table, the only place that knows about secrets and removals:
    ///
    /// | Way  | `from` Absent | secret, `into` has one | secret, `into` lacks it |
    /// |------|---------------|------------------------|-------------------------|
    /// | Sync | no row        | no row                 | `NeedsValue`            |
    /// | Copy | moves         | carries                | carries                 |
    ///
    /// Settings each Environment owns ([`owned`]) differ and never move, even in a new
    /// node, but for a copy's new node, which starts with them as they are.
    fn verdict(&self, row: &RowId, from: &Cell, into: &Cell) -> Option<Verdict> {
        match owned(&row.at) {
            Some(why) => (from != into).then_some(Verdict::Differs(why)),
            None => self.moved(row, from, into),
        }
    }

    /// [`Self::verdict`] for a setting no Environment owns.
    fn moved(&self, _row: &RowId, from: &Cell, into: &Cell) -> Option<Verdict> {
        if from == into {
            return None;
        }
        let secret = from.is_secret() || into.is_secret();
        let held = secret && *into != Cell::Absent;
        let arrives = match self.way {
            Way::Sync if *from == Cell::Absent || held => return None,
            Way::Sync if secret => Arrives::NeedsValue,
            Way::Sync | Way::Copy => Arrives::AsIs,
        };
        Some(Verdict::Moves(arrives))
    }
}

/// Settings each Environment owns: shown as meant to differ, never moved.
fn owned(at: &At) -> Option<Why> {
    let At::Setting(setting) = at else {
        return None;
    };
    setting.owner()
}

/// Compare `sides` under `policy`: every place either side holds, by lineage.
#[must_use]
pub fn plan(sides: Sides, policy: &Policy) -> Plan {
    let Sides {
        from,
        into,
        hostnames,
    } = sides;
    let (from_nodes, into_nodes) = (nodes(from), nodes(into));
    let from_cells = Cells::of(from, &hostnames.from);
    let into_cells = Cells::of(into, &hostnames.into);
    let mut rows = Vec::new();
    let mut push = |id: RowId, cells: [Cell; 2], requires: Option<RowId>, verdict| {
        let [from, into] = cells;
        rows.push(PlannedRow {
            id,
            from,
            into,
            requires,
            verdict,
        });
    };
    let cells_at = |row: &RowId| [from_cells.at(row), into_cells.at(row)].map(Cell::clone);
    let node_cells = |lineage: &str| cells_at(&RowId::node(lineage));
    for lineage in from_nodes
        .keys()
        .chain(into_nodes.keys())
        .collect::<BTreeSet<_>>()
    {
        match (from_nodes.get(lineage), into_nodes.get(lineage)) {
            (Some(&from_node), Some(&into_node)) => {
                for id in from_cells
                    .places(lineage)
                    .chain(into_cells.places(lineage))
                    .map(|(id, _)| id)
                    .collect::<BTreeSet<_>>()
                {
                    let id = id.clone();
                    let sides = cells_at(&id);
                    let [f, i] = &sides;
                    let Some(verdict) = policy.verdict(&id, f, i) else {
                        continue;
                    };
                    push(id, sides, None, verdict);
                }
                if let (NodeRef::Volume(_), NodeRef::Volume(_)) = (from_node, into_node) {
                    let id = RowId {
                        lineage: (*lineage).to_owned(),
                        at: At::Data,
                    };
                    push(id, node_cells(lineage), None, Verdict::Differs(Why::Data));
                }
            }
            (Some(_), None) if !policy.live.contains(*lineage) => {
                let id = RowId::node(lineage);
                let node_cells = node_cells(lineage);
                let Some(verdict) = policy.verdict(&id, &node_cells[0], &Cell::Absent) else {
                    continue;
                };
                push(id.clone(), node_cells, None, verdict);
                for (child, cell) in from_cells
                    .places(lineage)
                    .filter(|(id, _)| !id.at.carried())
                {
                    let child = child.clone();
                    let cell = cell.clone();
                    let judge = match policy.way {
                        Way::Copy => Policy::moved,
                        Way::Sync => Policy::verdict,
                    };
                    if let Some(verdict) = judge(policy, &child, &cell, &Cell::Absent) {
                        push(child, [cell, Cell::Absent], Some(id.clone()), verdict);
                    }
                }
            }
            (Some(_), None) => {
                push(
                    RowId::node(lineage),
                    node_cells(lineage),
                    None,
                    Verdict::Differs(Why::Live),
                );
            }
            // A Copy or Sync of a node the receiver uses live shows it as such.
            (None, Some(_)) if uses(from, lineage) => {
                push(
                    RowId::node(lineage),
                    node_cells(lineage),
                    None,
                    Verdict::Differs(Why::Live),
                );
            }
            (None, Some(_) | None) => {}
        }
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Plan {
        rows,
        from: from.clone(),
        into: into.clone(),
        hostnames,
        live: policy.live.clone(),
        receiver: None,
    }
}

impl Plan {
    /// This Plan lands in Environment `environment`: a value the browser sealed for
    /// another Environment arrives Not set, since only that one's Sealing Key opens
    /// it. Without a receiver, every such value does.
    #[must_use]
    pub fn receiving(mut self, environment: uuid::Uuid) -> Self {
        self.receiver = Some(environment);
        self
    }

    /// Every row that differs, in row order.
    #[must_use]
    pub fn rows(&self) -> &[PlannedRow] {
        &self.rows
    }

    /// Land `picks` in `into`: [`put`] once per pick, a new node first and a removed node
    /// last. A pick with a cell in `values` lands that cell in place of the sender's; a
    /// `NeedsValue` pick without one lands without its secret and is `waiting`. `values`
    /// for rows not picked are ignored.
    ///
    /// # Errors
    /// Returns ConfigError for an unknown pick, a pick of a row that differs or whose new
    /// node isn't picked, a value for a node, a name clash, a removed node something
    /// else still mounts, or a `next` that isn't valid.
    pub fn apply(
        &self,
        picks: &BTreeSet<RowId>,
        values: &BTreeMap<RowId, SealedCell>,
    ) -> Result<Applied, ConfigError> {
        let PreparedLanding {
            mut next,
            removals,
            waiting,
        } = self.prepare(picks, values)?;
        if let Some((removal, _)) = removal_dependents(&next, &removals).into_iter().next() {
            return Err(ConfigError::at(
                &removal.to_string(),
                "Node is still mounted",
            ));
        }
        for row in removals {
            put_into(&mut next, &row.id, &Cell::Absent)?;
        }
        let next = parse_environment_intent(json!(next))?;
        let mut base = self.from.clone();
        base.services
            .retain(|service| !self.live.contains(&service.lineage_id));
        Ok(Applied {
            next,
            base: redact_environment_intent(base),
            waiting,
        })
    }

    /// Whether `secret` is sealed in the browser for an Environment other than the
    /// receiver.
    fn opens_elsewhere(&self, secret: &SealedSecret) -> bool {
        secret
            .value
            .client_sealed()
            .is_some_and(|sealed| Some(sealed.sealed_for) != self.receiver)
    }

    /// Land every pick but node removals, which it returns to land last.
    fn prepare<'plan>(
        &'plan self,
        picks: &BTreeSet<RowId>,
        values: &BTreeMap<RowId, SealedCell>,
    ) -> Result<PreparedLanding<'plan>, ConfigError> {
        let refuse = |message| ConfigError::at("picks", message);
        let mut landing = Vec::new();
        for pick in picks {
            let row = self
                .rows
                .iter()
                .find(|row| row.id == *pick)
                .ok_or_else(|| refuse("Unknown change"))?;
            let Verdict::Moves(arrives) = row.verdict else {
                return Err(refuse("Change is meant to differ"));
            };
            if row
                .requires
                .as_ref()
                .is_some_and(|node| !picks.contains(node))
            {
                return Err(refuse("Pick the new node this change belongs to"));
            }
            landing.push((row, arrives));
        }
        if landing
            .iter()
            .any(|(row, _)| row.id.at == At::Node && values.contains_key(&row.id))
        {
            return Err(refuse("A new node takes no value"));
        }
        let (removals, mut landing): (Vec<_>, Vec<_>) = landing
            .into_iter()
            .partition(|(row, _)| row.id.at == At::Node && row.from == Cell::Absent);
        landing.sort_by_key(|(row, _)| landing_order(&self.from, &row.id));
        let mut next = self.into.clone();
        let mut waiting = Vec::new();
        let from_cells = Cells::of(&self.from, &self.hostnames.from);
        for (row, arrives) in landing {
            let id = &row.id;
            let mut value = match (values.get(id), arrives) {
                (Some(value), _) => value.clone(),
                (None, Arrives::AsIs) => sealed_cell(&self.from, &from_cells, id),
                (None, Arrives::NeedsValue) => {
                    waiting.push(id.clone());
                    SealedCell::Cell(Cell::SecretWithoutValue)
                }
            };
            if let SealedCell::Secret(secret) = &value
                && self.opens_elsewhere(secret)
            {
                waiting.push(id.clone());
                value = SealedCell::Cell(Cell::SecretWithoutValue);
            }
            let new_variable = matches!(&id.at, At::Variable(key)
                if service(&self.into, &id.lineage)
                    .is_none_or(|service| service.variables.iter().all(|v| v.key != *key)));
            if id.at == At::Node {
                self.introduce(&mut next, &id.lineage)?;
            } else {
                put_sealed(&mut next, id, &value)?;
                if value == SealedCell::Cell(Cell::SecretWithoutValue) {
                    pend(&mut next, &self.from, id);
                }
                if let (At::Variable(key), true) = (&id.at, new_variable) {
                    self.describe(&mut next, &id.lineage, key);
                }
            }
        }
        Ok(PreparedLanding {
            next,
            removals: removals.into_iter().map(|(row, _)| row).collect(),
            waiting,
        })
    }

    /// Add `from`'s node at `lineage` to `next` (and `base`) as it needs to exist: fresh
    /// ids, no custom domains, `into`'s generated-address naming, its own credential, and
    /// every setting that arrives as a row of its own at its default. A base node it
    /// clashes with goes when neither side holds that node's lineage, as after the Parent
    /// removed and re-added a node of the same name (#1473); no row reads it.
    fn introduce(&self, next: &mut Intent, lineage: &str) -> Result<(), ConfigError> {
        let clash = || ConfigError::at("picks", "Name or private address is already used");
        if let Some(source) = volume(&self.from, lineage) {
            if next.volumes.iter().any(|v| v.name == source.name) {
                return Err(clash());
            }
            let copy = SavedVolumeIntent {
                resource_id: uuid::Uuid::new_v4().to_string(),
                restored_from: None,
                ..source.clone()
            };
            next.volumes.push(copy);
            return Ok(());
        }
        if let Some(source) = config(&self.from, lineage) {
            if next.configs.iter().any(|c| c.name == source.name) {
                return Err(clash());
            }
            let copy = SavedConfigIntent {
                resource_id: uuid::Uuid::new_v4().to_string(),
                files: BTreeMap::new(),
                ..source.clone()
            };
            next.configs.push(copy);
            return Ok(());
        }
        let source = service(&self.from, lineage).expect("node rows are nodes `from` has");
        if next
            .services
            .iter()
            .any(|s| s.slug == source.slug || s.config.private_dns == source.config.private_dns)
        {
            return Err(clash());
        }
        let mut copy = SavedServiceIntent {
            id: uuid::Uuid::new_v4().to_string(),
            lineage_id: source.lineage_id.clone(),
            slug: source.slug.clone(),
            config: source.config.clone(),
            variables: Vec::new(),
            volume_attachments: Vec::new(),
            config_attachments: Vec::new(),
        };
        for setting in Setting::ALL.into_iter().filter(|s| !s.carried()) {
            put_setting(&mut copy, setting, setting.default())
                .expect("a setting takes its default");
        }
        let config = &mut copy.config;
        config.routes.clear();
        for hostname in &mut config.managed_hostnames {
            hostname.prefix = self.copied_prefix(&hostname.prefix);
        }
        if let ServiceSource::Image {
            credentials: ServiceImageCredentials::Configured { credential_id },
            ..
        } = &mut config.source
        {
            credential_id.clone_from(&copy.id);
        }
        next.services.push(copy);
        Ok(())
    }

    /// `from`'s generated-domain `prefix` as a copy in `into` carries it: `from`'s suffix
    /// swapped for `into`'s.
    fn copied_prefix(&self, prefix: &str) -> String {
        let prefix = prefix
            .strip_suffix(self.hostnames.from.as_str())
            .unwrap_or(prefix);
        format!("{prefix}{}", self.hostnames.into)
    }

    /// The generated-domain prefix of each new Service `picks` copies into `into`, as
    /// [`Self::apply`] gives it. A suffix can make one longer than a DNS label.
    #[must_use]
    pub fn copied_prefixes(&self, picks: &BTreeSet<RowId>) -> Vec<String> {
        picks
            .iter()
            .filter(|pick| pick.at == At::Node && service(&self.into, &pick.lineage).is_none())
            .filter_map(|pick| service(&self.from, &pick.lineage))
            .flat_map(|source| &source.config.managed_hostnames)
            .map(|hostname| self.copied_prefix(&hostname.prefix))
            .collect()
    }

    /// A variable new to `next`, or to a base, takes `from`'s description and export.
    // ponytail: rows compare a variable's value only; a changed description or export
    // never moves on its own. Add a row for them when someone misses it.
    fn describe(&self, next: &mut Intent, lineage: &str, key: &str) {
        let source =
            service(&self.from, lineage).and_then(|s| s.variables.iter().find(|v| v.key == key));
        let target =
            service_mut(next, lineage).and_then(|s| s.variables.iter_mut().find(|v| v.key == key));
        if let (Some(source), Some(target)) = (source, target) {
            target.description.clone_from(&source.description);
            target.exported = source.exported;
        }
    }
}

fn landing_order(env: &Intent, row: &RowId) -> u8 {
    match row.at {
        At::Node if volume(env, &row.lineage).is_some() || config(env, &row.lineage).is_some() => 0,
        At::Node => 1,
        At::Data
        | At::Name
        | At::Storage
        | At::File(_)
        | At::Setting(_)
        | At::Mount(_)
        | At::ConfigMount(_)
        | At::Variable(_) => 2,
    }
}

/// The rows of nodes `removals` keeps in `next` that still mount each removed node.
fn removal_dependents(next: &Intent, removals: &[&PlannedRow]) -> BTreeMap<RowId, Vec<RowId>> {
    let removed = |lineage: &str| removals.iter().any(|row| row.id.lineage == lineage);
    removals
        .iter()
        .filter_map(|row| {
            let rows: Vec<RowId> = dependents(next, &row.id.lineage)
                .into_iter()
                .filter(|dependent| !removed(&dependent.lineage))
                .collect();
            (!rows.is_empty()).then(|| (row.id.clone(), rows))
        })
        .collect()
}

/// Whether `env` references a lineage it does not own, i.e. uses it live.
fn uses(env: &Intent, lineage: &str) -> bool {
    env.edges()
        .iter()
        .any(|edge| edge.link == Link::Reads && edge.used == lineage)
}

/// Whether a variable or Config file of another node in `env` references `lineage`.
#[must_use]
pub fn referenced_by_others(env: &Intent, lineage: &str) -> bool {
    env.edges()
        .iter()
        .any(|edge| edge.link == Link::Reads && edge.used == lineage && edge.user != lineage)
}

/// The rows of other nodes in `env` that mount `lineage`: a Volume mount or a Config
/// mount of it. A variable or config file that references it doesn't hold it: once it
/// goes, that reference is broken, and a Deploy leaves out what reads it.
#[must_use]
pub fn dependents(env: &Intent, lineage: &str) -> Vec<RowId> {
    let mut rows: Vec<RowId> = env
        .edges()
        .into_iter()
        .filter(|edge| edge.used == lineage && edge.user != lineage)
        .filter_map(|edge| {
            let at = match edge.link {
                Link::Reads => return None,
                Link::Mounts(MountKind::Volume) => At::Mount(lineage.to_owned()),
                Link::Mounts(MountKind::Config) => At::ConfigMount(lineage.to_owned()),
            };
            Some(RowId::of(edge.user, at))
        })
        .collect();
    rows.sort();
    rows.dedup();
    rows
}
