//! Data Loss: one named thing an operation will destroy.

use std::fmt;
use ts_rs::TS;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::PartialResult;
use crate::{
    CodedRefusal, Evidence, LocalMachineRemoved, Namespace, ObservedVolume, RpcError, RpcErrorCode,
    VolumeMatch,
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

    fn same_volume(&self, other: &Self) -> bool {
        let (Self::DockerVolume { id: this }, Self::DockerVolume { id: other }) = (self, other);
        this.id == other.id
    }

    fn remakes(&self, confirmed: &Self) -> bool {
        let Self::DockerVolume { id: observed } = self;
        self.same_volume(confirmed)
            && self != confirmed
            && matches!(observed.incarnation, VolumeMatch::Exact(_))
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

    /// What a yes to `confirmation`'s Volume names confirms of this observation, whichever
    /// copy has each name now. Only a teardown of the whole Cluster takes a yes this way.
    #[must_use]
    pub fn confirmed_by_name(&self, confirmation: &DataLossConfirmation) -> DataLossConfirmation {
        DataLossConfirmation {
            confirmed: self
                .data_loss
                .iter()
                .filter(|loss| {
                    confirmation
                        .confirmed
                        .iter()
                        .any(|confirmed| confirmed.same_volume(loss))
                })
                .cloned()
                .collect(),
        }
    }

    /// Require this observation to be covered by exact confirmed identities. A Volume
    /// confirmed with its copy is covered only while the name still designates that copy,
    /// and one confirmed by name alone only while its Machine still can't tell its copy.
    ///
    /// # Errors
    ///
    /// Returns [`UnconfirmedDataLoss`] with identities that were not confirmed.
    pub fn require(&self, confirmation: &DataLossConfirmation) -> Result<(), UnconfirmedDataLoss> {
        let missing: Vec<_> = self
            .data_loss
            .iter()
            .filter(|loss| !confirmation.confirmed.contains(loss))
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
    /// The part of `missing` whose name is on another copy than the one confirmed, or on a
    /// copy its Machine couldn't tell apart when it was confirmed.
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
            "{} changed since you confirmed. Nothing removed. Run the command again to review it.",
            joined(&self.remade)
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
