//! Corrosion admin-socket protocol and membership decoding.

use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, time::Duration};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::net::UnixStream;
use tokio_util::codec::LengthDelimitedCodec;

use super::Error;
use ployz_core::{ManagementAddress, MembershipEvidence, RttObservation, rtt_statistics};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MembershipState {
    pub address: SocketAddr,
    pub evidence: MembershipEvidence,
}

pub(crate) type MembershipStates = BTreeMap<ManagementAddress, MembershipEvidence>;

/// Each address's membership. A Server whose Corrosion store was recreated comes back
/// as a new actor at the same address, and peers can keep the old one Down beside it,
/// so the liveliest actor at an address speaks for it.
fn membership_states_by_address(
    states: impl IntoIterator<Item = MembershipState>,
) -> MembershipStates {
    let mut by_address = BTreeMap::new();
    for state in states {
        let std::net::IpAddr::V6(address) = state.address.ip() else {
            continue;
        };
        by_address
            .entry(ManagementAddress(address))
            .and_modify(|kept: &mut MembershipEvidence| {
                if liveness(&state.evidence) < liveness(kept) {
                    *kept = state.evidence.clone();
                }
            })
            .or_insert(state.evidence);
    }
    by_address
}

/// Lower is livelier. A state this daemon doesn't recognize ranks above Down, which
/// stays the last word only when every actor at the address agrees.
fn liveness(evidence: &MembershipEvidence) -> u8 {
    match evidence {
        MembershipEvidence::Up => 0,
        MembershipEvidence::Suspect => 1,
        MembershipEvidence::Unrecognized { .. } => 2,
        MembershipEvidence::Down => 3,
    }
}

/// How long a route decision waits on a membership sample before it fails open.
const MEMBERSHIP_SAMPLE_BOUND: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct AdminClient {
    socket_path: PathBuf,
    sample_bound: Duration,
}

impl AdminClient {
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            sample_bound: MEMBERSHIP_SAMPLE_BOUND,
        }
    }

    /// A test whose single-threaded runtime runs whole Machines can't answer a sample
    /// within the production bound when CI is busy.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_sample_bound_for_test(self, sample_bound: Duration) -> Self {
        Self {
            sample_bound,
            ..self
        }
    }

    async fn command(
        &self,
        bound: Duration,
        command: &impl Serialize,
    ) -> Result<Vec<Value>, Error> {
        super::within(bound, async {
            let stream = UnixStream::connect(&self.socket_path).await?;
            let mut framed = LengthDelimitedCodec::builder()
                .big_endian()
                .length_field_length(4)
                .new_framed(stream);
            framed
                .send(Bytes::from(serde_json::to_vec(command)?))
                .await?;

            let mut values = Vec::new();
            while let Some(frame) = framed.next().await {
                let frame = frame
                    .map_err(|error| Error::Protocol(ployz_core::error_chain::inline(&error)))?;
                let response = decode_response(&frame)?;
                match response {
                    AdminResponse::Success => return Ok(values),
                    AdminResponse::Json(value) => values.push(value),
                    AdminResponse::Error { msg } => return Err(Error::Api(msg)),
                    AdminResponse::Log { .. } => {}
                }
            }
            Err(Error::Protocol(
                "admin response ended before Success".into(),
            ))
        })
        .await
    }

    /// Corrosion's membership by address, read within the bound route decisions use.
    pub(crate) async fn sample_membership(&self) -> Result<MembershipStates, Error> {
        self.membership(self.sample_bound).await
    }

    /// Corrosion's membership by address, read within `bound`. Each caller decides what
    /// an unreadable sample means for it.
    pub(crate) async fn membership(&self, bound: Duration) -> Result<MembershipStates, Error> {
        let states = self
            .command(bound, &serde_json::json!({"Cluster": "MembershipStates"}))
            .await?
            .into_iter()
            .map(decode_membership_state)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(membership_states_by_address(states))
    }

    pub async fn member_rtts(&self) -> Result<Vec<RttObservation>, Error> {
        self.command(
            super::IO_TIMEOUT,
            &serde_json::json!({"Cluster": "Members"}),
        )
        .await?
        .into_iter()
        .map(decode_member_rtt)
        .filter_map(|result| result.transpose())
        .collect()
    }

    /// Ask Corrosion to rejoin its SWIM gossip cluster so peers absent from
    /// `MembershipStates` are rediscovered without waiting for random probing.
    pub async fn rejoin(&self) -> Result<(), Error> {
        let _ = self
            .command(super::IO_TIMEOUT, &serde_json::json!({"Cluster": "Rejoin"}))
            .await?;
        Ok(())
    }
}

fn decode_member_rtt(value: Value) -> Result<Option<RttObservation>, Error> {
    #[derive(Deserialize)]
    struct RawMemberRtt {
        id: String,
        state: RawState,
        #[serde(default)]
        rtts: Option<Vec<f64>>,
    }

    #[derive(Deserialize)]
    struct RawState {
        addr: SocketAddr,
    }

    let raw: RawMemberRtt = serde_json::from_value(value)?;
    let Some(samples) = raw.rtts else {
        return Ok(None);
    };
    Ok(rtt_statistics(&samples).map(|statistics| RttObservation {
        peer_id: raw.id,
        address: raw.state.addr,
        machine: None,
        statistics,
        path: None,
        wireguard: None,
    }))
}

fn decode_membership_state(value: Value) -> Result<MembershipState, Error> {
    #[derive(Deserialize)]
    struct RawState {
        id: RawId,
        state: String,
    }

    #[derive(Deserialize)]
    struct RawId {
        addr: SocketAddr,
    }

    let raw: RawState = serde_json::from_value(value)?;
    let evidence = match raw.state.as_str() {
        "Alive" => MembershipEvidence::Up,
        "Suspect" => MembershipEvidence::Suspect,
        "Down" => MembershipEvidence::Down,
        _ => MembershipEvidence::Unrecognized { raw: raw.state },
    };
    Ok(MembershipState {
        address: raw.id.addr,
        evidence,
    })
}

fn decode_response(frame: &[u8]) -> Result<AdminResponse, Error> {
    serde_json::from_slice(frame)
        .map_err(|error| Error::Protocol(ployz_core::error_chain::inline(&error)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum AdminResponse {
    Log {
        #[serde(rename = "level")]
        _level: String,
        #[serde(rename = "msg")]
        _msg: String,
        #[serde(rename = "ts")]
        _ts: Value,
    },
    Error {
        msg: String,
    },
    Success,
    Json(Value),
}

#[cfg(test)]
mod tests {
    use std::io;

    use ployz_core::CORROSION_GOSSIP_PORT;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };

    use super::{
        AdminClient, MembershipState, decode_member_rtt, decode_membership_state, decode_response,
        membership_states_by_address,
    };
    use crate::corrosion::{Error, IO_TIMEOUT};

    #[test]
    fn malformed_response_is_a_protocol_error() {
        assert!(matches!(
            decode_response(b"not json"),
            Err(Error::Protocol(_))
        ));
    }

    /// A Server whose store was recreated and then restored leaves its old actor Down
    /// beside the live one at the same address, in either order.
    #[test]
    fn a_live_actor_speaks_for_its_address_over_a_stale_one() {
        use ployz_core::{ManagementAddress, MembershipEvidence};
        let address = format!("[fdcc::2]:{CORROSION_GOSSIP_PORT}");
        let state = |evidence| MembershipState {
            address: address.parse().unwrap(),
            evidence,
        };
        let key = ManagementAddress("fdcc::2".parse().unwrap());
        for (states, expected) in [
            (
                vec![MembershipEvidence::Up, MembershipEvidence::Down],
                MembershipEvidence::Up,
            ),
            (
                vec![MembershipEvidence::Down, MembershipEvidence::Up],
                MembershipEvidence::Up,
            ),
            (
                vec![MembershipEvidence::Down, MembershipEvidence::Suspect],
                MembershipEvidence::Suspect,
            ),
            (
                vec![MembershipEvidence::Down, MembershipEvidence::Down],
                MembershipEvidence::Down,
            ),
            // A state from a newer Corrosion isn't hidden by a stale Down, nor hides Up.
            (
                vec![
                    MembershipEvidence::Down,
                    MembershipEvidence::Unrecognized { raw: "Left".into() },
                ],
                MembershipEvidence::Unrecognized { raw: "Left".into() },
            ),
            (
                vec![
                    MembershipEvidence::Unrecognized { raw: "Left".into() },
                    MembershipEvidence::Up,
                ],
                MembershipEvidence::Up,
            ),
        ] {
            let by_address = membership_states_by_address(states.clone().into_iter().map(state));
            assert_eq!(by_address.get(&key), Some(&expected), "{states:?}");
        }
    }

    #[test]
    fn membership_state_is_decoded_at_the_admin_boundary() {
        let address = format!("[fdcc::1]:{CORROSION_GOSSIP_PORT}");
        let state = decode_membership_state(json!({
            "id": {"addr": &address},
            "state": "Alive"
        }))
        .unwrap();
        assert_eq!(state.address, address.parse().unwrap());
        assert_eq!(state.evidence, ployz_core::MembershipEvidence::Up);
    }

    #[test]
    fn only_pinned_admin_states_produce_recognized_membership_evidence() {
        use ployz_core::MembershipEvidence;
        for (raw, expected) in [
            ("Alive", MembershipEvidence::Up),
            ("Suspect", MembershipEvidence::Suspect),
            ("Down", MembershipEvidence::Down),
        ] {
            let state =
                decode_membership_state(json!({"id":{"addr":"[fdcc::1]:8787"},"state":raw}))
                    .unwrap();
            assert_eq!(state.evidence, expected);
        }
        for raw in ["down", "up", "suspect", "future-state"] {
            let state =
                decode_membership_state(json!({"id":{"addr":"[fdcc::1]:8787"},"state":raw}))
                    .unwrap();
            assert_eq!(
                state.evidence,
                MembershipEvidence::Unrecognized { raw: raw.into() }
            );
            assert!(!state.evidence.invites_rpc());
        }
    }

    #[test]
    fn rtt_samples_are_decoded_without_inventing_missing_measurements() {
        let address = format!("[fdcc::1]:{CORROSION_GOSSIP_PORT}");
        let decoded = decode_member_rtt(json!({
            "id": "peer-1",
            "state": {"addr": &address},
            "rtts": [10.0, 20.0]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(decoded.address.to_string(), address);
        assert_eq!(decoded.peer_id, "peer-1");
        assert_eq!(decoded.statistics.median_ns, 15_000_000);
        assert!(
            decode_member_rtt(json!({"id": "peer-1", "state": {"addr": address}, "rtts": null}))
                .unwrap()
                .is_none()
        );
        assert!(
            decode_member_rtt(json!({"id": "peer-1", "state": {"addr": address}, "rtts": []}))
                .unwrap()
                .is_none()
        );
        let sub_ms = decode_member_rtt(json!({
            "id": "peer-1",
            "state": {"addr": address},
            "rtts": [0.0]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(sub_ms.statistics.median_ns, 0);
        assert!(
            decode_member_rtt(json!({"id": "peer-1", "state": {"addr": address}, "rtts": ["bad"]}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn client_uses_big_endian_length_framed_json() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-corrosion-admin-{}",
            ployz_core::MachineId::random()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("admin.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let command = read_frame(&mut stream).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&command).unwrap(),
                json!({"Cluster": "MembershipStates"})
            );
            write_frame(&mut stream, br#"{"Json":{"state":"Alive"}}"#)
                .await
                .unwrap();
            write_frame(&mut stream, br#""Success""#).await.unwrap();
        });

        let response = AdminClient::new(path)
            .command(IO_TIMEOUT, &json!({"Cluster": "MembershipStates"}))
            .await
            .unwrap();
        assert_eq!(response, vec![json!({"state": "Alive"})]);
        server.await.unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rejoin_sends_cluster_rejoin_command() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-corrosion-rejoin-{}",
            ployz_core::MachineId::random()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("admin.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let command = read_frame(&mut stream).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&command).unwrap(),
                json!({"Cluster": "Rejoin"})
            );
            write_frame(&mut stream, br#""Success""#).await.unwrap();
        });

        AdminClient::new(path).rejoin().await.unwrap();
        server.await.unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn membership_times_out_when_admin_never_replies() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-corrosion-admin-hang-{}",
            ployz_core::MachineId::random()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("admin.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });

        let error = tokio::time::timeout(
            IO_TIMEOUT + std::time::Duration::from_secs(1),
            AdminClient::new(path).membership(IO_TIMEOUT),
        )
        .await
        .expect("hung admin must fail")
        .expect_err("hung admin must fail");
        assert!(
            matches!(error, Error::Io(ref error) if error.kind() == io::ErrorKind::TimedOut),
            "{error}"
        );
        server.abort();
        std::fs::remove_dir_all(root).unwrap();
    }

    async fn read_frame(stream: &mut tokio::net::UnixStream) -> io::Result<Vec<u8>> {
        let length = stream.read_u32().await?;
        let mut data = vec![0; length as usize];
        stream.read_exact(&mut data).await?;
        Ok(data)
    }

    async fn write_frame(stream: &mut tokio::net::UnixStream, data: &[u8]) -> io::Result<()> {
        stream.write_u32(data.len() as u32).await?;
        stream.write_all(data).await
    }
}
