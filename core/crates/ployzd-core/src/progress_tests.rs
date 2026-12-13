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

pub(crate) const WINDOW: Duration = Duration::from_secs(10);

pub(crate) fn probe(ping: bool, sync: bool) -> Probe {
    probe_writing(ping, sync.then_some(Duration::from_millis(1)))
}

fn probe_writing(ping: bool, write: Option<Duration>) -> Probe {
    Arc::new(move || {
        let ping = async move {
            if !ping {
                std::future::pending::<()>().await;
            }
            true
        };
        let sync = async move {
            let took = write?;
            tokio::time::sleep(took).await;
            Some(took)
        };
        answers(ping, sync).boxed()
    })
}

pub(crate) fn never_answers() -> Result<tonic::Response<OpaquePayload>, Status> {
    unreachable!("the work never ends")
}

pub(crate) async fn frames_during(
    stream: &mut ProgressStream,
    span: Duration,
) -> Vec<(Duration, ServerWork)> {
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

pub(crate) fn longest_silence(frames: &[(Duration, ServerWork)], span: Duration) -> Duration {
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
    let mut stream = serve(Pulse::default(), probe(true, true), true, work).into_inner();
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
        let mut stream = serve(Pulse::default(), probe(ping, sync), true, work).into_inner();
        let frames = frames_during(&mut stream, WINDOW * 3).await;
        assert!(frames.is_empty(), "ping {ping}, sync {sync}: {frames:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_disk_is_progress_however_long_its_write_takes() {
    let slow: Probe = Arc::new(|| {
        let sync = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Some(Duration::from_secs(5))
        };
        answers(async { true }, sync).boxed()
    });
    let work = busy(std::future::pending::<()>()).map(|()| never_answers());
    let mut stream = serve(Pulse::default(), slow, true, work).into_inner();
    let span = WINDOW * 6;
    let frames = frames_during(&mut stream, span).await;
    assert!(longest_silence(&frames, span) < WINDOW, "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_write_that_never_returns_is_no_progress() {
    let wedged: Probe =
        Arc::new(|| answers(async { true }, std::future::pending::<Option<Duration>>()).boxed());
    let work = busy(std::future::pending::<()>()).map(|()| never_answers());
    let mut stream = serve(Pulse::default(), wedged, true, work).into_inner();
    assert!(frames_during(&mut stream, WINDOW * 3).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_step_outside_docker_and_the_disk_never_moves_on_a_timer() {
    let work = std::future::pending::<()>().map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), true, work).into_inner();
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
    let mut head = serve(pulse.clone(), probe(false, false), true, head).into_inner();
    let waiting = {
        let line = Arc::clone(&line);
        async move {
            queued(Some(&line), std::future::pending::<()>()).await;
            never_answers()
        }
    };
    let mut queued_call = serve(pulse, probe(false, false), true, waiting).into_inner();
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
async fn a_docker_request_whose_write_waits_behind_a_pull_moves_with_the_pull() {
    let pulse = Pulse::default();
    let pull_moves = WINDOW * 3;
    let pull = async move {
        let started = Instant::now();
        while started.elapsed() < pull_moves {
            phase(ServerPhase::Pulling {
                layers_done: 0,
                layers: 1,
                layers_received: false,
            });
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        std::future::pending::<()>().await;
        never_answers()
    };
    let mut pull = serve(pulse.clone(), probe(false, false), true, pull).into_inner();
    let write_behind_the_pull: Probe =
        Arc::new(|| answers(async { true }, std::future::pending::<Option<Duration>>()).boxed());
    let stop = busy(std::future::pending::<()>()).map(|()| never_answers());
    let mut stop = serve(pulse, write_behind_the_pull, true, stop).into_inner();
    let span = WINDOW * 6;
    let (_, frames) = tokio::join!(
        frames_during(&mut pull, span),
        frames_during(&mut stop, span),
    );
    let (moved_with, after): (Vec<_>, Vec<_>) = frames
        .iter()
        .cloned()
        .partition(|(at, _)| *at <= pull_moves + Duration::from_secs(1));
    assert!(after.is_empty(), "{after:?}");
    assert!(
        longest_silence(&moved_with, pull_moves) < WINDOW,
        "{frames:?}"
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
    let frames: Vec<_> = serve(Pulse::default(), probe(false, false), true, work)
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

fn done() -> Result<tonic::Response<OpaquePayload>, Status> {
    Ok(tonic::Response::new(
        ployz_core::RpcResponse::from(ployz_core::RpcError::unavailable("done"))
            .encode()
            .unwrap(),
    ))
}

#[tokio::test(start_paused = true)]
async fn a_call_that_asks_no_progress_gets_its_answer_alone() {
    let work = async {
        phase(ServerPhase::Creating);
        tokio::time::sleep(Duration::from_secs(3)).await;
        phase(ServerPhase::Starting);
        busy(tokio::time::sleep(Duration::from_secs(8))).await;
        done()
    };
    let messages: Vec<_> = serve(Pulse::default(), probe(true, true), false, work)
        .into_inner()
        .collect()
        .await;
    let [Ok(message)] = messages.as_slice() else {
        panic!("{messages:?}");
    };
    assert!(matches!(
        ProgressFrame::decode(message),
        Ok(ProgressFrame::Answer(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_call_waiting_on_a_claim_moves_only_with_the_machine() {
    let work = busy(queued(None, std::future::pending::<()>())).map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), true, work).into_inner();
    let frames = frames_during(&mut stream, WINDOW * 3).await;
    assert!(frames.is_empty(), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_wait_on_another_machine_is_not_this_machines_progress() {
    let work = busy(remote(std::future::pending::<()>())).map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), true, work).into_inner();
    let frames = frames_during(&mut stream, WINDOW * 3).await;
    assert!(frames.is_empty(), "{frames:?}");
}

#[tokio::test(start_paused = true)]
async fn a_pull_whose_layers_arrived_moves_while_docker_and_the_disk_answer() {
    let remote_for = WINDOW * 3;
    let work = busy(async move {
        let mut away = Away::begin();
        tokio::time::sleep(remote_for).await;
        away.arrived();
        std::future::pending::<()>().await;
    })
    .map(|()| never_answers());
    let mut stream = serve(Pulse::default(), probe(true, true), true, work).into_inner();
    let span = WINDOW * 6;
    let frames = frames_during(&mut stream, span).await;
    let (before, after): (Vec<_>, Vec<_>) =
        frames.iter().cloned().partition(|(at, _)| *at < remote_for);
    assert!(before.is_empty(), "{frames:?}");
    let local: Vec<_> = after
        .into_iter()
        .map(|(at, work)| (at - remote_for, work))
        .collect();
    assert!(
        longest_silence(&local, span - remote_for) < WINDOW,
        "{frames:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dropped_wait_or_busy_step_does_not_pulse_the_machine() {
    let pulse = Pulse::default();
    let pulses = pulse.0.subscribe();
    let line = Arc::new(Line::default());
    let work = {
        let line = Arc::clone(&line);
        async move {
            let waiting = queued(Some(&line), std::future::pending::<()>());
            let _ = tokio::time::timeout(Duration::from_secs(1), waiting).await;
            let stepping = busy(std::future::pending::<()>());
            let _ = tokio::time::timeout(Duration::from_secs(1), stepping).await;
            done()
        }
    };
    let messages: Vec<_> = serve(pulse.clone(), probe(false, false), true, work)
        .into_inner()
        .collect()
        .await;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(!pulses.has_changed().unwrap());
    assert!(line.0.lock().unwrap().1.is_empty());
}

#[tokio::test]
async fn a_write_that_finished_with_nobody_waiting_is_not_handed_to_the_next() {
    let liveness = Liveness::default();
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let first = {
        let writes = Arc::clone(&writes);
        liveness.write(move || {
            held.recv().unwrap();
            writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Duration::ZERO)
        })
    };
    assert!(first.now_or_never().is_none());
    release.send(()).unwrap();
    let finished = || {
        liveness
            .writing
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|write| write.task.is_finished())
    };
    while !finished() {
        tokio::task::yield_now().await;
    }
    let second = {
        let writes = Arc::clone(&writes);
        liveness.write(move || {
            writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        })
    };
    assert!(second.await.is_none());
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_check_nobody_waits_on_is_not_handed_to_the_next() {
    let liveness = Liveness::default();
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let start = || {
        let started = Arc::clone(&started);
        move || {
            started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::pending::<Probed>().boxed()
        }
    };
    drop(liveness.check(start()));
    drop(liveness.check(start()));
    assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 2);
    let held = liveness.check(start());
    let _shared = liveness.check(start());
    assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 3);
    drop(held);
}
