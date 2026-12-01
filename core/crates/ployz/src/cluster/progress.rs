//! A call on a progress row waits as long as its Machine reports progress, and gives up
//! once it reports none for [`TARGET_RPC_TIMEOUT`]. The window restarts on each frame
//! and never grows, so a slow Machine takes longer and a hung or vanished one fails
//! after one window.
//!
//! A caller that shows the Machine's step wraps its call in [`reporting`]; every frame
//! of every progress row it sends while that runs is passed on.

use std::future::Future;

use ployz_core::{OpaquePayload, ProgressFrame, RpcResponse, ServerWork};
use tokio::sync::watch;
use tonic::Streaming;

use crate::connect::{ConnectError, TARGET_RPC_TIMEOUT, TransportError};

tokio::task_local! {
    static HEARD: watch::Sender<Option<ServerWork>>;
}

/// `call`, sending each frame its progress rows report on `heard`.
pub(crate) async fn reporting<F: Future>(
    heard: watch::Sender<Option<ServerWork>>,
    call: F,
) -> F::Output {
    HEARD.scope(heard, call).await
}

/// The answer at the end of the frames `opened` streams, waiting while frames come. The
/// stream's opening counts as its first frame.
///
/// # Errors
///
/// [`TransportError::stalled`] once nothing came for the idle window; the opening's own
/// error when the call was refused; [`TransportError::cut_off`] when the stream broke or
/// ended before the answer.
pub(super) async fn answered(
    opened: impl Future<Output = Result<Streaming<OpaquePayload>, ConnectError>>,
) -> Result<RpcResponse, ConnectError> {
    let stalled = || ConnectError::Rpc(TransportError::stalled());
    let mut frames = tokio::time::timeout(TARGET_RPC_TIMEOUT, opened)
        .await
        .map_err(|_| stalled())??;
    loop {
        let frame = match tokio::time::timeout(TARGET_RPC_TIMEOUT, frames.message()).await {
            Err(_) => return Err(stalled()),
            Ok(Err(status)) => return Err(ConnectError::Rpc(TransportError::cut_off(status))),
            Ok(Ok(None)) => {
                return Err(ConnectError::Rpc(TransportError::cut_off(
                    tonic::Status::unavailable("the Server's progress ended before its answer"),
                )));
            }
            Ok(Ok(Some(frame))) => frame,
        };
        match ProgressFrame::decode(&frame)? {
            ProgressFrame::Progress(work) => {
                let _ = HEARD.try_with(|heard| heard.send_replace(Some(work)));
            }
            ProgressFrame::Answer(response) => return Ok(response),
        }
    }
}
