//! The terminal side of Global catch-up after a join: progress, warnings and the
//! follow-up failure.

use ployz_core::{Hint, Machine, QualifiedService};

use crate::connect::Client;
use crate::failure::Failure;
use crate::global_catch_up::{CatchUpError, CatchUpFact, catch_up_globals};

pub(crate) fn joined_catch_up_error(
    error: CatchUpError,
    server: &Machine,
    command: impl Fn(&[&str]) -> crate::cli::Rerun,
) -> Failure {
    let message = if error.cause.is_interrupted() {
        "Server joined; Global catch-up was interrupted. It remains a Cluster member."
    } else {
        "Server joined, but Global catch-up is incomplete; it remains a Cluster member."
    };
    let mut failure = error.cause.context(message);
    for identity in error.unresolved {
        let hint = if identity == QualifiedService::system_ingress() {
            command(&[
                "server",
                "set",
                &server.id.to_string(),
                "--accepts-ingress=true",
            ])
        } else {
            command(&["private-access", "on", "--auth-key-stdin"])
        };
        failure = failure.hint(Hint::from(hint));
    }
    failure
}

/// Follow target-only catch-up with the shared progress block.
pub(crate) async fn follow_globals(
    client: &mut Client,
    assigned: &Machine,
) -> Result<(), CatchUpError> {
    use crate::ui::progress::{Disposition, Frame, Progress, Row, Run, State, Subject, Timing};
    let signal = match crate::cancellation::interrupted() {
        Ok(signal) => signal,
        Err(error) => return Err(CatchUpError::new(error.into(), Vec::new())),
    };
    let mut frame = Frame {
        run: Run::CatchUp(assigned.id),
        title: format!("Starting Globals on {}", assigned.name),
        rows: Vec::new(),
        notices: Vec::new(),
        held_back: ployz_core::RegionWait::default(),
    };
    let mut progress = Progress::start(frame.clone());
    let mut legacy = Vec::new();
    let result = catch_up_globals(client, assigned, &signal, |fact| {
        let (identity, state) = match fact {
            CatchUpFact::Legacy(services) => {
                legacy = services;
                return;
            }
            CatchUpFact::Identified(services) => {
                frame.rows = services
                    .into_iter()
                    .map(|service| Row {
                        subject: Subject::ServiceOnServer {
                            service,
                            machine: assigned.id,
                            server: assigned.name.to_string(),
                        },
                        state: State::Pending,
                        detail: None,
                        timing: Timing::Unavailable,
                    })
                    .collect();
                progress.update(frame.clone());
                return;
            }
            CatchUpFact::Creating(service) => (
                service,
                State::Running(ployz_store::RowPhase::CreatingContainer),
            ),
            CatchUpFact::Excluded(service) => (service, State::Excluded),
            CatchUpFact::Running(service) => (service, State::ObservedRunning),
            CatchUpFact::Failed(service) => (service, State::Failed),
        };
        if let Some(row) = frame.rows.iter_mut().find(|row| {
            matches!(&row.subject, Subject::ServiceOnServer { service, .. } if service == &identity)
        }) {
            if matches!(row.timing, Timing::Unavailable) {
                row.timing = Timing::Started(std::time::SystemTime::now());
            }
            if !matches!(state, State::Running(_) | State::Pending)
                && let Timing::Started(at) = row.timing
            {
                row.timing = Timing::Finished(at.elapsed().unwrap_or_default());
            }
            row.state = state;
            row.detail = None;
        }
        progress.update(frame.clone());
    })
    .await;
    if result.is_err() {
        for row in &mut frame.rows {
            if matches!(row.state, State::Pending | State::Running(_)) {
                row.state = State::NotAttempted;
            }
        }
    }
    progress.finish(
        frame,
        if signal.is_cancelled() {
            Disposition::LocalInterrupted
        } else {
            Disposition::Settled
        },
    );
    for service in legacy {
        crate::ui::warn(format!(
            "{} won't run `{service}`: it runs on every Server, as Compose made it before \
             0.1.2-beta.42, and a joining Server gets no copy. Remove it and add it back to run \
             it with a replica count.",
            assigned.name
        ));
    }
    result
}
