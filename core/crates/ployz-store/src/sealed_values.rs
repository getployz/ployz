use ployz_core::RpcError;
use ployz_core::config::VariableValue;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::OrganizationId;
use crate::storage::Tx;

/// One Sealed variable in an Environment's Working State, by the names a person reads.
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
    let mut sealed = Vec::new();
    for row in tx.query(
        "SELECT p.name, e.name, e.working FROM config_environment e \
         JOIN config_project p ON p.id = e.project_id WHERE e.organization_id = ?1",
        &[organization.as_str().into()],
    )? {
        let (project, environment) = (row.text(0)?, row.text(1)?);
        for service in row.intent(2, "Working State")?.services {
            for variable in service.variables {
                if matches!(variable.value, VariableValue::Sealed { .. }) {
                    sealed.push(SealedVariable {
                        project: project.to_owned(),
                        environment: environment.to_owned(),
                        service: service.slug.clone(),
                        key: variable.key,
                    });
                }
            }
        }
    }
    sealed.sort();
    Ok(sealed)
}

#[cfg(test)]
mod tests {
    use ployz_core::config::{PlainText, SavedVariableIntent, ValueFingerprint};
    use uuid::Uuid;

    use super::*;
    use crate::reseal::tests::{environment, legacy, plant_working, secret, shop};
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
}
