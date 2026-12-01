//! A person's yes to a command that destroys something, asked in their own terminal: y
//! at the prompt, or `--yes` in a script. Ployz Cloud decides what asks: its refusal
//! names `who: you` and the digest the command is sent again with once they say yes. A
//! Server removed through a Device, with no Cloud in the way, asks here. A run that has
//! no terminal and no `--yes` fails with exit 4, naming `--yes`.

use clap::ArgMatches;
use ployz_core::{RpcError, RpcErrorCode};
use ployz_store::{DestructiveEffect, DestructiveKind};
use serde_json::json;

use crate::cli::Rerun;
use crate::cloud::account::StoreCallError;
use crate::failure::Failure;
use crate::ui;

/// Whether the command line already says yes: `--yes`.
pub(crate) fn said(matches: &ArgMatches) -> bool {
    matches
        .try_get_one::<bool>("yes")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false)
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
    let unasked = |why| {
        format!(
            "{} needs your yes, and {why}.",
            question.trim_end_matches('?')
        )
    };
    confirm(
        matches,
        lines,
        (question, unasked),
        (nothing, json!({ "asked": question, "does": lines })),
        retry,
    )
}

/// [`ask`], with `unasked` wording the refusal from why nothing could ask.
fn confirm(
    matches: &ArgMatches,
    lines: &[String],
    (question, unasked): (&str, impl FnOnce(ui::Unasked) -> String),
    (nothing, details): (&str, serde_json::Value),
    retry: Rerun,
) -> Result<(), Failure> {
    if said(matches) {
        return Ok(());
    }
    if ui::can_prompt() || !ui::json() {
        for line in lines {
            ui::note(line);
        }
    }
    ui::confirm(
        question,
        |why| {
            Failure::detailed(
                RpcErrorCode::ConfirmationRequired,
                format!("{} {nothing}", unasked(why)),
                details,
            )
            .hint(retry.switch("yes"))
        },
        nothing,
    )
}

/// Cloud's ask of a person's own `ployz`, as an `approval_required` refusal carries it.
#[derive(serde::Deserialize)]
struct Asked {
    who: String,
    /// The digest of the plan Cloud asks about, which the call is sent again with.
    approval: String,
    /// What Cloud calls the operation: `this removal of fra-1`.
    asked: String,
    #[serde(default)]
    effects: Vec<serde_json::Value>,
    /// Writes it loses that no effect names: a restore's since its copy's last sync.
    #[serde(default)]
    loses: Option<String>,
}

impl Asked {
    fn of(refused: &RpcError) -> Option<Self> {
        if refused.code.as_str() != ployz_core::APPROVAL_REQUIRED_CODE {
            return None;
        }
        serde_json::from_value::<Self>(refused.details.clone())
            .ok()
            .filter(|asked| asked.who == "you")
    }

    fn lines(&self) -> Vec<String> {
        self.effects
            .iter()
            .filter_map(|effect| serde_json::from_value::<DestructiveEffect>(effect.clone()).ok())
            .map(|effect| format!("It {}.", line(&effect)))
            .chain(self.loses.clone())
            .collect()
    }
}

/// Run `send` and, when Cloud asks the person first, ask them: on a yes, `send` runs
/// again carrying the digest of the plan they said yes to. Cloud runs it only while its
/// plan still has that digest, so a plan that moved since asks again. `retry` is the
/// command a refusal names with `--yes`; a refusal to ask is [`StoreCallError::Stopped`].
pub(crate) fn answered<T>(
    matches: &ArgMatches,
    retry: &Rerun,
    mut send: impl FnMut(Option<&str>) -> Result<T, StoreCallError>,
) -> Result<T, StoreCallError> {
    let mut approval: Option<String> = None;
    loop {
        let refused = match send(approval.as_deref()) {
            Err(StoreCallError::Refused(refused)) => refused,
            other => return other,
        };
        let Some(asked) = Asked::of(&refused) else {
            return Err(StoreCallError::Refused(refused));
        };
        if approval.as_deref() == Some(asked.approval.as_str()) {
            return Err(StoreCallError::Refused(refused));
        }
        let mut lines = asked.lines();
        if approval.is_some() {
            lines.insert(0, "What this does changed since your yes.".to_owned());
        }
        let what = &asked.asked;
        confirm(
            matches,
            &lines,
            (&format!("Go ahead with {what}?"), |why| {
                format!("{} needs your yes, and {why}.", sentence(what))
            }),
            ("Nothing ran.", refused.details.clone()),
            retry.clone(),
        )
        .map_err(StoreCallError::Stopped)?;
        approval = Some(asked.approval);
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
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
