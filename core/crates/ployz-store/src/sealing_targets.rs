//! What a CLI that seals its own secrets needs to seal them: the Organization and
//! Environment a value binds to, and the authored Service it lands in, by ID. The
//! Store reads them; Cloud adds the Sealing Key.

use ployz_core::config::RowId;
use ployz_core::config::ServiceSource;
use ployz_core::{RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;
use uuid::Uuid;

use crate::branch::RowRef;
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;
use crate::variables::VariableKey;
use crate::{Actor, branch, error};

/// Where the secrets of one write land, asked before the CLI seals them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "target", rename_all = "snake_case", deny_unknown_fields)]
pub enum SealingTargetsQuery {
    /// An Edit's: the Environment's Services.
    Edit {
        #[serde(default)]
        environment: EnvironmentRef,
    },
    /// A Sync's: the receiver's Service each row lands in.
    Sync {
        #[serde(default)]
        from: EnvironmentRef,
        /// Where they land, in the same Project.
        #[serde(default)]
        into: EnvironmentRef,
        /// The rows given values, each by RowId or by name.
        rows: Vec<RowRef>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum SealingTargetsView {
    Edit {
        organization: String,
        environment: EnvironmentSummary,
        /// Its authored Services, each with the ID a sealed value binds to.
        services: Vec<SealingService>,
    },
    Sync {
        organization: String,
        into: EnvironmentSummary,
        /// Each row asked for, resolved as the Sync resolves it.
        values: Vec<SyncSealingTarget>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SealingService {
    pub name: ServiceName,
    /// The Service's own ID in this Environment, not its lineage; `None` when it has
    /// none a sealed value binds to.
    #[ts(type = "string | null")]
    pub service: Option<Uuid>,
    /// The image it pulls, which a registry login is sealed for; `None` for a Service
    /// with no image, or from a Cloud that predates sealed logins.
    #[serde(default)]
    #[ts(optional)]
    pub image: Option<String>,
    /// Its variables' names, as it spells them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub variables: Vec<String>,
}

impl SealingService {
    /// `key` as Service `name` among `services` spells it: a value sealed binds that spelling.
    #[must_use]
    pub fn spelling<'a>(services: &'a [Self], name: &ServiceName, key: &'a str) -> &'a str {
        services
            .iter()
            .find(|service| &service.name == name)
            .and_then(|service| {
                service
                    .variables
                    .iter()
                    .find(|variable| variable.eq_ignore_ascii_case(key))
            })
            .map_or(key, String::as_str)
    }

    /// The ID that a new secret `key` of Service `name` binds to, among the
    /// `services` of `environment`.
    ///
    /// # Errors
    /// `not_found` when no Service has that name, and `invalid_argument` when it has
    /// no ID, as the Store refuses them.
    pub fn bind(
        services: &[Self],
        environment: &EnvironmentSummary,
        name: &ServiceName,
        key: &str,
    ) -> Result<Uuid, RpcError> {
        let Some(service) = services.iter().find(|service| &service.name == name) else {
            let names = services.iter().map(|service| service.name.as_str());
            return Err(scope::no_service_among(name, &environment.name, names));
        };
        service.service.ok_or_else(|| {
            error::invalid(
                format!("{name}.env.{key}: {UNBOUND}"),
                json!({ "variable": key }),
            )
        })
    }
}

/// Why a Service can't take a sealed value: it has no ID one binds to.
pub(crate) const UNBOUND: &str = "this Service has no ID a sealed value binds to";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SyncSealingTarget {
    /// The row as the caller named it.
    pub asked: RowRef,
    pub row: RowId,
    /// The receiver's Service the row lands in, by its own ID.
    #[ts(type = "string")]
    pub service: Uuid,
    /// The variable's name.
    pub key: String,
    /// The row as the Sync names it in a refusal.
    pub label: String,
}

impl SyncSealingTarget {
    /// `value`, once the Sync would seal it for this row.
    ///
    /// # Errors
    /// What the Sync refuses in a secret's plain text, as it refuses it.
    pub fn admit<'value>(&self, value: &'value str) -> Result<&'value str, RpcError> {
        let key = VariableKey::parse(&self.key)?;
        branch::admit_secret_text(&self.row, &self.label, &key, value)?;
        Ok(value)
    }
}

pub(crate) fn targets(
    tx: &mut dyn Tx,
    who: &Actor,
    q: &SealingTargetsQuery,
) -> Result<SealingTargetsView, RpcError> {
    let organization = who.organization.as_str().to_owned();
    match q {
        SealingTargetsQuery::Edit { environment } => {
            let environment = scope::environment(tx, who, environment)?;
            let services = environment
                .working
                .services
                .iter()
                .map(|service| {
                    Ok(SealingService {
                        name: crate::scope::service_name(service)?,
                        service: Uuid::parse_str(&service.id).ok(),
                        image: match &service.config.source {
                            ServiceSource::Image { image, .. } => Some(image.clone()),
                            ServiceSource::Empty { .. }
                            | ServiceSource::Git { .. }
                            | ServiceSource::ImageFrom { .. } => None,
                        },
                        variables: service
                            .variables
                            .iter()
                            .map(|variable| variable.key.clone())
                            .collect(),
                    })
                })
                .collect::<Result<_, RpcError>>()?;
            Ok(SealingTargetsView::Edit {
                organization,
                environment: environment.summary,
                services,
            })
        }
        SealingTargetsQuery::Sync { from, into, rows } => {
            let (into, values) = branch::sealing_targets(tx, who, (from, into), rows)?;
            Ok(SealingTargetsView::Sync {
                organization,
                into,
                values,
            })
        }
    }
}
