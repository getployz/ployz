//! Local ownership of Machine upgrade replay and admission.

use ployz_core::{
    MachineUpgradeAttempt, MachineUpgradeOutcome, MachineUpgradeStage, QualifiedService,
    RequestMachineUpgradeRequest,
};

use super::{Caller, Checked, Error, LocalMachine, Scope};
use crate::docker::RefusedStarts;
use crate::installer::upgrade::{ReleaseChoice, ServicesDown};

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
    pub async fn request_machine_upgrade(
        &self,
        request: RequestMachineUpgradeRequest,
    ) -> Result<MachineUpgradeAttempt, Error> {
        let data_dir = self.owner.data_dir().to_owned();
        let run_dir = self.owner.run_dir().to_owned();
        if let Some(attempt) =
            crate::installer::upgrade::replay(&request, &data_dir, &run_dir).await?
        {
            return self.settle_upgrade(attempt).await;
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

    pub(super) async fn settle_upgrade(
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
        let settling = |attempt| MachineUpgradeAttempt {
            outcome: MachineUpgradeOutcome::Running {
                stage: MachineUpgradeStage::Readiness,
            },
            ..attempt
        };
        if lifecycle
            .start_refused(self.owner.mutation_gate(), &candidates)
            .await?
            == RefusedStarts::InstallationActive
        {
            return Ok(settling(attempt));
        }
        let failed = lifecycle.failed_starts(&candidates).await;
        let Some(first) = failed.first() else {
            return Ok(attempt);
        };
        let mut services: Vec<&QualifiedService> = failed
            .iter()
            .filter_map(|failed| failed.service.as_ref())
            .collect();
        services.sort();
        services.dedup();
        let names: Vec<String> = services
            .iter()
            .map(|service| service.name.to_string())
            .collect();
        let starts: Vec<String> = services
            .iter()
            .map(|service| format!("`ployz service start {service}`"))
            .collect();
        let error = format!(
            "{names} did not start again after the upgrade: {cause}. Run {starts}",
            names = names.join(", "),
            cause = first.error,
            starts = starts.join(", "),
        );
        Ok(
            match crate::installer::upgrade::record_services_down(
                self.owner.data_dir(),
                self.owner.run_dir(),
                &attempt,
                error,
            )? {
                ServicesDown::Recorded(recorded) => recorded,
                ServicesDown::InstallationBusy => settling(attempt),
            },
        )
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
