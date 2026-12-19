//! `ployz server drain`: the CLI's face on [`crate::drain`]. It streams a line per step
//! and prints the report as `--json`.

use crate::drain::DrainClientExt as _;
use std::collections::BTreeMap;

use clap::ArgMatches;
use ployz_core::{Hint, MachineName, MachineTarget, QualifiedService, RpcError};
use serde_json::Value;

use super::target;
use crate::deploy::{Approvals, KeptVersions};
use crate::drain::{
    DrainError, DrainOutcome, DrainReport, DrainScope, DrainStep, Move, MoveFailure, OldCopyEnd,
    Remaining, ServiceDrain, ServicesRole, StayReason, Stop, Unconfirmed,
};
use crate::handlers::{Error, leaf_matches, route};

const NOTHING_MOVES_BACK: &str = "Turning the services role back on does not move anything back.";

pub(in crate::handlers) fn drain(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let selector = target(matches, "server")?;
    let target = MachineTarget::parse(selector)?;
    let scope = DrainScope::EveryNamespace;
    let context = matches.get_one::<String>("context").map(String::as_str);
    let device = super::holds_device_key(matches)?;
    crate::handlers::runtime()?.block_on(async {
        let mut client = route::connect_full(matches, context).await?;
        // As the SDK's drain does, each Server takes a copy this Device moves as its own.
        let approvals = if signs_moves(&client, device) {
            Approvals::default()
        } else {
            let moving = crate::drain::needing_versions(&mut client, &target, &scope)
                .await
                .map_err(|error| refusal(matches, error))?;
            let servers = client.machines().await?;
            let drained = crate::cluster::visible_machine(&target, &servers)?
                .machine
                .id;
            // A Server that could take a moved copy checks each kept version, so a version
            // its keys or the Service's floor refuse now stops the drain here.
            let probe = servers
                .iter()
                .find(|server| {
                    server.machine.id != drained
                        && server.machine.accepts_services
                        && server.invites_rpc()
                })
                .map(|server| server.machine.id);
            let kept = KeptVersions::new(
                client.clone(),
                servers.iter().map(|server| server.machine.id).collect(),
            );
            let mut unsigned: Vec<QualifiedService> = Vec::new();
            for (service, spec) in &moving {
                if !unsigned.contains(service)
                    && kept
                        .admitted(&service.namespace, spec, probe.as_ref())
                        .await
                        .is_none()
                {
                    unsigned.push(service.clone());
                }
            }
            if !unsigned.is_empty() {
                return Err(unsigned_moves(selector, &unsigned));
            }
            Approvals::kept(kept)
        };
        let cancellation = crate::cancellation::on_ctrl_c();
        let report = client
            .drain(&target, &scope, approvals, &cancellation, &mut show)
            .await
            .map_err(|error| refusal(matches, error))?;
        render(&report, out)
    })
}

fn show(step: DrainStep<'_>) {
    if went_wrong(step) {
        crate::ui::warn(step_line(step));
    } else {
        crate::ui::stream(format_args!("{}", step_line(step)));
    }
}

fn render(report: &DrainReport, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    if let Some(stop) = &report.stopped {
        crate::ui::warn(format!("Drain stopped: {stop}"));
    }
    let remaining = remaining(report);
    if let Err(warning) = &remaining {
        crate::ui::warn(warning.clone());
    }
    let mut json = serde_json::to_value(report).expect("a Drain report serializes");
    if let Value::Object(fields) = &mut json {
        fields.insert(
            "server".into(),
            crate::enrollment::output::machine_json_without_capabilities(&report.server),
        );
        fields.insert("note".into(), NOTHING_MOVES_BACK.into());
    }
    let done = out.reply(&json, || {
        if let Ok(line) = &remaining {
            crate::ui::stream(format_args!("{line}"));
        }
        crate::ui::note(NOTHING_MOVES_BACK);
    })?;
    if report.complete() {
        return Ok(done);
    }
    Err(incomplete(report))
}

fn incomplete(report: &DrainReport) -> Error {
    let server = &report.server.name;
    let mut stays = Vec::new();
    let mut left = Vec::new();
    for entry in &report.services {
        match &entry.outcome {
            DrainOutcome::Stays {
                reason: StayReason::LastIn,
            }
            | DrainOutcome::Failed {
                failure:
                    MoveFailure::Refused {
                        from: None,
                        reason: StayReason::LastIn,
                    },
                ..
            }
            | DrainOutcome::Held
            | DrainOutcome::Stays { .. } => stays.push(entry.service.to_string()),
            outcome if outcome.left_old_copy() => left.push(entry.service.to_string()),
            DrainOutcome::Moved { .. }
            | DrainOutcome::OldCopies { .. }
            | DrainOutcome::NothingToMove
            | DrainOutcome::Retired
            | DrainOutcome::NotRetired { .. }
            | DrainOutcome::Failed { .. }
            | DrainOutcome::Interrupted { .. }
            | DrainOutcome::NotAttempted => {}
        }
    }
    if !stays.is_empty() {
        return Error::conflict(format!("{} stays on {server}.", stays.join(", ")));
    }
    if !left.is_empty() {
        return Error::unavailable(format!(
            "an old copy of {} is left on {server}. The next drain cleans it up.",
            left.join(", ")
        ));
    }
    Error::partial()
}

/// Whether this caller can sign the copies a drain moves. Only a Device signs a user
/// Service's new copy, so a Management connection dialled as this CLI's Device can, as the
/// SDK's drain does. SSH and the local socket create only system Services, and any other
/// Management connection, a CI, agent or Cloud-minted key's, is an Operator. Plain TCP
/// says nothing about its caller, so its Server decides.
fn signs_moves(client: &crate::connect::Client, device: bool) -> bool {
    use crate::context::Transport;
    match client.connection().transport() {
        Transport::Management(_) => device,
        Transport::Tcp(_) => true,
        Transport::Ssh { .. } | Transport::Unix(_) => false,
    }
}

/// The refusal, before anything is turned off, for moves the caller can't sign and no Server
/// keeps a version of that a Server would still take.
fn unsigned_moves(server: &str, services: &[QualifiedService]) -> Error {
    let named: Vec<String> = services.iter().map(ToString::to_string).collect();
    Error::from(RpcError::conflict(format!(
        "{} can't move off {server}: no Server keeps a signed version of what runs there that your Servers still accept. Drain it from an approved Device.",
        named.join(", ")
    )))
}

/// A Drain's error as the CLI reports it. One that left services off names the command
/// that turns them back on.
fn refusal(matches: &ArgMatches, error: DrainError) -> Error {
    match error {
        // The CLI reports a connection failure with its own words.
        DrainError::Unchanged(Stop::Connect(error)) => error.into(),
        error @ DrainError::Unchanged(_) => RpcError::from(error).into(),
        DrainError::LeftOff { ref server, .. } | DrainError::MaybeOff { ref server, .. } => {
            let undo = crate::cli::rerun(
                matches,
                &["server", "set", server.as_str(), "--accepts-services=true"],
            );
            Error::from(RpcError::from(error)).hint(Hint::Undo(undo))
        }
    }
}

fn step_line(step: DrainStep<'_>) -> String {
    match step {
        DrainStep::ServicesOff {
            server,
            role: ServicesRole::TurnedOff,
        } => format!("Server {} no longer accepts Services.", server.name),
        DrainStep::ServicesOff {
            server,
            role: ServicesRole::AlreadyOff,
        } => format!("Server {} already accepts no Services.", server.name),
        DrainStep::Service { server, service } => line(service, &server.name),
    }
}

fn went_wrong(step: DrainStep<'_>) -> bool {
    match step {
        DrainStep::ServicesOff { .. } => false,
        DrainStep::Service { service, .. } => {
            service.outcome.failed() || service.outcome.left_old_copy()
        }
    }
}

/// The Engine's line for `entry`, then Cloud's line for the Volume it moved with it, if any.
fn line(entry: &ServiceDrain, server: &MachineName) -> String {
    let outcome = outcome_line(entry, server);
    match (&entry.outcome, &entry.volume, &entry.detail) {
        (DrainOutcome::Stays { .. }, _, _) | (_, None, _) | (_, _, None) => outcome,
        (_, Some(volume), Some(detail)) => {
            format!("{outcome}\n{}  {volume}: {detail}", entry.service)
        }
    }
}

fn outcome_line(entry: &ServiceDrain, server: &MachineName) -> String {
    let service = &entry.service;
    let (moves, ending) = match &entry.outcome {
        DrainOutcome::Retired => return format!("{service}: global, retired on {server}"),
        DrainOutcome::NotRetired { error } => {
            return format!("{service}: global, failed to retire on {server}: {error}");
        }
        DrainOutcome::Stays { reason } => {
            let why = match (&entry.volume, &entry.detail) {
                (Some(volume), Some(detail)) => format!("{volume}: {detail}"),
                (None, Some(detail)) => detail.clone(),
                (_, None) => reason.to_string(),
            };
            return format!("{service}  stays on {server} ({why})");
        }
        DrainOutcome::Held => {
            return format!(
                "{service}  stays on {server} (stopped by you; start or remove it first)"
            );
        }
        DrainOutcome::NothingToMove => return format!("{service}: nothing to move"),
        DrainOutcome::NotAttempted => return format!("{service}: not attempted"),
        DrainOutcome::Moved { moves } => {
            return moves
                .iter()
                .map(|step| moved(service, server, step))
                .collect::<Vec<_>>()
                .join("\n");
        }
        DrainOutcome::OldCopies { ends } => {
            return ends
                .iter()
                .map(|end| format!("{service}  {}", old_copy(server, end)))
                .collect::<Vec<_>>()
                .join("\n");
        }
        DrainOutcome::Failed { moves, failure } => (moves, format!("failed: {failure}")),
        DrainOutcome::Interrupted { moves } => (moves, "interrupted".to_owned()),
    };
    let mut counts = BTreeMap::<(&MachineName, &MachineName), usize>::new();
    for step in moves {
        *counts.entry((&step.from.name, &step.to.name)).or_default() += 1;
    }
    let mut parts = Vec::new();
    if !counts.is_empty() {
        let routes = counts
            .iter()
            .map(|((from, to), count)| format!("{count} from {from} to {to}"))
            .collect::<Vec<_>>();
        parts.push(format!("moved {}", routes.join(", ")));
    }
    parts.push(ending);
    format!("{service}: {}", parts.join("; "))
}

fn moved(service: &QualifiedService, server: &MachineName, step: &Move) -> String {
    format!(
        "{service}  moved to {}, {}",
        step.to.name,
        old_copy(server, &step.old)
    )
}

fn old_copy(server: &MachineName, end: &OldCopyEnd) -> String {
    match end {
        OldCopyEnd::Stopped => "old copy stopped  done".to_owned(),
        OldCopyEnd::Running { unconfirmed } => format!(
            "old copy left running on {server} ({}). The next drain cleans it up.",
            not_confirmed(unconfirmed)
        ),
        OldCopyEnd::In { unconfirmed } => format!(
            "old copy still in rotation on {server} ({}). Both copies are serving. The next drain cleans it up.",
            not_confirmed(unconfirmed)
        ),
    }
}

fn not_confirmed(unconfirmed: &Unconfirmed) -> String {
    match unconfirmed {
        Unconfirmed::Proxies { servers } => {
            let names = servers
                .iter()
                .map(|server| server.name.to_string())
                .collect::<Vec<_>>();
            if let [one] = names.as_slice() {
                format!("proxy on {one} did not confirm")
            } else {
                format!("proxies on {} did not confirm", names.join(", "))
            }
        }
        Unconfirmed::Cancelled => "the drain was cancelled before it confirmed".to_owned(),
        Unconfirmed::Failed { detail } => detail.clone(),
    }
}

/// What still runs on the Server, or the warning that nobody could look.
fn remaining(report: &DrainReport) -> Result<String, String> {
    let server = &report.server.name;
    match &report.remaining {
        Remaining::Observed { services, .. } if services.is_empty() => {
            Ok(format!("Nothing runs on {server} now."))
        }
        Remaining::Observed { services, .. } => Ok(format!(
            "Still on {server}: {}",
            services
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
        Remaining::Unobserved { error } => Err(format!(
            "Cannot observe Services on Server {server}: {error}"
        )),
    }
}

#[cfg(test)]
#[path = "drain_tests.rs"]
mod tests;
