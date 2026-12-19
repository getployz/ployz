//! Ask a Server on [`RULE_RUNNER_ALPN`], as a GitHub Actions runner under an automatic
//! deploy rule: one JSON request per QUIC stream, and its reply. The connection proves no
//! key; each request carries its GitHub token.

use std::net::IpAddr;

use iroh::{PublicKey, endpoint::VarInt};
use ployz_core::{
    ManagementIdentity, RULE_RUNNER_ALPN, RpcError, RpcErrorCode, RuleRunnerReply,
    RuleRunnerRequest,
};

use super::{ManagementRelay, management};

/// The most bytes a reply may take: a check-in carries every rule's specs.
const REPLY_BYTES: usize = 4 << 20;

/// Send `request` to the Server `identity`, over the relay and each of `addresses`, and
/// read its reply. A Server this run couldn't reach, or that dropped the stream, answers
/// an error [`RpcError::target_unanswered`] reads.
///
/// # Errors
/// The dial or stream's failure, or a reply that doesn't parse.
pub async fn ask_rule_runner(
    identity: ManagementIdentity,
    addresses: &[IpAddr],
    relay: &ManagementRelay,
    request: &RuleRunnerRequest,
) -> Result<RuleRunnerReply, RpcError> {
    let unanswered = |error: String| RpcError::unanswered_target(RpcErrorCode::Unavailable, error);
    let machine = PublicKey::from_bytes(identity.as_bytes()).map_err(|_| {
        RpcError::new(
            RpcErrorCode::InvalidArgument,
            "the Server's identity is not a key",
        )
    })?;
    let body = serde_json::to_vec(request)
        .map_err(|error| RpcError::new(RpcErrorCode::Internal, error.to_string()))?;
    let (paths, joined) = management::bind_paths(machine, addresses, relay)
        .await
        .map_err(|error| unanswered(error.to_string()))?;
    let raced = management::race(paths, RULE_RUNNER_ALPN, "rule runner dial").await;
    drop(joined);
    let (connection, _endpoint) = raced.map_err(|error| unanswered(error.to_string()))?;
    let exchanged = async {
        let (mut send, mut recv) = connection.open_bi().await?;
        send.write_all(&body).await?;
        send.finish()?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(recv.read_to_end(REPLY_BYTES).await?)
    }
    .await;
    connection.close(VarInt::from_u32(0), b"answered");
    let bytes = exchanged.map_err(|error| unanswered(format!("rule runner stream: {error}")))?;
    serde_json::from_slice(&bytes).map_err(|error| {
        RpcError::new(
            RpcErrorCode::Internal,
            format!("the Server's reply is unreadable: {error}"),
        )
    })
}
