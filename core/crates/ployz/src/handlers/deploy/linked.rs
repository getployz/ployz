//! A Deploy this CLI can't sign waits on a person's passkey. Cloud answers it with a
//! proposal and the link where someone approves it; with a person there, or under
//! `--approve link` in any output mode, the deploy follows that proposal until it becomes its
//! Deployment, is denied, or [`WAIT`] runs out. The proposal outlives the wait, and
//! `ployz approval wait` follows it again. Cloud holds any other call an agent makes that
//! needs a person the same way, and `ployz approval wait` waits for its decision.

use std::time::Duration;

use ployz_core::{Hint, RpcErrorCode};
use ployz_store::{DeploymentId, DeploymentQuery, DeploymentSummary, Trusted};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::super::store::{Backend, Store};
use super::{Error, FOLLOW_POLL};
use crate::cloud::account::{self, Credential, StoreCallError, StoreClient};
use crate::coded::Coded;

/// How long a deploy waits for someone to approve it.
const WAIT: Duration = Duration::from_secs(10 * 60);

/// Whether a deploy Cloud answered with a link waits for the approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Approval {
    Waits,
    AtOnce,
}

impl Approval {
    /// `watched`: a person follows this run's output as it goes.
    pub(super) const fn of(link: bool, no_wait: bool, watched: bool) -> Self {
        if !no_wait && (link || watched) {
            Self::Waits
        } else {
            Self::AtOnce
        }
    }
}

/// Cloud's answer to a Deploy that waits on a person.
#[derive(Debug, Deserialize)]
struct Linked {
    proposal_id: String,
    url: String,
    /// The command that follows this link again, once this command knows its own line.
    #[serde(skip)]
    wait: Option<String>,
}

impl Linked {
    fn of(error: &StoreCallError) -> Option<Self> {
        let StoreCallError::Refused(refused) = error else {
            return None;
        };
        (refused.code == RpcErrorCode::Conflict)
            .then(|| serde_json::from_value(refused.details.clone()).ok())
            .flatten()
    }

    /// This link, naming `store`'s command line that follows it again.
    fn followed_by(mut self, store: &Store) -> Self {
        self.wait = Some(store.then(&["approval", "wait", &self.proposal_id]).line());
        self
    }

    /// `error` for a deploy still waiting at this link, naming the command that follows it.
    fn not_yet(&self, error: Error) -> StoreCallError {
        let error = error
            .with_detail("proposal_id", self.proposal_id.clone().into())
            .with_detail("url", self.url.clone().into())
            .hint(self.wait.clone().map(Hint::Next));
        StoreCallError::Stopped(error)
    }

    /// What the command answers once the wait ends with `last`, and `lost` when Cloud
    /// stopped answering first.
    fn ended(
        &self,
        last: Stand,
        lost: Option<StoreCallError>,
    ) -> Result<DeploymentSummary, StoreCallError> {
        let left = self.left(&last);
        match (last, lost) {
            (Stand::Admitted(deployment), _) => Ok(*deployment),
            (Stand::Denied(reason), _) => Err(StoreCallError::Stopped(denied(reason))),
            // A person said yes: what's left is Cloud starting it, not anyone's approval.
            (Stand::Approved | Stand::Ran, None) => Err(self.not_yet(Error::conflict(left))),
            (_, None) => Err(self.not_yet(unapproved(left))),
            (_, Some(error)) => Err(self.not_yet(Error::from(error).context(left))),
        }
    }

    /// Where a deploy the wait left behind stands, and its link.
    fn left(&self, last: &Stand) -> String {
        match last {
            Stand::Approved | Stand::Ran => {
                format!("Approved at {}, but not started yet.", self.url)
            }
            Stand::Waiting | Stand::Denied(_) | Stand::Admitted(_) => format!(
                "Nothing deployed yet. It waits for approval at {}.",
                self.url
            ),
        }
    }

    fn event(&self, out: &crate::ui::Follow, state: &str, fields: serde_json::Value) {
        let mut event = json!({ "state": state, "id": self.proposal_id });
        if let (Some(event), serde_json::Value::Object(fields)) = (event.as_object_mut(), fields) {
            event.extend(fields);
        }
        out.event("approval", event);
    }
}

/// Where a proposal stands, as the last look Cloud answered read it.
#[derive(Debug)]
enum Stand {
    Waiting,
    /// Approved, and the Store hasn't admitted its Deployment yet.
    Approved,
    Denied(Option<String>),
    Admitted(Box<DeploymentSummary>),
    /// Approved, for a proposal that admits no Deployment: Cloud runs what it holds.
    Ran,
}

impl Stand {
    const fn open(&self) -> bool {
        matches!(self, Self::Waiting | Self::Approved)
    }
}

/// Whether Cloud answered `refused` with a link a person approves.
pub(super) fn links(refused: &StoreCallError) -> bool {
    Linked::of(refused).is_some()
}

/// `refused` as this command's failure when Cloud held the call for a person's approval:
/// Cloud's words, the link, and `wait`, the command line that waits on it, given the
/// proposal's ID. Any other error comes back as it came.
pub(in crate::handlers) fn held(
    refused: StoreCallError,
    wait: impl FnOnce(&str) -> String,
) -> StoreCallError {
    let Some(mut linked) = Linked::of(&refused) else {
        return refused;
    };
    match refused {
        StoreCallError::Refused(error) => {
            linked.wait = Some(wait(&linked.proposal_id));
            linked.not_yet(unapproved(error.message))
        }
        other => other,
    }
}

/// The Deployment `id` once someone approves the proposal Cloud answered `refused` with.
/// Any other refusal comes back as it came; a link `approval` doesn't wait for comes back
/// as the command's failure, whose next step follows the link.
pub(super) fn admitted(
    out: &crate::ui::Follow,
    store: &Store,
    refused: StoreCallError,
    id: &DeploymentId,
    approval: Approval,
) -> Result<DeploymentSummary, StoreCallError> {
    let Some(linked) = Linked::of(&refused).map(|linked| linked.followed_by(store)) else {
        return Err(refused);
    };
    let Backend::Cloud(runtime, credential) = store.backend() else {
        return Err(StoreCallError::Stopped(Error::from(refused)));
    };
    if approval == Approval::AtOnce {
        linked.event(out, "waiting", json!({ "url": linked.url }));
        let StoreCallError::Refused(refused) = refused else {
            unreachable!("only a refusal carries a link");
        };
        return Err(linked.not_yet(unapproved(refused.message)));
    }
    followed(out, (runtime, credential), &linked, id)
}

pub(super) fn keyless(
    out: &crate::ui::Follow,
    store: &Store,
    refused: StoreCallError,
    id: &DeploymentId,
    approval: Approval,
) -> Result<DeploymentSummary, StoreCallError> {
    let (Some(linked), Backend::Cloud(runtime, credential)) =
        (Linked::of(&refused), store.backend())
    else {
        return admitted(out, store, refused, id, approval);
    };
    if !runtime.block_on(passkeyless(credential)) {
        crate::ui::note(
            "This computer has no device key, so this deploy needs a passkey's approval.",
        );
        return admitted(out, store, refused, id, approval);
    }
    linked.event(out, "waiting", json!({ "url": linked.url }));
    let error = unapproved(format!(
        "This computer has no approved device, and you have no passkey to approve this deploy \
         with. Approve this computer on your servers, then deploy again. Someone with \
         a passkey can still approve it at {}.",
        linked.url
    ))
    .with_detail("proposal_id", linked.proposal_id.into())
    .with_detail("url", linked.url.into())
    .hint(Hint::Next(
        "ployz device approve --this-device --connect ssh://root@HOST".to_owned(),
    ));
    Err(StoreCallError::Stopped(error))
}

async fn passkeyless(credential: &Credential) -> bool {
    let Ok(organization) = account::acting_in(credential).await else {
        return false;
    };
    crate::handlers::device::passkey::yours(credential, &organization.id, None)
        .await
        .is_ok_and(|account| account.passkeys.is_empty())
}

/// `ployz approval wait`: the Deployment the proposal `proposal` asked for, once someone
/// approves it, for a deploy that printed its link and didn't wait; `None` once someone
/// approves a proposal that admits no Deployment, which Cloud then runs.
pub(super) fn awaited(
    out: &crate::ui::Follow,
    store: &Store,
    proposal: &str,
) -> Result<Option<DeploymentSummary>, StoreCallError> {
    #[derive(Deserialize)]
    struct Read {
        proposal: Asked,
    }
    #[derive(Deserialize)]
    struct Asked {
        url: String,
        deployment_id: Option<String>,
    }
    if uuid::Uuid::parse_str(proposal).is_err() {
        return Err(StoreCallError::Stopped(Error::usage(
            "Approval IDs look like 6f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a.",
        )));
    }
    let Backend::Cloud(runtime, credential) = store.backend() else {
        return Err(StoreCallError::Stopped(Error::coded(
            RpcErrorCode::Unsupported,
            "Approvals live in Ployz Cloud.",
        )));
    };
    let path = format!("proposals/{proposal}");
    let read: Read = runtime.block_on(account::refusable(credential, Method::GET, &path, None))?;
    let linked = Linked {
        proposal_id: proposal.to_owned(),
        url: read.proposal.url,
        wait: None,
    }
    .followed_by(store);
    let Some(id) = read.proposal.deployment_id else {
        return decided(out, (runtime, credential), &linked).map(|()| None);
    };
    let id =
        DeploymentId::parse(id).map_err(|error| StoreCallError::Stopped(Error::from(error)))?;
    followed(out, (runtime, credential), &linked, &id).map(Some)
}

/// Wait until someone decides `linked`, a proposal that admits no Deployment, or [`WAIT`]
/// runs out. Once approved, Cloud runs what it holds.
fn decided(
    out: &crate::ui::Follow,
    (runtime, credential): (&tokio::runtime::Runtime, &Credential),
    linked: &Linked,
) -> Result<(), StoreCallError> {
    let until = chrono::Local::now() + WAIT;
    crate::ui::note(format_args!(
        "Waiting until {} for a person to approve it:",
        until.format("%H:%M")
    ));
    crate::ui::note(format_args!("  {}", linked.url));
    linked.event(
        out,
        "waiting",
        json!({
            "url": linked.url,
            "until": until.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }),
    );
    let interrupted = crate::cancellation::interrupted()
        .map_err(|error| StoreCallError::Stopped(Error::from(error)))?;
    let mut last = Stand::Waiting;
    let ended = runtime.block_on(async {
        tokio::select! {
            () = interrupted.cancelled() => None,
            lost = settled(WAIT, &mut last, async |last| stand(credential, linked, None, last).await) => Some(lost),
        }
    });
    let waiting = || format!("Nothing ran yet. It waits for approval at {}.", linked.url);
    match (last, ended) {
        (Stand::Denied(reason), _) => {
            let fields = reason
                .as_ref()
                .map_or_else(|| json!({}), |reason| json!({ "reason": reason }));
            linked.event(out, "denied", fields);
            Err(StoreCallError::Stopped(unapproved(denial(
                reason,
                "Nothing ran.",
            ))))
        }
        (Stand::Waiting | Stand::Approved | Stand::Admitted(_), None) => {
            linked.event(out, "stopped", json!({}));
            Err(linked.not_yet(unapproved(waiting()).interrupted()))
        }
        (Stand::Waiting | Stand::Approved | Stand::Admitted(_), Some(lost)) => {
            linked.event(
                out,
                if lost.is_none() {
                    "timed_out"
                } else {
                    "stopped"
                },
                json!({}),
            );
            Err(linked.not_yet(match lost {
                None => unapproved(waiting()),
                Some(error) => Error::from(error).context(waiting()),
            }))
        }
        (Stand::Ran, _) => {
            linked.event(out, "approved", json!({}));
            Ok(())
        }
    }
}

/// Follow `linked` until its Deployment `id` is admitted, it is denied, or [`WAIT`] runs out.
fn followed(
    out: &crate::ui::Follow,
    (runtime, credential): (&tokio::runtime::Runtime, &Credential),
    linked: &Linked,
    id: &DeploymentId,
) -> Result<DeploymentSummary, StoreCallError> {
    let until = chrono::Local::now() + WAIT;
    crate::ui::note(format_args!(
        "Waiting until {} for a person to approve this deploy:",
        until.format("%H:%M")
    ));
    crate::ui::note(format_args!("  {}", linked.url));
    linked.event(
        out,
        "waiting",
        json!({
            "url": linked.url,
            "until": until.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }),
    );
    let interrupted = crate::cancellation::interrupted()
        .map_err(|error| StoreCallError::Stopped(Error::from(error)))?;
    let mut last = Stand::Waiting;
    let ended = runtime.block_on(async {
        tokio::select! {
            () = interrupted.cancelled() => None,
            lost = settled(WAIT, &mut last, async |last| stand(credential, linked, Some(id), last).await) => Some(lost),
        }
    });
    let state = match (&last, &ended) {
        (Stand::Admitted(_) | Stand::Approved | Stand::Ran, _) => "approved",
        (Stand::Denied(_), _) => "denied",
        (Stand::Waiting, Some(None)) => "timed_out",
        (Stand::Waiting, _) => "stopped",
    };
    if state == "approved" {
        crate::ui::note("Approved.");
    }
    let fields = match &last {
        Stand::Denied(Some(reason)) => json!({ "reason": reason }),
        Stand::Waiting
        | Stand::Approved
        | Stand::Denied(None)
        | Stand::Admitted(_)
        | Stand::Ran => json!({}),
    };
    linked.event(out, state, fields);
    match ended {
        Some(lost) => linked.ended(last, lost),
        None => Err(linked.not_yet(unapproved(linked.left(&last)).interrupted())),
    }
}

/// A deploy that stopped without the yes it waits on.
fn unapproved(message: String) -> Error {
    Error::coded(
        RpcErrorCode::from(ployz_core::APPROVAL_REQUIRED_CODE),
        message,
    )
}

fn denied(reason: Option<String>) -> Error {
    unapproved(denial(reason, "Nothing deployed."))
}

fn denial(reason: Option<String>, nothing: &str) -> String {
    match reason.as_deref().map(str::trim) {
        Some(reason) if !reason.is_empty() => {
            let stop = if reason.ends_with('.') { "" } else { "." };
            format!("Denied: {reason}{stop} {nothing}")
        }
        _ => format!("Denied. {nothing}"),
    }
}

/// Look until the proposal is admitted or denied, or `within` passes, keeping in `last`
/// what the last answered look read. A look Cloud can't answer for now is tried again,
/// and the deadline cuts a look short as it does the pause between looks. Returns the
/// failure that ended the wait, or the last one when Cloud stopped answering.
async fn settled(
    within: Duration,
    last: &mut Stand,
    mut look: impl AsyncFnMut(&Stand) -> Result<Stand, StoreCallError>,
) -> Option<StoreCallError> {
    let until = tokio::time::Instant::now() + within;
    let mut lost = None;
    while tokio::time::Instant::now() < until {
        let Ok(looked) = tokio::time::timeout_at(until, look(last)).await else {
            break;
        };
        match looked {
            Ok(stand) => {
                // An approval is followed at once by a read of its Deployment.
                let approved = matches!(stand, Stand::Approved) && !matches!(last, Stand::Approved);
                *last = stand;
                lost = None;
                if !last.open() {
                    return None;
                }
                if approved {
                    continue;
                }
            }
            Err(error) if temporary(&error) => lost = Some(error),
            Err(error) => return Some(error),
        }
        tokio::time::sleep_until(until.min(tokio::time::Instant::now() + FOLLOW_POLL)).await;
    }
    lost
}

/// Whether Cloud may answer the same look if asked again: it was unreachable, slow or
/// busy, or failed inside, as a query that failed once.
fn temporary(error: &StoreCallError) -> bool {
    match error {
        StoreCallError::Refused(refused) => matches!(
            refused.code,
            RpcErrorCode::Unavailable | RpcErrorCode::Internal
        ),
        StoreCallError::Cloud(error) => error.code() == RpcErrorCode::Unavailable,
        StoreCallError::Stopped(_) => false,
    }
}

/// One look past `last`: the proposal's decision, and once it is approved, first its
/// Deployment, which the Store admits.
async fn stand(
    credential: &Credential,
    linked: &Linked,
    id: Option<&DeploymentId>,
    last: &Stand,
) -> Result<Stand, StoreCallError> {
    #[derive(Deserialize)]
    struct Read {
        proposal: Proposal,
    }
    #[derive(Deserialize)]
    struct Proposal {
        status: Status,
        reason: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Status {
        Approved,
        Denied,
        #[serde(other)]
        Waiting,
    }
    if let (Stand::Approved, Some(id)) = (last, id) {
        let query = DeploymentQuery { id: id.clone() };
        match StoreClient::Cloud(credential)
            .read(&query, &Trusted::default())
            .await
        {
            Ok(view) => return Ok(Stand::Admitted(Box::new(view.deployment))),
            // Not admitted yet, or denied when its step couldn't start: the proposal says.
            Err(StoreCallError::Refused(refused)) if refused.code == RpcErrorCode::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let path = format!("proposals/{}", linked.proposal_id);
    let read: Read = account::refusable(credential, Method::GET, &path, None).await?;
    Ok(match read.proposal.status {
        Status::Waiting => Stand::Waiting,
        Status::Denied => Stand::Denied(read.proposal.reason),
        Status::Approved if id.is_some() => Stand::Approved,
        Status::Approved => Stand::Ran,
    })
}

#[cfg(test)]
#[path = "linked_tests.rs"]
mod tests;
