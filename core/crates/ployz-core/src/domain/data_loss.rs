//! Data Loss: one named thing an operation will destroy.

use std::fmt;
use ts_rs::TS;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::PartialResult;
use crate::{
    CodedRefusal, Evidence, LocalMachineRemoved, Namespace, ObservedVolume, RpcError, RpcErrorCode,
};

/// One named thing an operation will destroy.
///
/// Identity is per kind: a Docker Volume carries its Machine together with its
/// name, and the copy the name designated when it was observed, when the Machine can
/// tell copies apart. A kind cannot be paired with an identity that does not belong to it,
/// so each kind nests its own identity under `id` rather than spreading fields
/// beside the tag.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataLoss {
    /// A Docker Volume identified by its Machine together with its name.
    DockerVolume { id: ObservedVolume },
}

impl DataLoss {
    /// Operator-facing display name. Not the unique identity.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::DockerVolume { id } => id.id.name.as_str(),
        }
    }

    /// Whether confirming `self` covers `observed`: the same Volume, and the same copy
    /// unless `self` was confirmed without one.
    fn covers(&self, observed: &Self) -> bool {
        let (Self::DockerVolume { id: confirmed }, Self::DockerVolume { id: observed }) =
            (self, observed);
        confirmed.id == observed.id
            && confirmed
                .incarnation
                .as_ref()
                .is_none_or(|copy| observed.incarnation.as_ref() == Some(copy))
    }

    /// Whether `self` is the Volume `confirmed` names, made again since.
    fn remakes(&self, confirmed: &Self) -> bool {
        let (Self::DockerVolume { id: observed }, Self::DockerVolume { id: confirmed }) =
            (self, confirmed);
        observed.id == confirmed.id
            && matches!(
                (&observed.incarnation, &confirmed.incarnation),
                (Some(now), Some(then)) if now != then
            )
    }
}

impl fmt::Display for DataLoss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DockerVolume { id } => {
                write!(
                    f,
                    "{} on {}",
                    id.id.name.as_str(),
                    id.id.machine_id.as_str()
                )
            }
        }
    }
}

/// Live Observation of Data Loss. Not a complete Cluster view.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ObservedDataLoss {
    pub data_loss: Vec<DataLoss>,
}

/// Exact Data Loss identities approved from one Live Observation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DataLossConfirmation {
    confirmed: Vec<DataLoss>,
}

impl ObservedDataLoss {
    /// Confirm every observed Data Loss whose display name was supplied.
    ///
    /// Names are intentionally set-valued: one Docker Volume name confirms
    /// every observed Machine-local Volume with that name. Extra names are
    /// ignored so a retry can include Data Loss that has already disappeared.
    ///
    /// # Errors
    ///
    /// Returns [`UnconfirmedDataLoss`] when the names do not cover every
    /// identity in this observation.
    pub fn confirm_names<'name>(
        &self,
        names: impl IntoIterator<Item = &'name str>,
    ) -> Result<DataLossConfirmation, UnconfirmedDataLoss> {
        let names: Vec<_> = names.into_iter().collect();
        let mut confirmed = Vec::new();
        for loss in &self.data_loss {
            if names.contains(&loss.name()) && !confirmed.contains(loss) {
                confirmed.push(loss.clone());
            }
        }
        let confirmation = DataLossConfirmation { confirmed };
        self.require(&confirmation)?;
        Ok(confirmation)
    }

    /// Require this observation to be covered by exact confirmed identities. A Volume
    /// confirmed with its copy is covered only while the name still designates that copy.
    ///
    /// # Errors
    ///
    /// Returns [`UnconfirmedDataLoss`] with identities that were not confirmed.
    pub fn require(&self, confirmation: &DataLossConfirmation) -> Result<(), UnconfirmedDataLoss> {
        let missing: Vec<_> = self
            .data_loss
            .iter()
            .filter(|loss| {
                !confirmation
                    .confirmed
                    .iter()
                    .any(|confirmed| confirmed.covers(loss))
            })
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let remade = missing
            .iter()
            .filter(|loss| {
                confirmation
                    .confirmed
                    .iter()
                    .any(|confirmed| loss.remakes(confirmed))
            })
            .cloned()
            .collect();
        Err(UnconfirmedDataLoss { missing, remade })
    }
}

/// Data Loss a confirmation did not name. The execute-time refusal payload.
#[derive(Clone, Debug, Eq, Error, PartialEq, Serialize, Deserialize)]
pub struct UnconfirmedDataLoss {
    pub missing: Vec<DataLoss>,
    /// The part of `missing` the confirmation named as another copy: each was made
    /// again under its name since it was confirmed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remade: Vec<DataLoss>,
}

impl fmt::Display for UnconfirmedDataLoss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let joined = |losses: &[DataLoss]| {
            losses
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        if self.remade.is_empty() {
            return write!(
                f,
                "Data Loss is not covered by the confirmation: {}",
                joined(&self.missing)
            );
        }
        write!(
            f,
            "{} made again since you confirmed. Nothing removed. Run the command again to review it.",
            match self.remade.len() {
                1 => format!("{} was", joined(&self.remade)),
                _ => format!("{} were", joined(&self.remade)),
            }
        )
    }
}

impl UnconfirmedDataLoss {
    /// Refusal when execute-time Data Loss is not covered by the confirmation.
    #[must_use]
    pub fn into_rpc_error(self) -> RpcError {
        RpcError::refused(&self, self.to_string())
    }

    /// Execute-time refusal payload, when `error` carries one.
    #[must_use]
    pub fn from_rpc_error(error: &RpcError) -> Option<Self> {
        if error.code != RpcErrorCode::InvalidArgument {
            return None;
        }
        error.evidence()
    }
}

impl Evidence for UnconfirmedDataLoss {
    const KEY: Option<&'static str> = None;
}

impl CodedRefusal for UnconfirmedDataLoss {
    fn code(&self) -> RpcErrorCode {
        RpcErrorCode::InvalidArgument
    }
}

/// Partial Result of destroying one Cluster.
///
/// Namespaces and Machines that completed are named. Unreachable Machines stay
/// in `machines.failures` rather than being omitted. `pairing_revoked` is
/// independent of Machine reset and records confirmed Cloud endpoint revocation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ClusterTeardown {
    pub destroyed_namespaces: Vec<Namespace>,
    pub machines: PartialResult<LocalMachineRemoved, RpcError>,
    pub pairing_revoked: bool,
}
