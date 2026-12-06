use std::{net::IpAddr, time::Duration};

use ployz_core::{
    DockerVolumeName, MachineId, ManagementAddress, RpcError, SlotId, VOLUME_SEND_PORT,
    authority::{
        AuthorityRefusal, MirrorEnd, MirrorStopFacts, MirrorStopStep, Purpose, Signed, Timestamp,
        mirror_stop,
    },
    baton::{
        KeptBaton, MirrorAsk, MirrorBaton, MirrorCopying, MirrorVolumeRequest, Record,
        StampedBaton, To, VolumeMirror, VolumeMirrors, VolumeUsage,
    },
    error_chain::inline,
};
use tokio_util::sync::CancellationToken;

use super::{Error, LocalMachine, Scope, baton::refused};
use crate::{
    docker::baton_gate::naming,
    volume_copy::{
        MIRROR_HOLD_PREFIX as HOLD_PREFIX, MIRROR_HOLD_ROUTE, MIRROR_HOLDS_ROUTE,
        MIRROR_POINT_ROUTE, MIRROR_START_ROUTE, MIRROR_STOP_ROUTE, MirrorHold, MirrorHoldRequest,
        MirrorHoldsRequest, MirrorPointRequest, MirrorSeen, MirrorStartRequest, MirrorStarted,
        MirrorStopRequest, VOLUME_USAGE_ROUTE, VolumeUsageRequest,
    },
    volume_send::protocol::{MirrorAsk as Ask, mirror_url},
};

const ASK_TIMEOUT: Duration = Duration::from_secs(6);

const ASK_CONNECT: Duration = Duration::from_secs(3);

enum Pulled {
    Mirror(VolumeMirror),
    Gone,
}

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

fn of_this_line(
    holds: Vec<(SlotId, MachineId)>,
    record: Option<&Record<ployz_core::baton::MachineIds>>,
) -> Vec<(SlotId, MachineId)> {
    let skipped: Vec<MachineId> = record
        .and_then(Record::held)
        .map(|held| held.skipped.iter().map(|past| past.machine).collect())
        .unwrap_or_default();
    holds
        .into_iter()
        .filter(|(_, to)| !skipped.contains(to))
        .collect()
}

enum Answer {
    Seen(MirrorSeen),
    Silent(String),
}

impl LocalMachine {
    async fn admit_mirror_stop(
        &self,
        approval: Option<&Signed<MirrorStopStep>>,
        end: MirrorEnd<'_>,
    ) -> Result<(), Error> {
        if let Scope::Full(_) = self.scope_now()? {
            return Ok(());
        }
        let approval = approval.ok_or(Error::MirrorStopRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        }))?;
        let record = self.record();
        let trusted = record.trusted_keys();
        let facts = MirrorStopFacts {
            trusted: &trusted,
            cluster: self.cluster_key(record.phase()),
            machine: record.id(),
            now: self.approvals.observed_now(Timestamp::now).await?,
        };
        let approver =
            mirror_stop::verify(approval, end, &facts).map_err(Error::MirrorStopRefused)?;
        tracing::info!(%approver, "a mirror's removal approved");
        Ok(())
    }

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
        let end = match &request.ask {
            MirrorAsk::Stop { slot } => Some(MirrorEnd::Stop {
                volume: &name,
                slot: *slot,
            }),
            MirrorAsk::Forget { to, slot } => Some(MirrorEnd::Forget {
                volume: &name,
                to: *to,
                slot: *slot,
            }),
            MirrorAsk::Start { .. } | MirrorAsk::Pull { .. } | MirrorAsk::List => None,
        };
        if let Some(end) = end {
            self.admit_mirror_stop(request.approval.as_ref(), end)
                .await?;
        }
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
                let Pulled::Mirror(mirror) = self.pull_mirror(&name, &to, slot).await? else {
                    return Err(refused(format!(
                        "{to} holds no Mirror of {name} under slot {slot}"
                    )));
                };
                Ok(VolumeMirrors::Mirrors {
                    mirrors: vec![mirror],
                    usage: None,
                })
            }
            MirrorAsk::Forget { to, slot } => {
                let _one = MIRRORING.lock().await;
                match self.ask_mirror(&to, &name, slot, None, None).await {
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
                    Ok(containers) => {
                        let lifecycle = containers.lifecycle();
                        let active = lifecycle
                            .active_on(std::slice::from_ref(&name), None)
                            .await?
                            .into_iter()
                            .next();
                        match active {
                            Some((id, container)) => Some(
                                lifecycle
                                    .governed(&id)
                                    .await
                                    .ok()
                                    .flatten()
                                    .map_or(container, |governed| {
                                        governed.service.name.to_string()
                                    }),
                            ),
                            None => None,
                        }
                    }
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
        let mut ticks = tokio::time::interval(ployz_core::baton::MIRROR_PULL_EVERY);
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
                    Ok(Pulled::Mirror(mirror)) => {
                        if let Some(failure) = &mirror.failure {
                            tracing::warn!(volume = %hold.name, %to, %failure, "a Mirror is lagging");
                        }
                        if let Some(why) = &mirror.silent {
                            tracing::warn!(volume = %hold.name, %to, %why, "a Mirror's Server didn't answer");
                        }
                    }
                    Ok(Pulled::Gone) => {
                        tracing::info!(volume = %hold.name, %to, %slot, "let go of a stopped Mirror's points");
                    }
                    Err(error) => {
                        tracing::warn!(volume = %hold.name, %to, error = %inline(&error), "a Mirror pull failed");
                    }
                }
            }
        }
    }

    async fn pull_mirror(
        &self,
        name: &DockerVolumeName,
        to: &MachineId,
        slot: SlotId,
    ) -> Result<Pulled, Error> {
        let stamp = self.baton_stamp(name, slot).await;
        let landed = match self.ask_mirror(to, name, slot, None, stamp.clone()).await {
            Answer::Silent(why) => return Ok(Pulled::Mirror(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(Pulled::Gone);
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
            self.ask_mirror(to, name, slot, None, stamp).await
        } else {
            self.ask_mirror(to, name, slot, Some(upto.name.clone()), stamp)
                .await
        };
        let (newest, pulling, failure, size_bytes) = match seen {
            Answer::Silent(why) => return Ok(Pulled::Mirror(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(Pulled::Gone);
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
        Ok(Pulled::Mirror(VolumeMirror {
            to: *to,
            slot,
            newest,
            copying,
            pulling,
            failure,
            silent: None,
            size_bytes,
        }))
    }

    async fn mirrors(&self, name: &DockerVolumeName) -> Result<Vec<VolumeMirror>, Error> {
        let holds: Vec<(SlotId, MachineId)> = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .filter_map(|hold| parse_tag(&hold.tag))
            .collect();
        let record = self.line_of(name).await;
        let asks = of_this_line(holds, record.as_ref())
            .into_iter()
            .map(|(slot, to)| self.mirror_seen(name, slot, to));
        Ok(futures_util::future::join_all(asks)
            .await
            .into_iter()
            .flatten()
            .collect())
    }

    async fn line_of(
        &self,
        name: &DockerVolumeName,
    ) -> Option<Record<ployz_core::baton::MachineIds>> {
        let origin = self.root_origin(name).await?;
        let batons = self.docker().ok()?.lifecycle().batons().await.ok()?;
        naming(&batons, &[origin]).map(|kept| kept.record.clone())
    }

    async fn mirror_seen(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: MachineId,
    ) -> Option<VolumeMirror> {
        Some(match self.ask_mirror(&to, name, slot, None, None).await {
            Answer::Silent(why) => silent(&to, slot, why),
            Answer::Seen(MirrorSeen::Gone) => return None,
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
                pulling,
                failure,
                silent: None,
                size_bytes,
            },
        })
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

    async fn ask_mirror(
        &self,
        to: &MachineId,
        name: &DockerVolumeName,
        slot: SlotId,
        upto: Option<ployz_core::SnapshotName>,
        stamp: Option<StampedBaton>,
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
                    stamp,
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

    async fn baton_stamp(&self, name: &DockerVolumeName, slot: SlotId) -> Option<StampedBaton> {
        let record = self.record();
        let key = self.held_sealing_key(record.phase())?;
        let origin = self.root_origin(name).await?;
        let batons = self.docker().ok()?.lifecycle().batons().await.ok()?;
        let KeptBaton {
            birth,
            record: kept,
        } = naming(&batons, &[origin])?;
        let (number, skipped, passed) = match kept {
            Record::Held(held) => (held.number, held.skipped.clone(), None),
            Record::Passing(passing) => (passing.held.number, passing.held.skipped.clone(), None),
            Record::Passed(passed) => (
                passed.number,
                passed.skipped.clone(),
                Some(passed.successor.map_or(To::Nobody, To::Machine)),
            ),
        };
        key.stamp(MirrorBaton {
            home: record.id(),
            volume: name.clone(),
            slot,
            birth: birth.clone(),
            number,
            skipped,
            passed,
        })
    }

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
        pulling: None,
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

    #[test]
    fn a_mirror_on_a_server_this_line_went_past_isnt_listed_as_its_own() {
        let skipped = MachineId::parse("b".repeat(32)).unwrap();
        let keeper = MachineId::parse("c".repeat(32)).unwrap();
        let held = Record::Held(ployz_core::baton::Held::<ployz_core::baton::MachineIds> {
            number: ployz_core::baton::Number(9),
            branch: Some(ployz_core::authority::StepDigest::of("anyway")),
            owner: ployz_core::DeploymentLogId::parse("r9").unwrap(),
            volumes: Vec::new(),
            started: Vec::new(),
            skipped: vec![ployz_core::baton::Skipped {
                machine: skipped,
                number: ployz_core::baton::Number(8),
            }],
            fault: None,
            served: true,
            service: None,
            moved: false,
        });
        let holds = vec![(SlotId::new(1), skipped), (SlotId::new(2), keeper)];
        assert_eq!(
            of_this_line(holds.clone(), Some(&held)),
            vec![(SlotId::new(2), keeper)]
        );
        assert_eq!(of_this_line(holds.clone(), None), holds);
    }
}
