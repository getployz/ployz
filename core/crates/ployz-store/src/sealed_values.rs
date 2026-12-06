use ployz_core::RpcError;
use std::collections::BTreeSet;

use ployz_core::config::{EnvironmentNodeType, SavedServiceIntent, VariableValue};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::OrganizationId;
use crate::storage::Tx;

/// One Sealed variable in an Environment's Working State, Saved head or Applied
/// State, by the names a person reads.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
pub struct SealedVariable {
    /// The Project's name.
    pub project: String,
    /// The Environment's name.
    pub environment: String,
    /// The Service's slug.
    pub service: String,
    pub key: String,
}

pub(crate) fn sealed_values(
    tx: &mut dyn Tx,
    organization: &OrganizationId,
) -> Result<Vec<SealedVariable>, RpcError> {
    let mut sealed = BTreeSet::new();
    for row in tx.query(
        "SELECT p.name, e.name, e.working, \
         (SELECT s.intent FROM config_saved s WHERE s.environment_id = e.id ORDER BY s.revision DESC LIMIT 1), \
         e.id FROM config_environment e \
         JOIN config_project p ON p.id = e.project_id WHERE e.organization_id = ?1",
        &[organization.as_str().into()],
    )? {
        let (project, environment) = (row.text(0)?, row.text(1)?);
        let mut services = row.intent(2, "Working State")?.services;
        if row.optional_text(3)?.is_some() {
            services.extend(row.intent(3, "Saved revision")?.services);
        }
        for applied in tx.query(
            "SELECT node FROM config_applied WHERE environment_id = ?1 AND node_type = ?2",
            &[
                row.text(4)?.into(),
                crate::storage::name_of(EnvironmentNodeType::Service)
                    .as_str()
                    .into(),
            ],
        )? {
            services.push(applied.json::<SavedServiceIntent>(0, "Applied State")?);
        }
        for service in services {
            for variable in service.variables {
                if matches!(variable.value, VariableValue::Sealed { .. }) {
                    sealed.insert(SealedVariable {
                        project: project.to_owned(),
                        environment: environment.to_owned(),
                        service: service.slug.clone(),
                        key: variable.key,
                    });
                }
            }
        }
    }
    Ok(sealed.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use ployz_core::config::{PlainText, SavedVariableIntent, ValueFingerprint};
    use uuid::Uuid;

    use super::*;
    use crate::reseal::tests::{environment, legacy, plant_applied, plant_working, secret, shop};
    use crate::sealing::SealingKey;

    #[test]
    fn sealed_values_lists_each_sealed_variable_and_no_plain_one() {
        let (store, who) = shop();
        let sealing = SealingKey::new(b"test").unwrap();
        let mut generated = secret("DB_PASSWORD", legacy(&sealing, "made"));
        if let VariableValue::Sealed { generator, .. } = &mut generated.value {
            *generator = Some(ployz_core::config::Generator::new(32, "a-z0-9").unwrap());
        }
        plant_working(
            &store,
            &who,
            vec![
                secret("TOKEN", legacy(&sealing, "hunter2")),
                SavedVariableIntent {
                    id: Uuid::new_v4().to_string(),
                    key: "MODE".into(),
                    description: None,
                    exported: false,
                    value: VariableValue::Plain {
                        text: PlainText::Literal("fast".into()),
                        fingerprint: ValueFingerprint::parse("p1:fast").unwrap(),
                    },
                },
                generated,
            ],
        );
        let environment: String = store
            .storage
            .read(|tx| {
                let rows = tx.query(
                    "SELECT name FROM config_environment WHERE id = ?1",
                    &[environment().as_str().into()],
                )?;
                Ok(rows.first().unwrap().text(0)?.to_owned())
            })
            .unwrap();
        let row = |key: &str| SealedVariable {
            project: "shop".into(),
            environment: environment.clone(),
            service: "web".into(),
            key: key.into(),
        };

        assert_eq!(
            store.sealed_values(&who.organization).unwrap(),
            vec![row("DB_PASSWORD"), row("TOKEN")]
        );
        assert!(
            store
                .sealed_values(&OrganizationId::parse("org_other").unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn sealed_values_lists_a_value_still_applied_after_working_state_drops_it() {
        let (store, who) = shop();
        let sealing = SealingKey::new(b"test").unwrap();
        plant_applied(&store, |web| {
            web.variables
                .push(secret("RUNNING", legacy(&sealing, "live")));
        });

        let keys: Vec<String> = store
            .sealed_values(&who.organization)
            .unwrap()
            .into_iter()
            .map(|variable| variable.key)
            .collect();
        assert_eq!(keys, vec!["RUNNING".to_owned()]);
    }
}
