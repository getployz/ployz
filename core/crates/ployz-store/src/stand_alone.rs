//! Migration 0064: every Branch becomes an Environment that stands alone. Each
//! remembers the Parent it was made from as `copied_from`, a label, and each value a
//! Branch read from a Live Node, a Service its Parent ran for it, becomes a plain
//! value in its Working State: what that Service gives it now, its private address
//! included, so the next Deploy reaches the same Service. A value that needs a sealed
//! one arrives Not set, as a Copy brings it: the Store never holds its bytes. Each is
//! a staged change a person reviews; nothing is deployed and no data is touched.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{
    PRIVATE_DOMAIN_KEY, PlainText, SavedEnvironmentIntent, SavedVariableProducer,
    SavedVariableValue, ValuePart, ValuePartOwner, VariableValue, compile_environment_intent,
};
use ployz_core::domain::private_dns;
use ployz_core::{Namespace, RpcError};

use crate::id::EnvironmentId;
use crate::storage::ranked::{self, Lock};
use crate::storage::{Tx, json_text};

/// An Environment a Branch came from, with what it runs and where.
struct Owner {
    producers: Vec<SavedVariableProducer>,
    namespace: Option<Namespace>,
}

/// References deeper than this are a cycle; what reads them arrives Not set.
const DEPTH: usize = 16;

pub(crate) fn migrate(tx: &mut dyn Tx) -> Result<(), RpcError> {
    tx.batch(
        "ALTER TABLE config_environment ADD COLUMN copied_from TEXT; \
         ALTER TABLE config_pr_environment ADD COLUMN start_from_id TEXT;",
    )?;
    let mut parents = BTreeMap::new();
    for row in tx.query(
        "SELECT b.environment_id, b.parent_id, p.name FROM config_environment_branch b \
         JOIN config_environment p ON p.id = b.parent_id ORDER BY b.environment_id",
        &[],
    )? {
        let id = row.parse::<EnvironmentId>(0, "Branch")?;
        let parent = row.parse::<EnvironmentId>(1, "Branch")?;
        ranked::unordered(Lock::environment(&id));
        tx.execute(
            "UPDATE config_environment SET copied_from = ?2 WHERE id = ?1",
            &[id.as_str().into(), row.text(2)?.into()],
        )?;
        tx.execute(
            "UPDATE config_pr_environment SET start_from_id = ?2 WHERE environment_id = ?1",
            &[id.as_str().into(), parent.as_str().into()],
        )?;
        parents.insert(id, parent);
    }
    for id in parents.keys() {
        let chain = chain(tx, id, &parents)?;
        let rows = tx.query(
            "SELECT working FROM config_environment WHERE id = ?1",
            &[id.as_str().into()],
        )?;
        let Some(row) = rows.first() else {
            continue;
        };
        let mut working = row.intent(0, "Working State")?;
        if !cut_loose(&mut working, &chain) {
            continue;
        }
        ranked::unordered(Lock::environment(id));
        tx.execute(
            "UPDATE config_environment SET working = ?2, working_revision = working_revision + 1 \
             WHERE id = ?1",
            &[id.as_str().into(), json_text(&working).as_str().into()],
        )?;
    }
    Ok(())
}

/// The Environments `id` came from, nearest first, each with what it runs.
fn chain(
    tx: &mut dyn Tx,
    id: &EnvironmentId,
    parents: &BTreeMap<EnvironmentId, EnvironmentId>,
) -> Result<Vec<Owner>, RpcError> {
    let mut chain = Vec::new();
    let mut seen = BTreeSet::from([id.clone()]);
    let mut at = id;
    while let Some(parent) = parents
        .get(at)
        .filter(|parent| seen.insert((*parent).clone()))
    {
        let environment = crate::scope::load_by_id(tx, parent)?;
        let applied = crate::deployment::head(tx, &environment)?.applied;
        let namespace = tx
            .query(
                "SELECT namespace FROM config_namespace WHERE environment_id = ?1",
                &[parent.as_str().into()],
            )?
            .first()
            .map(|row| row.parse::<Namespace>(0, "Namespace"))
            .transpose()?;
        chain.push(Owner {
            producers: compile_environment_intent(parent.as_str(), applied).variable_producers,
            namespace,
        });
        at = parent;
    }
    Ok(chain)
}

/// Replace each reference of `working` to a Service it doesn't run with what the
/// nearest of `chain` running it gives. Returns whether anything changed.
fn cut_loose(working: &mut SavedEnvironmentIntent, chain: &[Owner]) -> bool {
    let owned: BTreeSet<String> = working
        .services
        .iter()
        .map(|service| service.lineage_id.clone())
        .collect();
    let live = |part: &ValuePart| {
        matches!(part, ValuePart::Ref {
            owner: ValuePartOwner::Service { lineage_id }, ..
        } if !owned.contains(lineage_id))
    };
    let mut changed = false;
    for service in &mut working.services {
        for variable in &mut service.variables {
            let parts = variable.value.parts();
            if !parts.iter().any(live) {
                continue;
            }
            let resolved: Option<Vec<ValuePart>> = parts
                .iter()
                .map(|part| match live(part) {
                    true => text_of(part, chain, 0).map(|value| ValuePart::Text { value }),
                    false => Some(part.clone()),
                })
                .collect();
            variable.value = match resolved {
                Some(parts) => VariableValue::Plain {
                    fingerprint: crate::variables::made_fingerprint(
                        crate::sealing::plain_fingerprint(&parts),
                    ),
                    text: PlainText::of(parts),
                },
                None => VariableValue::NotSet,
            };
            changed = true;
        }
    }
    for config in &mut working.configs {
        for file in config.files.values_mut() {
            for part in &mut file.content {
                if live(part)
                    && let Some(value) = text_of(part, chain, 0)
                {
                    *part = ValuePart::Text { value };
                    changed = true;
                }
            }
        }
    }
    changed
}

/// The text `part`, a reference, reads from the nearest of `chain` that runs its
/// Service; none when nothing does or it needs a sealed value.
fn text_of(part: &ValuePart, chain: &[Owner], depth: usize) -> Option<String> {
    let ValuePart::Ref {
        owner: ValuePartOwner::Service { lineage_id },
        key,
    } = part
    else {
        return None;
    };
    if depth > DEPTH {
        return None;
    }
    let at = chain.iter().position(|owner| {
        owner
            .producers
            .iter()
            .any(|producer| producer.owner_lineage_id == *lineage_id)
    })?;
    let owner = chain.get(at)?;
    let producer = owner.producers.iter().find(|producer| {
        producer.owner_lineage_id == *lineage_id && producer.key.eq_ignore_ascii_case(key)
    })?;
    match &producer.value {
        SavedVariableValue::Literal { value } if producer.key == PRIVATE_DOMAIN_KEY => {
            Some(private_dns::qualify(value, owner.namespace.as_ref()?))
        }
        SavedVariableValue::Literal { value } => Some(value.clone()),
        SavedVariableValue::Template { parts } => parts
            .iter()
            .map(|part| match part {
                ValuePart::Text { value } => Some(value.clone()),
                ValuePart::Ref {
                    owner: ValuePartOwner::Self_,
                    key,
                } => text_of(
                    &ValuePart::Ref {
                        owner: ValuePartOwner::Service {
                            lineage_id: lineage_id.clone(),
                        },
                        key: key.clone(),
                    },
                    chain.get(at..)?,
                    depth + 1,
                ),
                ValuePart::Ref { .. } => text_of(part, chain.get(at..)?, depth + 1),
            })
            .collect(),
        SavedVariableValue::Secret { .. } | SavedVariableValue::SecretWithoutValue => None,
    }
}
