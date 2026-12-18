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
    CopyRefusal, DockerVolumeName as WireName, ManagementAddress, RpcError, Snapshot, SnapshotGuid,
};
use ployz_decide::volume_handoff::{
    Handed, HandoffAnswer, HandoffFacts, HandoffRefusal, PromoteGate, handoff, promote_gate,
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

/// Why a handoff, or the promote that needs one, was refused here.
enum Refused {
    Decided(HandoffRefusal),
    /// A mark holds bytes this release does not read.
    Unreadable(Mark),
}

impl From<HandoffRefusal> for Refused {
    fn from(refusal: HandoffRefusal) -> Self {
        Self::Decided(refusal)
    }
}

impl Refused {
    fn message(&self, name: &impl fmt::Display, at: SnapshotGuid) -> String {
        let refusal = match self {
            Self::Decided(refusal) => refusal,
            Self::Unreadable(mark) => {
                return format!(
                    "Volume {name} carries a {mark} this Ployz can't read, so it was kept"
                );
            }
        };
        match refusal {
            HandoffRefusal::Writer => format!("Volume {name} is the writer on this Server"),
            HandoffRefusal::Busy => format!("Volume {name} is still receiving into its slot"),
            HandoffRefusal::Foreign => {
                format!("Volume {name}'s slot belongs to a backup restore or a Mirror here")
            }
            HandoffRefusal::NoCopy => format!("Volume {name} has no copy on this Server"),
            HandoffRefusal::Moved => {
                format!("Volume {name} is not at snapshot {at} on this Server")
            }
            HandoffRefusal::NotOwn => format!(
                "Volume {name}'s snapshot {at} was not cut or parked on this Server, so it is not this Server's to hand over"
            ),
            HandoffRefusal::HandedTo(to) => format!(
                "Volume {name}'s snapshot {at} was handed to Server {to}, so only that Server can make it the writer; this copy is kept as it is"
            ),
            HandoffRefusal::NoSource => format!(
                "no Server is known to have made Volume {name}'s snapshot {at}, so this copy stays a Mirror"
            ),
        }
    }

    fn reason(&self) -> CopyRefusal {
        match self {
            Self::Decided(HandoffRefusal::Busy) => CopyRefusal::Busy,
            Self::Decided(HandoffRefusal::Moved) => CopyRefusal::Behind,
            Self::Decided(
                HandoffRefusal::Foreign
                | HandoffRefusal::Writer
                | HandoffRefusal::NoCopy
                | HandoffRefusal::NotOwn
                | HandoffRefusal::HandedTo(_)
                | HandoffRefusal::NoSource,
            )
            | Self::Unreadable(_) => CopyRefusal::NoTransition,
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
) -> Result<Result<Option<Handed>, Refused>, RpcError> {
    Ok(match storage.marks(fs).local(Mark::Handed).await? {
        None => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| Refused::Unreadable(Mark::Handed)),
    })
}

impl VolumeStorage {
    /// Hands the slot's point `at` to `to`, recording it before the answer.
    async fn copy_handoff(&self, request: &HandoffRequest) -> Result<SnapshotGuid, RpcError> {
        let refused = |refusal: Refused| {
            refuse(
                refusal.reason(),
                None,
                refusal.message(&request.name, request.at),
            )
        };
        let Some(scope) = self.scope(&request.name).await? else {
            return Err(refused(HandoffRefusal::NoCopy.into()));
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
        match handoff(&facts, request.at, request.to) {
            HandoffAnswer::Granted => Ok(request.at),
            HandoffAnswer::Record(handed) => {
                let fs = fs.expect("a recorded handoff names the slot's point");
                self.marks(&fs)
                    .apply(&[Write::Set(Mark::Handed, handed.to_string())])
                    .await?;
                tracing::info!(volume = %scope.name, at = %request.at, to = %request.to, "handed a cut Volume to the Server that pulled it");
                Ok(request.at)
            }
            HandoffAnswer::Refuse(refusal) => Err(refused(refusal.into())),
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
        let pulled_from = self.marks(fs).local(Mark::PulledFrom).await?;
        let from = handed_on(self, fs).await?.and_then(|handed| {
            let from = pulled_from
                .map(|from| {
                    from.parse()
                        .map(ManagementAddress)
                        .map_err(|_| Refused::Unreadable(Mark::PulledFrom))
                })
                .transpose()?;
            match promote_gate(at, own, handed.as_ref(), from) {
                PromoteGate::Own => Ok(None),
                PromoteGate::Ask { from } => Ok(Some(from)),
                PromoteGate::Refuse(refusal) => Err(Refused::Decided(refusal)),
            }
        });
        let from = match from {
            Ok(None) => return Ok(()),
            Ok(Some(from)) => from,
            Err(refused) => {
                return Err(self
                    .refuse_found(scope, refused.reason(), refused.message(name, at))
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
