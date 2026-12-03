use ployz_core::{
    ContainerKind, ContainerLocator, ContainerRuntimeObservation, HookTaken, TakeHookRequest,
};
use ployz_decide::hook_take::{Recorded, Take, decide};

use super::{Error, LocalMachine};
use crate::docker::VolumeDisposal;

impl LocalMachine {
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
                if !matches!(
                    observed.runtime,
                    ContainerRuntimeObservation::Exited { .. } | ContainerRuntimeObservation::Dead
                ) {
                    return Err(Error::HookNotEnded(hook));
                }
            }
            let recorded = local.approvals.last_hook_take(&service).await?;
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
