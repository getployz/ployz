//! What every command that stages or deploys an Environment's changes starts from: the
//! Servers' specs, the Patch staged for the Environment, and the Namespace that
//! `--project` and `--env` name.

use clap::ArgMatches;
use ployz_client::lost::{Found, Lost, Unsure};
use ployz_client::patch::Observed;
use ployz_client::staging::{Inbox, PatchFiles, Staging};
use ployz_core::patch::{
    Base, ConflictKind, Edit, Field, Overlay, Patch, ServiceChange, already_runs,
};
use ployz_core::{
    ClusterUnproven, EnvValue, Hint, Namespace, RequestedServiceSpec, RpcErrorCode, SealedIdentity,
    SealingPublicKey, ServiceId, ServiceName,
};

use super::setting::{Setting, To};
use super::{Error, config_path, leaf_matches, place, route};
use crate::connect::Client;
use crate::ui::Gaps;

/// One Environment, as a command edits or deploys it.
pub(super) struct Authoring {
    pub(super) client: Client,
    pub(super) config: std::path::PathBuf,
    pub(super) live: Observed,
    pub(super) namespace: Namespace,
    pub(super) staging: Staging,
    /// Whether nothing runs or is staged in the Environment yet.
    pub(super) new: bool,
    /// The Services there only a Server that is gone ran, read by [`Self::open_with_lost`]
    /// alone, or `None` when one of `unsure` may run any of them.
    pub(super) lost: Option<Vec<Lost>>,
    /// The Servers that may be up though they didn't say what they run, read with `lost`.
    pub(super) unsure: Vec<Unsure>,
    /// The key a secret seals to, once [`Self::trust_sealing`] checked it.
    sealing: Option<SealingPublicKey>,
}

/// A Service a command names: one the Servers run, or a draft staged to start.
#[derive(Clone)]
pub(super) enum Named {
    Running {
        id: ServiceId,
        name: ServiceName,
        /// Each distinct spec its copies run.
        specs: Vec<RequestedServiceSpec>,
    },
    Draft(Box<RequestedServiceSpec>),
}

/// What a person typed for a Setting: plain text, a secret to seal, or nothing.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Typed {
    Text(String),
    Secret(String),
    Unset,
}

/// Every Environment the Servers run or this computer stages, with what each is.
#[derive(serde::Serialize)]
pub(super) struct Listed {
    pub(super) namespace: Namespace,
    pub(super) place: ployz_core::Place,
    /// Whether a Server that answered runs a Service in it; otherwise it is only staged.
    pub(super) running: bool,
}

/// The Environments the Servers run and this computer stages, and the Servers that didn't
/// answer.
pub(super) async fn environments(root: &ArgMatches) -> Result<(Vec<Listed>, Gaps), Error> {
    let leaf = leaf_matches(root);
    let context = leaf.get_one::<String>("context").map(String::as_str);
    let mut client = route::connect_full(leaf, context).await?;
    environments_on(leaf, context, &mut client).await
}

/// [`environments`], read through `client`.
pub(super) async fn environments_on(
    leaf: &ArgMatches,
    context: Option<&str>,
    client: &mut Client,
) -> Result<(Vec<Listed>, Gaps), Error> {
    let config = config_path(leaf)?;
    let cluster = client
        .confirm_entry()
        .await?
        .and_then(ployz_core::Sealing::held_key);
    let live = ployz_client::patch::read_live(client).await?;
    let drafts = match cluster {
        Some(cluster) => {
            staging(leaf, context, &config, &cluster)
                .await?
                .drafts()
                .await?
        }
        None => Vec::new(),
    };
    let running: std::collections::BTreeSet<&Namespace> = live.namespaces().collect();
    let mut every: Vec<&Namespace> = running.iter().copied().collect();
    every.extend(drafts.iter().map(Patch::namespace));
    every.sort();
    every.dedup();
    let listed = every
        .into_iter()
        .filter(|namespace| !namespace.is_system())
        .map(|namespace| Listed {
            namespace: namespace.clone(),
            place: namespace.place(),
            running: running.contains(namespace),
        })
        .collect();
    let gaps =
        Gaps::from_parts(live.failures.clone(), live.omitted.clone()).observed(&live.machines);
    Ok((listed, gaps))
}

/// Where staged changes live: Cloud's inbox when signed in to Ployz Cloud, else this
/// computer's Patch files for the Cluster with Sealing Key `cluster`.
async fn staging(
    leaf: &ArgMatches,
    context: Option<&str>,
    config: &std::path::Path,
    cluster: &SealingPublicKey,
) -> Result<Staging, Error> {
    Ok(match route::access(leaf, context).await? {
        route::Access::Cloud(credential) => {
            Staging::Inbox(Inbox::new(credential, acting_as_agent()))
        }
        route::Access::Direct { .. } => Staging::Files(PatchFiles::new(config, cluster)),
    })
}

/// The digests of the Sealed values this computer sealed, which a deploy's confirmation
/// tells apart from ones sealed anywhere else. Unreadable reads as none.
pub(super) fn sealed_here(config: &std::path::Path) -> std::collections::BTreeSet<String> {
    let record = ployz_client::config_dir::ConfigDir::new(config).sealed_here();
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Note `value` as sealed on this computer.
fn record_sealed(config: &std::path::Path, value: &EnvValue) -> Result<(), Error> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let record = ployz_client::config_dir::ConfigDir::new(config).sealed_here();
    let mut file = std::fs::File::options()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&record)?;
    writeln!(file, "{}", ployz_core::patch::confirm::sealed_digest(value))?;
    Ok(())
}

/// Whether an agent runs this command, as itself or through its own login.
pub(super) fn acting_as_agent() -> bool {
    crate::agent_call::agent_name().is_some() || crate::agent_login::acting()
}

impl Authoring {
    /// Reach the Cluster as this Device, read what its Servers run, and find the
    /// Environment `--project` and `--env` name.
    pub(super) async fn open(root: &ArgMatches) -> Result<Self, Error> {
        let scope = crate::scope::Scope::flags(leaf_matches(root))?.at();
        Self::open_scoped(root, &scope, false).await
    }

    /// [`Self::open`], with the Services only a Server that is gone ran, whose Environments
    /// count as known.
    pub(super) async fn open_with_lost(root: &ArgMatches) -> Result<Self, Error> {
        let scope = crate::scope::Scope::flags(leaf_matches(root))?.at();
        Self::open_scoped(root, &scope, true).await
    }

    /// [`Self::open`] at `environment` of `project`, whatever the flags say.
    pub(super) async fn open_at(
        root: &ArgMatches,
        project: &ployz_core::ProjectName,
        environment: &ployz_core::EnvironmentName,
    ) -> Result<Self, Error> {
        let scope = crate::scope::EnvironmentRef {
            project: Some(project.clone()),
            environment: Some(environment.clone()),
        };
        Self::open_scoped(root, &scope, false).await
    }

    /// [`Self::open`] at Environment `environment` of `--project`'s Project.
    pub(super) async fn open_named(
        root: &ArgMatches,
        environment: ployz_core::EnvironmentName,
    ) -> Result<Self, Error> {
        let mut scope = crate::scope::Scope::flags(leaf_matches(root))?.at();
        scope.environment = Some(environment);
        Self::open_scoped(root, &scope, false).await
    }

    async fn open_scoped(
        root: &ArgMatches,
        scope: &crate::scope::EnvironmentRef,
        with_lost: bool,
    ) -> Result<Self, Error> {
        let leaf = leaf_matches(root);
        let context = leaf.get_one::<String>("context").map(String::as_str);
        let config = config_path(leaf)?;
        let mut client = route::connect_full(leaf, context).await?;
        let cluster = client
            .confirm_entry()
            .await?
            .and_then(ployz_core::Sealing::held_key)
            .ok_or_else(|| {
                Error::conflict(
                    "The Server this CLI reached holds no Sealing Key, so nothing can be staged for its Cluster yet.",
                )
            })?;
        let live = ployz_client::patch::read_live(&mut client).await?;
        let Found { mut lost, unsure } = match with_lost {
            true => ployz_client::lost::read(&client, &live).await,
            false => Found::default(),
        };
        let staging = staging(leaf, context, &config, &cluster).await?;
        let drafts = staging.drafts().await?;
        let namespace = place::resolve(
            scope,
            (live.namespaces())
                .chain(drafts.iter().map(Patch::namespace))
                .chain(lost.iter().flatten().map(|service| &service.namespace)),
        )?;
        if let Some(lost) = &mut lost {
            lost.retain(|service| service.namespace == namespace);
        }
        let new = !live.namespaces().any(|running| *running == namespace)
            && !drafts.iter().any(|draft| *draft.namespace() == namespace);
        if let Some(staged) = drafts.iter().find(|draft| *draft.namespace() == namespace)
            && !staging.proposes()
            && !already_runs(staged, &live.base(&namespace)).is_empty()
        {
            let done = ployz_client::patch::already_runs(&mut client, staged).await?;
            staging
                .update(&namespace, |current| {
                    ployz_core::patch::drop_shipped(current, &done, &done);
                    Ok::<_, Error>(())
                })
                .await?;
        }
        Ok(Self {
            client,
            config,
            live,
            namespace,
            staging,
            new,
            lost,
            unsure,
            sealing: None,
        })
    }

    /// Check the key a secret seals to: the entry Server's own report over a connection
    /// the person chose, else only the key this computer pinned, never one on Cloud's word.
    pub(super) async fn trust_sealing(&mut self, root: &ArgMatches) -> Result<(), Error> {
        let config = config_path(leaf_matches(root))?;
        let reported = self
            .client
            .confirm_entry()
            .await?
            .and_then(ployz_core::Sealing::held_key);
        let seal_to = super::device::seal_to(&config, &self.client).await?;
        self.sealing = Some(seal_to.key(&mut self.client, reported).await?);
        Ok(())
    }

    /// The sentence a staging command ends with: what it staged or proposed, and where.
    pub(super) fn said_staged(&self, what: &str) -> String {
        let namespace = &self.namespace;
        let new = if self.new { " (a new Environment)" } else { "" };
        match self.staging.proposes() {
            true => {
                format!("Proposed {what} in {namespace}{new}; a person stages it in Ployz Cloud.")
            }
            false => format!("Staged {what} in {namespace}{new}; ployz deploy ships it."),
        }
    }

    pub(super) fn base(&self) -> Base {
        self.live.base(&self.namespace)
    }

    /// The Servers that didn't answer the read, named.
    pub(super) fn gaps(&self) -> Gaps {
        Gaps::from_parts(self.live.failures.clone(), self.live.omitted.clone())
            .observed(&self.live.machines)
    }

    /// Refuse a deploy of `landed` while a Service it changes runs on no Server that answered:
    /// one that didn't may run it already.
    pub(super) fn refuse_unread(&self, landed: &Overlay) -> Result<(), Error> {
        unread_refusal(landed, &self.gaps()).map_or(Ok(()), Err)
    }

    pub(super) async fn staged(&self) -> Result<Patch, Error> {
        Ok(self.staging.read(&self.namespace).await?)
    }

    /// The Service `typed` names in this Environment: by Service ID or name among what the
    /// Servers run, else a draft of that name staged in `patch`.
    pub(super) fn named(&self, base: &Base, patch: &Patch, typed: &str) -> Result<Named, Error> {
        if let Ok(id) = ServiceId::parse(typed)
            && let Some((id, name, specs)) = base.services().find(|(found, ..)| *found == id)
        {
            return Ok(running(id, name, specs));
        }
        let held: Vec<_> = (base.services())
            .filter(|(_, name, _)| name.as_str() == typed)
            .collect();
        match held[..] {
            [(id, name, specs)] => return Ok(running(id, name, specs)),
            [] => {}
            _ => {
                return Err(Error::ambiguous(format!(
                    "More than one Service runs as {typed} in {}; name one by its Service ID.",
                    self.namespace
                ))
                .hint(Hint::Valid(
                    held.iter().map(|(id, ..)| id.to_string()).collect(),
                )));
            }
        }
        if let Some(draft) =
            (patch.new_services().iter()).find(|draft| draft.name.as_str() == typed)
        {
            return Ok(Named::Draft(Box::new(draft.clone())));
        }
        let missing = format!(
            "No Service {typed} runs or is staged in {}.",
            self.namespace
        );
        if !self.unsure.is_empty() {
            let servers: Vec<_> = self.unsure.iter().map(|unsure| &unsure.server).collect();
            return Err(Error::not_found(format!(
                "{missing} It may run on {}, which can't be checked from here.",
                super::joined(&servers)
            )));
        }
        Err(Error::not_found(missing).hint(Hint::Next(format!(
            "ployz service add {typed} --image IMAGE"
        ))))
    }

    /// The Service `typed` names, by name or Service ID, among those only a Server that is gone
    /// ran.
    pub(super) fn lost_named(&self, typed: &str) -> Option<&Lost> {
        (self.lost.iter().flatten())
            .find(|lost| lost.service.as_str() == typed || lost.service_id.as_str() == typed)
    }

    /// Stage `setting` of `named` as `typed` in `patch`, sealing a secret to this Cluster.
    pub(super) fn stage(
        &self,
        patch: &mut Patch,
        named: Named,
        setting: &Setting,
        typed: Typed,
    ) -> Result<(), Error> {
        match named {
            Named::Running { id, name, specs } => {
                if let Some(ServiceChange::Remove { .. }) = patch.services().get(&id) {
                    return Err(Error::conflict(format!(
                        "{name} is staged for removal, so it takes no edits."
                    ))
                    .hint(Hint::Undo(format!("ployz discard {name}"))));
                }
                let mut identity = None;
                let mut changes = Vec::new();
                let mut copies = Vec::new();
                for spec in &specs {
                    let was = super::setting::with_staged(spec, patch, id);
                    let to = self.to(setting, &typed, &was, &mut identity)?;
                    changes.push(setting.edits(&was, to)?);
                    copies.push(was);
                }
                changes.dedup();
                let Some(edits) = landing_everywhere(&changes, &copies) else {
                    return Err(Error::conflict(format!(
                        "{name}'s copies run different {setting} values; finish the deploy that left them so first."
                    )));
                };
                if let Some(identity) = identity {
                    patch.stage(
                        id,
                        name.clone(),
                        Edit::SealedIdentity(ployz_core::patch::Change {
                            from: None,
                            to: Some(identity),
                        }),
                    );
                }
                for edit in edits {
                    patch.stage(id, name.clone(), edit.clone());
                }
            }
            Named::Draft(mut spec) => {
                let mut identity = None;
                let to = self.to(setting, &typed, &spec, &mut identity)?;
                if identity.is_some() {
                    spec.container.sealed_identity = identity;
                }
                setting.write(&mut spec, to)?;
                patch.put_new(*spec);
            }
        }
        Ok(())
    }

    /// Stage what `change` does to `named`, as it runs with what `patch` already stages for
    /// it, as edits from that: a domain or config file added on top of the last one staged.
    /// `what` names the part `change` touches, for the refusal when its copies differ.
    pub(super) fn reshape(
        patch: &mut Patch,
        named: Named,
        what: &str,
        mut change: impl FnMut(&mut RequestedServiceSpec) -> Result<(), Error>,
    ) -> Result<(), Error> {
        match named {
            Named::Running { id, name, specs } => {
                let staged = match patch.services().get(&id) {
                    Some(ServiceChange::Remove { .. }) => {
                        return Err(Error::conflict(format!(
                            "{name} is staged for removal, so it takes no edits."
                        ))
                        .hint(Hint::Undo(format!("ployz discard {name}"))));
                    }
                    Some(ServiceChange::Edit { edits, .. }) => edits.clone(),
                    None => Vec::new(),
                };
                let mut made = Vec::new();
                for spec in specs {
                    let mut was = spec;
                    let landed = ployz_core::patch::land_edits(&staged, &mut was);
                    let mut to = was.clone();
                    change(&mut to)?;
                    let edits = ployz_core::patch::edits_between(&was, &to).map_err(|_| {
                        Error::coded(
                            ployz_core::RpcErrorCode::Internal,
                            format!("{name}'s {what} changed in a way no staged edit carries."),
                        )
                    })?;
                    // A staged edit whose base the Servers moved off would be lost under this one.
                    if let Some(field) = edits.iter().map(Edit::field).find(|field| {
                        landed.moved.contains(field)
                            || (landed.invalid_configs.is_some()
                                && matches!(field, Field::Config { .. } | Field::ConfigMounts))
                    }) {
                        return Err(Error::conflict(format!(
                            "{name}'s {field} changed on the Servers since it was staged, so nothing was staged on top."
                        ))
                        .hint(Hint::Inspect("ployz diff".into())));
                    }
                    made.push(edits);
                }
                made.dedup();
                let [edits] = &made[..] else {
                    return Err(Error::conflict(format!(
                        "{name}'s copies run different {what}; finish the deploy that left them so first."
                    )));
                };
                for edit in edits {
                    patch.stage(id, name.clone(), edit.clone());
                }
            }
            Named::Draft(mut spec) => {
                change(&mut spec)?;
                patch.put_new(*spec);
            }
        }
        Ok(())
    }

    /// The value `typed` stages on `spec`: a secret sealed under the identity `spec`'s
    /// Sealed values have, or a new one put in `identity` for the caller to stage too.
    fn to(
        &self,
        setting: &Setting,
        typed: &Typed,
        spec: &RequestedServiceSpec,
        identity: &mut Option<SealedIdentity>,
    ) -> Result<To, Error> {
        Ok(match (typed, setting) {
            (Typed::Text(text), _) => To::Text(text.clone()),
            (Typed::Unset, _) => To::Unset,
            (Typed::Secret(plaintext), Setting::Var(key)) => {
                let sealed_for = match (&spec.container.sealed_identity, &identity) {
                    (Some(held), _) => held.clone(),
                    (None, Some(made)) => made.clone(),
                    (None, None) => identity
                        .insert(SealedIdentity {
                            organization: STANDALONE.to_owned(),
                            environment: self.namespace.environment_id(),
                            service: uuid::Uuid::new_v4(),
                        })
                        .clone(),
                };
                let sealing = self.sealing.as_ref().ok_or_else(|| {
                    Error::coded(
                        ployz_core::RpcErrorCode::Internal,
                        "The Cluster's Sealing Key wasn't checked before sealing.",
                    )
                })?;
                let sealed = ployz_core::seal_value(sealing, &sealed_for, key, plaintext).map_err(
                    |error| {
                        Error::caused(
                            ployz_core::RpcErrorCode::Internal,
                            "The secret couldn't be sealed.",
                            error,
                        )
                    },
                )?;
                let value = EnvValue::Sealed(sealed.value);
                record_sealed(&self.config, &value)?;
                To::Sealed(value)
            }
            (Typed::Secret(_), _) => {
                return Err(Error::usage(format!(
                    "Only a variable can be secret; {}.{setting} can't.",
                    spec.name
                )));
            }
        })
    }
}

/// The Organization a Sealed value made without Ployz Cloud is bound to. It only has to
/// stay the same for the value to open.
const STANDALONE: &str = "standalone";

fn running(id: ServiceId, name: &ServiceName, specs: &[ployz_core::ResolvedServiceSpec]) -> Named {
    Named::Running {
        id,
        name: name.clone(),
        specs: specs
            .iter()
            .map(ployz_core::ResolvedServiceSpec::to_requested)
            .collect(),
    }
}

/// The one of `changes`, each made from one of `copies`, that lands on them all: a deploy that
/// left some copies behind is finished by the same change again.
fn landing_everywhere<'a>(
    changes: &'a [Vec<Edit>],
    copies: &[RequestedServiceSpec],
) -> Option<&'a Vec<Edit>> {
    if let [edits] = changes {
        return Some(edits);
    }
    changes.iter().find(|edits| {
        !edits.is_empty()
            && copies.iter().all(|copy| {
                let landed = ployz_core::patch::land_edits(edits, &mut copy.clone());
                landed.moved.is_empty() && landed.invalid_configs.is_none()
            })
    })
}

fn unread_refusal(landed: &Overlay, gaps: &Gaps) -> Option<Error> {
    let services: Vec<&ServiceName> = (landed.conflicts.iter())
        .filter(|conflict| conflict.kind == ConflictKind::Unread)
        .map(|conflict| &conflict.service)
        .collect();
    if services.is_empty() {
        return None;
    }
    let services = super::joined(&services);
    let outdated: Vec<String> = (gaps.failures.iter())
        .filter(|failure| {
            (failure.error.marked::<ClusterUnproven>()).is_some_and(|unproven| unproven.outdated)
        })
        .map(|failure| gaps.name(&failure.machine_id))
        .collect();
    let refused = |message| {
        Error::detailed(
            RpcErrorCode::Conflict,
            message,
            serde_json::json!({ "conflicts": landed.conflicts, "unread": gaps }),
        )
    };
    if outdated.is_empty() {
        gaps.warn_that(&format!(
            "it may already run {services} or serve the same domain"
        ));
        return Some(refused(format!(
            "{services} can't deploy until {} can be checked. Nothing was deployed.",
            gaps.listed()
        )));
    }
    let upgrade = ["ployz", "server", "upgrade", "stable"]
        .into_iter()
        .chain(outdated.iter().map(String::as_str));
    Some(
        refused(format!(
            "{services} can't deploy until you upgrade {}. The Ployz there is too old to prove the Server is yours. Nothing was deployed.",
            outdated.join(", ")
        ))
        .hint(Hint::Next(shell_words::join(upgrade))),
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn a_seal_is_recorded_owner_only_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        let value = EnvValue::Text("stands in for a sealed value".into());

        record_sealed(&config, &value).unwrap();

        let record = ployz_client::config_dir::ConfigDir::new(&config).sealed_here();
        let mode = std::fs::metadata(record).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(sealed_here(&config).contains(&ployz_core::patch::confirm::sealed_digest(&value)));
    }

    /// A deploy that left a Server behind is finished by running it again: the copies that took
    /// the new image, pinned, are where the change leads. A third image still refuses.
    #[test]
    fn a_change_some_copies_already_took_lands_on_the_rest() {
        let name = ServiceName::parse("web").unwrap();
        let took = format!("nginx:2@sha256:{}", "2".repeat(64));
        let staged = |to: &str| {
            let copies =
                ["nginx:1", took.as_str()].map(|image| super::super::setting::draft(&name, image));
            let changes = copies
                .each_ref()
                .map(|copy| Setting::Image.edits(copy, To::Text(to.to_owned())).unwrap());
            landing_everywhere(&changes, &copies).cloned()
        };
        assert_eq!(
            staged("nginx:2"),
            Some(vec![Edit::Image(ployz_core::patch::Change {
                from: "nginx:1".into(),
                to: "nginx:2".into(),
            })])
        );
        assert_eq!(staged("nginx:3"), None);
    }

    /// A new Service waits for the Server that couldn't be read, and the refusal names it: with
    /// its upgrade when that lets it be read.
    #[test]
    fn a_new_service_blocked_by_an_unread_server_names_that_server() {
        use ployz_core::{MachineFailure, MachineId, MachineName, RpcError};
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            ServiceName::parse("web").unwrap(),
            Edit::Image(ployz_core::patch::Change {
                from: "nginx:1".into(),
                to: "nginx:2".into(),
            }),
        );
        let id = MachineId::parse("3".repeat(32)).unwrap();
        let name = MachineName::parse("machine-3").unwrap();
        let refusal = |complete, error: RpcError| {
            let gaps = Gaps::from_parts(
                vec![MachineFailure {
                    machine_id: id,
                    error,
                }],
                Vec::new(),
            )
            .named([(id, &name)]);
            let landed = ployz_core::patch::overlay(&patch, &Base::of(&[], complete));
            unread_refusal(&landed, &gaps).map(|error| crate::ui::UiErrorJson::error_json(&error))
        };
        let silent = || RpcError::unavailable("no answer");
        let old = refusal(false, silent().mark(&ClusterUnproven { outdated: true })).unwrap();
        assert_eq!(
            old.pointer("/details/next"),
            Some(&serde_json::json!("ployz server upgrade stable machine-3"))
        );
        let down = refusal(false, silent()).unwrap();
        assert!(
            down.to_string().contains("until machine-3 can be checked"),
            "{down}"
        );
        assert!(refusal(true, silent()).is_none(), "every Server answered");
    }

    #[test]
    fn a_reshape_builds_on_what_is_staged_and_stages_one_edit_from_what_runs() {
        let web: ployz_core::ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
            "service_id": "0123456789abcdef0123456789abcdef",
            "name": "web",
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
        }))
        .unwrap();
        let named = || running(web.service_id, &web.name, std::slice::from_ref(&web));
        let add = |host: &str| {
            let host = ployz_core::IngressHost::parse(host).unwrap();
            move |spec: &mut RequestedServiceSpec| {
                spec.ports.push(ployz_core::PortPublication::Ingress {
                    hostname: host.clone(),
                    load_balancer_port: std::num::NonZeroU16::new(443).unwrap(),
                    container_port: std::num::NonZeroU16::new(80).unwrap(),
                    http_protocol: ployz_core::HttpProtocol::Http,
                    login: None,
                });
                Ok(())
            }
        };
        let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());

        Authoring::reshape(&mut patch, named(), "ports", add("a.example.com")).unwrap();
        Authoring::reshape(&mut patch, named(), "ports", add("b.example.com")).unwrap();

        let Some(ServiceChange::Edit { edits, .. }) = patch.services().get(&web.service_id) else {
            panic!("an edit staged on web");
        };
        let [Edit::Ports(change)] = &edits[..] else {
            panic!("one ports edit, not {edits:?}");
        };
        assert!(change.from.is_empty());
        assert_eq!(change.to.len(), 2);

        // Someone's staged a.example.com while the Servers came to run c.example.com.
        let mut moved = web.clone();
        let mut runs = moved.to_requested();
        add("c.example.com")(&mut runs).unwrap();
        moved.ports = runs.ports;
        let named = running(moved.service_id, &moved.name, std::slice::from_ref(&moved));
        let error = Authoring::reshape(&mut patch, named, "ports", add("d.example.com"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("changed on the Servers"), "{error}");
    }
}
