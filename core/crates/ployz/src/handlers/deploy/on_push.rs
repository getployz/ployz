//! Deploy on push in `ployz deploy`: what the person approves of it before they sign, and the
//! first build of a Service added from GitHub.

use std::collections::BTreeMap;
use std::time::Duration;

use clap::ArgMatches;
use ployz_client::patch::Deployed;
use ployz_client::push_rules::{self, SignedRule};
use ployz_client::staging::{Ship, ShipState};
use ployz_core::authority::{AddedFromGithub, RuleSummary, Signer, SourceSummary};
use ployz_core::patch::{Overlay, Patch};
use ployz_core::{ServiceName, pending_image};
use serde_json::json;

use super::super::authoring::Authoring;
use super::super::{Error, joined};
use crate::ui::{self, Done, Follow};

const POLL: Duration = Duration::from_secs(3);
/// How long Ployz Cloud may take over a build before this command stops watching it.
const WATCHED: Duration = Duration::from_secs(60 * 60);

/// How the first build of a Service added from GitHub went.
#[derive(serde::Serialize)]
pub(super) struct FirstBuild {
    service: ServiceName,
    #[serde(flatten)]
    ship: Ship,
}

impl FirstBuild {
    pub(super) fn live(&self) -> bool {
        matches!(self.ship.state, ShipState::Live | ShipState::Unchanged)
    }
}

/// Take each new Service that builds from GitHub out of `patch`: its first build starts it.
pub(super) async fn added(
    authoring: &Authoring,
    patch: &mut Patch,
) -> Result<Vec<AddedFromGithub>, Error> {
    let unbuilt: Vec<_> = (patch.new_services().iter())
        .filter(|spec| spec.container.image == pending_image(&spec.name))
        .cloned()
        .collect();
    if unbuilt.is_empty() {
        return Ok(Vec::new());
    }
    let mut sources = authoring.staging.sources(&authoring.namespace).await?;
    Ok((unbuilt.into_iter())
        .filter_map(|spec| {
            let source = sources.remove(&spec.name)?;
            patch.drop_new(&spec.name);
            Some(AddedFromGithub { spec, source })
        })
        .collect())
}

/// What a deploy that lands as `landed` and starts `added` signs for deploy on push.
pub(super) async fn review(
    authoring: &mut Authoring,
    landed: &Overlay,
    added: &[AddedFromGithub],
) -> Result<Vec<RuleSummary>, Error> {
    let base = authoring.base();
    Ok(push_rules::review(
        &mut authoring.client,
        &authoring.namespace,
        (&base, landed),
        added.to_vec(),
    )
    .await?)
}

/// `rule` as the person who signs it reads it, in full for the Services in `added`.
pub(super) fn lines(rule: &RuleSummary, added: &[AddedFromGithub]) -> Vec<String> {
    let SourceSummary::Github {
        repository, branch, ..
    } = &rule.source
    else {
        return Vec::new();
    };
    if rule.ended {
        return vec![format!("Deploy on push ends for {repository} {branch}.")];
    }
    let names: Vec<_> = rule.services.iter().map(|service| &service.name).collect();
    let ships = format!("Deploy on push: {repository} {branch} → {}", joined(&names));
    let new: Vec<_> = (rule.services.iter())
        .filter(|service| added.iter().any(|added| added.spec.name == service.name))
        .collect();
    if new.is_empty() {
        return vec![ships];
    }
    let mut lines = vec![format!(
        "{ships}. Anyone who can push to {branch} can ship to {}.",
        if names.len() == 1 { "it" } else { "them" }
    )];
    lines.extend(
        new.iter()
            .map(|service| format!("  {} builds {}", service.name, service.builds)),
    );
    lines
}

/// Name each Server that didn't take a signed rule.
pub(super) fn warn_missed(rules: &[SignedRule]) {
    let mut missed = BTreeMap::new();
    for server in rules.iter().flat_map(|rule| &rule.handed_out.missed) {
        let name =
            (server.name.as_ref()).map_or_else(|| server.machine.to_string(), ToString::to_string);
        missed.entry(name).or_insert(&server.message);
    }
    for (name, why) in missed {
        ui::warn(format!(
            "{name} missed the new deploy on push settings and takes them from your other servers once it's back: {why}"
        ));
    }
}

/// Sign what `added` ship under, then have Ployz Cloud build and deploy each one's branch.
pub(super) async fn first_builds(
    authoring: &mut Authoring,
    added: Vec<AddedFromGithub>,
    signer: &Signer,
) -> Vec<FirstBuild> {
    let names: Vec<ServiceName> = added.iter().map(|added| added.spec.name.clone()).collect();
    let covered =
        push_rules::cover(&mut authoring.client, &authoring.namespace, added, signer).await;
    let unsigned = match covered {
        Ok(rules) => {
            warn_missed(&rules);
            None
        }
        Err(error) => Some(ployz_core::error_chain::row(&error)),
    };
    let mut builds = Vec::new();
    for service in names {
        let ship = match &unsigned {
            Some(why) => failed(why.clone()),
            None => match authoring
                .staging
                .ship(&authoring.namespace, &service, true)
                .await
            {
                Ok(Some(ship)) => ship,
                Ok(None) => failed("Only Ployz Cloud builds from GitHub.".to_owned()),
                Err(error) => failed(ployz_core::error_chain::row(&error)),
            },
        };
        builds.push(FirstBuild { service, ship });
    }
    if builds.iter().any(|build| under_way(build.ship.state)) {
        ui::note("Building in Ployz Cloud. It goes on if you stop this command.");
    }
    let until = tokio::time::Instant::now() + WATCHED;
    for build in &mut builds {
        while under_way(build.ship.state) && tokio::time::Instant::now() < until {
            tokio::time::sleep(POLL).await;
            // One unanswered read isn't how the build ended.
            let Ok(Some(now)) =
                (authoring
                    .staging
                    .ship(&authoring.namespace, &build.service, false))
                .await
            else {
                continue;
            };
            if now.state == ShipState::Building && build.ship.state != ShipState::Building {
                ui::note(format!("{} builds{}", build.service, at(&now)));
            }
            build.ship = now;
        }
    }
    builds
}

fn under_way(state: ShipState) -> bool {
    matches!(state, ShipState::Waiting | ShipState::Building)
}

fn failed(reason: String) -> Ship {
    Ship {
        state: ShipState::Failed,
        commit: None,
        reason: Some(reason),
    }
}

/// ` at 1a2b3c4`, when the build's commit is known.
fn at(ship: &Ship) -> String {
    (ship.commit.as_ref())
        .and_then(|commit| commit.get(..7))
        .map_or_else(String::new, |commit| format!(" {commit}"))
}

/// Say how each first build ended.
pub(super) fn tell(builds: &[FirstBuild]) {
    for build in builds {
        let FirstBuild { service, ship } = build;
        let reason = ship.reason.as_deref().unwrap_or_default();
        match ship.state {
            ShipState::Live | ShipState::Unchanged if reason.is_empty() => {
                ui::note(format!("{service} is live{}.", at(ship)));
            }
            ShipState::Live | ShipState::Unchanged => {
                ui::warn(format!("{service} is live{}. {reason}", at(ship)));
            }
            ShipState::Waiting | ShipState::Building => {
                ui::warn(format!("{service} is still building in Ployz Cloud."));
            }
            ShipState::Failed | ShipState::Unknown if reason.is_empty() => {
                ui::warn(format!("{service} didn't go live."));
            }
            ShipState::Failed | ShipState::Unknown => {
                ui::warn(format!("{service} didn't go live. {reason}"));
            }
        }
    }
}

/// The rules a deploy signed, as its JSON answer names them.
pub(super) fn answer(deployed: &Deployed) -> serde_json::Value {
    (deployed.rules.iter())
        .map(|rule| json!({ "rule": rule.summary, "handed_out": rule.handed_out }))
        .collect()
}

/// Answer a deploy that only built what was added from GitHub.
pub(super) fn finish(
    root: &ArgMatches,
    authoring: &Authoring,
    builds: &[FirstBuild],
    out: Follow,
) -> Result<Done, Error> {
    let namespace = &authoring.namespace;
    let live = builds.iter().all(FirstBuild::live);
    let answer = json!({ "namespace": namespace, "deployed": live, "first_builds": builds });
    let names: Vec<_> = builds.iter().map(|build| &build.service).collect();
    match live {
        true => Ok(out.answer().done(
            &answer,
            format!("Deployed {} to {namespace}.", joined(&names)),
        )?),
        false => Err(out.answer().failed_after(
            answer,
            Error::partial().hint(crate::cli::Rerun::again(root)),
        )),
    }
}
