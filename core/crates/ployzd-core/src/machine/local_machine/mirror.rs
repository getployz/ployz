use std::{net::IpAddr, time::Duration};

use ployz_core::{
    DockerVolumeName, MachineId, ManagementAddress, MirrorVolumeRequest, RpcError, SlotId,
    VOLUME_SEND_PORT,
    authority::{
        AuthorityRefusal, MirrorEnd, MirrorStopFacts, MirrorStopStep, Purpose, Signed, mirror_stop,
    },
    baton::{
        KeptBaton, MirrorAsk, MirrorBaton, MirrorCopying, Record, StampedBaton, To, VolumeMirror,
        VolumeMirrors, VolumeUsage,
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

impl crate::volume_send::Recipients for LocalMachine {
    type Error = Error;

    async fn admission(
        &self,
        peer: IpAddr,
    ) -> Result<Option<(MachineId, crate::volume_send::Removal)>, Self::Error> {
        let IpAddr::V6(address) = peer.to_canonical() else {
            return Ok(None);
        };
        let address = ManagementAddress(address);
        let Some(member) = self.record().mesh_member_at(&address) else {
            return Ok(None);
        };
        Ok(Some((
            member.id,
            Box::pin(crate::machine::RecordOwner::peer_disconnect(
                self.owner().watch(),
                move |r| r.mesh_member_at(&address).as_ref() != Some(&member),
            )),
        )))
    }

    fn made_stamp(&self, stamp: &StampedBaton) -> bool {
        self.held_sealing_key(self.record().phase())
            .is_some_and(|key| key.made_stamp(stamp))
    }
}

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

fn of_an_older_line(line: Option<&KeptBaton>, to: MachineId, stamp: Option<&MirrorBaton>) -> bool {
    let (Some(line), Some(stamp)) = (line, stamp) else {
        return false;
    };
    stamp.birth == line.birth
        && line.record.held().is_some_and(|held| {
            held.skipped
                .iter()
                .any(|past| past.machine == to && stamp.number <= past.number)
        })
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
        let clock = self.approval_clock(approval).await?;
        let facts = MirrorStopFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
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
    pub async fn mirror_volume(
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
                let home = self.machine_address(&home)?;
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
                    left: Vec::new(),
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
                let (mirrors, left) = self.mirrors(&name).await?;
                Ok(VolumeMirrors::Mirrors {
                    mirrors,
                    usage: None,
                    left,
                })
            }
            MirrorAsk::List => {
                let (mirrors, left) = self.mirrors(&name).await?;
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
                    left,
                })
            }
        }
    }

    /// Every 15 minutes until `shutdown`, a pull for each Mirror this Server holds points
    /// for, starting at once so a pull a restart cut short goes on.
    pub async fn mirror_pulls(self, shutdown: CancellationToken) {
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
        let landed = match self.ask_mirror(to, name, slot, None, None).await {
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
        let stamp = self.baton_stamp(name, slot, upto.guid).await;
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
                ..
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
            Some(_) => self.copying(name, to),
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

    async fn mirrors(
        &self,
        name: &DockerVolumeName,
    ) -> Result<(Vec<VolumeMirror>, Vec<(MachineId, SlotId)>), Error> {
        let holds: Vec<(SlotId, MachineId)> = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .filter_map(|hold| parse_tag(&hold.tag))
            .collect();
        let line = self.line_of(name).await;
        let key = self.held_sealing_key(self.record().phase());
        let asks = holds
            .into_iter()
            .map(|(slot, to)| self.mirror_seen(name, slot, to, line.as_ref(), key.as_ref()));
        let mut mirrors = Vec::new();
        let mut left = Vec::new();
        for seen in futures_util::future::join_all(asks).await {
            match seen {
                Some(Ok(mirror)) => mirrors.push(mirror),
                Some(Err(older)) => left.push(older),
                None => {}
            }
        }
        Ok((mirrors, left))
    }

    async fn line_of(&self, name: &DockerVolumeName) -> Option<KeptBaton> {
        let origin = self.root_origin(name).await?;
        let batons = self.docker().ok()?.lifecycle().batons().await.ok()?;
        naming(&batons, &[origin]).cloned()
    }

    async fn mirror_seen(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: MachineId,
        line: Option<&KeptBaton>,
        key: Option<&crate::sealing_key::SealingKey>,
    ) -> Option<Result<VolumeMirror, (MachineId, SlotId)>> {
        let answer = self.ask_mirror(&to, name, slot, None, None).await;
        let mut seen = listed(answer, to, slot, line, key)?;
        if let Ok(mirror) = &mut seen
            && mirror.pulling.is_some()
        {
            mirror.copying = self.copying(name, &to);
        }
        Some(seen)
    }

    fn copying(&self, name: &DockerVolumeName, to: &MachineId) -> Option<MirrorCopying> {
        let address = self.machine_address(to).ok()?;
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
        let address = match self.machine_address(to) {
            Ok(address) => address,
            Err(error) => return Answer::Silent(inline(&error)),
        };
        let asked = async {
            ask_client()?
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
        let id = *to;
        let disconnected =
            crate::machine::RecordOwner::peer_disconnect(self.owner().watch(), move |record| {
                record.member_at(&address).is_none_or(|peer| peer.id != id)
            });
        let result = tokio::select! {
            biased;
            _ = disconnected => return Answer::Silent(format!("lost the assignment for Server {id}")),
            result = asked => result,
        };
        match result {
            Ok(Ok(seen)) => Answer::Seen(seen),
            Ok(Err(refusal)) => Answer::Silent(refusal.message),
            Err(error) => Answer::Silent(inline(&error)),
        }
    }

    async fn baton_stamp(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        point: ployz_core::SnapshotGuid,
    ) -> Option<StampedBaton> {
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
            point,
            origin,
        })
    }

    fn machine_address(&self, id: &MachineId) -> Result<ManagementAddress, Error> {
        let record = self.record();
        record
            .assignments()
            .iter()
            .find(|machine| machine.id == *id)
            .map(ployz_core::Machine::management_address)
            .filter(|address| record.member_at(address).is_some())
            .ok_or_else(|| refused(format!("no active assignment for Server {id}")))
    }
}

/// The one client every Mirror ask goes through, so asks reuse its connections.
fn ask_client() -> reqwest::Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = ployz_core::http_client_builder()
        .connect_timeout(ASK_CONNECT)
        .timeout(ASK_TIMEOUT)
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn listed(
    answer: Answer,
    to: MachineId,
    slot: SlotId,
    line: Option<&KeptBaton>,
    key: Option<&crate::sealing_key::SealingKey>,
) -> Option<Result<VolumeMirror, (MachineId, SlotId)>> {
    match answer {
        Answer::Silent(why) => Some(Ok(silent(&to, slot, why))),
        Answer::Seen(MirrorSeen::Gone) => None,
        Answer::Seen(MirrorSeen::Here {
            newest,
            pulling,
            failure,
            size_bytes,
            stamp,
        }) => {
            let stamp = stamp
                .as_deref()
                .filter(|stamp| key.is_some_and(|key| key.made_stamp(stamp)))
                .map(|stamp| &stamp.baton);
            if of_an_older_line(line, to, stamp) {
                return Some(Err((to, slot)));
            }
            Some(Ok(VolumeMirror {
                to,
                slot,
                newest,
                copying: None,
                pulling,
                failure,
                silent: None,
                size_bytes,
            }))
        }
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
    use ployz_core::authority::Timestamp;

    use super::*;
    #[tokio::test]
    async fn forgotten_receiver_loses_its_address_even_in_a_frozen_view() {
        use crate::{
            machine::{
                LocalMachineStore, RecordOwner,
                test_support::{ApprovingCluster, founder},
            },
            owners::{MachineView, ViewedMachines},
            volume_send::Recipients,
        };
        use ployz_core::{ForgetRequest, Forgotten};

        let dir = tempfile::tempdir().unwrap();
        let mut store = founder(dir.path(), "a");
        let remote = LocalMachineStore::open(dir.path().join("b")).unwrap();
        let mut cluster = ApprovingCluster::new(1);
        cluster.admitting = store.record().machine().unwrap().clone();
        store.approve_device(cluster.device()).unwrap();
        let local = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        cluster.sealing_key = local.held_sealing_key(local.record().phase()).unwrap();
        let approval = Signed::sign(&cluster.approval(remote.record()), &cluster.signer).unwrap();
        local.publish_member(&approval).await.unwrap();
        let view = ViewedMachines::new(local.record().assignments().to_vec(), Vec::new());
        let local = local.with_machine_view(Some(MachineView::fixed(view)));
        let peer = cluster.assigned(remote.record());
        let id = peer.id;
        let address = peer.management_address();
        assert_eq!(local.machine_at(&address), Some(id));
        assert_eq!(local.machine_address(&id).unwrap(), address);
        let (admitted, mut removed) = local
            .admission(IpAddr::V6(address.0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(admitted, id);
        let forget = |machine_id| {
            local.forget(ForgetRequest {
                machine_id,
                approval: None,
            })
        };
        assert_eq!(
            forget(MachineId::random()).await.unwrap(),
            Forgotten::Forgotten
        );
        assert_eq!(local.machine_address(&id).unwrap(), address);
        assert!(futures_util::poll!(&mut removed).is_pending());
        assert_eq!(forget(id).await.unwrap(), Forgotten::Forgotten);
        assert!(local.record().removes_member(id, None));
        assert!(
            local
                .record()
                .removes_member(MachineId::random(), Some(peer.public_key))
        );
        assert!(
            local
                .admission(IpAddr::V6(address.0))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(local.machine_at(&address), None);
        assert!(local.machine_address(&id).is_err());
        local.owner().close().await.unwrap();
        assert_eq!(removed.await, std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_hold_tag_names_its_slot_and_server_and_reads_back() {
        let to = MachineId::parse("0123456789abcdef0123456789abcdef").unwrap();
        let slot = SlotId::new(42);
        assert_eq!(parse_tag(&tag(slot, &to)), Some((slot, to)));
        assert_eq!(parse_tag("ployz-backup:42:x"), None);
    }

    fn birth(nonce: u8) -> ployz_core::baton::ServiceBirth {
        ployz_core::baton::ServiceBirth {
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            made_at: Timestamp::from_millis(1).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([nonce; 16]),
        }
    }

    fn stamped(nonce: u8, number: u64) -> MirrorBaton {
        MirrorBaton {
            home: MachineId::parse("b".repeat(32)).unwrap(),
            volume: DockerVolumeName::parse("app_vol-data").unwrap(),
            slot: SlotId::new(1),
            birth: birth(nonce),
            number: ployz_core::baton::Number(number),
            skipped: Vec::new(),
            passed: None,
            point: ployz_core::SnapshotGuid::new(1),
            origin: ployz_core::VolumeOrigin::parse(&"c".repeat(64)).unwrap(),
        }
    }

    #[test]
    fn only_a_slot_holding_data_from_before_a_start_past_its_server_is_left_out() {
        let skipped = MachineId::parse("b".repeat(32)).unwrap();
        let keeper = MachineId::parse("c".repeat(32)).unwrap();
        let line = KeptBaton {
            birth: birth(4),
            record: Record::Held(ployz_core::baton::Held::<ployz_core::baton::MachineIds> {
                never_started: false,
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
            }),
        };
        assert!(of_an_older_line(Some(&line), skipped, Some(&stamped(4, 8))));
        assert!(of_an_older_line(Some(&line), skipped, Some(&stamped(4, 7))));
        assert!(!of_an_older_line(
            Some(&line),
            skipped,
            Some(&stamped(4, 9))
        ));
        assert!(!of_an_older_line(
            Some(&line),
            skipped,
            Some(&stamped(5, 1))
        ));
        assert!(!of_an_older_line(Some(&line), skipped, None));
        assert!(!of_an_older_line(Some(&line), keeper, Some(&stamped(4, 8))));
        assert!(!of_an_older_line(None, skipped, Some(&stamped(4, 8))));
    }

    fn here(stamp: Option<ployz_core::baton::StampedBaton>) -> Answer {
        Answer::Seen(MirrorSeen::Here {
            newest: None,
            pulling: None,
            failure: None,
            size_bytes: None,
            stamp: stamp.map(Box::new),
        })
    }

    #[test]
    fn a_slot_its_server_says_is_gone_or_holds_an_older_line_isnt_listed_as_a_mirror() {
        let skipped = MachineId::parse("b".repeat(32)).unwrap();
        let slot = SlotId::new(1);
        let key = crate::sealing_key::SealingKey::generate();
        let line = KeptBaton {
            birth: birth(4),
            record: Record::Held(ployz_core::baton::Held::<ployz_core::baton::MachineIds> {
                never_started: false,
                number: ployz_core::baton::Number(9),
                branch: None,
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
            }),
        };
        let listing = |answer| listed(answer, skipped, slot, Some(&line), Some(&key));
        assert!(listing(Answer::Seen(MirrorSeen::Gone)).is_none());
        assert!(matches!(
            listing(Answer::Silent("down".to_owned())),
            Some(Ok(VolumeMirror {
                silent: Some(_),
                ..
            }))
        ));
        assert_eq!(
            listing(here(key.stamp(stamped(4, 8)))),
            Some(Err((skipped, slot)))
        );
        let forged = crate::sealing_key::SealingKey::generate().stamp(stamped(4, 8));
        assert!(matches!(listing(here(forged)), Some(Ok(_))));
        assert!(matches!(
            listing(here(key.stamp(stamped(4, 9)))),
            Some(Ok(_))
        ));
        assert!(matches!(listing(here(None)), Some(Ok(_))));
    }

    #[tokio::test]
    async fn an_operator_scoped_stop_takes_only_a_trusted_device_signature() {
        use ployz_core::{
            Namespace, OperationId,
            authority::{MirrorStopTerms, Signer, SignerKey},
        };
        let fixture = crate::machine::local_machine::rule_grant::tests::fixture().await;
        let operator = fixture.machine.clone().at_operator_scope();
        let docker = DockerVolumeName::parse("app_vol-data").unwrap();
        let slot = SlotId::new(1);
        let end = MirrorEnd::Stop {
            volume: &docker,
            slot,
        };
        let issued_at = Timestamp::now();
        let terms = MirrorStopTerms {
            cluster: fixture.cluster,
            namespace: Namespace::parse("app").unwrap(),
            volume_machine: MachineId::parse("a".repeat(32)).unwrap(),
            volume: docker.clone(),
            mirror_machine: fixture.machine.record().id(),
            slot,
            operation: OperationId::random(),
            issued_at,
            expires_at: issued_at.plus(600_000),
        };
        let signed = |signer: &Signer| {
            let (body, bundle) =
                MirrorStopStep::drafted(&terms, SignerKey::Device(signer.public().into())).unwrap();
            Signed::proposed(&body, Signed::sign(&bundle, signer).unwrap()).unwrap()
        };

        assert!(matches!(
            operator.admit_mirror_stop(None, end).await,
            Err(Error::MirrorStopRefused(AuthorityRefusal::Unsigned { .. }))
        ));
        assert!(matches!(
            operator
                .admit_mirror_stop(Some(&signed(&Signer::from_seed(&[9; 32]))), end)
                .await,
            Err(Error::MirrorStopRefused(_))
        ));
        operator
            .admit_mirror_stop(Some(&signed(&fixture.signer)), end)
            .await
            .unwrap();
        fixture.machine.admit_mirror_stop(None, end).await.unwrap();
    }
}
