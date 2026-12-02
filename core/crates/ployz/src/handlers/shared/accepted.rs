use clap::ArgMatches;
use ployz_store::{
    Admit, DeploymentId, DeploymentSummary, DeploymentView, EnvironmentRef, ShutDown,
};

use super::super::Error;
use super::super::deploy;
use super::super::store::{Store, mint};
use crate::cli::Rerun;

/// Whether removal Deployment `deployment` found no Server left to take it off, so
/// whatever ran is still on the Servers that ran it: "Left on old servers".
pub(in crate::handlers) fn left_on_old_servers(deployment: &DeploymentSummary) -> bool {
    matches!(deployment.outcome, Some(ployz_store::Outcome::Forgotten))
}

/// Take Environment `at` off the Servers: admit a removal Deployment under the
/// destructive review, bound to `version` when it names one; a Volume it deletes is
/// a person's yes first. Then run or follow it as `deploy` does.
pub(in crate::handlers) fn take_off(
    matches: &ArgMatches,
    store: &Store,
    at: &EnvironmentRef,
    version: Option<String>,
    events: Option<std::io::BufWriter<std::fs::File>>,
    out: &crate::ui::Follow,
) -> Result<(DeploymentView, Result<(), Error>), Error> {
    deploy::refuse_local_detach(matches, store)?;
    let id = DeploymentId::parse(mint())?;
    let admitted = store
        .confirming(version, |accept_volume_loss, version| {
            store.admit(&Admit::ShutDown(ShutDown {
                id: id.clone(),
                environment: at.clone(),
                version,
                accept_volume_loss,
            }))
        })
        .map_err(|error| store.accepting(error))?;
    let deploy::Shipped { view, ran, .. } =
        deploy::execute(matches, store, &admitted, None, events, out)?;
    Ok((view, ran))
}

/// Report a shutdown Deployment that didn't apply (yet), naming `again`, the
/// command that finishes it: exit 3, or 0 when `--detach` asked not to wait.
pub(in crate::handlers) fn unfinished(
    matches: &ArgMatches,
    view: &DeploymentView,
    ran: Result<(), Error>,
    again: &Rerun,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let done = out.reply(&crate::ui::Next::new(view, Some(again.line())), || {
        deploy::say_view(view);
    })?;
    not_applied(matches, ran, again.clone()).map(|()| done)
}

/// How a command ends after a removal Deployment didn't apply: how running it
/// failed, naming `again`, the command that finishes it; else exit 3, or 0 when
/// `--detach` asked not to wait.
pub(in crate::handlers) fn not_applied(
    matches: &ArgMatches,
    ran: Result<(), Error>,
    again: Rerun,
) -> Result<(), Error> {
    ran.map_err(|error| error.hint(again))
        .and_then(|()| match matches.get_flag("detach") {
            true => Ok(()),
            false => Err(Error::partial()),
        })
}
