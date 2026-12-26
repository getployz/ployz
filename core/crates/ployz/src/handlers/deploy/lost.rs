//! The Services only a Server that is gone ran, as commands name them, and the yes a person
//! gives before `ployz deploy` starts them on another Server.

use std::collections::{BTreeMap, BTreeSet};

use ployz_client::lost::{Held, Lost, Seen, Unsure};
use ployz_core::patch::confirm::{SignedLine, signed_lines};
use ployz_core::patch::{Base, Patch, ServiceChange};
use ployz_core::{Hint, Place, ResolvedServiceSpec, RpcError};

use super::super::Error;
use super::super::authoring::{Authoring, acting_as_agent, sealed_here};
use super::run::{Asked, show};
use crate::ui;

const LEFT_THERE: &str = "Any files kept outside a volume stay on the old Server.";

/// The specs of the lost Services this deploy starts again: those a person at a terminal
/// says yes to, and with `--plan` those it would ask about. The rest of the deploy goes on
/// without the ones they turn down, and one `patch` removes isn't asked about. `--yes` doesn't
/// stand in for the person: a Server that is only cut off still runs its Services,
/// which would then run twice.
///
/// # Errors
/// When a Service named on the command line can't start again, or nobody can say yes to it.
pub(super) fn agreed(
    authoring: &Authoring,
    asked: &Asked,
    patch: &Patch,
) -> Result<Vec<ResolvedServiceSpec>, Error> {
    let named = !asked.only.is_empty();
    let (starting, held): (Vec<&Lost>, Vec<&Lost>) = (authoring.lost.iter().flatten())
        .filter(|lost| asked.names(&lost.service_id, &lost.service))
        .filter(|lost| {
            let staged = patch.services().get(&lost.service_id);
            !matches!(staged, Some(ServiceChange::Remove { .. }))
        })
        .partition(|lost| match lost.held {
            None => true,
            Some(Held::Stopped) => named,
            Some(Held::Data { .. } | Held::Image | Held::Preview) => false,
        });
    for lost in held {
        if named {
            return Err(Error::conflict(format!(
                "{} Nothing was deployed.",
                why_held(lost)
            )));
        }
        ui::warn(why_held(lost));
    }
    if starting.is_empty() {
        return Ok(Vec::new());
    }
    for line in only_ran(&starting) {
        ui::warn(line);
    }
    let services = listed(&starting);
    if asked.plan {
        ui::warn(LEFT_THERE);
    } else {
        let next = Hint::Next("ployz deploy at a terminal, without --yes".to_owned());
        match says(ui::unasked(), acting_as_agent(), asked.yes, named) {
            Says::Person => {}
            Says::Nobody { refuse: true } => {
                return Err(Error::from(RpcError::approval_required(format!(
                    "{services} can start on another Server only after a person says yes at a terminal. Nothing was deployed."
                )))
                .hint(next));
            }
            Says::Nobody { refuse: false } => {
                ui::warn(format!(
                    "This deploy leaves out {services}: a person has to say yes to that at a terminal."
                ));
                ui::hint(&next);
                return Ok(Vec::new());
            }
        }
        review(authoring, &starting);
        ui::warn(LEFT_THERE);
        if !starting.iter().all(|lost| lost.server_left) {
            ui::warn(
                "If the old Server is only cut off, both copies run until it's back and you deploy again.",
            );
        }
        let agreed = ui::offer(
            &format!("Start {services} on another Server?"),
            |unasked| {
                Error::from(RpcError::approval_required(format!(
                    "Starting {services} on another Server needs a person's yes ({unasked})."
                )))
            },
            "Nothing was deployed.",
        )?;
        if !agreed {
            return Ok(Vec::new());
        }
    }
    Ok(starting.iter().map(|lost| lost.spec.clone()).collect())
}

/// Who can say yes to starting a lost Service again.
#[derive(Debug, Eq, PartialEq)]
enum Says {
    Person,
    /// The deploy goes on without it, or refuses when it was asked for by name.
    Nobody {
        refuse: bool,
    },
}

fn says(unasked: Option<ui::Unasked>, agent: bool, yes: bool, named: bool) -> Says {
    match unasked.is_some() || agent || yes {
        true => Says::Nobody { refuse: named },
        false => Says::Person,
    }
}

/// Print what the person's key signs to start `starting`: image, domains, variables, and
/// each secret by name. That no listed Service has a secret's identity goes unsaid, since each
/// one's own secrets come back with it.
fn review(authoring: &Authoring, starting: &[&Lost]) {
    let mut patch = Patch::empty(authoring.namespace.clone());
    let mut ids = BTreeMap::new();
    for lost in starting {
        patch.put_new(lost.spec.to_requested());
        ids.insert(lost.service.to_string(), lost.service_id);
    }
    let base: Base = authoring.base();
    let lines = signed_lines(&patch, &base, &sealed_here(&authoring.config))
        .into_iter()
        .filter(|line| !matches!(line, SignedLine::Saved { .. }))
        .map(|line| line.returning(&ids))
        .collect();
    show(lines, &patch, &base);
}

/// A sentence for each Server on what only it ran of `lost`.
pub(crate) fn only_ran(lost: &[&Lost]) -> Vec<String> {
    let mut servers = BTreeMap::<_, Vec<&Lost>>::new();
    for service in lost {
        (servers.entry((service.server_left, &service.server)))
            .or_default()
            .push(service);
    }
    (servers.into_iter())
        .map(|((left, server), services)| {
            let gone = match left {
                true => "which left the Cluster",
                false => "which isn't answering",
            };
            format!("{} ran only on {server}, {gone}.", listed(&services))
        })
        .collect()
}

/// A sentence for each Server of `unsure` that may be off, whose Services aren't listed.
pub(crate) fn cant_tell(unsure: &[Unsure]) -> Vec<String> {
    (unsure.iter())
        .filter_map(|Unsure { server, seen }| match seen {
            Seen::Up => None,
            Seen::Silent => Some(format!(
                "{server} isn't answering. If it's off, run ployz deploy in about 5 minutes to start what only it ran on another Server."
            )),
            Seen::OutOfReach => Some(format!(
                "{server} isn't answering, and Ployz can't tell from here whether it's off. What only it ran isn't listed."
            )),
        })
        .collect()
}

/// Why a deploy doesn't start `lost`, and what to do about it.
pub(crate) fn why_held(lost: &Lost) -> String {
    let Lost {
        service, server, ..
    } = lost;
    match &lost.held {
        Some(Held::Data { volumes }) => {
            let back = match lost.server_left {
                true => String::new(),
                false => format!(" Bring {server} back to run it."),
            };
            format!(
                "{service} can't start on another Server: its data ({}) is on {server}.{back} Any backups in your bucket are safe. Restoring them to another Server comes in a later release.",
                volumes.join(", ")
            )
        }
        Some(Held::Image) => format!(
            "{service} can't start on another Server: only {server} had its image. Build it again, then deploy."
        ),
        Some(Held::Preview) => format!(
            "{service} ran only on {server}. The next push to its pull request starts it on another Server."
        ),
        Some(Held::Stopped) | None => format!(
            "{service} was stopped on {server}, so it stays off. To start it on another Server: ployz deploy {service}"
        ),
    }
}

/// The names of `lost`: `api`, `api and web`, `api, db and web`.
pub(crate) fn listed(lost: &[&Lost]) -> String {
    let names: BTreeSet<&str> = lost.iter().map(|lost| lost.service.as_str()).collect();
    let mut names: Vec<&str> = names.into_iter().collect();
    match names.pop() {
        Some(last) if names.is_empty() => last.to_owned(),
        Some(last) => format!("{} and {last}", names.join(", ")),
        None => String::new(),
    }
}

/// The deploy of the Environment `lost` was in.
pub(crate) fn deploy_command(lost: &Lost) -> String {
    match lost.namespace.place() {
        Place::Environment {
            project,
            environment,
            ..
        } => format!("ployz deploy --project {project} --env {environment}"),
        Place::Preview { .. } | Place::System | Place::Bare { .. } => "ployz deploy".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Server that is only cut off from an unattended run still runs its Services.
    #[test]
    fn no_yes_ci_or_agent_starts_a_lost_service() {
        for (unasked, agent, yes) in [
            (None, false, true),
            (None, true, false),
            (Some(ui::Unasked::Ci), false, true),
            (Some(ui::Unasked::NoTerminal), false, true),
            (Some(ui::Unasked::Json), false, false),
        ] {
            for named in [false, true] {
                let nobody = Says::Nobody { refuse: named };
                assert_eq!(says(unasked, agent, yes, named), nobody);
            }
        }
        assert_eq!(says(None, false, false, true), Says::Person);
    }
}
