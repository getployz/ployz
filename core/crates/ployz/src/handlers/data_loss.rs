//! What removing a Server loses: the Volumes only it holds, as a person names them.

use crate::context::ConnectionSource;
use ployz_core::{DataLoss, ObservedDataLoss, RpcError, UnconfirmedDataLoss};
use std::collections::BTreeMap;

use super::Error;
use crate::ui::Tree;

/// The Volume name each Docker Volume keeps a Volume's data for, by Docker name.
pub(super) type VolumeLabels = BTreeMap<String, String>;

/// What a person names `loss` by: its Volume's name, else its Docker name.
pub(super) fn volume_label<'a>(labels: &'a VolumeLabels, loss: &'a DataLoss) -> &'a str {
    labels.get(loss.name()).map_or(loss.name(), String::as_str)
}

/// What removing `server` through `source` loses, as a tree.
pub(super) fn loss(
    observed: &ObservedDataLoss,
    labels: &VolumeLabels,
    server: &str,
    source: &ConnectionSource,
) -> String {
    let context = match source {
        ConnectionSource::Context(name) => format!("context {name}"),
        ConnectionSource::Direct => "a direct connection".into(),
        ConnectionSource::LocalSocket => "the local socket".into(),
        ConnectionSource::Cloud => "Ployz Cloud".into(),
    };
    let volumes = if observed.data_loss.is_empty() {
        Tree::leaf("No Volumes are lost.")
    } else {
        Tree::new(
            "Volumes only this Server holds, lost with it:",
            observed
                .data_loss
                .iter()
                .map(|loss| Tree::leaf(volume_label(labels, loss)))
                .collect(),
        )
    };
    let tree = Tree::new(
        format!("Removing Server {server} through {context}:"),
        vec![volumes],
    );
    match source {
        ConnectionSource::Cloud => tree.to_string(),
        ConnectionSource::Direct | ConnectionSource::Context(_) | ConnectionSource::LocalSocket => {
            format!("{tree}{CAVEAT}\n")
        }
    }
}

const CAVEAT: &str = "Based on what the connected Server can see; other Servers may hold more.";

fn pass_data_loss_names_message(missing: &[DataLoss]) -> String {
    format!(
        "Additional volume loss is not covered by the confirmation: {}. Rerun to review the updated volume list.",
        missing
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub(super) fn refusal_from_rpc(error: RpcError) -> Error {
    match UnconfirmedDataLoss::from_rpc_error(&error) {
        Some(unconfirmed) => Error::usage(pass_data_loss_names_message(&unconfirmed.missing)),
        None => error.into(),
    }
}
