//! What the Servers that answered run, with each Server's name, and what the rest said.

use ployz_core::{
    LiveServices, MachineId, MachineName, MachineObservation, PartialResult, RpcError,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ServerNames(Vec<(MachineId, MachineName)>);

impl ServerNames {
    pub(crate) fn of(machines: &[MachineObservation]) -> Self {
        Self(machines.iter().map(named).collect())
    }

    #[cfg(test)]
    pub(crate) fn listing(names: impl IntoIterator<Item = (MachineId, MachineName)>) -> Self {
        Self(names.into_iter().collect())
    }

    /// `id`'s Server name, or `id` itself when the membership doesn't list it.
    pub(crate) fn name(&self, id: &MachineId) -> String {
        self.0
            .iter()
            .find(|(named, _)| named == id)
            .map_or_else(|| id.to_string(), |(_, name)| name.to_string())
    }
}

fn named(machine: &MachineObservation) -> (MachineId, MachineName) {
    (machine.machine.id, machine.machine.name.clone())
}

/// What the Servers that answered run, with each Server's name.
pub(crate) struct Live {
    pub(crate) services: LiveServices<RpcError>,
    pub(crate) names: ServerNames,
}

impl Live {
    /// What each Server that did not answer said, or None when every target did.
    pub(crate) fn partial(&self) -> Option<String> {
        (!self.services.containers.all_targets_succeeded())
            .then(|| partial_failure_details(&self.services.containers, |id| self.names.name(id)))
    }
}

fn partial_failure_details<T>(
    result: &PartialResult<T, RpcError>,
    server: impl Fn(&ployz_core::MachineId) -> String,
) -> String {
    result
        .failures
        .iter()
        .map(|failure| {
            format!(
                "{}: {}",
                server(&failure.machine_id),
                ployz_core::error_chain::row(&failure.error)
            )
        })
        .chain(
            result
                .omissions
                .iter()
                .map(|machine_id| format!("{}: no terminal response", server(machine_id))),
        )
        .collect::<Vec<_>>()
        .join("; ")
}
