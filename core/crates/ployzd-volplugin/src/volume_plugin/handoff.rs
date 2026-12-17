//! The handoff that lets a pulled copy become a Volume's writer.
//!
//! A Move cuts the writer on one Server, which parks its root in the slot at the final
//! point, and the other Server pulls that point. Before the second Server promotes the
//! pulled point it asks the first, on the send port, to hand it over. The first answers
//! yes only while it holds no root, its slot's newest is that very point, and its own
//! marks say it cut or parked that point itself. It records the handoff to the Machine its
//! mesh admission named before it answers, and from then on refuses to promote the point
//! itself or to hand it to any other Machine. Both checks run under each Server's plugin
//! mutation lock, so a backward Release that resumes the cut copy and a forward promote
//! elsewhere order on one lock: whichever runs second is refused.
//!
//! Nothing here reads silence, a Cloud lane, an epoch or the lack of a pulled mark as the
//! first Server's consent. A slot promotes on its own only when its marks bind the point
//! to a cut or a departure made here, and never once it handed that point away.
//!
//! The first Server may record the handoff and lose its answer. So only its refusal fails
//! the promote. Silence, a cut or foreign answer, or a failure before it decided leaves
//! the slot a Mirror with an `unavailable` error, and the same ask from the same Server
//! gets the same yes.

use std::{fmt, time::Duration};

use axum::{Json, extract::State};
use ployz_core::{
    CopyRefusal, DockerVolumeName as WireName, MachineId, ManagementAddress, RpcError, Snapshot,
    SnapshotGuid,
};

use super::{
    VolumeStorage,
    copy::{Scope, refuse},
    marks::{Mark, Write},
};
use crate::{
    dataset_layout::DatasetLayout,
    volume_copy::HandoffRequest,
    volume_send::protocol::{self, HandoffReply},
};

/// How long a promote waits for the Server it pulled from, holding this Server's plugin
/// lock. Two Servers asking each other at once both give up after it.
const ASK_TIMEOUT: Duration = Duration::from_secs(6);
const ASK_CONNECT: Duration = Duration::from_secs(3);

/// `ployz:handed` on a slot's `fs`: `<guid>:<Machine ID>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Handed {
    pub(super) at: SnapshotGuid,
    pub(super) to: MachineId,
}

impl fmt::Display for Handed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.at, self.to)
    }
}

impl Handed {
    fn parse(value: &str) -> Option<Self> {
        let (at, to) = value.split_once(':')?;
        Some(Self {
            at: SnapshotGuid::try_from(at.to_owned()).ok()?,
            to: MachineId::parse(to).ok()?,
        })
    }
}

/// Why a handoff, or the promote that needs one, was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum HandoffRefusal {
    /// This Server writes the Volume.
    Writer,
    /// A pull is still receiving into the slot.
    Busy,
    /// A backup restore or a Mirror owns the slot.
    Foreign,
    /// No copy of the Volume here.
    NoCopy,
    /// The slot's newest point is another one.
    Moved,
    /// No cut or departure here made the slot's newest point.
    NotOwn,
    /// The point was handed to this Machine.
    HandedTo(MachineId),
    /// A mark holds bytes this release does not read.
    Unreadable(Mark),
    /// No Server is known to have made the pulled point.
    NoSource,
}

/// What the Server holding the cut copy knows under its plugin lock.
pub(super) struct HandoffFacts {
    pub(super) root: bool,
    pub(super) receiving: bool,
    pub(super) foreign: bool,
    pub(super) newest: Option<SnapshotGuid>,
    pub(super) own: bool,
    pub(super) handed: Option<Handed>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum HandoffAnswer {
    /// Record this handoff, then answer yes.
    Record(Handed),
    /// The same handoff is already recorded: answer yes again.
    Granted,
    Refuse(HandoffRefusal),
}

/// The answer to `to`'s ask for the point `at`.
pub(super) fn handoff(facts: &HandoffFacts, at: SnapshotGuid, to: &MachineId) -> HandoffAnswer {
    let refuse = HandoffAnswer::Refuse;
    if facts.foreign {
        return refuse(HandoffRefusal::Foreign);
    }
    if facts.root {
        return refuse(HandoffRefusal::Writer);
    }
    if facts.receiving {
        return refuse(HandoffRefusal::Busy);
    }
    let Some(newest) = facts.newest else {
        return refuse(HandoffRefusal::NoCopy);
    };
    if newest != at {
        return refuse(HandoffRefusal::Moved);
    }
    if !facts.own {
        return refuse(HandoffRefusal::NotOwn);
    }
    match &facts.handed {
        Some(handed) if handed.at == at && handed.to == *to => HandoffAnswer::Granted,
        Some(handed) if handed.at == at => refuse(HandoffRefusal::HandedTo(handed.to)),
        _ => HandoffAnswer::Record(Handed { at, to: *to }),
    }
}

/// How a slot at `at` may become the writer here.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum PromoteGate {
    /// A cut or a departure here made the point, and it was never handed away.
    Own,
    /// Ask the Server the point was pulled from to hand it over.
    Ask(ManagementAddress),
    Refuse(HandoffRefusal),
}

pub(super) fn promote_gate(
    at: SnapshotGuid,
    own: bool,
    handed: Option<&Handed>,
    pulled_from: Option<ManagementAddress>,
) -> PromoteGate {
    if let Some(handed) = handed.filter(|handed| handed.at == at) {
        return PromoteGate::Refuse(HandoffRefusal::HandedTo(handed.to));
    }
    if own {
        return PromoteGate::Own;
    }
    match pulled_from {
        Some(from) => PromoteGate::Ask(from),
        None => PromoteGate::Refuse(HandoffRefusal::NoSource),
    }
}

impl HandoffRefusal {
    fn message(&self, name: &impl fmt::Display, at: SnapshotGuid) -> String {
        match self {
            Self::Writer => format!("Volume {name} is the writer on this Server"),
            Self::Busy => format!("Volume {name} is still receiving into its slot"),
            Self::Foreign => {
                format!("Volume {name}'s slot belongs to a backup restore or a Mirror here")
            }
            Self::NoCopy => format!("Volume {name} has no copy on this Server"),
            Self::Moved => format!("Volume {name} is not at snapshot {at} on this Server"),
            Self::NotOwn => format!(
                "Volume {name}'s snapshot {at} was not cut or parked on this Server, so it is not this Server's to hand over"
            ),
            Self::HandedTo(to) => format!(
                "Volume {name}'s snapshot {at} was handed to Server {to}, so only that Server can make it the writer; this copy is kept as it is"
            ),
            Self::Unreadable(mark) => {
                format!("Volume {name} carries a {mark} this Ployz can't read, so it was kept")
            }
            Self::NoSource => format!(
                "no Server is known to have made Volume {name}'s snapshot {at}, so this copy stays a Mirror"
            ),
        }
    }

    fn reason(&self) -> CopyRefusal {
        match self {
            Self::Busy => CopyRefusal::Busy,
            Self::Moved => CopyRefusal::Behind,
            Self::Foreign
            | Self::Writer
            | Self::NoCopy
            | Self::NotOwn
            | Self::HandedTo(_)
            | Self::Unreadable(_)
            | Self::NoSource => CopyRefusal::NoTransition,
        }
    }
}

pub(super) async fn route(
    State(storage): State<VolumeStorage>,
    Json(request): Json<HandoffRequest>,
) -> Json<Result<SnapshotGuid, RpcError>> {
    Json(storage.copy_handoff(&request).await)
}

/// Whether this Server's own cut or departure made `newest`, the slot's newest point.
/// Each counts only when its mark names that point's guid: `ployz:cut`, `ployz:frozen` or
/// `ployz:departed`.
/// A cut's plain `on`, set before its snapshot exists, names no point. A point a pull
/// received, or one still being proved after a receive, is never this Server's own,
/// whatever other mark the slot holds.
async fn own_at(
    storage: &VolumeStorage,
    (parent, fs): (&str, &str),
    newest: &Snapshot,
) -> Result<bool, RpcError> {
    let guid = newest.guid.to_string();
    if storage.marks(fs).pulled_local().await?.as_deref() == Some(guid.as_str())
        || storage.marks(parent).is_set(Mark::Pull).await?
    {
        return Ok(false);
    }
    for mark in [Mark::Cut, Mark::Frozen, Mark::Departed] {
        if storage.marks(fs).local(mark).await?.as_deref() == Some(guid.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn handed_on(
    storage: &VolumeStorage,
    fs: &str,
) -> Result<Result<Option<Handed>, HandoffRefusal>, RpcError> {
    Ok(match storage.marks(fs).local(Mark::Handed).await? {
        None => Ok(None),
        Some(value) => Handed::parse(&value)
            .map(Some)
            .ok_or(HandoffRefusal::Unreadable(Mark::Handed)),
    })
}

impl VolumeStorage {
    /// Hands the slot's point `at` to `to`, recording it before the answer.
    async fn copy_handoff(&self, request: &HandoffRequest) -> Result<SnapshotGuid, RpcError> {
        let refused = |refusal: HandoffRefusal| {
            refuse(
                refusal.reason(),
                None,
                refusal.message(&request.name, request.at),
            )
        };
        let Some(scope) = self.scope(&request.name).await? else {
            return Err(refused(HandoffRefusal::NoCopy));
        };
        let parent = DatasetLayout::of(&scope.pool).slot_parent(&scope.name);
        let foreign = scope.not_restoring().is_err()
            || (scope.slot().is_some()
                && self.marks(&parent).local(Mark::MirrorHome).await?.is_some());
        let root = scope.root()?.is_some();
        let fs = scope.fs().map(|fs| fs.name.clone());
        let newest = match &fs {
            Some(fs) => self.newest_snapshot(fs).await?,
            None => None,
        };
        let (own, handed) = match (&fs, &newest) {
            (Some(fs), Some(newest)) if !foreign && !root => (
                own_at(self, (&parent, fs), newest).await?,
                handed_on(self, fs).await?.map_err(refused)?,
            ),
            _ => (false, None),
        };
        let facts = HandoffFacts {
            root,
            receiving: self.receives.status(&scope.name).busy(),
            foreign,
            newest: newest.as_ref().map(|newest| newest.guid),
            own,
            handed,
        };
        match handoff(&facts, request.at, &request.to) {
            HandoffAnswer::Granted => Ok(request.at),
            HandoffAnswer::Record(handed) => {
                let fs = fs.expect("a recorded handoff names the slot's point");
                self.marks(&fs)
                    .apply(&[Write::Set(Mark::Handed, handed.to_string())])
                    .await?;
                tracing::info!(volume = %scope.name, at = %request.at, to = %request.to, "handed a cut Volume to the Server that pulled it");
                Ok(request.at)
            }
            HandoffAnswer::Refuse(refusal) => Err(refused(refusal)),
        }
    }

    /// Refuses the promote of the slot `fs` at `newest` unless this Server made that point
    /// and never handed it away, or the Server it was pulled from hands it over now.
    pub(super) async fn admit_promote_slot(
        &self,
        scope: &Scope,
        wire: &WireName,
        (parent, fs): (&str, &str),
        newest: &Snapshot,
    ) -> Result<(), RpcError> {
        let name = &scope.name;
        let at = newest.guid;
        let own = own_at(self, (parent, fs), newest).await?;
        let gate = match handed_on(self, fs).await? {
            Ok(handed) => {
                let from = match self.marks(fs).local(Mark::PulledFrom).await? {
                    None => Ok(None),
                    Some(from) => from
                        .parse()
                        .map(|address| Some(ManagementAddress(address)))
                        .map_err(|_| HandoffRefusal::Unreadable(Mark::PulledFrom)),
                };
                match from {
                    Ok(from) => promote_gate(at, own, handed.as_ref(), from),
                    Err(refusal) => PromoteGate::Refuse(refusal),
                }
            }
            Err(refusal) => PromoteGate::Refuse(refusal),
        };
        let from = match gate {
            PromoteGate::Own => return Ok(()),
            PromoteGate::Ask(from) => from,
            PromoteGate::Refuse(refusal) => {
                return Err(self
                    .refuse_found(scope, refusal.reason(), refusal.message(name, at))
                    .await);
            }
        };
        let ask = protocol::Handoff {
            name: wire.clone(),
            at,
        };
        let reply = tokio::select! {
            biased;
            _ = (self.disconnected)(from) => HandoffReply::Unknown,
            reply = self.ask_handoff(from, &ask) => reply,
        };
        match reply {
            // The answer binds only the point it named, so the slot must still hold it.
            HandoffReply::Handed if self.newest_snapshot(fs).await?.map(|now| now.guid) == Some(at) => Ok(()),
            HandoffReply::Handed => Err(self
                .refuse_found(
                    scope,
                    CopyRefusal::Behind,
                    format!("Volume {name} moved past snapshot {at} while its handoff was asked"),
                )
                .await),
            HandoffReply::Refused(reason) => Err(self
                .refuse_found(
                    scope,
                    reason,
                    format!(
                        "Volume {name} stays a Mirror here: the Server it was pulled from refused to hand over snapshot {at}"
                    ),
                )
                .await),
            // That Server may have handed the point here and lost its answer, so this is no
            // refusal: the same ask may be sent again, and nothing else can take the point.
            HandoffReply::Unknown => Err(RpcError::unavailable(format!(
                "Volume {name} stays a Mirror here until the Server it was pulled from answers the handoff of snapshot {at}; ask again"
            ))),
        }
    }

    /// Asks `from` on its send port to hand over `ask.at`.
    async fn ask_handoff(&self, from: ManagementAddress, ask: &protocol::Handoff) -> HandoffReply {
        let url = protocol::handoff_url(from, self.send_port);
        let Ok(client) = ployz_core::http_client_builder()
            .connect_timeout(ASK_CONNECT)
            .timeout(ASK_TIMEOUT)
            .build()
        else {
            return HandoffReply::Unknown;
        };
        let Ok(mut response) = client.post(&url).json(ask).send().await else {
            return HandoffReply::Unknown;
        };
        let status = response.status().as_u16();
        let mut body = Vec::new();
        let complete = loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= protocol::HANDOFF_ANSWER_LIMIT => {
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => break true,
                Ok(Some(_)) | Err(_) => break false,
            }
        };
        protocol::handoff_reply(ask, status, complete.then_some(&body[..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(seed: char) -> MachineId {
        MachineId::parse(seed.to_string().repeat(32)).unwrap()
    }

    fn cut(at: u64) -> HandoffFacts {
        HandoffFacts {
            root: false,
            receiving: false,
            foreign: false,
            newest: Some(SnapshotGuid::new(at)),
            own: true,
            handed: None,
        }
    }

    #[test]
    fn only_the_cut_point_is_handed_and_only_to_one_server() {
        let (b, c) = (machine('b'), machine('c'));
        let at = SnapshotGuid::new(13);
        let record = HandoffAnswer::Record(Handed { at, to: b });
        assert_eq!(handoff(&cut(13), at, &b), record);
        let handed = HandoffFacts {
            handed: Some(Handed { at, to: b }),
            ..cut(13)
        };
        assert_eq!(handoff(&handed, at, &b), HandoffAnswer::Granted);
        assert_eq!(
            handoff(&handed, at, &c),
            HandoffAnswer::Refuse(HandoffRefusal::HandedTo(b))
        );
        let stale = HandoffFacts {
            handed: Some(Handed {
                at: SnapshotGuid::new(9),
                to: c,
            }),
            ..cut(13)
        };
        assert_eq!(handoff(&stale, at, &b), record);
        for (facts, refusal) in [
            (
                HandoffFacts {
                    root: true,
                    ..cut(13)
                },
                HandoffRefusal::Writer,
            ),
            (
                HandoffFacts {
                    receiving: true,
                    ..cut(13)
                },
                HandoffRefusal::Busy,
            ),
            (
                HandoffFacts {
                    foreign: true,
                    ..cut(13)
                },
                HandoffRefusal::Foreign,
            ),
            (
                HandoffFacts {
                    newest: None,
                    ..cut(13)
                },
                HandoffRefusal::NoCopy,
            ),
            (cut(14), HandoffRefusal::Moved),
            (
                HandoffFacts {
                    own: false,
                    ..cut(13)
                },
                HandoffRefusal::NotOwn,
            ),
        ] {
            assert_eq!(handoff(&facts, at, &b), HandoffAnswer::Refuse(refusal));
        }
    }

    #[test]
    fn a_slot_promotes_on_its_own_only_at_its_own_point_never_handed() {
        let (b, at) = (machine('b'), SnapshotGuid::new(13));
        let from = ManagementAddress("fd00::7".parse().unwrap());
        let handed = Handed { at, to: b };
        let old = Handed {
            at: SnapshotGuid::new(9),
            to: b,
        };
        assert_eq!(promote_gate(at, true, None, None), PromoteGate::Own);
        assert_eq!(
            promote_gate(at, true, Some(&old), Some(from)),
            PromoteGate::Own
        );
        assert_eq!(
            promote_gate(at, true, Some(&handed), Some(from)),
            PromoteGate::Refuse(HandoffRefusal::HandedTo(b))
        );
        assert_eq!(
            promote_gate(at, false, None, Some(from)),
            PromoteGate::Ask(from)
        );
        assert_eq!(
            promote_gate(at, false, None, None),
            PromoteGate::Refuse(HandoffRefusal::NoSource)
        );
    }

    #[test]
    fn the_handed_mark_keeps_its_bytes() {
        let handed = Handed {
            at: SnapshotGuid::new(13),
            to: machine('b'),
        };
        assert_eq!(handed.to_string(), format!("13:{}", "b".repeat(32)));
        assert_eq!(Handed::parse(&handed.to_string()), Some(handed));
        assert_eq!(Handed::parse("on"), None);
        assert_eq!(Handed::parse("13:"), None);
        assert_eq!(Mark::Handed.name(), "ployz:handed");
        assert_eq!(Mark::PulledFrom.name(), "ployz:pulled-from");
    }
}
