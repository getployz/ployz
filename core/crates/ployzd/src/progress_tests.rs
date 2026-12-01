#![expect(
    clippy::result_large_err,
    reason = "a handler fails with tonic::Status, the RPC error type"
)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::{FutureExt as _, StreamExt as _};
use ployz_core::{ProgressFrame, ServerPhase, ServerWork};
use tokio::time::Instant;

use super::*;

/// A caller's idle window: it gives up after this long with no frame.
const WINDOW: Duration = Duration::from_secs(10);

fn probe(ping: bool, sync: bool) -> Probe {
    Arc::new(move || {
        let ping = async move {
            if !ping {
                std::future::pending::<()>().await;
            }
            true
        };
        let sync = async move { sync };
        answers(ping, sync).boxed()
    })
}

fn never_answers() -> Result<tonic::Response<OpaquePayload>, Status> {
    unreachable!("the work never ends")
}

/// Every frame `stream` sends during `span`, with when it came.
async fn frames_during(stream: &mut ProgressStream, span: Duration) -> Vec<(Duration, ServerWork)> {
    let start = Instant::now();
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout_at(start + span, stream.next()).await {
        match ProgressFrame::decode(&frame.unwrap()).unwrap() {
            ProgressFrame::Progress(work) => frames.push((start.elapsed(), work)),
            ProgressFrame::Answer(_) => panic!("the work never answers"),
        }
    }
    frames
}

/// The longest stretch of `span` with no frame.
fn longest_silence(frames: &[(Duration, ServerWork)], span: Duration) -> Duration {
    let mut last = Duration::ZERO;
    let mut longest = Duration::ZERO;
    for (at, _) in frames {
        longest = longest.max(*at - last);
        last = *at;
    }
    longest.max(span - last)
}

#[tokio::test(start_paused = true)]
async fn a_docker_request_waits_on_moves_while_docker_and_the_disk_answer() {
    let work = busy(std::future::pending::<()>()).map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), work).into_inner();
    let span = WINDOW * 6;
    let frames = frames_during(&mut stream, span).await;
    assert!(longest_silence(&frames, span) < WINDOW, "{frames:?}");
    assert!(
        frames.iter().all(|(_, work)| work.busy_ms.is_some()),
        "{frames:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hung_dockerd_or_a_dead_disk_is_no_progress() {
    for (ping, sync) in [(false, true), (true, false), (false, false)] {
        let work = busy(std::future::pending::<()>()).map(|()| never_answers());
        let mut stream = serve(Pulse::default(), probe(ping, sync), work).into_inner();
        let frames = frames_during(&mut stream, WINDOW * 3).await;
        assert!(frames.is_empty(), "ping {ping}, sync {sync}: {frames:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_step_outside_docker_and_the_disk_never_moves_on_a_timer() {
    let work = std::future::pending::<()>().map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), work).into_inner();
    assert!(frames_during(&mut stream, WINDOW * 3).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_queued_call_passes_on_the_work_ahead_until_it_stops() {
    let pulse = Pulse::default();
    let line = Arc::new(Line::default());
    let ahead_moves = WINDOW * 3;
    let head = async move {
        let started = Instant::now();
        while started.elapsed() < ahead_moves {
            phase(ServerPhase::Creating);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        std::future::pending::<()>().await;
        never_answers()
    };
    let mut head = serve(pulse.clone(), probe(false, false), head).into_inner();
    let waiting = {
        let line = Arc::clone(&line);
        async move {
            queued(Some(&line), std::future::pending::<()>()).await;
            never_answers()
        }
    };
    let mut queued_call = serve(pulse, probe(false, false), waiting).into_inner();
    let (head_frames, queued_frames) = tokio::join!(
        frames_during(&mut head, WINDOW * 6),
        frames_during(&mut queued_call, WINDOW * 6),
    );
    assert!(!head_frames.is_empty());
    let (passed_on, after): (Vec<_>, Vec<_>) = queued_frames
        .iter()
        .cloned()
        .partition(|(at, _)| *at <= ahead_moves + Duration::from_secs(1));
    assert!(after.is_empty(), "{after:?}");
    assert!(
        longest_silence(&passed_on, ahead_moves) < WINDOW,
        "{queued_frames:?}"
    );
    assert!(
        passed_on
            .iter()
            .all(|(_, work)| work.phase == ServerPhase::Queued { ahead: Some(1) }),
        "{passed_on:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_answer_ends_the_stream_after_the_frames_its_work_moved() {
    let work = async {
        phase(ServerPhase::Creating);
        tokio::time::sleep(Duration::from_secs(3)).await;
        phase(ServerPhase::Starting);
        tokio::time::sleep(Duration::from_secs(3)).await;
        Ok(tonic::Response::new(
            ployz_core::RpcResponse::from(ployz_core::RpcError::unavailable("done"))
                .encode()
                .unwrap(),
        ))
    };
    let frames: Vec<_> = serve(Pulse::default(), probe(false, false), work)
        .into_inner()
        .map(|frame| ProgressFrame::decode(&frame.unwrap()).unwrap())
        .collect()
        .await;
    let phases: Vec<_> = frames
        .iter()
        .map(|frame| match frame {
            ProgressFrame::Progress(work) => Some(work.phase.clone()),
            ProgressFrame::Answer(_) => None,
        })
        .collect();
    assert_eq!(
        phases,
        [
            Some(ServerPhase::Creating),
            Some(ServerPhase::Starting),
            None
        ]
    );
}
