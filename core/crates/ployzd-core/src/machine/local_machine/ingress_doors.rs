use ployz_core::{
    ContainerId, ContainerKind, ContainerRuntimeObservation, IngressDoors, IngressDoorsFailure,
    IngressDoorsSet, IngressStage, Namespace, ResolvedServiceSpec, RpcError, RpcErrorCode,
    SetIngressDoorsRequest,
};

use super::reserved::{self, Effects, Gate, Placed, Retiree, Step};
use super::{Error, LocalMachine};
use crate::docker::{ContainerRuntime, Door, DoorEntry, VolumeDisposal, same_creation};
use crate::images::DoorSpecs;

impl Placed for DoorEntry {
    fn id(&self) -> ContainerId {
        self.facts.id
    }

    fn runtime(&self) -> &ContainerRuntimeObservation {
        &self.facts.runtime
    }

    fn created_at(&self) -> i64 {
        self.facts.created_at
    }

    fn was_running(&self) -> bool {
        !self.facts.at_rest()
    }
}

struct PublicDoors {
    holder: Step,
    proxy: Step,
    retire: Vec<Retiree>,
}

fn matching(entry: &DoorEntry, spec: &ResolvedServiceSpec) -> bool {
    reserved::usable(entry)
        && same_creation(
            &entry.observation,
            &Namespace::system(),
            ContainerKind::ServiceContainer,
            spec,
        )
}

fn public_doors(inventory: &[DoorEntry], specs: &DoorSpecs) -> Result<PublicDoors, Error> {
    if inventory
        .iter()
        .any(|entry| !matches!(entry.facts.door, Door::Holder | Door::Proxy))
    {
        return Err(Error::Unavailable(
            "This Server already holds a Tunnel Door.",
        ));
    }
    let holders = || {
        inventory
            .iter()
            .filter(|entry| entry.facts.door == Door::Holder)
    };
    let proxies = || {
        inventory
            .iter()
            .filter(|entry| entry.facts.door == Door::Proxy)
    };
    let holder = reserved::newest(holders().filter(|entry| matching(entry, &specs.holder)));
    let holder_step = reserved::step(holder, holders());
    let proxy = holder.and_then(|owner| {
        reserved::newest(proxies().filter(|entry| {
            entry.facts.joined_to == Some(owner.id()) && matching(entry, &specs.proxy)
        }))
    });
    let mut proxy_step = reserved::step(proxy, proxies());
    if let (Some(owner), Some(caddy)) = (holder, proxy)
        && caddy.facts.runtime.is_running()
        && (matches!(holder_step, Step::Start(_))
            || owner
                .facts
                .netns
                .zip(caddy.facts.netns)
                .is_some_and(|(a, b)| a != b))
    {
        proxy_step = Step::Rejoin(caddy.id());
    }
    let mut retire = reserved::retirees(proxies(), proxy.map(Placed::id));
    retire.extend(reserved::retirees(holders(), holder.map(Placed::id)));
    Ok(PublicDoors {
        holder: holder_step,
        proxy: proxy_step,
        retire,
    })
}

impl LocalMachine {
    /// Place the public port holder and the pinned Caddy in its network.
    pub async fn set_ingress_doors(
        &self,
        request: SetIngressDoorsRequest,
    ) -> Result<IngressDoorsSet, Error> {
        if request.doors != IngressDoors::public() || request.sealed_token.is_some() {
            return Err(Error::Unavailable("Only the Public Door is available."));
        }
        let specs = DoorSpecs::public(request.proxy_service);
        let containers = self.docker()?.clone();
        self.reserved_effect(Gate::Ingress)?;
        self.finish_installed(move |local| async move {
            let _doors = containers.doors().hold().await;
            local.require_management_access()?;
            local.reserved_effect(Gate::Ingress)?;
            let inventory = containers
                .doors()
                .door_inventory(&local.record().id())
                .await?;
            let plan = public_doors(&inventory, &specs)?;
            for (step, spec) in [(&plan.holder, &specs.holder), (&plan.proxy, &specs.proxy)] {
                if matches!(step, Step::Create(_)) {
                    containers
                        .doors()
                        .prepare_pinned_image(&spec.container.image)
                        .await?;
                }
            }
            let turn = local.exclusive_turn().await?;
            turn.place_public_doors(&containers, &specs, plan).await
        })
        .await
    }

    async fn place_public_doors(
        &self,
        containers: &ContainerRuntime,
        specs: &DoorSpecs,
        plan: PublicDoors,
    ) -> Result<IngressDoorsSet, Error> {
        self.reserved_effect(Gate::Ingress)?;
        let mut effects = Effects::default();
        let mut stage = IngressStage::Holder;
        let result = async {
            for old in &plan.retire {
                self.stop_retiree(containers, old, Gate::Ingress, &mut effects)
                    .await?;
            }
            let holder = self
                .place(
                    containers,
                    &specs.holder,
                    &plan.holder,
                    Gate::Ingress,
                    &mut effects,
                )
                .await?;
            stage = IngressStage::Proxy;
            let proxy = self
                .place(
                    containers,
                    &specs.proxy,
                    &plan.proxy,
                    Gate::Ingress,
                    &mut effects,
                )
                .await?;
            Ok::<_, Error>(IngressDoorsSet {
                holder: Some(holder),
                proxy: Some(proxy),
                ..Default::default()
            })
        }
        .await;
        let mut set = match result {
            Ok(set) => set,
            Err(error) => {
                let error = self.undo(containers, &effects, error).await;
                let error = if let Error::Docker(inner) = &error {
                    RpcError::from(inner)
                } else {
                    RpcError::caused(RpcErrorCode::Internal, &error)
                };
                return Ok(IngressDoorsSet {
                    failure: Some(IngressDoorsFailure { stage, error }),
                    ..Default::default()
                });
            }
        };
        for old in plan.retire {
            match containers
                .lifecycle()
                .remove(&old.id, VolumeDisposal::System, true)
                .await
            {
                Ok(()) => set.retired.push(old.id),
                Err(crate::docker::Error::ContainerNotFound(_)) => {}
                Err(error) => {
                    tracing::warn!(id = %old.id, error = %error, "could not retire a stopped Ingress door")
                }
            }
        }
        Ok(set)
    }
}
