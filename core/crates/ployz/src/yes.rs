//! A person's yes to a command that destroys something, asked in their own terminal:
//! y at the prompt, or `--yes` in a script. CI, agents and `PLOYZ_NO_PROMPT` get no
//! prompt, so without `--yes` they are refused, naming which stopped the question. Cloud
//! never asks a person for a yes: what a Server checks, this Device's key signs.

use clap::ArgMatches;
use ployz_core::RpcErrorCode;
use ployz_store::{DestructiveEffect, DestructiveKind};
use serde_json::json;

use crate::cli::Rerun;
use crate::failure::Failure;
use crate::ui;

/// The flags older scripts pass for a yes. Each means `--yes` for one more release.
const OLDER_YES: [&str; 3] = ["approval", "accept-volume-loss", "expect-version"];

/// Whether the command line already says yes: `--yes` (or `PLOYZ_AUTO_CONFIRM`), or
/// one of [`OLDER_YES`].
pub(crate) fn said(matches: &ArgMatches) -> bool {
    let yes = matches
        .try_get_one::<bool>("yes")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false);
    yes || OLDER_YES
        .iter()
        .any(|id| matches.try_get_many::<String>(id).ok().flatten().is_some())
}

/// Go ahead once the person says yes to `question`, after `lines` say what it does.
/// `nothing` is what prints when they say no, such as "Nothing removed.". Without
/// `--yes` in a run that can't ask, it refuses with `confirmation_required`, naming why
/// and `retry` with `--yes`.
pub(crate) fn ask(
    matches: &ArgMatches,
    lines: &[String],
    question: &str,
    nothing: &str,
    retry: Rerun,
) -> Result<(), Failure> {
    if said(matches) {
        return Ok(());
    }
    if ui::can_prompt() {
        for line in lines {
            ui::note(line);
        }
    }
    ui::confirm(
        question,
        |why| {
            Failure::detailed(
                RpcErrorCode::ConfirmationRequired,
                format!("{} {nothing}", unasked(question, why)),
                json!({ "asked": question, "does": lines }),
            )
            .hint(retry.without("approval").switch("yes"))
        },
        nothing,
    )
}

/// `Release Volume pg?` as the sentence a refusal opens with: `Release Volume pg needs
/// your yes, and there's no terminal to ask in.`
fn unasked(question: &str, why: ui::Unasked) -> String {
    format!(
        "{} needs your yes, and {why}.",
        question.trim_end_matches('?')
    )
}

/// `#5`, `#5 and #6`, `#5, #6 and #7`; None for no Deployments.
pub(crate) fn deployments(numbers: &[u64]) -> Option<String> {
    let (last, rest) = numbers.split_last()?;
    let named = |number: &u64| format!("#{number}");
    Some(match rest {
        [] => named(last),
        _ => format!(
            "{} and {}",
            rest.iter().map(named).collect::<Vec<_>>().join(", "),
            named(last)
        ),
    })
}

pub(crate) fn line(effect: &DestructiveEffect) -> String {
    let name = &effect.name;
    match effect.kind {
        DestructiveKind::RemovesService => format!("removes Service {name}"),
        DestructiveKind::DeletesVolume => format!("deletes Volume {name} and its data"),
        DestructiveKind::DetachesVolume => match effect.path.split_once(".mounts.") {
            Some((service, _)) => format!("detaches Volume {name} from {service}"),
            None => format!("detaches Volume {name}"),
        },
        DestructiveKind::RemovesDomain => format!("removes domain {name}"),
        DestructiveKind::RemovesServer => format!("removes Server {name}"),
        DestructiveKind::RemovesMember => format!("removes member {name}"),
        DestructiveKind::ChangesRole => format!("changes the role of {name}"),
        DestructiveKind::RevokesInvite => format!("revokes the invite for {name}"),
        DestructiveKind::StopsService => format!("stops Service {name} until started again"),
        DestructiveKind::RestartsService => format!("restarts Service {name}"),
        DestructiveKind::UnprotectsEnvironment => format!("unprotects Environment {name}"),
        DestructiveKind::RemovesOrganization => format!("removes Organization {name}"),
        DestructiveKind::RestoresVolume => format!("restores Volume {name} to a snapshot"),
    }
}
