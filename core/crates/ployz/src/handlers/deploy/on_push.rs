//! Deploy on push in `ployz deploy`: what the person approves of it before they sign, and the
//! first build of a Service added from GitHub.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use clap::ArgMatches;
use ployz_client::drive::RuleHandedOut;
use ployz_client::patch::{Deployed, PatchDeployError};
use ployz_client::push_rules::{self, PushTerms, SignedRule};
use ployz_client::staging::{Ship, ShipState};
use ployz_core::authority::{AddedFromGithub, RuleSummary, ServiceSource, Signer, SourceSummary};
use ployz_core::patch::{Base, Overlay, Patch, overlay};
use ployz_core::{
    MachineId, MachineObservation, RequestedServiceSpec, ResolvedServiceSpec, ServiceName,
    pending_image,
};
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
/// One whose name is taken is refused as any new Service is, such as a draft that stayed staged
/// after it went live: its old settings would replace the ones it runs with.
pub(super) async fn added(
    authoring: &Authoring,
    patch: &mut Patch,
    returning: &[ResolvedServiceSpec],
) -> Result<Vec<AddedFromGithub>, Error> {
    let drafts = Drafts::of(patch, &authoring.base().returning(returning));
    if drafts.unbuilt.is_empty() {
        return Ok(Vec::new());
    }
    authoring.refuse_unread(&drafts.landed)?;
    super::super::review::refuse_conflicts(&drafts.landed.conflicts)?;
    let sources = authoring.staging.sources(&authoring.namespace).await?;
    Ok(drafts.take_out(patch, sources))
}

/// The new Services of a Patch that no build has made an image for.
struct Drafts {
    unbuilt: Vec<RequestedServiceSpec>,
    /// The Patch they are in, with the conflicts of theirs alone.
    landed: Overlay,
}

impl Drafts {
    fn of(patch: &Patch, base: &Base) -> Self {
        let unbuilt: Vec<_> = (patch.new_services().iter())
            .filter(|spec| spec.container.image == pending_image(&spec.name))
            .cloned()
            .collect();
        let mut landed = overlay(patch, base);
        (landed.conflicts)
            .retain(|conflict| unbuilt.iter().any(|spec| spec.name == conflict.service));
        Self { unbuilt, landed }
    }

    /// Take out of `patch` each that builds from one of `sources`, and any that already runs.
    fn take_out(
        self,
        patch: &mut Patch,
        mut sources: BTreeMap<ServiceName, ServiceSource>,
    ) -> Vec<AddedFromGithub> {
        let mut added = Vec::new();
        for spec in self.unbuilt {
            let lands = (self.landed.targets.iter()).find(|target| target.spec.name == spec.name);
            let waits_for_a_build =
                lands.is_none_or(|target| target.spec.container.image == spec.container.image);
            if lands.is_some_and(|target| target.settled) {
                patch.drop_new(&spec.name);
            } else if waits_for_a_build && let Some(source) = sources.remove(&spec.name) {
                patch.drop_new(&spec.name);
                added.push(AddedFromGithub { spec, source });
            }
        }
        added
    }
}

/// What a deploy that lands on `base` as `landed` and starts `added` signs for deploy on push,
/// while `staged` is all that is staged. Names each Server that didn't say which rules it holds
/// when it signs any.
pub(super) async fn review(
    authoring: &mut Authoring,
    (base, landed): (&Base, &Overlay),
    added: Vec<AddedFromGithub>,
    staged: &Patch,
) -> Result<PushTerms, Error> {
    let held = push_rules::held(&mut authoring.client, &authoring.live).await?;
    let kept = (authoring.lost.as_ref())
        .filter(|_| authoring.staging.in_cloud())
        .map(|lost| {
            (staged.new_services().iter().map(|spec| spec.name.clone()))
                .chain(lost.iter().map(|lost| lost.service.clone()))
                .collect()
        });
    let repositories = match held.rules.is_empty() {
        true => Vec::new(),
        false => authoring.staging.repositories().await,
    };
    let mut terms = PushTerms {
        added,
        kept,
        repositories,
        shown: None,
    };
    let rules = push_rules::review(
        &mut authoring.client,
        &authoring.namespace,
        (base, landed),
        &terms,
        &held,
    )
    .await?;
    if !rules.is_empty()
        && let Some(silent) = silent(&authoring.live.machines, &held.silent)
    {
        ui::warn(silent);
    }
    terms.shown = Some(rules);
    Ok(terms)
}

/// The Servers that didn't say which rules they hold, by name.
fn silent(machines: &[MachineObservation], silent: &BTreeSet<MachineId>) -> Option<String> {
    let names: Vec<_> = (machines.iter())
        .filter(|seen| silent.contains(&seen.machine.id))
        .map(|seen| &seen.machine.name)
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "{} didn't answer. Deploy on push changes there once {} back.",
            joined(&names),
            if names.len() == 1 { "it's" } else { "they're" }
        )
    })
}

/// `rule` as the person who signs it reads it, in full for the Services in `added`. One it lets
/// go of that isn't in `removed` was discarded before it ran.
pub(super) fn lines(
    rule: &RuleSummary,
    added: &[AddedFromGithub],
    removed: &[ServiceName],
) -> Vec<String> {
    let SourceSummary::Github {
        repository,
        renamed_from,
        branch,
        ..
    } = &rule.source
    else {
        return Vec::new();
    };
    if rule.ended {
        return vec![format!("Deploy on push ends for {repository} {branch}.")];
    }
    let names: Vec<_> = rule.services.iter().map(|service| &service.name).collect();
    let ships = format!("Deploy on push: {repository} {branch} → {}", joined(&names));
    let adds = |name: &ServiceName| added.iter().any(|added| added.spec.name == *name);
    let new: Vec<_> = (rule.services.iter())
        .filter(|service| adds(&service.name))
        .collect();
    let discarded = (rule.withdrawn.iter())
        .filter(|name| !removed.contains(name) && !adds(name))
        .map(|name| format!("  It ends for {name}, which was discarded."));
    let told = (renamed_from.iter())
        .map(|was| format!("  {repository} was {was} on GitHub."))
        .chain(discarded);
    if new.is_empty() {
        return std::iter::once(ships).chain(told).collect();
    }
    let mut lines = vec![format!(
        "{ships}. Anyone who can push to {branch} can ship to {}.",
        if names.len() == 1 { "it" } else { "them" }
    )];
    lines.extend(told);
    lines.extend(
        new.iter()
            .map(|service| format!("  {} builds {}", service.name, service.builds)),
    );
    lines
}

/// Why a deploy signed nothing. When the rules changed since they were shown, running it again
/// shows them as they are.
pub(super) fn refused(error: PatchDeployError, root: &ArgMatches) -> Error {
    let changed = matches!(error, PatchDeployError::RulesChanged);
    let refused = Error::from(error);
    match changed {
        true => refused.hint(crate::cli::Rerun::again(root)),
        false => refused,
    }
}

/// Name each Server that didn't take a signed rule.
pub(super) fn warn_missed(rules: &[SignedRule]) {
    for line in missed(rules.iter().map(|rule| &rule.handed_out)) {
        ui::warn(line);
    }
}

/// Each Server one of `handed_out` missed, once.
fn missed<'a>(handed_out: impl Iterator<Item = &'a RuleHandedOut>) -> Vec<String> {
    let mut missed = BTreeMap::new();
    for server in handed_out.flat_map(|rule| &rule.missed) {
        let name =
            (server.name.as_ref()).map_or_else(|| server.machine.to_string(), ToString::to_string);
        missed.entry(name).or_insert(&server.message);
    }
    (missed.into_iter())
        .map(|(name, why)| {
            format!(
                "{name} missed the new deploy on push settings and takes them from your other servers once it's back: {why}"
            )
        })
        .collect()
}

/// Sign what the Services added in `terms` ship under, for a deploy that starts nothing else.
pub(super) async fn cover(
    authoring: &mut Authoring,
    terms: &PushTerms,
    signer: &Signer,
) -> Result<(), PatchDeployError> {
    let rules =
        push_rules::cover(&mut authoring.client, &authoring.namespace, terms, signer).await?;
    warn_missed(&rules);
    Ok(())
}

/// Have Ployz Cloud build and deploy the branch of each Service added in `terms`, once the
/// rules they ship under are held.
pub(super) async fn first_builds(authoring: &mut Authoring, terms: &PushTerms) -> Vec<FirstBuild> {
    let names = terms.added.iter().map(|added| added.spec.name.clone());
    let mut builds = Vec::new();
    for service in names {
        let asked = (authoring.staging).ship(&authoring.namespace, &service, true);
        let ship = match asked.await {
            Ok(Some(ship)) => ship,
            Ok(None) => failed("Only Ployz Cloud builds from GitHub.".to_owned()),
            Err(error) => failed(ployz_core::error_chain::row(&error)),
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
    (ship.commit.as_ref()).map_or_else(String::new, |commit| format!(" at {}", commit.short()))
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
            ShipState::Failed => {
                ui::warn(format!("{service} didn't go live. {reason}").trim_end());
            }
            ShipState::Unknown => {
                ui::warn(format!("{service} may not be live. {reason}").trim_end());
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

#[cfg(test)]
mod tests {
    use ployz_client::drive::RuleMissed;
    use ployz_core::patch::ConflictKind;
    use ployz_core::{MachineName, Namespace, RuleId, ServiceId};

    use super::*;

    fn draft(name: &str) -> RequestedServiceSpec {
        let name = ServiceName::parse(name).unwrap();
        super::super::super::setting::draft(&name, &pending_image(&name))
    }

    fn sources(names: &[&str]) -> BTreeMap<ServiceName, ServiceSource> {
        (names.iter())
            .map(|name| {
                let source = serde_json::from_value(json!({
                    "repository": "acme/shop", "repository_id": 7, "owner_id": 8,
                    "branch": "main", "root_dir": ".",
                    "build": {"buildMethod": "railpack", "dockerfilePath": null, "command": null},
                }));
                (ServiceName::parse(*name).unwrap(), source.unwrap())
            })
            .collect()
    }

    /// Left in the Patch, it starts on an image nobody built. Once it runs, a draft of it that
    /// stayed staged would put its first settings back.
    #[test]
    fn a_service_from_github_starts_by_its_build_and_never_again_from_an_old_draft() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut plain = draft("db");
        plain.container.image = "postgres:18".into();
        patch.put_new(plain.clone());
        patch.put_new(draft("web"));

        let drafts = Drafts::of(&patch, &Base::of([], true));
        assert_eq!(drafts.landed.conflicts, []);
        let mut deploys = patch.clone();
        let added = drafts.take_out(&mut deploys, sources(&["web"]));
        let names: Vec<_> = added.iter().map(|added| added.spec.name.as_str()).collect();
        assert_eq!(names, ["web"]);
        assert_eq!(deploys.new_services(), [plain.clone()]);

        let running = |greeting: Option<&str>| {
            let mut built = draft("web");
            built.container.image = format!("ployz-build/web@sha256:{}", "2".repeat(64));
            built.container.environment.extend(greeting.map(|greeting| {
                let text = ployz_core::EnvValue::Text(greeting.into());
                ("GREETING".to_owned(), text)
            }));
            let id = ServiceId::parse("a".repeat(32)).unwrap();
            let server = ployz_client::global_fixtures::machine('1', "s1");
            let mut copy = ployz_client::global_fixtures::running_on(&server, 'c');
            let runs = built.to_resolved(id, Default::default()).unwrap();
            copy.try_update(|parts| parts.resolved_spec = runs.clone())
                .unwrap();
            Drafts::of(&patch, &Base::of([&runs], true).observing([&copy]))
        };
        let kinds: Vec<_> = (running(Some("changed since")).landed.conflicts.into_iter())
            .map(|conflict| conflict.kind)
            .collect();
        assert_eq!(kinds, [ConflictKind::Taken]);
        let mut deploys = patch.clone();
        let live = running(None).take_out(&mut deploys, sources(&["web"]));
        assert_eq!(live, []);
        assert_eq!(deploys.new_services(), [plain]);
    }

    /// Its rule lets go of a Service nobody runs, so its next push would do nothing, untold.
    #[test]
    fn a_service_a_deploy_takes_off_deploy_on_push_is_named_unless_the_deploy_removes_it() {
        let [api, db] = ["api", "db"].map(|name| ServiceName::parse(name).unwrap());
        let rule = RuleSummary {
            namespace: "shop--production".into(),
            source: SourceSummary::Github {
                repository: "acme/shop".into(),
                renamed_from: None,
                branch: "main".into(),
                workflow: String::new(),
                builder: String::new(),
                pinned: true,
            },
            servers: 1,
            ended: false,
            services: Vec::new(),
            withdrawn: vec![api, db.clone()],
            preview: None,
        };
        let lines = lines(&rule, &[], &[db]);
        let told: Vec<_> = lines.iter().filter(|line| line.contains("api")).collect();
        assert_eq!(told, ["  It ends for api, which was discarded."]);
        assert!(!lines.iter().any(|line| line.contains("db")), "{lines:?}");
    }

    #[test]
    fn each_server_that_missed_a_rule_or_stayed_silent_is_named_once() {
        let id = |digit: char| MachineId::parse(digit.to_string().repeat(32)).unwrap();
        let handed_out = || RuleHandedOut {
            rule: RuleId::from_bytes([5; 16]),
            generation: 2,
            branch: None,
            held: BTreeSet::from([id('1')]),
            missed: vec![RuleMissed {
                machine: id('2'),
                name: Some(MachineName::parse("s2").unwrap()),
                message: "it didn't answer".into(),
            }],
        };
        let rules = [handed_out(), handed_out()];
        let missed = missed(rules.iter());
        assert_eq!(missed.len(), 1, "{missed:?}");
        assert!(missed[0].starts_with("s2 missed the new deploy on push settings"));

        let machines = [('1', "s1"), ('2', "s2")].map(|(hex, name)| {
            let server = ployz_client::global_fixtures::machine(hex, name);
            MachineObservation::new(server, ployz_core::MembershipObservation::Up)
        });
        assert_eq!(silent(&machines, &BTreeSet::new()), None);
        let named = silent(&machines, &BTreeSet::from([id('2')])).unwrap();
        assert!(named.starts_with("s2 didn't answer."), "{named}");
    }
}
