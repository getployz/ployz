use std::future::Future;

use ployz_core::{OpaquePayload, ProgressFrame, RpcResponse, ServerWork};
use tokio::sync::watch;
use tonic::Streaming;

use crate::transport::{ConnectError, PROGRESS_IDLE_WINDOW, TransportError};

tokio::task_local! {
    static HEARD: watch::Sender<Option<ServerWork>>;
}

/// Observe the latest progress of this call and pass it on to any enclosing operation.
pub async fn reporting<F: Future>(call: F, mut heard: impl FnMut(&ServerWork)) -> F::Output {
    let (sent, mut reports) = watch::channel(None);
    let mut call = std::pin::pin!(HEARD.scope(sent, call));
    loop {
        tokio::select! {
            result = &mut call => return result,
            Ok(()) = reports.changed() => {
                if let Some(work) = reports.borrow_and_update().clone() {
                    heard(&work);
                    report(work);
                }
            }
        }
    }
}

fn report(work: ServerWork) {
    let _ = HEARD.try_with(|heard| heard.send_replace(Some(work)));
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
                report(work);
            }
            ProgressFrame::Answer(response) => return Ok(response),
        }
    }
}
