//! A Volume's Mirrors without Ployz Cloud, as each Server's daemon drives them.
//!
//! The Server that writes a Volume keeps its Mirrors as ZFS holds on the Volume's points,
//! one tag per Mirror naming the slot and the Mirror's Server. Every 15 minutes, and when a
//! person adds a Mirror, it takes a point when the Volume was written since its newest,
//! holds it, and asks the Mirror's Server over the mesh to pull it. Once the Mirror names a
//! point as landed, the older ones are let go. A Mirror's Server answering that it has no
//! such slot is the only thing that releases a Mirror's holds; silence never does.

use std::{net::IpAddr, time::Duration};

use ployz_core::{
    DockerVolumeName, MachineId, ManagementAddress, RpcError, SlotId, VOLUME_SEND_PORT,
    baton::{
        MirrorAsk, MirrorCopying, MirrorVolumeRequest, VolumeMirror, VolumeMirrors, VolumeUsage,
    },
    error_chain::inline,
};
use tokio_util::sync::CancellationToken;

use super::{Error, LocalMachine, baton::refused};
use crate::{
    volume_copy::{
        MIRROR_HOLD_PREFIX as HOLD_PREFIX, MIRROR_HOLD_ROUTE, MIRROR_HOLDS_ROUTE,
        MIRROR_POINT_ROUTE, MIRROR_START_ROUTE, MIRROR_STOP_ROUTE, MirrorHold, MirrorHoldRequest,
        MirrorHoldsRequest, MirrorPointRequest, MirrorSeen, MirrorStartRequest, MirrorStarted,
        MirrorStopRequest, VOLUME_USAGE_ROUTE, VolumeUsageRequest,
    },
    volume_send::protocol::{MirrorAsk as Ask, mirror_url},
};

const PULL_EVERY: Duration = Duration::from_secs(15 * 60);

/// Inside the CLI's wait for the Volume's Server, so a Mirror's Server that is down reads
/// as not answering rather than failing the whole list.
const ASK_TIMEOUT: Duration = Duration::from_secs(6);

const ASK_CONNECT: Duration = Duration::from_secs(3);

/// One Mirror's work at a time on this Server: the loop's or a person's.
static MIRRORING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn tag(slot: SlotId, to: &MachineId) -> String {
    format!("{HOLD_PREFIX}{slot}:{to}")
}

fn parse_tag(tag: &str) -> Option<(SlotId, MachineId)> {
    let (slot, to) = tag.strip_prefix(HOLD_PREFIX)?.split_once(':')?;
    Some((
        SlotId::try_from(slot.to_owned()).ok()?,
        MachineId::parse(to).ok()?,
    ))
}

/// What a Mirror's Server answered, or why it didn't.
enum Answer {
    Seen(MirrorSeen),
    Silent(String),
}

impl LocalMachine {
    /// A person's ask about `request.name`'s Mirrors: a start or a stop of a slot on the
    /// Server that holds the Mirror, or a pull, a forget or the list on the Volume's own.
    ///
    /// # Errors
    ///
    /// Answers the plugin's refusal, or refuses a forget while the Mirror's Server still
    /// holds the slot.
    pub(crate) async fn mirror_volume(
        &self,
        request: MirrorVolumeRequest,
    ) -> Result<VolumeMirrors, Error> {
        let name = request.name;
        match request.ask {
            MirrorAsk::Start { home, request } => {
                let home = self.machine_address(&home).await?;
                let started: MirrorStarted = self
                    .plugin
                    .call(
                        MIRROR_START_ROUTE,
                        &MirrorStartRequest {
                            name,
                            home,
                            request,
                        },
                    )
                    .await?;
                Ok(match started {
                    MirrorStarted::Slot { slot } => VolumeMirrors::Started { slot },
                    MirrorStarted::Stopped => VolumeMirrors::Stopped,
                })
            }
            MirrorAsk::Stop { slot } => {
                self.plugin
                    .call::<()>(MIRROR_STOP_ROUTE, &MirrorStopRequest { name, slot })
                    .await?;
                Ok(VolumeMirrors::Stopped)
            }
            MirrorAsk::Pull { to, slot } => {
                let _one = MIRRORING.lock().await;
                let mirror = self.pull_mirror(&name, &to, slot).await?.ok_or_else(|| {
                    refused(format!("{to} holds no Mirror of {name} under slot {slot}"))
                })?;
                Ok(VolumeMirrors::Mirrors {
                    mirrors: vec![mirror],
                    usage: None,
                })
            }
            MirrorAsk::Forget { to, slot } => {
                let _one = MIRRORING.lock().await;
                match self.ask_mirror(&to, &name, slot, None).await {
                    Answer::Seen(MirrorSeen::Gone) => {
                        self.hold_mirror(&name, slot, &to, Vec::new()).await?;
                    }
                    Answer::Seen(MirrorSeen::Here { .. }) => {
                        return Err(refused(format!(
                            "{to} still holds this Mirror of {name}; stop it there first"
                        )));
                    }
                    Answer::Silent(why) => {
                        return Err(refused(format!(
                            "{to} didn't say whether it still holds this Mirror of {name}, so its points stay held: {why}"
                        )));
                    }
                }
                Ok(VolumeMirrors::Mirrors {
                    mirrors: self.mirrors(&name).await?,
                    usage: None,
                })
            }
            MirrorAsk::List => {
                let mirrors = self.mirrors(&name).await?;
                let running = match self.docker() {
                    Ok(containers) => containers
                        .lifecycle()
                        .active_on(std::slice::from_ref(&name), None)
                        .await?
                        .first()
                        .map(|(_, running)| running.to_string()),
                    Err(_) => None,
                };
                let usage: Option<VolumeUsage> = self
                    .plugin
                    .call(VOLUME_USAGE_ROUTE, &VolumeUsageRequest { name })
                    .await
                    .ok();
                Ok(VolumeMirrors::Mirrors {
                    mirrors,
                    usage: usage.map(|usage| VolumeUsage { running, ..usage }),
                })
            }
        }
    }

    /// Every 15 minutes until `shutdown`, a pull for each Mirror this Server holds points
    /// for, starting at once so a pull a restart cut short goes on.
    pub(crate) async fn mirror_pulls(self, shutdown: CancellationToken) {
        let mut ticks = tokio::time::interval(PULL_EVERY);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            let _one = MIRRORING.lock().await;
            let holds = match self.mirror_holds(None).await {
                Ok(holds) => holds,
                Err(error) => {
                    tracing::warn!(error = %inline(&error), "the Mirror loop couldn't read its holds");
                    continue;
                }
            };
            for hold in holds {
                let Some((slot, to)) = parse_tag(&hold.tag) else {
                    continue;
                };
                match self.pull_mirror(&hold.name, &to, slot).await {
                    Ok(Some(mirror)) => {
                        if let Some(failure) = &mirror.failure {
                            tracing::warn!(volume = %hold.name, %to, %failure, "a Mirror is lagging");
                        }
                        if let Some(why) = &mirror.silent {
                            tracing::warn!(volume = %hold.name, %to, %why, "a Mirror's Server didn't answer");
                        }
                    }
                    Ok(None) => {
                        tracing::info!(volume = %hold.name, %to, %slot, "let go of a stopped Mirror's points");
                    }
                    Err(error) => {
                        tracing::warn!(volume = %hold.name, %to, error = %inline(&error), "a Mirror pull failed");
                    }
                }
            }
        }
    }

    /// One pull for the Mirror `slot` on `to`: the point it is pulling again when one is
    /// held past what it landed, else a new point when the Volume was written since its
    /// newest. `None` once `to` answers it has no such slot, its holds let go.
    async fn pull_mirror(
        &self,
        name: &DockerVolumeName,
        to: &MachineId,
        slot: SlotId,
    ) -> Result<Option<VolumeMirror>, Error> {
        let landed = match self.ask_mirror(to, name, slot, None).await {
            Answer::Silent(why) => return Ok(Some(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(None);
            }
            Answer::Seen(MirrorSeen::Here { newest, .. }) => newest,
        };
        let tag = tag(slot, to);
        let held = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .find(|hold| hold.tag == tag)
            .map(|hold| hold.snapshots)
            .unwrap_or_default();
        let pending = held.into_iter().next().filter(|newest| match &landed {
            Some(landed) => {
                newest.guid != landed.guid
                    && newest.created_unix_seconds >= landed.created_unix_seconds
            }
            None => true,
        });
        let upto = match pending {
            Some(pending) => pending,
            None => {
                self.plugin
                    .call(
                        MIRROR_POINT_ROUTE,
                        &MirrorPointRequest {
                            name: name.clone(),
                            tag: tag.clone(),
                        },
                    )
                    .await?
            }
        };
        let seen = if landed
            .as_ref()
            .is_some_and(|landed| landed.guid == upto.guid)
        {
            self.ask_mirror(to, name, slot, None).await
        } else {
            self.ask_mirror(to, name, slot, Some(upto.name.clone()))
                .await
        };
        let (newest, pulling, failure, size_bytes) = match seen {
            Answer::Silent(why) => return Ok(Some(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(None);
            }
            Answer::Seen(MirrorSeen::Here {
                newest,
                pulling,
                failure,
                size_bytes,
            }) => (newest, pulling, failure, size_bytes),
        };
        let mut keep = vec![upto.name.clone()];
        if let Some(newest) = &newest
            && newest.guid != upto.guid
        {
            keep.push(newest.name.clone());
        }
        self.hold_mirror(name, slot, to, keep).await?;
        let copying = match pulling {
            Some(_) => self.copying(name, to).await,
            None => None,
        };
        Ok(Some(VolumeMirror {
            to: *to,
            slot,
            newest,
            copying,
            failure,
            silent: None,
            size_bytes,
        }))
    }

    /// This Server's Mirrors of `name`, as each Mirror's Server answers.
    async fn mirrors(&self, name: &DockerVolumeName) -> Result<Vec<VolumeMirror>, Error> {
        let asks = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .filter_map(|hold| parse_tag(&hold.tag))
            .map(|(slot, to)| self.mirror_seen(name, slot, to));
        Ok(futures_util::future::join_all(asks).await)
    }

    async fn mirror_seen(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: MachineId,
    ) -> VolumeMirror {
        match self.ask_mirror(&to, name, slot, None).await {
            Answer::Silent(why) => silent(&to, slot, why),
            Answer::Seen(MirrorSeen::Gone) => {
                silent(&to, slot, "has no such Mirror anymore".to_owned())
            }
            Answer::Seen(MirrorSeen::Here {
                newest,
                pulling,
                failure,
                size_bytes,
            }) => VolumeMirror {
                to,
                slot,
                newest,
                copying: match pulling {
                    Some(_) => self.copying(name, &to).await,
                    None => None,
                },
                failure,
                silent: None,
                size_bytes,
            },
        }
    }

    async fn copying(&self, name: &DockerVolumeName, to: &MachineId) -> Option<MirrorCopying> {
        let address = self.machine_address(to).await.ok()?;
        crate::volume_send::sending(name, IpAddr::V6(address.0)).map(|sending| MirrorCopying {
            sent: sending.sent,
            total: sending.total,
        })
    }

    async fn mirror_holds(
        &self,
        name: Option<&DockerVolumeName>,
    ) -> Result<Vec<MirrorHold>, Error> {
        Ok(self
            .plugin
            .call(
                MIRROR_HOLDS_ROUTE,
                &MirrorHoldsRequest {
                    name: name.cloned(),
                },
            )
            .await?)
    }

    async fn hold_mirror(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: &MachineId,
        keep: Vec<ployz_core::SnapshotName>,
    ) -> Result<(), Error> {
        Ok(self
            .plugin
            .call::<()>(
                MIRROR_HOLD_ROUTE,
                &MirrorHoldRequest {
                    name: name.clone(),
                    tag: tag(slot, to),
                    keep,
                },
            )
            .await?)
    }

    /// Asks `to` over the mesh what its slot `slot` of `name` holds, and to pull `upto`
    /// from this Server when named.
    async fn ask_mirror(
        &self,
        to: &MachineId,
        name: &DockerVolumeName,
        slot: SlotId,
        upto: Option<ployz_core::SnapshotName>,
    ) -> Answer {
        let address = match self.machine_address(to).await {
            Ok(address) => address,
            Err(error) => return Answer::Silent(inline(&error)),
        };
        let asked = async {
            reqwest::Client::builder()
                .connect_timeout(ASK_CONNECT)
                .timeout(ASK_TIMEOUT)
                .build()?
                .post(mirror_url(address, VOLUME_SEND_PORT))
                .json(&Ask {
                    name: name.clone(),
                    slot,
                    upto,
                })
                .send()
                .await?
                .error_for_status()?
                .json::<Result<MirrorSeen, RpcError>>()
                .await
        };
        match asked.await {
            Ok(Ok(seen)) => Answer::Seen(seen),
            Ok(Err(refusal)) => Answer::Silent(refusal.message),
            Err(error) => Answer::Silent(inline(&error)),
        }
    }

    /// The management address of the Server `id` in this Cluster.
    pub(super) async fn machine_address(&self, id: &MachineId) -> Result<ManagementAddress, Error> {
        self.replicated()?
            .machines()
            .await?
            .observations
            .into_iter()
            .find(|machine| machine.id == *id)
            .map(|machine| machine.management_address())
            .ok_or_else(|| refused(format!("no Server {id} is in this Cluster")))
    }
}

fn silent(to: &MachineId, slot: SlotId, why: String) -> VolumeMirror {
    VolumeMirror {
        to: *to,
        slot,
        newest: None,
        copying: None,
        failure: None,
        silent: Some(why),
        size_bytes: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_tag_names_its_slot_and_server_and_reads_back() {
        let to = MachineId::parse("0123456789abcdef0123456789abcdef").unwrap();
        let slot = SlotId::new(42);
        assert_eq!(parse_tag(&tag(slot, &to)), Some((slot, to)));
        assert_eq!(parse_tag("ployz-backup:42:x"), None);
    }
}
