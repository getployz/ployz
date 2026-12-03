//! The owner's half of [`ployz_decide::hook_take`]: the Machine holding a Service's last
//! pre-deploy hook hands it over to one Deploy run. The take runs under the Service's
//! claim, which every start, stop and removal of the Service's Containers here takes, and
//! records the run before it removes the hook, so a resent take after a lost answer or a
//! restart finds its own record.

use ployz_core::{ContainerKind, ContainerLocator, HookTaken, TakeHookRequest};
use ployz_decide::hook_take::{Recorded, Take, decide};

use super::{Error, LocalMachine, container::is_running};
use crate::docker::VolumeDisposal;

impl LocalMachine {
    /// Hand `request.hook` over to `request.run`, as [`ployz_decide::hook_take::decide`]
    /// says.
    ///
    /// # Errors
    /// Returns [`Error::NotAHook`] for a Container that is not a pre-deploy hook of the
    /// named Service, [`Error::HookRunning`] for a hook still running, and the record's or
    /// Docker's error when either fails.
    pub(crate) async fn take_hook(&self, request: TakeHookRequest) -> Result<HookTaken, Error> {
        let service = request.service.clone();
        self.finish_service(&service, move |local| async move {
            let TakeHookRequest { hook, service, run } = request;
            let now = local.container_now(&ContainerLocator::Id(hook)).await?;
            let present = now.present();
            if let Some(observed) = present {
                if observed.kind != ContainerKind::PreDeployHook || observed.identity() != service {
                    return Err(Error::NotAHook { hook, service });
                }
                if is_running(&observed.runtime) {
                    return Err(Error::HookRunning(hook));
                }
            }
            let recorded = local.approvals.hook_take(&service).await?;
            match decide(&hook, &run, present.is_some(), recorded.as_ref()) {
                Take::Answer(answer) => return Ok(answer),
                Take::Record => {
                    local
                        .approvals
                        .record_hook_take(&service, Recorded { hook, run })
                        .await?;
                }
                Take::Finish => {}
            }
            match local
                .docker()?
                .lifecycle()
                .remove(&hook, VolumeDisposal::Keep, false)
                .await
            {
                Ok(()) | Err(crate::docker::Error::ContainerNotFound(_)) => Ok(HookTaken::Taken),
                Err(error) => Err(error.into()),
            }
        })
        .await
    }
}
