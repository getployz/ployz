use std::future::Future;

use ployz_core::{OpaquePayload, ProgressFrame, RpcResponse, ServerWork};
use tokio::sync::watch;
use tonic::Streaming;

use crate::connect::{ConnectError, PROGRESS_IDLE_WINDOW, TransportError};

tokio::task_local! {
    static HEARD: watch::Sender<Option<ServerWork>>;
}

pub(crate) async fn reporting<F: Future>(
    heard: watch::Sender<Option<ServerWork>>,
    call: F,
) -> F::Output {
    HEARD.scope(heard, call).await
}

pub(super) async fn answered(
    opened: impl Future<Output = Result<Streaming<OpaquePayload>, ConnectError>>,
) -> Result<RpcResponse, ConnectError> {
    let stalled = |step| ConnectError::Rpc(TransportError::stalled(step));
    let mut frames = tokio::time::timeout(PROGRESS_IDLE_WINDOW, opened)
        .await
        .map_err(|_| stalled(None))??;
    let mut step = None;
    loop {
        let frame = match tokio::time::timeout(PROGRESS_IDLE_WINDOW, frames.message()).await {
            Err(_) => return Err(stalled(step)),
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
                step = Some(work.phase.step());
                let _ = HEARD.try_with(|heard| heard.send_replace(Some(work)));
            }
            ProgressFrame::Answer(response) => return Ok(response),
        }
    }
}
