use clap::{ArgMatches, Command};
use ployz_core::{Hint, MachineTarget, RpcError, ServiceSelector};

use crate::cli::{base, positional, value};
use crate::deploy::Approvals;
use crate::drain::{OldCopyEnd, Unconfirmed};
use crate::handlers::{Error, leaf_matches, route, runtime, store};
use crate::service_move::{MoveRefusal, ServiceMoveReport};

pub(in crate::handlers) fn move_copy(root: &ArgMatches) -> Result<(), Error> {
    let leaf = leaf_matches(root);
    let namespace = super::super::operator::scope(root)?;
    let typed = leaf
        .get_one::<String>("service")
        .ok_or_else(|| Error::usage("a Service is required"))?;
    let service = super::super::operator::current(
        ServiceSelector::parse(typed.as_str())?,
        namespace.as_ref(),
    )?;
    let to = MachineTarget::parse(
        leaf.get_one::<String>("to")
            .ok_or_else(|| Error::usage("--to is required"))?,
    )?;
    let from = leaf
        .get_one::<String>("from")
        .map(MachineTarget::parse)
        .transpose()?;
    let signed_versions = store::reachable(root)?.map(|store| store.into_backend().kept_versions());
    let context = leaf.get_one::<String>("context").map(String::as_str);
    runtime()?.block_on(async {
        let mut client = route::connect(leaf, context).await?;
        let Some(signed_versions) = signed_versions else {
            let refusal = client.check_move(&service, &to, from.as_ref()).await;
            return Err(refused(leaf, refusal));
        };
        let cancellation = crate::cancellation::on_ctrl_c();
        let report = client
            .move_copy(
                &service,
                &to,
                from.as_ref(),
                Approvals::kept(signed_versions),
                &cancellation,
            )
            .await
            .map_err(|refusal| refused(leaf, refusal))?;
        render(&report)
    })
}

fn refused(matches: &ArgMatches, refusal: MoveRefusal) -> Error {
    match refusal {
        MoveRefusal::Connect(error) => error.into(),
        refusal @ MoveRefusal::SignedOut { .. } => Error::from(RpcError::from(refusal))
            .hint(Hint::Next(crate::cli::rerun(matches, &["login"]))),
        refusal @ (MoveRefusal::Service(_)
        | MoveRefusal::Server(_)
        | MoveRefusal::System { .. }
        | MoveRefusal::Global { .. }
        | MoveRefusal::Volume { .. }
        | MoveRefusal::BindMount { .. }
        | MoveRefusal::WhichCopy { .. }
        | MoveRefusal::NoCopy { .. }
        | MoveRefusal::SameServer { .. }
        | MoveRefusal::TakesNoServices { .. }
        | MoveRefusal::OutsideRows { .. }
        | MoveRefusal::OutsideRegions { .. }
        | MoveRefusal::Stays { .. }
        | MoveRefusal::DoesNotFit { .. }
        | MoveRefusal::Failed { .. }
        | MoveRefusal::Cancelled) => RpcError::from(refusal).into(),
    }
}

fn render(report: &ServiceMoveReport) -> Result<(), Error> {
    let service = &report.service;
    crate::ui::finish(report, || {
        crate::ui::stream(format_args!(
            "{service}  moved to {}, {}",
            report.to.name,
            old_copy(report)
        ));
        if let Some(avoids) = &report.avoids {
            crate::ui::note(format!("{service} avoids {avoids}; moved anyway"));
        }
    })?;
    match report.old {
        OldCopyEnd::Stopped => Ok(()),
        OldCopyEnd::In { .. } | OldCopyEnd::Running { .. } => Err(Error::unavailable(format!(
            "the old copy of {service} is still on {}.",
            report.from.name
        ))),
    }
}

fn old_copy(report: &ServiceMoveReport) -> String {
    let from = &report.from.name;
    match &report.old {
        OldCopyEnd::Stopped => "old copy stopped  done".to_owned(),
        OldCopyEnd::Running { unconfirmed } => format!(
            "old copy left running on {from} ({}). The next deploy cleans it up.",
            not_confirmed(unconfirmed)
        ),
        OldCopyEnd::In { unconfirmed } => format!(
            "old copy still in rotation on {from} ({}). Both copies are serving; run the move again to stop it.",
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
        Unconfirmed::Cancelled => "the move was cancelled before it confirmed".to_owned(),
        Unconfirmed::Failed { detail } => detail.clone(),
    }
}

pub(in crate::handlers) fn move_command(command: Command) -> Command {
    store::scoped(base(
        command,
        "Move one copy of a Service to another Server: the new copy serves before the old one stops",
    ))
    .long_about("Start one copy of a replicated Service on --to from the image its copy runs, switch traffic to it, then stop the old copy. --from names the Server to take the copy from, and is needed only when the Service runs on more than one. Nothing is pinned: the next deploy spreads copies as it always does, and may move this one again. Run the move again when it stops after the new copy serves: it finishes that move first. Ctrl-C before the new copy serves leaves the old one running. A Service that mounts a volume moves with its volume: ployz volume move.")
    .arg(positional("service", true).help("Service name"))
    .arg(value("to", None).required(true).help("Server to move the copy to"))
    .arg(value("from", None).help("Server to take the copy from, when the Service runs on several"))
}
