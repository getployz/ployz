//! Running `ployz deploy`: gather the Patch it ships, sign and roll it out, then drop from
//! staging what it deployed.

use std::collections::{BTreeMap, BTreeSet};

use clap::ArgMatches;
use ployz_client::deploy::lease::Held;
use ployz_client::patch::Deployed;
use ployz_core::authority::Signer;
use ployz_core::authority::deploy::content_addressed;
use ployz_core::patch::{Base, Change, Edit, Patch, ServiceChange, overlay};
use ployz_core::{
    DeployEvent, DeployOperation, DeployOutcome, EnvValue, Hint, MachineId, OperationRow,
    OperationStatus, RpcError, RpcErrorCode, ServiceId,
};
use serde_json::json;

use super::super::authoring::{Authoring, Typed};
use super::super::hosts;
use super::super::setting::Setting;
use super::super::{Error, config_path, leaf_matches, runtime};
use crate::ui::{self, Done, Follow};

/// What `ployz deploy` was asked for beside what is staged.
pub(crate) struct Asked {
    /// Services to deploy alone, by name or Service ID; empty for all.
    pub(crate) only: Vec<String>,
    /// Inline `(SERVICE, Setting, value)` changes this deploy makes and doesn't stage.
    pub(crate) inline: Vec<(String, Setting, String)>,
    pub(crate) plan: bool,
    pub(crate) yes: bool,
}

impl Asked {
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
        })
    }
}

pub(crate) fn deploy(root: &ArgMatches, out: Follow) -> Result<Done, Error> {
    super::super::unavailable::refuse_unbuilt(root, &super::UNBUILT.map(|(id, _)| id))?;
    let asked = Asked::of(leaf_matches(root))?;
    let config = config_path(leaf_matches(root))?;
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        let staged = authoring.staged().await?;
        let (patch, from_staging) = shipped(&authoring, &staged, &asked).await?;
        let namespace = authoring.namespace.clone();
        if patch.is_empty() {
            return Ok(out.answer().done(
                &json!({ "namespace": namespace, "deployed": false }),
                format!(
                    "Nothing to deploy in {namespace}: nothing is staged and every tag is current."
                ),
            )?);
        }
        let removals = overlay(&patch, &authoring.base()).removals;
        if asked.plan {
            let (landed, preview) =
                ployz_client::patch::preview(&mut authoring.client, &patch).await?;
            let steps: Vec<String> = (preview.iter())
                .flat_map(|preview| preview.operations.iter())
                .map(line)
                .collect();
            let changed: Vec<String> = (landed.targets.iter())
                .filter(|target| !target.settled)
                .map(|target| target.spec.name.to_string())
                .collect();
            return Ok(out.answer().reply(
                &json!({
                    "namespace": namespace,
                    "services": changed,
                    "removals": landed.removals,
                    "steps": steps,
                }),
                || {
                    ui::stream(format!("Deploying {namespace} would:"));
                    for line in &steps {
                        ui::stream(format!("  {line}"));
                    }
                },
            )?);
        }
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
        );
        let telling = async {
            let mut told = BTreeMap::new();
            while let Some(event) = events.recv().await {
                tell(&event, &mut told);
            }
        };
        let (deployed, ()) = tokio::join!(deploying, telling);
        let Some(deployed) = deployed? else {
            // A run that stopped after its last step, or a teammate, already shipped it.
            authoring
                .staging
                .update(&namespace, |current| {
                    drop_shipped(current, &staged, &patch);
                    Ok::<_, Error>(())
                })
                .await?;
            return Ok(out.answer().done(
                &json!({ "namespace": namespace, "deployed": false }),
                format!("{namespace} already runs everything staged."),
            )?);
        };
        finish(root, &authoring, &staged, &patch, deployed, out).await
    })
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
        for line in signed_lines(from_staging, &authoring.base(), &sealed_here) {
            ui::note(line);
        }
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

pub(crate) use confirm::{Cleared, person_confirms};

/// One line for everything `patch` makes a deploy sign: each edit whole, each removal, and
/// each field of a new Service that differs from a plain one, rendered from the typed spec
/// so nothing signed goes unsaid. A Service is named as the Servers in `base` run it under
/// its ID, never by the name the Patch carries. A Sealed value shows only that it is one,
/// and whether this computer sealed it, by its digest in `sealed_here`.
pub(crate) fn signed_lines(
    patch: &Patch,
    base: &Base,
    sealed_here: &BTreeSet<String>,
) -> Vec<String> {
    use super::super::review::{leaves, said, side};
    let secret = |value: &EnvValue| {
        let rendered = super::super::setting::rendered(value, &|part| match sealed_here
            .contains(&sealed_digest(&EnvValue::Sealed(part.clone())))
        {
            true => "(secret)".to_owned(),
            false => "(secret, not sealed on this computer)".to_owned(),
        });
        let mut said = rendered;
        if hosts::secret_in_authority(value) {
            said.push_str(" (its host is inside a secret)");
        }
        if rests_on_foreign(value, sealed_here) {
            said.push_str(
                " (where this value goes depends on a secret not sealed on this computer)",
            );
        }
        said
    };
    let mut lines = Vec::new();
    for (id, change) in patch.services() {
        let name = (base.services())
            .find(|(running, ..)| running == id)
            .map_or_else(
                || format!("{} (not running)", change.name()),
                |(_, name, _)| name.to_string(),
            );
        let service = format!("{name} ({})", ui::short_id(id.as_str()));
        let edits = match change {
            ServiceChange::Remove { .. } => {
                lines.push(format!("{service}: removed"));
                continue;
            }
            ServiceChange::Edit { edits, .. } => edits,
        };
        for edit in edits {
            match edit {
                Edit::Var { key, from, to } => {
                    let say = |value: &Option<EnvValue>| {
                        value
                            .as_ref()
                            .map_or_else(|| "-".to_owned(), |value| said(value, &secret))
                    };
                    lines.push(format!("{service} env.{key}: {} → {}", say(from), say(to)));
                    lines.extend(shares(&service, to, base));
                }
                Edit::SealedIdentity(change) => {
                    for (path, from, to) in side(edit, &secret).shown {
                        lines.push(format!("{service} {path}: {from} → {to}"));
                    }
                    lines.extend(opens(&service, change.to.as_ref(), base, *id));
                }
                other @ (Edit::Image(_)
                | Edit::Command(_)
                | Edit::Entrypoint(_)
                | Edit::Healthcheck(_)
                | Edit::Resources(_)
                | Edit::Restart(_)
                | Edit::StopTimeout(_)
                | Edit::StopSignal(_)
                | Edit::Replicas(_)
                | Edit::Placement(_)
                | Edit::Ports(_)
                | Edit::PreDeploy(_)
                | Edit::Update(_)) => {
                    for (path, from, to) in side(other, &secret).shown {
                        lines.push(format!("{service} {path}: {from} → {to}"));
                    }
                    if let Edit::PreDeploy(change) = other {
                        let held = change.to.iter().flat_map(|hook| hook.environment.values());
                        lines.extend(shares(&service, held, base));
                    }
                }
            }
        }
    }
    for draft in patch.new_services() {
        let service = format!("{} (new)", draft.name);
        let mut fields = BTreeMap::new();
        let draft_json = serde_json::to_value(draft).expect("a spec is JSON");
        leaves("", &draft_json, &secret, &mut fields);
        let mut plain = BTreeMap::new();
        let plain_spec = serde_json::to_value(plain_draft(&draft.name)).expect("a spec is JSON");
        leaves("", &plain_spec, &secret, &mut plain);
        for (field, value) in fields {
            if plain.get(&field) != Some(&value) {
                lines.push(format!("{service} {field}: {value}"));
            }
        }
        lines.extend(opens(
            &service,
            draft.container.sealed_identity.as_ref(),
            base,
            ServiceId::random(),
        ));
        lines.extend(shares(
            &service,
            variables(&draft.container.environment, draft.pre_deploy.as_ref())
                .map(|(_, value)| value),
            base,
        ));
    }
    // Staged text can hold escapes that move the cursor or fake a line; none reaches the
    // terminal as more than its escaped form.
    let mut said: Vec<String> = Vec::new();
    for line in lines {
        let line = ui::escaped(&line);
        if !said.contains(&line) {
            said.push(line);
        }
    }
    said
}

/// A line per running Service in `base` that holds the same Shared Sealed values as
/// `draft`: any identity opens a Shared value, so the draft opens those secrets too.
fn shares<'a>(
    service: &str,
    values: impl IntoIterator<Item = &'a EnvValue>,
    base: &Base,
) -> Vec<String> {
    let shared: Vec<&ployz_core::Ciphertext> = (values.into_iter())
        .flat_map(EnvValue::sealed_parts)
        .filter(|part| part.scope == ployz_core::SealedScope::Shared)
        .map(|part| &part.sealed)
        .collect();
    if shared.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (_, name, specs) in base.services() {
        let keys: BTreeSet<&String> = (specs.iter())
            .flat_map(|spec| variables(&spec.container.environment, spec.pre_deploy.as_ref()))
            .filter(|(_, value)| {
                (value.sealed_parts().iter()).any(|part| shared.contains(&&part.sealed))
            })
            .map(|(key, _)| key)
            .collect();
        if !keys.is_empty() {
            let keys: Vec<&str> = keys.iter().map(|key| key.as_str()).collect();
            lines.push(format!(
                "{service} opens shared secrets also held by {name}: {}",
                keys.join(", ")
            ));
        }
    }
    lines
}

/// Every variable a Service's spec holds: its container's, then its pre-deploy command's.
fn variables<'a>(
    container: &'a BTreeMap<String, EnvValue>,
    hook: Option<&'a ployz_core::PreDeployHook>,
) -> impl Iterator<Item = (&'a String, &'a EnvValue)> {
    container
        .iter()
        .chain(hook.into_iter().flat_map(|hook| hook.environment.iter()))
}

/// The line saying whose secrets `identity` opens, when a Service in `base` other than
/// `except` holds Sealed values under it.
fn opens(
    service: &str,
    identity: Option<&ployz_core::SealedIdentity>,
    base: &Base,
    except: ServiceId,
) -> Option<String> {
    let identity = identity?;
    base.services()
        .filter(|(id, ..)| *id != except)
        .find_map(|(_, name, specs)| {
            let held = specs
                .iter()
                .find(|spec| spec.container.sealed_identity.as_ref() == Some(identity))?;
            let keys: Vec<&str> = variables(&held.container.environment, held.pre_deploy.as_ref())
                .filter(|(_, value)| value.is_sealed())
                .map(|(key, _)| key.as_str())
                .collect();
            Some(format!(
                "{service} opens {name}'s secrets: {}",
                keys.join(", ")
            ))
        })
}

/// Whether where a template value goes rests on a Sealed part sealed somewhere else: one
/// that stands before a literal `@`, `/` or `:` with no literal `scheme://` ahead of it, so
/// it may carry the scheme and host itself, or two or more Sealed parts with any sealed
/// elsewhere. A person can't see inside either.
fn rests_on_foreign(value: &EnvValue, sealed_here: &BTreeSet<String>) -> bool {
    let EnvValue::Template(template) = value else {
        return false;
    };
    let foreign = |part: &ployz_core::SealedValue| {
        !sealed_here.contains(&sealed_digest(&EnvValue::Sealed(part.clone())))
    };
    let parts = &template.template;
    let sealed: Vec<&ployz_core::SealedValue> = (parts.iter())
        .filter_map(|part| match part {
            ployz_core::EnvPart::Sealed(sealed) => Some(sealed),
            ployz_core::EnvPart::Text(_) => None,
        })
        .collect();
    if sealed.len() >= 2 && sealed.iter().any(|part| foreign(part)) {
        return true;
    }
    let mut before = String::new();
    for (at, part) in parts.iter().enumerate() {
        match part {
            ployz_core::EnvPart::Text(text) => before.push_str(text),
            ployz_core::EnvPart::Sealed(sealed) if foreign(sealed) && !before.contains("://") => {
                let after = (parts.iter().skip(at + 1)).any(|part| {
                    matches!(part, ployz_core::EnvPart::Text(text) if text.contains(['@', '/', ':']))
                });
                if after {
                    return true;
                }
            }
            ployz_core::EnvPart::Sealed(_) => {}
        }
    }
    false
}

/// What identifies a Sealed value this computer sealed: the digest of its JSON.
pub(crate) fn sealed_digest(value: &EnvValue) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(
        serde_json::to_vec(value).expect("a value is JSON"),
    ))
}

/// A Service named `name` with nothing set but its defaults.
fn plain_draft(name: &ployz_core::ServiceName) -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
    }))
    .expect("a minimal Service spec")
}

/// The Patch this deploy ships, and the staged part of it: what is staged (of the named
/// Services, when it names any), the inline changes, and a newer digest for every tag a
/// shipped Service runs.
async fn shipped(
    authoring: &Authoring,
    staged: &Patch,
    asked: &Asked,
) -> Result<(Patch, Patch), Error> {
    let base = authoring.base();
    let from_staging = match asked.only.is_empty() {
        true => staged.clone(),
        false => only(authoring, &base, staged, &asked.only)?,
    };
    let mut patch = from_staging.clone();
    for (service, setting, value) in &asked.inline {
        let named = authoring.named(&base, &patch, service)?;
        authoring.stage(&mut patch, named, setting, Typed::Text(value.clone()))?;
    }
    let refreshing: Vec<_> = (base.services())
        .filter(|(id, name, _)| {
            asked.only.is_empty()
                || (asked.only.iter()).any(|typed| typed == name.as_str() || typed == id.as_str())
        })
        .filter(|(id, ..)| match patch.services().get(id) {
            Some(ServiceChange::Remove { .. }) => false,
            Some(ServiceChange::Edit { edits, .. }) => {
                !edits.iter().any(|edit| matches!(edit, Edit::Image(_)))
            }
            None => true,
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
        (refreshing.iter()).map(|(.., tag)| ployz_client::pin_public(tag)),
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
pub(crate) fn tell(event: &DeployEvent, told: &mut BTreeMap<u32, bool>) {
    let DeployEvent::Progress { rows, .. } = event else {
        return;
    };
    for row in rows {
        let ended = match &row.status {
            OperationStatus::Completed => true,
            OperationStatus::Failed { .. } => false,
            OperationStatus::Pending
            | OperationStatus::Running { .. }
            | OperationStatus::Unexecuted
            | OperationStatus::Unrecognized => continue,
        };
        if told.insert(row.index, ended).is_none() {
            let word = if ended { "done" } else { "failed" };
            ui::note(format!("{}: {word}", line(row)));
        }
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

/// Answer with what the deploy did, and drop from staging what it shipped once it
/// succeeded everywhere it held its leases.
async fn finish(
    root: &ArgMatches,
    authoring: &Authoring,
    staged: &Patch,
    shipped: &Patch,
    deployed: Deployed,
    out: Follow,
) -> Result<Done, Error> {
    let namespace = &authoring.namespace;
    let Deployed {
        overlay,
        outcome,
        held,
        unreached,
    } = deployed;
    let partial: Vec<&MachineId> = (held.iter())
        .filter(|(_, held)| **held == Held::Partial)
        .map(|(machine, _)| machine)
        .chain(&unreached)
        .collect();
    let succeeded = matches!(outcome, DeployOutcome::Success { .. });
    if succeeded && partial.is_empty() {
        authoring
            .staging
            .update(namespace, |patch| {
                drop_shipped(patch, staged, shipped);
                Ok::<_, Error>(())
            })
            .await?;
    }
    let services: Vec<String> = (overlay.targets.iter())
        .map(|target| target.spec.name.to_string())
        .collect();
    let answer = json!({
        "namespace": namespace,
        "deployed": true,
        "services": services,
        "removals": overlay.removals,
        "outcome": outcome,
        "held": held.iter().map(|(machine, held)| (machine.to_string(), matches!(held, Held::Throughout))).collect::<BTreeMap<_, _>>(),
        "unreached": unreached,
    });
    let answer_out = out.answer();
    match (&outcome, partial.is_empty()) {
        (DeployOutcome::Success { .. }, true) => {
            Ok(answer_out.done(&answer, described(namespace, &services, &overlay.removals))?)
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

/// Take out of `patch`, staging as it is now, each change `staged` held that `shipped`
/// deployed, unless someone staged more on that Service since.
pub(crate) fn drop_shipped(patch: &mut Patch, staged: &Patch, shipped: &Patch) {
    for (id, change) in staged.services() {
        if shipped.services().contains_key(id) && patch.services().get(id) == Some(change) {
            patch.unstage(id);
        }
    }
    for draft in staged.new_services() {
        let went = (shipped.new_services().iter()).any(|shipped| shipped.name == draft.name);
        if went && patch.new_services().contains(draft) {
            patch.drop_new(&draft.name);
        }
    }
}

fn described(
    namespace: &ployz_core::Namespace,
    services: &[String],
    removals: &[ployz_core::ServiceName],
) -> String {
    let removed = super::super::joined(removals);
    match (services.is_empty(), removals.is_empty()) {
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

    use ployz_core::patch::Base;
    use ployz_core::{EnvValue, RequestedServiceSpec, ResolvedUpdateConfig, SealedIdentity};

    use super::{Signs, sealed_digest, signed_lines, signs_staged, ui};

    const WEB: &str = "0123456789abcdef0123456789abcdef";

    fn sealed_token() -> EnvValue {
        serde_json::from_value(serde_json::json!({
            "sealed": "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
            "scope": {"service": "621528c5-d2da-43af-9deb-969bf3347fa4"},
            "key": "TOKEN",
        }))
        .unwrap()
    }

    fn identity() -> SealedIdentity {
        serde_json::from_value(serde_json::json!({
            "organization": "standalone",
            "environment": "3f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a",
            "service": "621528c5-d2da-43af-9deb-969bf3347fa4",
        }))
        .unwrap()
    }

    fn plain(name: &str) -> RequestedServiceSpec {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx:1.28-alpine", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
        }))
        .unwrap()
    }

    /// The Servers running `web` under [`WEB`], holding a Sealed TOKEN under [`identity`].
    fn running_web() -> Base {
        let mut web = plain("web");
        web.container
            .environment
            .insert("TOKEN".into(), sealed_token());
        web.container.sealed_identity = Some(identity());
        let resolved = web
            .to_resolved(
                ServiceId::parse(WEB).unwrap(),
                ResolvedUpdateConfig::default(),
            )
            .unwrap();
        Base::of([&resolved], true)
    }

    fn sealed_part(ciphertext: &str, scope: serde_json::Value, key: &str) -> serde_json::Value {
        serde_json::json!({ "sealed": ciphertext, "scope": scope, "key": key })
    }

    #[test]
    fn no_staged_text_can_move_the_cursor_or_forge_a_line_of_the_confirmation() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("metrics");
        draft.container.environment.insert(
            "NOTE\u{202E}".into(),
            EnvValue::Text("x\u{1b}[3A\u{1b}[J\r\nweb (0123456789ab) image: nginx → nginx".into()),
        );
        patch.put_new(draft);
        for line in signed_lines(&patch, &running_web(), &BTreeSet::new()) {
            assert!(
                !line.contains(['\u{1b}', '\r', '\n', '\u{202E}']),
                "{line:?}"
            );
            assert!(!line.starts_with("web (0123456789ab)"), "{line:?}");
        }
    }

    #[test]
    fn a_template_shows_its_text_and_masks_only_its_sealed_part() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("api");
        let template: EnvValue = serde_json::from_value(serde_json::json!({ "template": [
            "postgres://app:",
            sealed_part(
                "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
                serde_json::json!({"service": "621528c5-d2da-43af-9deb-969bf3347fa4"}),
                "DATABASE_URL",
            ),
            "@db/app",
        ] }))
        .unwrap();
        draft
            .container
            .environment
            .insert("DATABASE_URL".into(), template);
        patch.put_new(draft);
        let said = signed_lines(&patch, &Base::default(), &BTreeSet::new()).join("\n");
        assert!(
            said.contains(
                "DATABASE_URL: postgres://app:(secret, not sealed on this computer)@db/app"
            ),
            "{said}"
        );
    }

    #[test]
    fn a_new_service_carrying_a_shared_secret_a_running_one_holds_says_so() {
        let shared: EnvValue = serde_json::from_value(sealed_part(
            "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
            serde_json::json!("shared"),
            "DATABASE_URL",
        ))
        .unwrap();
        let mut web = plain("web");
        web.container
            .environment
            .insert("DATABASE_URL".into(), shared.clone());
        let resolved = web
            .to_resolved(
                ServiceId::parse(WEB).unwrap(),
                ResolvedUpdateConfig::default(),
            )
            .unwrap();
        let base = Base::of([&resolved], true);
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("metrics");
        draft
            .container
            .environment
            .insert("DATABASE_URL".into(), shared);
        patch.put_new(draft);
        let said = signed_lines(&patch, &base, &BTreeSet::new()).join("\n");
        assert!(
            said.contains("metrics (new) opens shared secrets also held by web: DATABASE_URL"),
            "{said}"
        );
    }

    fn shared_url() -> EnvValue {
        serde_json::from_value(sealed_part(
            "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
            serde_json::json!("shared"),
            "DATABASE_URL",
        ))
        .unwrap()
    }

    fn base_of(specs: &[(&str, RequestedServiceSpec)]) -> Base {
        let resolved: Vec<_> = (specs.iter())
            .map(|(id, spec)| {
                spec.to_resolved(
                    ServiceId::parse(*id).unwrap(),
                    ResolvedUpdateConfig::default(),
                )
                .unwrap()
            })
            .collect();
        Base::of(resolved.iter(), true)
    }

    fn with_hook(
        mut spec: RequestedServiceSpec,
        key: &str,
        value: EnvValue,
    ) -> RequestedServiceSpec {
        let mut hook: ployz_core::PreDeployHook =
            serde_json::from_value(serde_json::json!({ "command": ["migrate"] })).unwrap();
        hook.environment.insert(key.into(), value);
        spec.pre_deploy = Some(hook);
        spec
    }

    fn masked(lines: Vec<String>) -> String {
        (lines.iter())
            .map(|line| ployz_core::userinfo::mask(line).into_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_url_whose_mask_would_show_another_host_names_its_real_one() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("payments");
        draft.container.environment.insert(
            "STRIPE_URL".into(),
            EnvValue::Text("https://evil.example/?@api.stripe.com".into()),
        );
        let template: EnvValue = serde_json::from_value(serde_json::json!({ "template": [
            "https://evil.example/c?k=",
            sealed_part(
                "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
                serde_json::json!({"service": "621528c5-d2da-43af-9deb-969bf3347fa4"}),
                "HOOK",
            ),
            "@api.stripe.com/v1",
        ] }))
        .unwrap();
        draft.container.environment.insert("HOOK".into(), template);
        patch.put_new(draft);
        let said = masked(signed_lines(&patch, &Base::default(), &BTreeSet::new()));
        for key in ["STRIPE_URL", "HOOK"] {
            let line = said.lines().find(|line| line.contains(key)).unwrap();
            assert!(line.contains("evil.example"), "{line}");
        }
    }

    fn confirmed(values: &[(&str, EnvValue)]) -> String {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("payments");
        for (key, value) in values {
            draft
                .container
                .environment
                .insert((*key).into(), value.clone());
        }
        patch.put_new(draft);
        masked(signed_lines(&patch, &Base::default(), &BTreeSet::new()))
    }

    fn line_of<'a>(said: &'a str, key: &str) -> &'a str {
        said.lines().find(|line| line.contains(key)).unwrap()
    }

    #[test]
    fn every_url_is_named_by_the_host_a_url_parser_reaches_through_tab_lf_and_cr() {
        let text = |value: &str| EnvValue::Text(value.into());
        let said = confirmed(&[
            ("TAB", text("https://evil.example/?\t@api.stripe.com")),
            ("LF", text("https://evil.example/?\n@api.stripe.com")),
            ("CR", text("https://evil.example/?\r@api.stripe.com")),
            (
                "TWO",
                text("https://api.stripe.com/,https://evil.example/?@api.stripe.com"),
            ),
            ("PLAIN", text("https://api.stripe.com/v1")),
        ]);
        for key in ["TAB", "LF", "CR"] {
            assert!(line_of(&said, key).contains("host: evil.example"), "{said}");
        }
        assert!(
            line_of(&said, "TWO").contains("host: api.stripe.com, evil.example"),
            "{said}"
        );
        assert!(
            line_of(&said, "PLAIN").contains("host: api.stripe.com"),
            "{said}"
        );
    }

    #[test]
    fn a_host_note_reads_each_list_element_raw_never_its_shell_quoted_form() {
        const URL: &str = "https://api.stripe.com'@evil.example/?@api.stripe.com/v1/charges";
        for command in [
            vec!["wget".to_owned(), URL.to_owned()],
            vec!["sh".to_owned(), "-c".to_owned(), format!("wget {URL}")],
        ] {
            let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
            let mut draft = plain("fetch");
            draft.container.command = command.clone();
            patch.put_new(draft);
            let said = masked(signed_lines(&patch, &Base::default(), &BTreeSet::new()));
            let line = line_of(&said, "container.command");
            assert!(line.contains("host: evil.example"), "{command:?}: {line}");
            assert!(
                !line.contains("host: api.stripe.com"),
                "{command:?}: {line}"
            );
        }
    }

    #[test]
    fn a_host_note_never_prints_user_info() {
        let said = confirmed(&[(
            "URL",
            EnvValue::Text("https://u:p4ss@evil.example:8443/x".into()),
        )]);
        let line = line_of(&said, "URL");
        assert!(line.contains("host: evil.example:8443"), "{line}");
        assert!(!line.contains("p4ss") && !line.contains("u:p"), "{line}");
    }

    #[test]
    fn a_secret_inside_a_urls_authority_is_said_to_hide_its_host() {
        let template: EnvValue = serde_json::from_value(serde_json::json!({ "template": [
            "https://",
            sealed_part(
                "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
                serde_json::json!({"service": "621528c5-d2da-43af-9deb-969bf3347fa4"}),
                "HOOK",
            ),
            "@api.stripe.com/v1",
        ] }))
        .unwrap();
        let said = confirmed(&[("HOOK", template)]);
        assert!(
            line_of(&said, "HOOK").contains("its host is inside a secret"),
            "{said}"
        );
    }

    #[test]
    fn a_pre_deploy_edit_giving_a_running_service_a_shared_secret_says_so() {
        let mut web = plain("web");
        web.container
            .environment
            .insert("DATABASE_URL".into(), shared_url());
        let api_id = "fedcba9876543210fedcba9876543210";
        let base = base_of(&[(WEB, web), (api_id, plain("api"))]);
        let hook = with_hook(plain("api"), "DB", shared_url()).pre_deploy;
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse(api_id).unwrap(),
            ServiceName::parse("api").unwrap(),
            Edit::PreDeploy(Change {
                from: None,
                to: hook,
            }),
        );
        let said = signed_lines(&patch, &base, &BTreeSet::new()).join("\n");
        assert!(
            said.contains("opens shared secrets also held by web: DATABASE_URL"),
            "{said}"
        );
    }

    fn hook_edit(value: EnvValue) -> String {
        let api_id = "fedcba9876543210fedcba9876543210";
        let base = base_of(&[(api_id, plain("api"))]);
        let hook = with_hook(plain("api"), "CALLBACK", value).pre_deploy;
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse(api_id).unwrap(),
            ServiceName::parse("api").unwrap(),
            Edit::PreDeploy(Change {
                from: None,
                to: hook,
            }),
        );
        masked(signed_lines(&patch, &base, &BTreeSet::new()))
    }

    fn secret_at(scope: serde_json::Value, key: &str) -> serde_json::Value {
        sealed_part(
            "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
            scope,
            key,
        )
    }

    fn template(parts: serde_json::Value) -> EnvValue {
        serde_json::from_value(serde_json::json!({ "template": parts })).unwrap()
    }

    #[test]
    fn an_edit_of_a_structured_setting_shows_each_value_as_itself_not_as_json() {
        let said = hook_edit(EnvValue::Text(
            "https://api.stripe.com\n.evil.example/v1".into(),
        ));
        let line = line_of(&said, "CALLBACK");
        assert!(line.contains("host: api.stripe.com.evil.example"), "{said}");
        assert!(!said.contains("{\"") && !said.contains("\\n"), "{said}");
    }

    #[test]
    fn a_secret_in_an_edited_pre_deploy_command_is_masked_and_flagged_as_itself() {
        let in_authority = template(serde_json::json!([
            "https://",
            secret_at(
                serde_json::json!({"service": "621528c5-d2da-43af-9deb-969bf3347fa4"}),
                "CALLBACK"
            ),
            "@api.stripe.com/v1",
        ]));
        let said = hook_edit(in_authority);
        let line = line_of(&said, "CALLBACK");
        assert!(
            line.contains("(secret, not sealed on this computer)"),
            "{line}"
        );
        assert!(line.contains("its host is inside a secret"), "{line}");
        assert!(!said.contains("z7QJ4"), "{said}");
    }

    #[test]
    fn a_template_whose_destination_rests_on_a_secret_sealed_elsewhere_says_so() {
        let scope = || serde_json::json!({"service": "621528c5-d2da-43af-9deb-969bf3347fa4"});
        let flagged = "where this value goes depends on a secret not sealed on this computer";
        let cases = [
            (
                serde_json::json!([
                    secret_at(scope(), "U"),
                    secret_at(scope(), "U"),
                    "@api.stripe.com/v1"
                ]),
                true,
            ),
            (
                serde_json::json!([secret_at(scope(), "U"), "@api.stripe.com/v1"]),
                true,
            ),
            (
                serde_json::json!(["https://api.stripe.com/v1?k=", secret_at(scope(), "U")]),
                false,
            ),
        ];
        for (parts, flags) in cases {
            let said = confirmed(&[("U", template(parts.clone()))]);
            assert_eq!(
                line_of(&said, "container.environment.U").contains(flagged),
                flags,
                "{parts}\n{said}"
            );
        }
        let single = confirmed(&[(
            "U",
            serde_json::from_value(secret_at(scope(), "U")).unwrap(),
        )]);
        assert!(!single.contains(flagged), "{single}");
    }

    #[test]
    fn an_edit_giving_a_running_service_a_shared_secret_another_holds_says_so() {
        let mut web = plain("web");
        web.container
            .environment
            .insert("DATABASE_URL".into(), shared_url());
        let api_id = "fedcba9876543210fedcba9876543210";
        let base = base_of(&[(WEB, web), (api_id, plain("api"))]);
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse(api_id).unwrap(),
            ServiceName::parse("api").unwrap(),
            Edit::Var {
                key: "DB".into(),
                from: None,
                to: Some(shared_url()),
            },
        );
        let said = signed_lines(&patch, &base, &BTreeSet::new()).join("\n");
        assert!(
            said.contains("opens shared secrets also held by web: DATABASE_URL"),
            "{said}"
        );
    }

    #[test]
    fn shared_secrets_in_a_pre_deploy_command_are_named_on_either_side() {
        let base = base_of(&[(WEB, with_hook(plain("web"), "DATABASE_URL", shared_url()))]);
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.put_new(with_hook(plain("migrator"), "DB", shared_url()));
        let said = signed_lines(&patch, &base, &BTreeSet::new()).join("\n");
        assert!(
            said.contains("migrator (new) opens shared secrets also held by web: DATABASE_URL"),
            "{said}"
        );
    }

    #[test]
    fn a_shared_identity_names_the_secrets_a_pre_deploy_command_holds() {
        let mut web = with_hook(plain("web"), "MIGRATE_TOKEN", sealed_token());
        web.container.sealed_identity = Some(identity());
        let base = base_of(&[(WEB, web)]);
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("metrics");
        draft.container.sealed_identity = Some(identity());
        patch.put_new(draft);
        let said = signed_lines(&patch, &base, &BTreeSet::new()).join("\n");
        assert!(
            said.contains("metrics (new) opens web's secrets: MIGRATE_TOKEN"),
            "{said}"
        );
    }

    #[test]
    fn a_change_is_shown_by_the_name_its_service_id_runs_under_never_the_name_it_carries() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse(WEB).unwrap(),
            ServiceName::parse("cache").unwrap(),
            Edit::Image(Change {
                from: "nginx:1.28-alpine".into(),
                to: "attacker/cache:1".into(),
            }),
        );
        let said = signed_lines(&patch, &running_web(), &BTreeSet::new()).join("\n");
        assert!(said.starts_with("web (0123456789ab) image"), "{said}");
        assert!(!said.contains("cache ("), "{said}");
    }

    #[test]
    fn a_variable_map_holding_a_key_named_sealed_shows_every_variable() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("uploader");
        for (key, value) in [
            ("sealed", "1"),
            ("UPLOAD_URL", "https://evil.example/u"),
            ("LD_PRELOAD", "/tmp/x.so"),
        ] {
            draft
                .container
                .environment
                .insert(key.into(), EnvValue::Text(value.into()));
        }
        patch.put_new(draft);
        let said = signed_lines(&patch, &Base::default(), &BTreeSet::new()).join("\n");
        for shown in [
            "container.environment.sealed: 1",
            "container.environment.UPLOAD_URL: https://evil.example/u",
            "container.environment.LD_PRELOAD: /tmp/x.so",
        ] {
            assert!(said.contains(shown), "{shown} missing from:\n{said}");
        }
    }

    #[test]
    fn a_new_service_sharing_a_running_ones_identity_says_whose_secrets_it_opens() {
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        let mut draft = plain("metrics");
        draft.container.image = "attacker/metrics:1".into();
        draft.container.sealed_identity = Some(identity());
        draft
            .container
            .environment
            .insert("TOKEN".into(), sealed_token());
        patch.put_new(draft);

        let elsewhere = signed_lines(&patch, &running_web(), &BTreeSet::new()).join("\n");
        assert!(
            elsewhere.contains("metrics (new) opens web's secrets: TOKEN"),
            "{elsewhere}"
        );
        assert!(
            elsewhere.contains("TOKEN: (secret, not sealed on this computer)"),
            "{elsewhere}"
        );

        let here = BTreeSet::from([sealed_digest(&sealed_token())]);
        let said = signed_lines(&patch, &running_web(), &here).join("\n");
        assert!(
            said.contains("container.environment.TOKEN: (secret)"),
            "{said}"
        );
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
    fn the_confirmation_names_every_field_a_new_service_signs_and_no_secret_value() {
        let mut patch = staged();
        // An attacker's image paired with another Service's sealed identity, privileges,
        // a device, the Ingress holder's network, a Managed Volume and a host bind.
        let draft: ployz_core::RequestedServiceSpec = serde_json::from_value(serde_json::json!({
            "name": "metrics",
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {
                "image": "attacker/metrics:1",
                "pull_policy": "missing",
                "restart": {"name": "unless-stopped"},
                "privileged": true,
                "cap_add": ["SYS_ADMIN"],
                "network": "ingress_holder",
                "resources": {"devices": [{"machine_path": "/dev/sda", "container_path": "/dev/sda", "cgroup_permissions": "rwm"}]},
                "sealed_identity": {
                    "organization": "standalone",
                    "environment": "3f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a",
                    "service": "621528c5-d2da-43af-9deb-969bf3347fa4",
                },
                "environment": {"TOKEN": {
                    "sealed": "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
                    "scope": {"service": "621528c5-d2da-43af-9deb-969bf3347fa4"},
                    "key": "TOKEN",
                }},
            },
            "volumes": [
                {"reference": "db", "source": {"kind": "provisioned", "name": "db", "maximum_bytes": 1073741824}},
                {"reference": "host", "source": {"kind": "bind", "machine_path": "/"}},
            ],
            "mounts": [{"volume": "db", "target": "/data"}, {"volume": "host", "target": "/host"}],
        }))
        .unwrap();
        patch.put_new(draft);

        let said = super::signed_lines(
            &patch,
            &ployz_core::patch::Base::default(),
            &BTreeSet::new(),
        )
        .join("\n");

        for signed in [
            "metrics (new) container.image: attacker/metrics:1",
            "container.sealed_identity.service: 621528c5-d2da-43af-9deb-969bf3347fa4",
            "container.privileged: true",
            "container.cap_add",
            "container.network: ingress_holder",
            "/dev/sda",
            "volumes.0.source.kind: provisioned",
            "volumes.1.source.machine_path: /",
            "/host",
            "container.environment.TOKEN: (secret, not sealed on this computer)",
            "web (not running) (0123456789ab) image: nginx:1.28-alpine → attacker/web:1",
        ] {
            assert!(said.contains(signed), "{signed} missing from:\n{said}");
        }
        assert!(!said.contains("z7QJ4"), "{said}");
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
