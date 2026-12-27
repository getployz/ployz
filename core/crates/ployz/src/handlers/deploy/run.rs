//! Running `ployz deploy`: gather the Patch it ships, sign and roll it out, then drop from
//! staging what it deployed.

use std::collections::{BTreeMap, BTreeSet};

use clap::ArgMatches;
use ployz_client::deploy::lease::Held;
use ployz_client::patch::{Beside, Deployed, Unread, held_back, misplaced};
use ployz_core::authority::Signer;
use ployz_core::authority::deploy::content_addressed;
use ployz_core::patch::{Base, Change, Edit, Patch, ServiceChange, overlay};
use ployz_core::{
    DeployEvent, DeployOperation, DeployOutcome, DeployWarning, Hint, MachineId, OperationRow,
    OperationStatus, ResolvedServiceSpec, RpcError, RpcErrorCode, ServiceId, ServiceName,
};
use serde_json::json;

use super::super::authoring::{Authoring, Typed};
use super::super::setting::Setting;
use super::super::{Error, config_path, leaf_matches, runtime};
use super::on_push::{self, FirstBuild};
use crate::ui::{self, Done, Follow};

/// What `ployz deploy` was asked for beside what is staged.
pub(crate) struct Asked {
    /// Services to deploy alone, by name or Service ID; empty for all.
    pub(crate) only: Vec<String>,
    /// Inline `(SERVICE, Setting, value)` changes this deploy makes and doesn't stage.
    pub(crate) inline: Vec<(String, Setting, String)>,
    pub(crate) plan: bool,
    pub(crate) yes: bool,
    /// Whether it ships newer images for tags alone, leaving what is staged staged:
    /// `ployz update`.
    pub(crate) tags_only: bool,
}

impl Asked {
    /// What `ployz update` asks: the newest image of each tag the named Services run.
    fn update(matches: &ArgMatches) -> Self {
        Self {
            only: (matches.get_many::<String>("service").into_iter().flatten())
                .cloned()
                .collect(),
            inline: Vec::new(),
            plan: matches.get_flag("plan"),
            yes: false,
            tags_only: true,
        }
    }

    fn of(matches: &ArgMatches) -> Result<Self, Error> {
        let many = |id| {
            matches
                .get_many::<String>(id)
                .into_iter()
                .flatten()
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut inline = Vec::new();
        for (flag, setting) in [
            ("image", Setting::Image),
            ("start-command", Setting::Command),
        ] {
            for given in many(flag) {
                let (service, value) = given.split_once('=').ok_or_else(|| {
                    Error::usage(format!("--{flag} {given} needs SERVICE=VALUE."))
                })?;
                inline.push((service.to_owned(), setting.clone(), value.to_owned()));
            }
        }
        for given in many("var") {
            let (path, value) = given
                .split_once('=')
                .ok_or_else(|| Error::usage(format!("--var {given} needs SERVICE.NAME=VALUE.")))?;
            let (service, key) = path
                .split_once('.')
                .filter(|(_, key)| !key.is_empty())
                .ok_or_else(|| Error::usage(format!("--var {given} needs SERVICE.NAME=VALUE.")))?;
            inline.push((
                service.to_owned(),
                Setting::Var(key.to_owned()),
                value.to_owned(),
            ));
        }
        Ok(Self {
            only: many("service"),
            inline,
            plan: matches.get_flag("plan"),
            yes: matches.get_flag("yes"),
            tags_only: false,
        })
    }

    /// Whether this run may touch a Service: any of them, unless it was given some by name or ID.
    pub(super) fn names(&self, id: &ServiceId, name: &ServiceName) -> bool {
        self.only.is_empty()
            || (self.only.iter()).any(|typed| typed == name.as_str() || typed == id.as_str())
    }
}

pub(crate) fn deploy(root: &ArgMatches, out: Follow) -> Result<Done, Error> {
    super::super::unavailable::refuse_unbuilt(root, &super::UNBUILT.map(|(id, _)| id))?;
    run(root, Asked::of(leaf_matches(root))?, out)
}

/// `ployz update`: deploy the newest image of each tag, and nothing staged.
pub(crate) fn update(root: &ArgMatches, out: Follow) -> Result<Done, Error> {
    run(root, Asked::update(leaf_matches(root)), out)
}

fn run(root: &ArgMatches, asked: Asked, out: Follow) -> Result<Done, Error> {
    let config = config_path(leaf_matches(root))?;
    runtime()?.block_on(async {
        let mut authoring = match asked.tags_only {
            true => Authoring::open(root).await?,
            false => Authoring::open_with_lost(root).await?,
        };
        for line in super::lost::cant_tell(&authoring.unsure) {
            ui::warn(line);
        }
        let held = authoring.staged().await?;
        let staged = takes(&asked, &held);
        let (mut patch, from_staging) = shipped(&authoring, &staged, &held, &asked).await?;
        let namespace = authoring.namespace.clone();
        let mut tidied = tidied(&authoring, &asked);
        let placed = placed(&mut authoring, &asked, &patch, &tidied).await;
        tidied.retain(|id, _| !placed.contains(id));
        name_held_back(&mut authoring, &asked, &patch).await;
        let mut beside = Beside {
            tidied: tidied.keys().copied().collect(),
            placed,
            returning: super::lost::agreed(&authoring, &asked, &patch)?,
            ..Beside::default()
        };
        let added = on_push::added(&authoring, &mut patch, &beside.returning).await?;
        if patch.is_empty()
            && added.is_empty()
            && tidied.is_empty()
            && beside.placed.is_empty()
            && beside.returning.is_empty()
        {
            let said = match asked.tags_only {
                true => format!("Every tag in {namespace} already runs its newest image."),
                false => format!(
                    "Nothing to deploy in {namespace}: nothing is staged and every tag is current."
                ),
            };
            for name in mixed(&authoring, &asked) {
                ui::warn(format!(
                    "{name} runs more than one version. Deploy the one you want: ployz deploy --image {name}=<image>"
                ));
            }
            let unread = authoring.live.unread();
            return match left_behind(&authoring, unread, |id, name| asked.names(id, name)).await {
                Some(left) => nothing_deployed(&namespace, &left, out),
                None => Ok(out
                    .answer()
                    .done(&json!({ "namespace": namespace, "deployed": false }), said)?),
            };
        }
        let base = authoring.base().returning(&beside.returning);
        let landed = overlay(&patch, &base);
        authoring.refuse_unread(&landed)?;
        super::super::review::refuse_conflicts(&landed.conflicts)?;
        beside.push = on_push::review(&mut authoring, (&base, &landed), added, &held).await?;
        let push = &beside.push;
        let on_push: Vec<String> = (push.shown.iter().flatten())
            .flat_map(|rule| on_push::lines(rule, &push.added, &landed.removals))
            .collect();
        let removals = landed.removals;
        if asked.plan {
            let (landed, preview) =
                ployz_client::patch::preview(&mut authoring.client, &patch, &beside).await?;
            let steps: Vec<String> = (preview.iter())
                .flat_map(|preview| preview.operations.iter())
                .map(line)
                .collect();
            let changed: Vec<String> = (landed.targets.iter())
                .filter(|target| !target.settled)
                .map(|target| &target.spec.name)
                .chain(push.added.iter().map(|added| &added.spec.name))
                .map(ToString::to_string)
                .collect();
            return Ok(out.answer().reply(
                &json!({
                    "namespace": namespace,
                    "services": changed,
                    "removals": landed.removals,
                    "steps": steps,
                    "deploy_on_push": push.shown,
                    "lost": authoring.lost,
                    "unsure": authoring.unsure,
                }),
                || {
                    ui::stream(format!("Deploying {namespace} would:"));
                    for line in &steps {
                        ui::stream(format!("  {line}"));
                    }
                    on_push.iter().for_each(ui::stream);
                },
            )?);
        }
        on_push.iter().for_each(ui::note);
        let cleared = person_confirms(&from_staging, &authoring, asked.yes)?;
        if !cleared.asked() && !removals.is_empty() && !asked.yes {
            let named = super::super::joined(&removals);
            ui::confirm(
                &format!("Remove {named} from {namespace}?"),
                |unasked| {
                    Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        format!("This deploy removes {named} ({unasked})."),
                    )
                    .hint(crate::cli::Rerun::again(root).switch("yes"))
                },
                "Nothing was deployed.",
            )?;
        }
        let signer = signer(&config, &cleared)?;
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let cancellation = super::super::cancellation_on_ctrl_c();
        let no_first_copies = ployz_client::patch::FirstCopies::new();
        let deploying = ployz_client::patch::deploy(
            &mut authoring.client,
            &patch,
            &signer,
            &cancellation,
            Some(sender),
            &no_first_copies,
            &beside,
        );
        let telling = async {
            let mut told = BTreeSet::new();
            let mut kept = Vec::new();
            while let Some(event) = events.recv().await {
                tell(&event, &mut told);
                if let DeployEvent::Warning { warning } = event
                    && warning.leaves_a_copy_running()
                    && !kept.contains(&warning)
                {
                    kept.push(warning);
                }
            }
            kept
        };
        let (deployed, kept) = tokio::join!(deploying, telling);
        let deployed = deployed.map_err(|error| on_push::refused(error, root))?;
        let mut first_builds = Vec::new();
        if !push.added.is_empty() && deployed.as_ref().is_none_or(finished_everywhere) {
            if deployed.is_none() {
                (on_push::cover(&mut authoring, push, &signer).await)
                    .map_err(|error| on_push::refused(error, root))?;
            }
            first_builds = on_push::first_builds(&mut authoring, push).await;
            on_push::tell(&first_builds);
        }
        let Some(deployed) = deployed else {
            if !first_builds.is_empty() {
                return on_push::finish(root, &authoring, &first_builds, out);
            }
            let unread = authoring.live.unread();
            if let Some(left) =
                left_behind(&authoring, unread, |id, name| asked.names(id, name)).await
            {
                return nothing_deployed(&namespace, &left, out);
            }
            // A run that stopped after its last step, or a teammate, already shipped it.
            authoring
                .staging
                .update(&namespace, |current| {
                    ployz_core::patch::drop_shipped(current, &staged, &patch);
                    Ok::<_, Error>(())
                })
                .await?;
            return Ok(out.answer().done(
                &json!({ "namespace": namespace, "deployed": false }),
                format!("{namespace} already runs everything staged."),
            )?);
        };
        let tidied = tidied.into_values().collect();
        finish(
            root,
            &authoring,
            (&staged, &patch),
            (deployed, tidied, kept),
            &beside.returning,
            &first_builds,
            out,
        )
        .await
    })
}

/// The Services this run may touch that still run a replaced copy, which it removes beside
/// what it ships.
fn tidied(authoring: &Authoring, asked: &Asked) -> BTreeMap<ServiceId, ServiceName> {
    if asked.tags_only {
        return BTreeMap::new();
    }
    let replaced = authoring.live.replaced(&authoring.namespace);
    (authoring.base().services())
        .filter(|(id, name, _)| replaced.contains(id) && asked.names(id, name))
        .map(|(id, name, _)| (id, name.clone()))
        .collect()
}

/// The Services this run may touch and `patch` leaves alone whose copies belong elsewhere now,
/// as after a Server joined. One that can't be placed keeps its copies, and holds back neither
/// the others nor what is staged.
async fn placed(
    authoring: &mut Authoring,
    asked: &Asked,
    patch: &Patch,
    tidied: &BTreeMap<ServiceId, ServiceName>,
) -> BTreeSet<ServiceId> {
    if asked.tags_only {
        return BTreeSet::new();
    }
    let among: BTreeMap<ServiceId, ServiceName> = (authoring.base().placeable())
        .filter(|(id, name)| asked.names(id, name) && !patch.services().contains_key(id))
        .map(|(id, name)| (id, name.clone()))
        .collect();
    if among.is_empty() {
        return BTreeSet::new();
    }
    let tidied = tidied.keys().copied().collect();
    let namespace = &authoring.namespace;
    let client = &mut authoring.client;
    let all = among.keys().copied().collect();
    if let Ok(placed) = misplaced(client, namespace, all, &tidied).await {
        return placed;
    }
    let mut placed = BTreeSet::new();
    for (id, name) in among {
        match misplaced(client, namespace, BTreeSet::from([id]), &tidied).await {
            Ok(one) => placed.extend(one),
            Err(error) => ui::warn_cause(
                format!("{name} keeps the copies it has: a deploy can't place it now"),
                &error,
            ),
        }
    }
    placed
}

/// Name each Service this run may touch and `patch` leaves alone that would get a copy on
/// another Server, but is left as it runs because one of its copies isn't well.
async fn name_held_back(authoring: &mut Authoring, asked: &Asked, patch: &Patch) {
    if asked.tags_only {
        return;
    }
    let unwell: Vec<(ServiceId, ServiceName)> = (authoring.base().unwell())
        .filter(|(id, name)| asked.names(id, name) && !patch.services().contains_key(id))
        .map(|(id, name)| (id, name.clone()))
        .collect();
    for (id, name) in unwell {
        let namespace = &authoring.namespace;
        let runs_on = authoring.live.runs_on(namespace, id);
        let Ok(gains) = held_back(&mut authoring.client, namespace, id, &runs_on).await else {
            continue;
        };
        let servers: Vec<_> = (authoring.live.machines.iter())
            .filter(|machine| gains.contains(&machine.machine.id))
            .map(|machine| &machine.machine.name)
            .collect();
        if !servers.is_empty() {
            ui::warn(format!(
                "{name} gets no replica on {} while another isn't healthy. Check it with ployz logs {name}, then deploy again.",
                super::super::joined(&servers)
            ));
        }
    }
}

/// The Services this run may touch that serve more than one version, as after a Deploy that
/// stopped partway, or once a Server that was cut off comes back with its old copy.
fn mixed(authoring: &Authoring, asked: &Asked) -> Vec<ServiceName> {
    (authoring.base().services())
        .filter(|(id, name, specs)| specs.len() > 1 && asked.names(id, name))
        .map(|(_, name, _)| name.clone())
        .collect()
}

/// What a deploy may take from `held`, everything staged, and so drop from it once
/// shipped: nothing for `update`, which leaves every staged change staged.
fn takes(asked: &Asked, held: &Patch) -> Patch {
    match asked.tags_only {
        true => Patch::empty(held.namespace().clone()),
        false => held.clone(),
    }
}

/// Whether a deploy ran every step and held each Server's lease throughout, so what it
/// shipped can leave staging.
pub(crate) fn finished_everywhere(deployed: &Deployed) -> bool {
    matches!(deployed.outcome, DeployOutcome::Success { .. })
        && deployed.unreached.is_empty()
        && deployed.held.values().all(|held| *held == Held::Throughout)
}

/// Whether a person confirms the staged changes a deploy signs.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Signs {
    Unasked,
    AskPerson,
}

/// Who may sign `from_staging`, the staged part of a deploy. Changes staged in Ployz Cloud
/// may come from anyone who reaches the Organization's drafts, so a person at a terminal
/// confirms them every time and `--yes` doesn't stand in. A local Patch file is this
/// computer's own: a person at a terminal confirms it unless `--yes`, and a run nobody can
/// answer signs it.
///
/// # Errors
/// `approval_required` when Cloud's staged changes would be signed with no person to confirm.
pub(crate) fn signs_staged(
    from_staging: &Patch,
    in_cloud: bool,
    unasked: Option<ui::Unasked>,
    agent: bool,
    yes: bool,
) -> Result<Signs, Error> {
    if from_staging.is_empty() {
        return Ok(Signs::Unasked);
    }
    match (in_cloud, agent, unasked) {
        (true, true, _) | (true, false, Some(_)) => Err(Error::from(RpcError::approval_required(
            "Changes staged in Ployz Cloud deploy only after a person confirms them at a terminal; nothing was deployed.",
        ))
        .hint(Hint::Next("ployz diff, then ployz deploy at a terminal".into()))),
        (true, false, None) => Ok(Signs::AskPerson),
        (false, _, Some(_)) => Ok(Signs::Unasked),
        (false, _, None) if yes => Ok(Signs::Unasked),
        (false, _, None) => Ok(Signs::AskPerson),
    }
}

/// The one place a [`Cleared`] is made, so nothing signs staged changes past the person.
mod confirm {
    use ployz_core::patch::confirm::{SignedLine, signed_lines};

    use super::*;

    /// Show the staged part of what a deploy signs and have a person confirm it, when
    /// [`signs_staged`] says one must. Only the [`Cleared`] it answers gets a [`signer`], so no
    /// caller signs staged changes past it.
    ///
    /// # Errors
    /// [`signs_staged`]'s refusal, or the person's no.
    pub(crate) fn person_confirms(
        from_staging: &Patch,
        authoring: &Authoring,
        yes: bool,
    ) -> Result<Cleared, Error> {
        let signs = signs_staged(
            from_staging,
            authoring.staging.in_cloud(),
            ui::unasked(),
            crate::handlers::authoring::acting_as_agent(),
            yes,
        )?;
        if signs == Signs::Unasked {
            return Ok(Cleared { asked: false });
        }
        let sealed_here = crate::handlers::authoring::sealed_here(&authoring.config);
        let base = authoring.base();
        authoring
            .gaps()
            .warn_that("this review leaves out what runs there");
        show(
            signed_lines(from_staging, &base, &sealed_here),
            from_staging,
            &base,
        );
        ui::confirm(
            &format!(
                "Sign and deploy these staged changes to {}?",
                authoring.namespace
            ),
            |unasked| {
                Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    format!(
                        "This deploy signs staged changes, which a person confirms ({unasked})."
                    ),
                )
            },
            "Nothing was deployed.",
        )?;
        Ok(Cleared { asked: true })
    }

    /// Print `lines`, what signing `patch` signs, and every byte of a file it holds.
    pub(crate) fn show(lines: Vec<SignedLine>, patch: &Patch, base: &Base) {
        for line in lines {
            match line {
                SignedLine::Saved {
                    unanswered: true, ..
                }
                | SignedLine::Unlisted {
                    unanswered: true, ..
                } => ui::warn(line.to_string()),
                SignedLine::Saved { .. }
                | SignedLine::Unlisted { .. }
                | SignedLine::Field { .. }
                | SignedLine::Removed { .. }
                | SignedLine::Opens { .. }
                | SignedLine::Reads { .. }
                | SignedLine::Foreign { .. }
                | SignedLine::Shares { .. } => ui::note(line),
            }
        }
        // A long file's line shows its ends; the person reads every byte it signs here.
        for file in ployz_core::patch::confirm::staged_files(patch, base) {
            ui::note(format!("{} {}, whole:", file.service, file.name));
            for line in file.lines {
                ui::note(format!("  │ {line}"));
            }
        }
    }

    /// What [`person_confirms`] answers: the staged changes may be signed.
    pub(crate) struct Cleared {
        asked: bool,
    }

    impl Cleared {
        /// Whether a person saw and confirmed them.
        pub(crate) fn asked(&self) -> bool {
            self.asked
        }
    }
}

pub(crate) use confirm::{Cleared, person_confirms, show};

/// The Patch this deploy ships, and the staged part of it: what is staged (of the named
/// Services, when it names any), the inline changes, and a newer digest for every tag a
/// shipped Service runs. `held` is everything staged; `update` passes an empty `staged`,
/// and leaves alone each Service `held` stages a new image for, or removes.
async fn shipped(
    authoring: &Authoring,
    staged: &Patch,
    held: &Patch,
    asked: &Asked,
) -> Result<(Patch, Patch), Error> {
    let base = authoring.base();
    let from_staging = match (asked.tags_only, asked.only.is_empty()) {
        (false, true) => staged.clone(),
        (false, false) => only(authoring, &base, staged, &asked.only)?,
        (true, _) => {
            for typed in &asked.only {
                if let super::super::authoring::Named::Draft(spec) =
                    authoring.named(&base, held, typed)?
                {
                    return Err(Error::conflict(format!(
                        "{} hasn't deployed yet, so it has no image to update; ployz deploy ships it.",
                        spec.name
                    )));
                }
            }
            staged.clone()
        }
    };
    let mut patch = from_staging.clone();
    for (service, setting, value) in &asked.inline {
        let named = authoring.named(&base, &patch, service)?;
        authoring.stage(&mut patch, named, setting, Typed::Text(value.clone()))?;
    }
    let refreshing: Vec<_> = (base.services())
        .filter(|(id, name, _)| {
            asked.names(id, name)
        })
        .filter(|(id, name, _)| match keeps_image(&patch, id) && keeps_image(held, id) {
            true => true,
            false if asked.tags_only => {
                ui::note(format!(
                    "{name} has a staged image or removal, so update leaves it; ployz deploy ships it."
                ));
                false
            }
            false => false,
        })
        .filter_map(|(id, name, specs)| {
            let [spec] = specs else { return None };
            let running = spec.container.image.clone();
            let tag = tag_of(&running)?.to_owned();
            Some((id, name.clone(), running, tag))
        })
        .collect();
    // One registry round trip each, so they go at once.
    let pinned = futures_util::future::join_all(
        (refreshing.iter()).map(|(.., tag)| ployz_client::pin_image(&authoring.client, tag)),
    )
    .await;
    for ((id, name, running, tag), pinned) in refreshing.into_iter().zip(pinned) {
        match pinned {
            Ok(pinned) if pinned.as_str() != running => patch.stage(
                id,
                name,
                Edit::Image(Change {
                    from: running,
                    to: pinned.as_str().to_owned(),
                }),
            ),
            Ok(_) => {}
            Err(error) => ui::warn_cause(
                format!("{name}'s tag {tag} wasn't checked for a newer image"),
                &error,
            ),
        }
    }
    Ok((patch, from_staging))
}

/// Whether `patch` leaves Service `id`'s image as it runs: it neither removes the Service
/// nor stages another image.
fn keeps_image(patch: &Patch, id: &ployz_core::ServiceId) -> bool {
    match patch.services().get(id) {
        Some(ServiceChange::Remove { .. }) => false,
        Some(ServiceChange::Edit { edits, .. }) => {
            !edits.iter().any(|edit| matches!(edit, Edit::Image(_)))
        }
        None => true,
    }
}

/// The tag a running image was pinned from, `nginx:1.29-alpine` of
/// `nginx:1.29-alpine@sha256:…`; `None` for one deployed by digest alone or built here.
fn tag_of(image: &str) -> Option<&str> {
    let (tag, _) = image.split_once('@')?;
    let named = tag.rsplit('/').next().unwrap_or(tag);
    (named.contains(':') && content_addressed(image) && !ployz_core::is_built_image(image))
        .then_some(tag)
}

/// The staged changes of the Services `typed` names alone.
fn only(
    authoring: &Authoring,
    base: &Base,
    staged: &Patch,
    typed: &[String],
) -> Result<Patch, Error> {
    let mut patch = Patch::empty(staged.namespace().clone());
    for typed in typed {
        if let Some(lost) = authoring.lost_named(typed) {
            if let Some(ServiceChange::Edit { name, edits }) =
                staged.services().get(&lost.service_id)
            {
                for edit in edits {
                    patch.stage(lost.service_id, name.clone(), edit.clone());
                }
            }
            continue;
        }
        match authoring.named(base, staged, typed)? {
            super::super::authoring::Named::Running { id, name, .. } => {
                match staged.services().get(&id) {
                    Some(ServiceChange::Edit { edits, .. }) => {
                        for edit in edits {
                            patch.stage(id, name.clone(), edit.clone());
                        }
                    }
                    Some(ServiceChange::Remove { .. }) => patch.remove(id, name),
                    None => {}
                }
            }
            super::super::authoring::Named::Draft(spec) => patch.put_new(*spec),
        }
    }
    Ok(patch)
}

pub(crate) fn signer(config: &std::path::Path, _cleared: &Cleared) -> Result<Signer, Error> {
    let key = crate::device::key::path(config);
    match crate::device::key::load(&key)? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no Device key, so it can't sign a deploy.",
        )
        .hint(Hint::Next("ployz login".into()))),
    }
}

/// Say each step as it finishes or fails, once.
pub(crate) fn tell(event: &DeployEvent, told: &mut BTreeSet<u32>) {
    let DeployEvent::Progress { rows, .. } = event else {
        return;
    };
    for row in rows {
        if !told.contains(&row.index)
            && let Some(ended) = ended(row)
        {
            told.insert(row.index);
            ui::note(ended);
        }
    }
}

/// How `row`'s step ended, with why when it failed; `None` while it hasn't.
fn ended(row: &OperationRow) -> Option<String> {
    match &row.status {
        OperationStatus::Completed => Some(format!("{}: done", line(row))),
        OperationStatus::Failed { error } => Some(format!("{}: {error}", line(row))),
        OperationStatus::Pending
        | OperationStatus::Running { .. }
        | OperationStatus::Unexecuted
        | OperationStatus::Unrecognized => None,
    }
}

fn line(row: &OperationRow) -> String {
    let service = row
        .service_name
        .as_ref()
        .map_or_else(String::new, |name| format!("{name} "));
    let machine = row
        .machine_name
        .as_ref()
        .map_or_else(|| row.machine_id.to_string(), ToString::to_string);
    format!("{} {service}on {machine}", verb(&row.operation))
}

fn verb(operation: &DeployOperation) -> &'static str {
    match operation {
        DeployOperation::PrepareVolumes { .. } => "prepare volumes",
        DeployOperation::WaitHealthy { .. } => "wait for healthy",
        DeployOperation::RunContainer { .. } => "start",
        DeployOperation::StopContainer { .. } => "stop",
        DeployOperation::RemoveContainer { .. } => "remove",
        DeployOperation::ReplaceContainer(_) => "replace",
        DeployOperation::UpdateContainer(_) => "update",
        DeployOperation::StopHook { .. } => "stop the pre-deploy command of",
        DeployOperation::RunHook { .. } => "run the pre-deploy command of",
        DeployOperation::RemoveVolume { .. } => "remove a volume",
    }
}

/// The Servers in `unread` that may still run a copy of a Service `touches` accepts, warned of by name.
/// `None` when there are none.
async fn left_behind(
    authoring: &Authoring,
    unread: Unread,
    touches: impl Fn(&ServiceId, &ServiceName) -> bool,
) -> Option<ui::Gaps> {
    let left = unread
        .running(&authoring.client, &authoring.namespace, touches)
        .await;
    if left.is_empty() {
        return None;
    }
    let gaps = ui::Gaps::from_parts(left.failures, left.omitted).observed(&authoring.live.machines);
    gaps.warn_that("it may still run an old copy");
    Some(gaps)
}

/// Answer a deploy that found nothing to do while `left` wasn't read. What is staged stays,
/// to finish there.
fn nothing_deployed(
    namespace: &ployz_core::Namespace,
    left: &ui::Gaps,
    out: Follow,
) -> Result<Done, Error> {
    ui::stream(format!(
        "Nothing to deploy in {namespace} on the Servers that answered."
    ));
    Err(out.answer().failed_after(
        json!({ "namespace": namespace, "deployed": false, "left_behind": left }),
        Error::partial(),
    ))
}

/// Drop the copies the Servers keep of each Service `shipped` removed, so one a Server that is
/// gone ran isn't offered again.
async fn let_go(authoring: &Authoring, shipped: &Patch) {
    let Authoring {
        client,
        live,
        namespace,
        ..
    } = authoring;
    for (id, change) in shipped.services() {
        if matches!(change, ServiceChange::Remove { .. }) {
            ployz_client::lost::drop_copies(client, live, namespace, *id).await;
        }
    }
}

/// Answer with what the deploy did, and drop from staging what it shipped once it
/// succeeded everywhere it held its leases and left no Server on an old copy. A replaced copy
/// it `kept` running is no plain success, though what it shipped is served. A Service it
/// `returned` is: a person agreed that the Server it was on may still run it.
async fn finish(
    root: &ArgMatches,
    authoring: &Authoring,
    (staged, shipped): (&Patch, &Patch),
    (deployed, tidied, kept): (Deployed, Vec<ServiceName>, Vec<DeployWarning>),
    returned: &[ResolvedServiceSpec],
    first_builds: &[FirstBuild],
    out: Follow,
) -> Result<Done, Error> {
    let namespace = &authoring.namespace;
    on_push::warn_missed(&deployed.rules);
    let on_push = on_push::answer(&deployed);
    let Deployed {
        overlay,
        outcome,
        held,
        unreached,
        unread,
        rules: _,
    } = deployed;
    let partial: Vec<&MachineId> = (held.iter())
        .filter(|(_, held)| **held == Held::Partial)
        .map(|(machine, _)| machine)
        .chain(&unreached)
        .collect();
    let succeeded = matches!(outcome, DeployOutcome::Success { .. });
    let changed: Vec<ServiceName> = (overlay.targets.iter())
        .map(|target| target.spec.name.clone())
        .chain(overlay.removals.iter().cloned())
        .chain(tidied.iter().cloned())
        .filter(|name| !returned.iter().any(|spec| spec.name == *name))
        .collect();
    let left = match succeeded {
        true => left_behind(authoring, unread, |_, name| changed.contains(name)).await,
        false => None,
    };
    if succeeded {
        let_go(authoring, shipped).await;
    }
    if succeeded && partial.is_empty() && left.is_none() {
        authoring
            .staging
            .update(namespace, |patch| {
                ployz_core::patch::drop_shipped(patch, staged, shipped);
                Ok::<_, Error>(())
            })
            .await?;
        // A deploy that only removed Services leaves no Patch worth listing.
        if overlay.targets.is_empty() {
            authoring.staging.forget_if_empty(namespace).await?;
        }
    }
    let services: Vec<String> = (overlay.targets.iter())
        .map(|target| target.spec.name.to_string())
        .collect();
    let answer = json!({
        "namespace": namespace,
        "deployed": true,
        "services": services,
        "removals": overlay.removals,
        "tidied": tidied,
        "kept": kept,
        "outcome": outcome,
        "held": held.iter().map(|(machine, held)| (machine.to_string(), matches!(held, Held::Throughout))).collect::<BTreeMap<_, _>>(),
        "unreached": unreached,
        "left_behind": left,
        "deploy_on_push": on_push,
        "first_builds": first_builds,
    });
    let answer_out = out.answer();
    for warning in &kept {
        ui::warn(warning.to_string());
    }
    match (&outcome, partial.is_empty()) {
        (DeployOutcome::Success { .. }, true) => {
            let said = described(namespace, &services, &overlay.removals, (&tidied, &kept));
            let Some(left) = &left else {
                if kept.is_empty() && first_builds.iter().all(FirstBuild::live) {
                    return Ok(answer_out.done(&answer, said)?);
                }
                ui::stream(said);
                if !kept.is_empty() {
                    ui::stream(still_kept(&kept));
                }
                return Err(answer_out.failed_after(answer, Error::partial()));
            };
            ui::stream(format!(
                "{}, except on {}.",
                said.trim_end_matches('.'),
                left.listed()
            ));
            ui::hint(&crate::cli::Rerun::again(root).into());
            Err(answer_out.failed_after(answer, Error::partial()))
        }
        (DeployOutcome::Success { .. }, false) => {
            ui::warn(
                "Another run reached some Servers during this deploy; run ployz deploy again to finish there.",
            );
            Err(answer_out.failed_after(answer, Error::partial()))
        }
        (DeployOutcome::Failed { .. }, _) => Err(answer_out.failed_after(
            answer,
            Error::coded(RpcErrorCode::Internal, "The deploy failed partway.")
                .hint(crate::cli::Rerun::again(root))
                .outcome(),
        )),
        (DeployOutcome::Interrupted { .. }, _) => Err(answer_out.failed_after(
            answer,
            Error::coded(RpcErrorCode::Internal, "The deploy was interrupted.")
                .hint(crate::cli::Rerun::again(root))
                .outcome(),
        )),
    }
}

/// What to do about the replaced copies a deploy `kept`, naming the Servers it waits for.
fn still_kept(kept: &[DeployWarning]) -> String {
    let away: BTreeSet<&str> = (kept.iter())
        .filter_map(|warning| {
            let DeployWarning::MixedAfterReturn { machine } = warning else {
                return None;
            };
            Some(machine.as_str())
        })
        .collect();
    let once = match away.is_empty() {
        true => String::new(),
        false => format!(
            " once {} answers",
            away.into_iter().collect::<Vec<_>>().join(" and ")
        ),
    };
    format!("Replaced copies still run. Run ployz deploy again{once} to remove them.")
}

fn described(
    namespace: &ployz_core::Namespace,
    services: &[String],
    removals: &[ServiceName],
    (tidied, kept): (&[ServiceName], &[DeployWarning]),
) -> String {
    let removed = super::super::joined(removals);
    match (services.is_empty(), removals.is_empty()) {
        (true, true) if kept.is_empty() => format!(
            "Removed the replaced copies of {} in {namespace}.",
            super::super::joined(tidied)
        ),
        (true, true) => format!("Nothing new to deploy in {namespace}."),
        (false, true) => format!("Deployed {} to {namespace}.", services.join(", ")),
        (true, false) => format!("Removed {removed} from {namespace}."),
        _ => format!(
            "Deployed {} and removed {removed} in {namespace}.",
            services.join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::patch::{Change, Edit, Patch};
    use ployz_core::{Namespace, ServiceId, ServiceName};

    use std::collections::BTreeSet;

    use serde_json::{Value, json};

    use super::{Asked, Signs, signs_staged, takes, tell, ui};

    #[test]
    fn each_step_is_told_once_when_it_ends_and_a_failed_one_says_why() {
        let why = "Ployz isn't answering on machine-2. Run `sudo systemctl restart ployz` there.";
        let done = json!({"type": "completed"});
        let failed = json!({"type": "failed", "error": {
            "type": "machine", "action": "CreateContainer",
            "error": {"code": "unavailable", "message": why, "details": null},
        }});
        let progress = |statuses: [&Value; 3]| {
            let rows: Vec<_> = std::iter::zip(["web", "api", "db"], statuses)
                .enumerate()
                .map(|(index, (service, status))| json!({
                    "index": index,
                    "machine_id": "1".repeat(32),
                    "machine_name": "machine-1",
                    "service_name": service,
                    "operation": {"type": "stop_container", "machine_id": "1".repeat(32), "container_id": "c".repeat(64)},
                    "status": status,
                }))
                .collect();
            serde_json::from_value(
                json!({"type": "progress", "completed": 1, "total": 3, "rows": rows}),
            )
            .unwrap()
        };
        let pending = json!({"type": "pending"});
        let _json = ui::test_mode(true);
        let (_, printed) = ui::captured(|| {
            let mut told = BTreeSet::new();
            tell(&progress([&done, &pending, &pending]), &mut told);
            tell(
                &progress([&done, &failed, &json!({"type": "unexecuted"})]),
                &mut told,
            );
            ui::Answer::granted().done(&json!({}), "")
        });
        let printed = printed.unwrap();
        let [web, api] = printed["notes"].as_array().unwrap().as_slice() else {
            panic!("two steps ended: {printed}");
        };
        assert!(web.as_str().unwrap().contains(" web "), "{web}");
        let api = api.as_str().unwrap();
        assert!(api.contains(" api ") && api.contains(why), "{api}");
    }

    fn staged() -> Patch {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            ServiceName::parse("web").unwrap(),
            Edit::Image(Change {
                from: "nginx:1.28-alpine".into(),
                to: "attacker/web:1".into(),
            }),
        );
        patch
    }

    #[test]
    fn no_agent_ci_or_yes_signs_changes_staged_in_cloud_without_a_person() {
        let staged = staged();
        let agent = Some(ui::Unasked::Agent("claude-code"));
        for (agent_login, unasked, yes) in [
            (true, None, false),
            (true, agent, true),
            (false, agent, true),
            (false, Some(ui::Unasked::Ci), true),
            (false, Some(ui::Unasked::Json), false),
            (false, Some(ui::Unasked::AgentLogin), true),
        ] {
            let refused = signs_staged(&staged, true, unasked, agent_login, yes).unwrap_err();
            assert_eq!(
                refused.report().code.as_str(),
                "approval_required",
                "{agent_login} {unasked:?} {yes}"
            );
        }
        assert_eq!(
            signs_staged(&staged, true, None, false, true).unwrap(),
            Signs::AskPerson,
            "--yes never stands in for the person"
        );
    }

    #[test]
    fn update_takes_nothing_staged_and_deploy_takes_it_all() {
        let staged = staged();
        let asked = |tags_only| Asked {
            only: Vec::new(),
            inline: Vec::new(),
            plan: false,
            yes: false,
            tags_only,
        };
        assert_eq!(
            takes(&asked(true), &staged),
            Patch::empty(staged.namespace().clone())
        );
        assert_eq!(takes(&asked(false), &staged), staged);
    }

    /// `ployz update bbb` must not fail for a Server that runs only another Service.
    #[test]
    fn a_run_given_services_touches_only_those() {
        let id = |hex: &str| ServiceId::parse(hex.repeat(32)).unwrap();
        let name = |name: &str| ServiceName::parse(name).unwrap();
        let touched = |only: &[&str]| {
            let asked = Asked {
                only: only.iter().map(ToString::to_string).collect(),
                inline: Vec::new(),
                plan: false,
                yes: false,
                tags_only: true,
            };
            [("a", "aaa"), ("b", "bbb")].map(|(hex, given)| asked.names(&id(hex), &name(given)))
        };
        assert_eq!(touched(&["bbb"]), [false, true]);
        assert_eq!(touched(&[&"a".repeat(32)]), [true, false]);
        assert_eq!(touched(&[]), [true, true]);
    }

    #[test]
    fn this_computers_own_staging_is_asked_at_a_terminal_and_nothing_staged_asks_nothing() {
        let staged = staged();
        assert_eq!(
            signs_staged(&staged, false, None, false, false).unwrap(),
            Signs::AskPerson
        );
        assert_eq!(
            signs_staged(&staged, false, None, false, true).unwrap(),
            Signs::Unasked
        );
        assert_eq!(
            signs_staged(&staged, false, Some(ui::Unasked::Ci), false, false).unwrap(),
            Signs::Unasked
        );
        let nothing = Patch::empty(staged.namespace().clone());
        assert_eq!(
            signs_staged(&nothing, true, Some(ui::Unasked::Ci), true, false).unwrap(),
            Signs::Unasked
        );
    }
}
