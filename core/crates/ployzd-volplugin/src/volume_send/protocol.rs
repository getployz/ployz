//! The bound route of the send port, as the writer serves it and the puller asks it.
//!
//! The send port is spoken between daemons of different releases during a rolling
//! upgrade, so the path and the body below stay as they are. The stream route's request
//! is [`ployz_core::SendStream`].

use ployz_core::{CopyRefusal, DockerVolumeName, ManagementAddress, SlotId, SnapshotName};
use serde::{Deserialize, Serialize};

/// The path on a Mirror's Server where the Server that writes the Volume asks one slot what
/// it holds and, with `upto`, to pull that point from it. The Volume's Server reaches its
/// Mirrors only here, on the mesh.
pub const MIRROR_PATH: &str = "/mirror";

/// The body of a POST to [`MIRROR_PATH`]. The Server it comes from is the connection's
/// mesh address.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorAsk {
    pub name: DockerVolumeName,
    pub slot: SlotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upto: Option<SnapshotName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<ployz_core::baton::StampedBaton>,
}

#[must_use]
pub fn mirror_url(address: ManagementAddress, port: u16) -> String {
    format!("http://[{}]:{port}{MIRROR_PATH}", address.0)
}

/// The path on the send port of the Server that cut a Volume, where the Server that pulled
/// the cut point asks for it before it promotes it. The Server asking is the connection's
/// mesh admission, never a name in the body.
pub const HANDOFF_PATH: &str = "/handoff";

/// The body of a POST to [`HANDOFF_PATH`], and of its answer once the point is handed to
/// the Server asking.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Handoff {
    pub name: DockerVolumeName,
    pub at: ployz_core::SnapshotGuid,
}

#[must_use]
pub fn handoff_url(address: ManagementAddress, port: u16) -> String {
    format!("http://[{}]:{port}{HANDOFF_PATH}", address.0)
}

/// The most bytes a handoff answer may hold. A longer one says nothing.
pub const HANDOFF_ANSWER_LIMIT: usize = 4096;

/// What a handoff answer says about the point asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffReply {
    /// The answer echoes the ask: the point is handed to the Server asking.
    Handed,
    /// The Server that cut the point refused it: `409 Conflict` with one of
    /// [`handoff_refusal`]'s reasons as a JSON string.
    Refused(CopyRefusal),
    /// Anything else: no answer, a cut or oversized body, another point, or a Server that
    /// failed before it decided. The point may have been handed, so only the same ask may
    /// follow.
    Unknown,
}

/// The reasons a cut Server refuses a handoff with. Any other reason is not its answer.
#[must_use]
pub fn handoff_refusal(reason: CopyRefusal) -> Option<CopyRefusal> {
    matches!(
        reason,
        CopyRefusal::NoTransition | CopyRefusal::Busy | CopyRefusal::Behind
    )
    .then_some(reason)
}

/// Reads the answer to `ask`: `status`, and its body unless it was cut or over
/// [`HANDOFF_ANSWER_LIMIT`].
#[must_use]
pub fn handoff_reply(ask: &Handoff, status: u16, body: Option<&[u8]>) -> HandoffReply {
    let Some(body) = body.filter(|body| body.len() <= HANDOFF_ANSWER_LIMIT) else {
        return HandoffReply::Unknown;
    };
    match status {
        200 if serde_json::from_slice::<Handoff>(body).ok().as_ref() == Some(ask) => {
            HandoffReply::Handed
        }
        409 => serde_json::from_slice(body)
            .ok()
            .and_then(handoff_refusal)
            .map_or(HandoffReply::Unknown, HandoffReply::Refused),
        _ => HandoffReply::Unknown,
    }
}

/// The path on the writer Machine's send port that answers a Volume's bound in bytes.
pub const BOUND_PATH_PREFIX: &str = "/volume-bound/";

/// The Volume a request path to the bound route names, or `None` for any other path.
#[must_use]
pub fn bound_volume(path: &str) -> Option<&str> {
    path.strip_prefix(BOUND_PATH_PREFIX)
}

/// The URL on which `writer` answers the bound of `name`.
#[must_use]
pub fn bound_url(writer: ManagementAddress, port: u16, name: &DockerVolumeName) -> String {
    format!("http://[{}]:{port}{BOUND_PATH_PREFIX}{name}", writer.0)
}

/// The bound a writer's answer states, in bytes.
///
/// # Errors
///
/// Returns when the body is not a byte count.
pub fn parse_bound(body: &str) -> Result<u64, std::num::ParseIntError> {
    body.trim().parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_route_keeps_the_path_an_older_daemon_serves() {
        let name = DockerVolumeName::parse("data").unwrap();
        let writer = ManagementAddress("fd00::7".parse().unwrap());
        assert_eq!(
            bound_url(writer, 7007, &name),
            "http://[fd00::7]:7007/volume-bound/data"
        );
        assert_eq!(bound_volume("/volume-bound/data"), Some("data"));
        assert_eq!(bound_volume("/volume-send/data"), None);
    }

    #[test]
    fn only_an_echo_hands_over_and_only_a_known_reason_refuses() {
        let ask = Handoff {
            name: DockerVolumeName::parse("data").unwrap(),
            at: ployz_core::SnapshotGuid::new(13),
        };
        let echo = serde_json::to_vec(&ask).unwrap();
        let other = serde_json::to_vec(&Handoff {
            at: ployz_core::SnapshotGuid::new(12),
            ..ask.clone()
        })
        .unwrap();
        let long = [b' '; HANDOFF_ANSWER_LIMIT + 1];
        for (status, body, reply) in [
            (200, Some(&echo[..]), HandoffReply::Handed),
            (200, Some(&other[..]), HandoffReply::Unknown),
            (200, echo.get(..echo.len() - 1), HandoffReply::Unknown),
            (200, None, HandoffReply::Unknown),
            (200, Some(&long[..]), HandoffReply::Unknown),
            (201, Some(&echo[..]), HandoffReply::Unknown),
            (
                409,
                Some(&br#""no_transition""#[..]),
                HandoffReply::Refused(CopyRefusal::NoTransition),
            ),
            (
                409,
                Some(&br#""busy""#[..]),
                HandoffReply::Refused(CopyRefusal::Busy),
            ),
            (
                409,
                Some(&br#""docker_unavailable""#[..]),
                HandoffReply::Unknown,
            ),
            (
                409,
                Some(&br#""a reason from later""#[..]),
                HandoffReply::Unknown,
            ),
            (409, Some(&b"refused"[..]), HandoffReply::Unknown),
            (409, None, HandoffReply::Unknown),
            (403, Some(&b""[..]), HandoffReply::Unknown),
            (503, Some(&b""[..]), HandoffReply::Unknown),
        ] {
            assert_eq!(
                handoff_reply(&ask, status, body),
                reply,
                "{status} {body:?}"
            );
        }
    }

    #[test]
    fn a_bound_is_a_byte_count_with_or_without_a_trailing_newline() {
        assert_eq!(parse_bound("1073741824"), Ok(1_073_741_824));
        assert_eq!(parse_bound("1073741824\n"), Ok(1_073_741_824));
        assert!(parse_bound("1 GiB").is_err());
    }
}
