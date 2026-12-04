//! Local ownership of Machine upgrade replay and admission.

use ployz_core::{
    MachineUpgradeAttempt, MachineUpgradeOutcome, MachineUpgradeStage, RequestMachineUpgradeRequest,
};

use super::{Caller, Checked, Error, LocalMachine, Scope};
use crate::installer::upgrade::ReleaseChoice;

impl LocalMachine {
    /// Resolve, durably accept, and launch one retry-safe Machine upgrade.
    ///
    /// A replay is read before claiming exclusive mutation ownership so a lost reply can be
    /// recovered while the independent worker owns the installation lock.
    ///
    /// A request that entered the mesh through Ployz Cloud on any Machine, like one on this
    /// Machine's own tunnel, cannot downgrade.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Upgrade`] for a conflicting retry identity, active mutation, release
    /// failure, an Operator's release off both channels, receipt failure, or worker launch
    /// uncertainty.
    pub(crate) async fn request_machine_upgrade(
        &self,
        request: RequestMachineUpgradeRequest,
    ) -> Result<MachineUpgradeAttempt, Error> {
        let data_dir = self.owner.data_dir().to_owned();
        let run_dir = self.owner.run_dir().to_owned();
        if let Some(attempt) =
            crate::installer::upgrade::replay(&request, &data_dir, &run_dir).await?
        {
            return self.restart_refused(attempt).await;
        }
        let super::turns::ExclusiveInstallation {
            local,
            turn: _turn,
            installation,
        } = self.try_exclusive_installation()?;
        let choice = release_choice(&local);
        crate::installer::require_standard_machine_paths(&data_dir, &run_dir.join("ployz.sock"))
            .map_err(crate::installer::upgrade::Error::NonstandardPaths)?;
        crate::installer::upgrade::request(
            request,
            self.downgrade(),
            choice,
            data_dir,
            run_dir,
            installation,
        )
        .await
        .map_err(Into::into)
    }

    /// An installed release is a success only once the Containers its installation kept from
    /// starting run again. Until the installation is over the attempt still reads as running,
    /// and one that won't start fails the attempt, naming its Service.
    pub(super) async fn restart_refused(
        &self,
        attempt: MachineUpgradeAttempt,
    ) -> Result<MachineUpgradeAttempt, Error> {
        let (MachineUpgradeOutcome::Succeeded { .. }, Some(containers)) =
            (&attempt.outcome, self.containers())
        else {
            return Ok(attempt);
        };
        let lifecycle = containers.lifecycle();
        let candidates = lifecycle.managed_at_rest().await?;
        let Some(down) = lifecycle
            .start_refused(self.owner.mutation_gate(), &candidates)
            .await?
        else {
            return Ok(MachineUpgradeAttempt {
                outcome: MachineUpgradeOutcome::Running {
                    stage: MachineUpgradeStage::Readiness,
                },
                ..attempt
            });
        };
        let down: Vec<_> = down
            .into_iter()
            .filter(|still| still.by_installation)
            .collect();
        let Some(first) = down.first() else {
            return Ok(attempt);
        };
        let mut services: Vec<String> = down
            .iter()
            .filter_map(|still| still.service.as_ref())
            .map(|service| service.name.to_string())
            .collect();
        services.sort();
        services.dedup();
        let starts: Vec<String> = services
            .iter()
            .map(|service| format!("`ployz service start {service}`"))
            .collect();
        let error = format!(
            "{services} did not start again after the upgrade: {cause}. Run {starts}",
            services = services.join(", "),
            cause = first.error,
            starts = starts.join(", "),
        );
        Ok(crate::installer::upgrade::record_services_down(
            self.owner.data_dir(),
            attempt,
            error,
        )?)
    }

    fn downgrade(&self) -> crate::installer::upgrade::Downgrade {
        if self.call.cloud_routed() || matches!(self.call.caller(), Caller::Management(_)) {
            crate::installer::upgrade::Downgrade::Refused
        } else {
            crate::installer::upgrade::Downgrade::Allowed
        }
    }
}

/// The releases this call may name: a Full caller any published release, an Operator a
/// Release Channel or what one resolves to now.
fn release_choice(local: &Checked) -> ReleaseChoice {
    match local.scope() {
        Scope::Full(_) => ReleaseChoice::AnyRelease,
        Scope::Operator => ReleaseChoice::ChannelResolved,
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::ManagementScope;

    use super::*;
    use crate::{
        installer::upgrade::Downgrade,
        machine::{Call, LocalMachineStore, RecordOwner},
    };

    #[test]
    fn only_a_request_that_never_touched_cloud_may_downgrade() {
        let dir = tempfile::tempdir().unwrap();
        let local = LocalMachine::new(
            RecordOwner::spawn(LocalMachineStore::open(dir.path()).unwrap()).unwrap(),
        );
        let tunnel = Caller::Management(ployz_core::ClientKey::from_bytes([7; 32]));
        let at = |caller, cloud_routed| {
            local
                .clone()
                .at(Call::new(caller, ManagementScope::Full, cloud_routed))
                .downgrade()
        };

        assert_eq!(at(Caller::LocalSocket, false), Downgrade::Allowed);
        assert_eq!(at(Caller::LocalSocket, true), Downgrade::Refused);
        assert_eq!(at(tunnel, false), Downgrade::Refused);
        assert_eq!(at(tunnel, true), Downgrade::Refused);
    }
}
