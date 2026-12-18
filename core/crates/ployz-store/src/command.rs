//! `write`'s commands, registered once in the [`commands!`] table: each row is a
//! [`Command`] variant, the [`Written`] variant that answers it, the IDs a create is
//! replayed by, and the call that runs it.

use ployz_core::RpcError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

pub use crate::config_item::{
    AttachConfig, ConfigFileSummary, ConfigMountAt, ConfigStaged, ConfigSummary, CreateConfig,
    DeleteConfig, DetachConfig, PutConfigFile, RemoveConfigFile, RenameConfig,
};
pub use crate::deployment::admit::{
    Admit, AdmitRemoval, Cancel, Deploy, Latest, Reapply, Retry, ShutDown, Start,
};
pub use crate::project::{
    CreateEnvironment, CreateProject, EnvironmentCreated, ProjectCreated, ProjectSummary,
    RenameProject,
};
pub use crate::review::history::{HistoryStaged, NotSetVariable, StageHistory};
pub use crate::review::publish::{
    Discard, DiscardTarget, Discarded, Publish, Published, Reversal, WayBack,
};
pub use crate::service::{
    CreateService, RemoveService, RenameService, ServiceStaged, ServiceSummary,
};
pub use crate::settings::edit::{
    Change, Edit, Edited, GeneratedSecret, PlaintextSecret, SettingNote, TypedAddresses,
};
pub use crate::typed_address::Instead;
pub use crate::volume::{
    CreateVolume, DEFAULT_MOVE_DOWNTIME_SECS, FailoverRecorded, Mount, RecordFailover,
    RecordRestore, RecordStartAnyway, RecordTrashRestore, Remounted, RemoveVolume, RenameVolume,
    RestoreBackup, RestoreStaged, RestoreTrash, RestoreVolume, SetVolumeSharedWrites,
    SetVolumeStorage, StageMove, StartAnywayRecorded, VolumeStaged, VolumeSummary,
};

use crate::error;
use crate::followup::FollowUp;
use crate::scope::EnvironmentRef;
use crate::storage::Tx;
use crate::storage::json_text;
use crate::{Actor, Permission, Trusted};

/// What a command or query runs with: one open transaction, its caller, and the
/// evidence Cloud gathered. Only the Store makes one.
pub struct Call<'s> {
    pub(crate) tx: &'s mut dyn Tx,
    pub(crate) who: &'s Actor,
    pub(crate) trusted: &'s Trusted,
}

/// A [`Command`], or one of its payloads, and what it answers with.
pub trait Tell: Serialize {
    /// The result `write` returns for it: a [`Written`] variant's payload, or
    /// [`Written`] itself for a whole [`Command`].
    type Written: Serialize + DeserializeOwned;

    /// Run it in `at`'s transaction, once for a create's IDs.
    ///
    /// # Errors
    /// What running it refuses.
    #[doc(hidden)]
    fn apply(&self, at: &mut Call<'_>) -> Result<Self::Written, RpcError>;

    /// The whole command, tagged, as `write` takes it over HTTPS.
    fn to_command(&self) -> Value;

    /// Its result out of a [`Written`], as this command's own.
    ///
    /// # Errors
    /// `internal` for the result of another command.
    fn written(written: Written) -> Result<Self::Written, RpcError>;
}

/// The agent tools that send a command, or why none does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// Each tool by the name a model calls it by.
    Tools(&'static [&'static str]),
    None(&'static str),
}

macro_rules! claim {
    ([$($tool:ident),+]) => {
        Claim::Tools(&[$(stringify!($tool)),+])
    };
    (none $reason:literal) => {
        Claim::None($reason)
    };
}

/// The body of `decode` for a table whose enum is tagged by `$tag`: serde buffers an
/// internally tagged payload and loses the path inside it, so a refused payload is
/// decoded again on its own, without the tag.
macro_rules! tagged_decode {
    ($value:ident, $tag:literal, [$($variant:ident),*]) => {{
        use ployz_core::decode::decode;
        if let Ok(decoded) = Self::deserialize(&$value) {
            return Ok(decoded);
        }
        #[derive(Deserialize)]
        #[serde(tag = $tag, rename_all = "snake_case")]
        enum Tag {
            $($variant(serde::de::IgnoredAny),)*
        }
        let Ok(tag) = Tag::deserialize(&$value) else {
            return decode(&$value);
        };
        if let Value::Object(fields) = &mut $value {
            fields.remove($tag);
        }
        match tag {
            $(Tag::$variant(_) => decode(&$value).map(Self::$variant),)*
        }
    }};
}
pub(crate) use tagged_decode;

/// A payload that writes into the Environment its caller names.
pub(crate) trait InEnvironment: Clone {
    fn environment(&self) -> &EnvironmentRef;

    /// This payload written into `to` instead.
    #[must_use]
    fn rebound(&self, to: &EnvironmentRef) -> Self;
}

macro_rules! in_environment {
    ($($payload:ty),+ $(,)?) => {$(
        impl InEnvironment for $payload {
            fn environment(&self) -> &EnvironmentRef {
                &self.environment
            }

            fn rebound(&self, to: &EnvironmentRef) -> Self {
                Self {
                    environment: to.clone(),
                    ..self.clone()
                }
            }
        }
    )+};
}

in_environment!(
    CreateService,
    crate::CreateGitService,
    CreateVolume,
    StageMove,
    RestoreVolume,
    RestoreBackup,
    RestoreTrash,
    RecordRestore,
    RecordTrashRestore,
    RecordFailover,
    RecordStartAnyway,
    CreateConfig,
    PutConfigFile,
    RemoveConfigFile,
    RenameConfig,
    DeleteConfig,
    AttachConfig,
    DetachConfig,
    crate::AddDomain,
    Edit,
    Discard,
    Publish,
    crate::RecordApplied,
    RemoveService,
    RemoveVolume,
);

/// A `commands!` row's resend declaration: `keyed [IDS] if SAME`, `converges`,
/// `guarded by FIELD` or `once "why"`, and nothing else.
macro_rules! resend_declared {
    (keyed [$($id:expr),*] if $($same:ident)::+) => {};
    (converges) => {};
    (guarded by $guard:ident) => {};
    (once $why:literal) => {};
    ($($other:tt)*) => {
        compile_error!(concat!(
            "a `commands!` row declares how a resend is told from a new command after \
             `needs PERMISSION`: `keyed [IDS] if SAME`, `converges`, `guarded by FIELD` or \
             `once \"why\"`, not `",
            stringify!($($other)*),
            "`"
        ));
    };
}

/// Register every command. A row reads:
/// `/// doc` `Variant(Payload) -> WrittenVariant(Answer) [as *] needs PERMISSION RESEND
/// agent CLAIM => CALL;`
/// where `RESEND` is how the Store tells a resend from a new command, one of
/// `keyed [IDS] if SAME`, `converges`, `guarded by FIELD` or `once "why"`. `keyed` lists
/// the caller-minted IDs a create replays by (an optional one when the caller may send
/// none), and `SAME` (see [`crate::replay`]) refuses a replay its first answer no longer
/// fits. `converges` sets a wanted state a resend sets again. `guarded by FIELD` names the
/// payload field, an expected revision, version, status or name, the Store checks before
/// it changes anything, so a resend after the first is refused. `once` says why a resend
/// may do the work twice. `PERMISSION` is the [`Permission`] the caller must hold,
/// checked before the row replays or runs, `CLAIM` is `[tool, ...]`, the agent tools
/// that send it by the names a model calls them, or `none "why"`, and `CALL` runs it
/// with the names bound in the table's header.
macro_rules! commands {
    (
        |$tx:ident, $who:ident, $trusted:ident, $c:ident|
        $(
            $(#[doc = $doc:literal])*
            $variant:ident($payload:ty) -> $written:ident($answer:ty) $(as $unbox:tt)?
            needs $needs:ident
            $resend:ident $([$($id:expr),*] if $($same:ident)::+)? $(by $guard:ident)? $($why:literal)?
            agent $claim:tt $($reason:literal)? => $call:expr;
        )*
    ) => {
        /// One change to authored configuration, applied in one transaction.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[serde(tag = "command", rename_all = "snake_case")]
        #[ts(rename = "ConfigCommand")]
        pub enum Command {
            $($(#[doc = $doc])* $variant($payload),)*
        }

        impl Command {
            /// Every command by the name it is sent as, and its [`Claim`].
            pub fn claims() -> impl Iterator<Item = (String, Claim)> {
                #[derive(Serialize)]
                #[serde(rename_all = "snake_case")]
                enum Sent {
                    $($variant,)*
                }
                [$((Sent::$variant, claim!($claim $($reason)?)),)*]
                    .into_iter()
                    .map(|(name, claim)| match serde_json::to_value(name) {
                        Ok(Value::String(name)) => (name, claim),
                        _ => unreachable!("a unit variant serializes to its name"),
                    })
            }

            /// Refuses this command unless each registry login it sets is sealed, kept
            /// or removed, as [`Edit::refuse_unsealed_logins`] reads an Edit, alone or
            /// in a Batch. A client asks before it sends anything.
            ///
            /// # Errors
            /// What [`Edit::refuse_unsealed_logins`] refuses.
            pub fn refuse_unsealed_logins(&self) -> Result<(), RpcError> {
                let edits: Vec<&Edit> = if let Self::Edit(edit) = self {
                    vec![edit]
                } else if let Self::Batch(batch) = self {
                    batch
                        .commands
                        .iter()
                        .filter_map(|command| {
                            if let BatchCommand::Edit(edit) = command {
                                Some(edit)
                            } else {
                                None
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                edits.into_iter().try_for_each(Edit::refuse_unsealed_logins)
            }

            /// Decode a command a caller sent.
            ///
            /// # Errors
            /// Where it does not fit, inside its payload too, and what fits there;
            /// never a value it holds.
            pub fn decode(mut value: Value) -> Result<Self, ployz_core::decode::DecodeError> {
                tagged_decode!(value, "command", [$($variant),*])
            }
        }

        impl Tell for Command {
            type Written = Written;

            fn apply(&self, at: &mut Call<'_>) -> Result<Written, RpcError> {
                match self {
                    $(Self::$variant(command) => {
                        command.apply(at).map(|answer| Written::$written(answer.into()))
                    })*
                }
            }

            fn to_command(&self) -> Value {
                serde_json::to_value(self).expect("commands are JSON")
            }

            fn written(written: Written) -> Result<Written, RpcError> {
                Ok(written)
            }
        }

        $(
            resend_declared!($resend $([$($id),*] if $($same)::+)? $(by $guard)? $($why)?);

            impl Tell for $payload {
                type Written = $answer;

                fn apply(&self, at: &mut Call<'_>) -> Result<$answer, RpcError> {
                    at.trusted.admit(Permission::$needs)?;
                    $(let _ = &self.$guard;)?
                    let run = |at: &mut Call<'_>| -> Result<$answer, RpcError> {
                        let $c = self;
                        let $tx: &mut dyn Tx = &mut *at.tx;
                        let ($who, $trusted) = (at.who, at.trusted);
                        let _ = $trusted;
                        $call
                    };
                    $(
                        let $c = self;
                        let ids: Vec<&str> =
                            [$(Option::<&str>::from($id)),*].into_iter().flatten().collect();
                        if let Some(&id) = ids.first() {
                            let fits = |at: &mut Call<'_>, first: &$answer| {
                                $($same)::+(&mut *at.tx, at.who, self, first, id)
                            };
                            let answer = replayable(at, self, &ids, fits, run)?;
                            at.trusted.refuse_written_outside_environments(&answer)?;
                            return Ok(answer);
                        }
                    )?
                    let answer = run(at)?;
                    at.trusted.refuse_written_outside_environments(&answer)?;
                    Ok(answer)
                }

                fn to_command(&self) -> Value {
                    serde_json::to_value(Command::$variant(self.clone())).expect("commands are JSON")
                }

                fn written(written: Written) -> Result<$answer, RpcError> {
                    match written {
                        Written::$written(answer) => Ok($($unbox)? answer),
                        _ => Err(error::internal("The Store answered another command")),
                    }
                }
            }
        )*
    };
    ($($row:tt)*) => {
        compile_error!(
            "a `commands!` row reads `Variant(Payload) -> Written(Answer) [as *] \
             needs PERMISSION RESEND agent CLAIM => CALL;`: every row names the \
             `Permission` the caller must hold, `needs ChangesStage`, how a resend is told \
             from a new command, `keyed [IDS] if SAME` with a fn from `crate::replay`, \
             `converges`, `guarded by FIELD` or `once \"why\"`, and the agent tools that \
             send it, `agent [tool, ...]`, or why none does, `agent none \"why\"`"
        );
    };
}

commands! {
    |tx, who, trusted, c|
    /// Create a Project with its Default Environment.
    CreateProject(CreateProject) -> Project(ProjectCreated)
        needs ProjectCreate
        keyed [c.id.as_str(), c.default_environment.as_str()] if crate::replay::any
        agent [project_create]
        => crate::project::create_project(tx, who, c, trusted);
    /// Rename a Project; its Namespaces stay.
    RenameProject(RenameProject) -> ProjectRenamed(ProjectSummary)
        needs ProjectEdit
        guarded by project
        agent [project_rename]
        => crate::project::rename_project(tx, who, c);
    /// Create an Environment: a Copy of another, or Empty.
    CreateEnvironment(CreateEnvironment) -> Environment(EnvironmentCreated)
        needs EnvironmentCreate
        keyed [c.id.as_str()] if crate::replay::project
        agent [environment_create]
        => crate::project::create_environment(tx, who, c, trusted);
    /// Create an image Service, or an empty one.
    CreateService(CreateService) -> Service(ServiceStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent [service_add]
        => crate::service::create_service(tx, who, c, trusted);
    /// Create a Service that builds a GitHub repository.
    CreateGitService(crate::CreateGitService) -> Service(ServiceStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent [service_add]
        => crate::git::create_git_service(tx, who, c, trusted);
    /// Rename a Service, keeping its Private DNS name.
    RenameService(RenameService) -> ServiceRenamed(ServiceStaged)
        needs ChangesStage
        guarded by service
        agent [service_rename]
        => crate::service::rename_service(tx, who, c, trusted);
    /// Remove a Service from Working State; a Deploy removes it.
    RemoveService(RemoveService) -> ServiceRemoved(ServiceStaged)
        needs ChangesStage
        converges
        agent [service_remove]
        => crate::service::remove_service(tx, who, c, trusted);
    /// Create a Volume, optionally mounted into Services.
    CreateVolume(CreateVolume) -> Volume(VolumeStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent [volume_add]
        => crate::volume::create_volume(tx, who, c, trusted);
    /// Stage a stateful Service's move to another Server with its data: a new Volume the
    /// next Deploy fills from the Mirror there, mounted where the old one was.
    StageMove(StageMove) -> Volume(VolumeStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent [volume_move]
        => crate::volume::stage_move(tx, who, c, trusted);
    /// Stage a restore of a Volume's point into a new Volume on the Server that holds it,
    /// mounted where the old one was unless kept as new.
    RestoreVolume(RestoreVolume) -> Restored(RestoreStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent none "A restore is staged from the CLI or the dashboard."
        => crate::volume::stage_restore(tx, who, c, trusted);
    /// Stage a restore of a backup in the Cluster's bucket into a new Volume, Not in use.
    RestoreBackup(RestoreBackup) -> Restored(RestoreStaged)
        needs ServersOperate
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent none "A restore is staged from the CLI or the dashboard."
        => crate::volume::stage_backup_restore(tx, who, c, trusted);
    /// Record a staged restore's Restore step once it landed, so a Deploy can mount it.
    RecordRestore(RecordRestore) -> Volume(VolumeStaged)
        needs ChangesStage
        converges
        agent none "A restore is recorded by the client that sent its step."
        => crate::volume::record_restore(tx, who, c, trusted);
    /// Stage a restore of a Server's Trash entry into a new Volume, Not in use.
    RestoreTrash(RestoreTrash) -> Restored(RestoreStaged)
        needs ServersOperate
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent none "A restore is staged from the CLI or the dashboard."
        => crate::volume::stage_trash_restore(tx, who, c, trusted);
    /// Record a staged Trash restore once its Server made the new Volume, so a Deploy
    /// can mount it there.
    RecordTrashRestore(RecordTrashRestore) -> Volume(VolumeStaged)
        needs ServersOperate
        converges
        agent none "A restore is recorded by the client that sent its approval."
        => crate::volume::record_trash_restore(tx, who, c);
    /// Record a failover once its target took the Service and landed its Volumes, so a
    /// Deploy starts the Service there.
    RecordFailover(RecordFailover) -> FailedOver(FailoverRecorded)
        needs ChangesStage
        converges
        agent none "A failover is recorded by the client that sent its confirmation."
        => crate::volume::failover::record_failover(tx, who, c, trusted);
    /// Record a Start anyway once the Server that handed a Service on took it back on its
    /// own Volumes, so a Deploy starts the Service there again.
    RecordStartAnyway(RecordStartAnyway) -> StartedAnyway(StartAnywayRecorded)
        needs ChangesStage
        converges
        agent none "A Start anyway is recorded by the client that sent its confirmation."
        => crate::volume::failover::record_start_anyway(tx, who, c, trusted);
    /// Change a draft Volume's storage; a deployed Managed Volume resizes through
    /// `ployz volume set --size` instead.
    SetVolumeStorage(SetVolumeStorage) -> Volume(VolumeStaged)
        needs ChangesStage
        converges
        agent [volume_update]
        => crate::volume::set_storage(tx, who, c, trusted);
    /// Allow or refuse more than one writer of a Volume; applies at once.
    SetVolumeSharedWrites(SetVolumeSharedWrites) -> Volume(VolumeStaged)
        needs ChangesStage
        converges
        agent [volume_update]
        => crate::volume::set_shared_writes(tx, who, c, trusted);
    /// Remove a Volume from Working State; a Deploy deletes its data.
    RemoveVolume(RemoveVolume) -> VolumeRemoved(VolumeStaged)
        needs ChangesStage
        converges
        agent [volume_remove]
        => crate::volume::remove_volume(tx, who, c, trusted);
    /// Rename a Volume; mounts follow it.
    RenameVolume(RenameVolume) -> VolumeRenamed(VolumeStaged)
        needs ChangesStage
        guarded by volume
        agent [volume_update]
        => crate::volume::rename_volume(tx, who, c, trusted);
    /// Create a Config, optionally mounted into Services.
    CreateConfig(CreateConfig) -> Config(ConfigStaged)
        needs ChangesStage
        keyed [c.id.as_str()] if crate::replay::same_environment
        agent [config_write]
        => crate::config_item::create_config(tx, who, c, trusted);
    /// Put a file into a Config, replacing one of that name.
    PutConfigFile(PutConfigFile) -> Config(ConfigStaged)
        needs ChangesStage
        converges
        agent [config_write]
        => crate::config_item::put_file(tx, who, c, trusted);
    /// Remove a file from a Config.
    RemoveConfigFile(RemoveConfigFile) -> Config(ConfigStaged)
        needs ChangesStage
        converges
        agent [config_remove]
        => crate::config_item::remove_file(tx, who, c, trusted);
    /// Rename a Config; mounts follow it.
    RenameConfig(RenameConfig) -> ConfigRenamed(ConfigStaged)
        needs ChangesStage
        guarded by config
        agent [config_rename]
        => crate::config_item::rename_config(tx, who, c, trusted);
    /// Delete a Config from Working State, unmounting it everywhere.
    DeleteConfig(DeleteConfig) -> ConfigRemoved(ConfigStaged)
        needs ChangesStage
        converges
        agent [config_remove]
        => crate::config_item::delete_config(tx, who, c, trusted);
    /// Mount a Config into a Service at a directory.
    AttachConfig(AttachConfig) -> Config(ConfigStaged)
        needs ChangesStage
        converges
        agent [config_write]
        => crate::config_item::attach_config(tx, who, c, trusted);
    /// Unmount a Config from a Service.
    DetachConfig(DetachConfig) -> Config(ConfigStaged)
        needs ChangesStage
        converges
        agent none "service_update unmounts a Config with an edit."
        => crate::config_item::detach_config(tx, who, c, trusted);
    /// Set and unset Settings in one Environment.
    Edit(Edit) -> Edited(Edited)
        needs ChangesStage
        converges
        agent [service_update, environment_setup]
        => crate::settings::edit::edit(tx, who, c, trusted);
    /// Save Working State as the next Saved revision.
    Publish(Publish) -> Published(Published)
        needs ChangesStage
        keyed [c.id.as_deref()] if crate::replay::same_environment
        agent [deploy]
        => crate::review::publish::publish(tx, who, c, trusted);
    /// Stage a guarded Restore or Undo of an immutable Saved revision.
    StageHistory(StageHistory) -> HistoryStaged(HistoryStaged)
        needs ChangesStage
        guarded by version
        agent [history]
        => crate::review::history::stage(tx, who, c, trusted);
    /// Return Working State, or part of it, to what is deployed.
    Discard(Discard) -> Discarded(Discarded)
        needs ChangesStage
        converges
        agent [discard]
        => crate::review::publish::discard(tx, who, c, trusted);
    /// Freeze Saved State into a queued Deployment, publishing Working State first,
    /// or queue again what an ended Deployment froze.
    Admit(Admit) -> Deployment(crate::DeploymentSummary)
        needs ChangesDeploy
        keyed [c.id().as_str()] if crate::replay::admit
        agent [deploy, environment_remove]
        => crate::deployment::admit::admit(tx, who, c, trusted);
    /// Hand a queued Deployment to a runner now.
    Start(Start) -> Deployment(crate::DeploymentSummary)
        needs ChangesDeploy
        guarded by deployment
        agent [deployment_start]
        => crate::deployment::start(tx, who, &c.deployment, trusted);
    /// Cancel a queued or running Deployment.
    Cancel(Cancel) -> Deployment(crate::DeploymentSummary)
        needs ChangesDeploy
        converges
        agent [deployment_cancel]
        => crate::removal::cancel(tx, who, &c.deployment, trusted);
    /// Give a Service a generated or custom public domain.
    AddDomain(crate::AddDomain) -> DomainAdded(crate::DomainAdded)
        needs ChangesStage
        converges
        agent [domain_set]
        => crate::domain::add_domain(tx, who, c, trusted);
    /// Change the prefix of a Service's generated domain.
    SetGeneratedDomain(crate::SetGeneratedDomain) -> Domain(crate::DomainStaged)
        needs ChangesStage
        converges
        agent [domain_set]
        => crate::domain::set_generated_domain(tx, who, c, trusted);
    /// Take a public domain off its Service.
    RemoveDomain(crate::RemoveDomain) -> Domain(crate::DomainStaged)
        needs ChangesStage
        converges
        agent [domain_remove]
        => crate::domain::remove_domain(tx, who, c, trusted);
    /// Bring the ticked rows of a Compare from one Environment of a Project into
    /// another: staged there, never removing or deploying.
    Sync(crate::SyncChanges) -> Synced(crate::Synced)
        needs ChangesStage
        converges
        agent [environment_create]
        => crate::branch::sync(tx, who, c, trusted);
    /// Record a project file's spec as what the Environment last applied.
    RecordApplied(crate::RecordApplied) -> Applied(crate::AppliedRecorded)
        needs ChangesStage
        guarded by serial
        agent none "Only a project file apply records what it applied."
        => crate::applied::record(tx, who, c, trusted);
    /// Set the Organization's Build Order, at once.
    SetBuildOrder(crate::SetBuildOrder) -> BuildOrder(crate::BuildOrderView)
        needs OrgSettings
        converges
        agent none "No tool sets the build order."
        => crate::builders::set_build_order(tx, who, c);
    /// Give a region a name. Nothing that places reads it, so nothing restarts.
    NameRegion(crate::NameRegion) -> RegionNamed(crate::Region)
        needs ServersOperate
        converges
        agent [region_rename]
        => crate::region::name(tx, who, c);
    /// Make an Environment its Project's Default Environment.
    SetDefaultEnvironment(crate::SetDefaultEnvironment)
        -> DefaultEnvironment(crate::EnvironmentsView)
        needs ProjectEdit
        converges
        agent [project_rename]
        => crate::teardown::set_default(tx, who, c);
    /// Change whether an agent's deploys into an Environment, and its deploys that
    /// destroy something, ask a person first.
    SetEnvironmentAsks(crate::SetEnvironmentAsks) -> EnvironmentAsks(crate::EnvironmentAsksView)
        needs EnvironmentsApprovals
        converges
        agent none "Only a person changes what asks first."
        => crate::teardown::set_asks(tx, who, c);
    /// Remove an Environment or a Project: off the Servers, then out of the Store.
    Remove(crate::Remove) -> Removal(crate::Removal)
        needs EnvironmentDelete
        converges
        agent [environment_remove, project_remove]
        => {
            if c.environment.is_none() {
                trusted.admit(Permission::ProjectDelete)?;
            }
            crate::removal::remove(tx, who, c, trusted)
        };
    /// Stop removing an Environment or a Project, or restore one from Trash.
    CancelRemoval(crate::CancelRemoval) -> RemovalCancelled(crate::RemovalCancelled)
        needs ChangesDeploy
        converges
        agent [environment_remove, project_remove]
        => crate::removal::cancel_removal(tx, who, c);
    /// Delete an Environment or a Project in Trash for good, without waiting.
    DeleteNow(crate::DeleteNow) -> Removal(crate::Removal)
        needs TrashDelete
        converges
        agent none "Only a person deletes from Trash for good."
        => crate::removal::delete_now(tx, who, c, trusted);
    /// Change a Project's PR plan for one repository.
    SetPrPlan(crate::SetPrPlan) -> PrPlans(crate::PrPlansView)
        needs ProjectEdit
        converges
        agent none "Only a person signs the preview rule, or ends it and closes every preview."
        => crate::pull_request::set_plan(tx, who, c, trusted);
    /// Keep the automatic deploy rule a Device signed for an Environment.
    ApproveRule(crate::ApproveRule) -> Rule(crate::RuleView) as *
        needs ChangesDeploy
        converges
        agent none "A person's Device signs a rule that deploys every push of a branch."
        => crate::auto_rule::end(tx, who, c);
    /// Deploy a member's pull request as a preview now.
    DeployPreview(crate::DeployPullRequestPreview) -> Automated(crate::Automated)
        needs ChangesDeploy
        once "an open preview deploys its approved head again"
        agent [preview]
        => crate::pull_request::deploy_preview(tx, who, c, trusted);
    /// Close one live preview, freeing its place under the cap.
    ClosePreview(crate::ClosePreview) -> Automated(crate::Automated)
        needs ChangesDeploy
        converges
        agent none "Only a person closes a preview: it deletes its data."
        => crate::pull_request::close_preview(tx, who, c);
    /// Writes of one Environment applied together, all or none.
    Batch(Batch) -> Batch(Batched)
        needs ChangesStage
        guarded by expect
        agent [service_add, volume_add, config_write, config_rename, config_remove, discard, template_install]
        => {
            crate::scope::lock(tx, who, &c.environment)?.expect(c.expect)?;
            let mut at = Call { tx, who, trusted };
            c.commands
                .iter()
                .enumerate()
                .map(|(index, command)| {
                    command.apply(&c.environment, &mut at).map_err(|mut refused| {
                        // Its `next` reads what the commands before it wrote, and the
                        // refusal rolls them back.
                        if index > 0 {
                            FollowUp::remove_from(&mut refused.details);
                        }
                        refused
                    })
                })
                .collect::<Result<_, _>>()
                .map(|results| Batched { results })
        };
}

/// Writes of one Environment in one transaction, in order: all apply or none do.
/// Each create keeps its own caller-minted ID, so a retry replays it; the rest apply
/// again. Generated `AddDomain` commands are allowed (Cloud reserves the Cluster Domain
/// for them); a custom hostname is added after the Batch, on its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    /// The Environment every command writes. A command naming another is refused.
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// The commands, applied in order.
    pub commands: Vec<BatchCommand>,
    /// Refuse with `conflict` unless Working State is at this revision before the
    /// first command.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expect: Option<crate::Revision>,
}

/// Register every command a [`Batch`] may hold: the enum, the Environment a command
/// names, and the [`Command`] it runs as once bound to the Batch's own.
macro_rules! batch_commands {
    ($($(#[doc = $doc:literal])* $variant:ident($payload:ty);)*) => {
        /// A command a [`Batch`] may hold.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[serde(tag = "command", rename_all = "snake_case")]
        pub enum BatchCommand {
            $($(#[doc = $doc])* $variant($payload),)*
        }

        impl BatchCommand {
            fn named(&self) -> &EnvironmentRef {
                match self {
                    $(Self::$variant(payload) => payload.environment(),)*
                }
            }

            fn as_command(&self, at: &EnvironmentRef) -> Command {
                match self {
                    $(Self::$variant(payload) => Command::$variant(payload.rebound(at)),)*
                }
            }
        }
    };
}

batch_commands! {
    /// See [`Command::CreateService`].
    CreateService(CreateService);
    /// See [`Command::CreateVolume`].
    CreateVolume(CreateVolume);
    StageMove(StageMove);
    RestoreVolume(RestoreVolume);
    /// See [`Command::CreateConfig`].
    CreateConfig(CreateConfig);
    /// See [`Command::PutConfigFile`].
    PutConfigFile(PutConfigFile);
    /// See [`Command::RemoveConfigFile`].
    RemoveConfigFile(RemoveConfigFile);
    /// See [`Command::RenameConfig`].
    RenameConfig(RenameConfig);
    /// See [`Command::DeleteConfig`].
    DeleteConfig(DeleteConfig);
    /// See [`Command::AttachConfig`].
    AttachConfig(AttachConfig);
    /// See [`Command::DetachConfig`].
    DetachConfig(DetachConfig);
    /// See [`Command::AddDomain`]. Generated domains only (`hostname` must be `None`);
    /// custom hostnames must run as a top-level `AddDomain`.
    AddDomain(crate::AddDomain);
    /// See [`Command::Edit`].
    Edit(Edit);
    /// See [`Command::Discard`].
    Discard(Discard);
    RemoveService(RemoveService);
    RemoveVolume(RemoveVolume);
    RecordApplied(crate::RecordApplied);
}

impl BatchCommand {
    fn apply(&self, environment: &EnvironmentRef, at: &mut Call<'_>) -> Result<Written, RpcError> {
        let named = self.named();
        if named != environment && *named != EnvironmentRef::default() {
            return Err(error::invalid(
                "Every command in a Batch writes the Batch's Environment",
                json!({ "environment": named }),
            ));
        }
        if let Self::AddDomain(add) = self
            && let Some(hostname) = &add.hostname
        {
            return Err(error::invalid(
                "A Batch only adds generated domains; add a custom domain as its own command",
                json!({ "hostname": hostname }),
            ));
        }
        self.as_command(environment).apply(at)
    }
}

/// A write's answer as Cloud gets it: what the command did, and the pull requests
/// whose GitHub check it may move, which Cloud publishes again.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(rename = "ConfigCommitted")]
pub struct Committed {
    #[serde(flatten)]
    #[ts(flatten)]
    pub written: Written,
    /// The open PR Environments' pull requests in the Project of the Environment it
    /// wrote; none when it wrote none.
    pub checks: Vec<crate::PullRequestRef>,
}

/// What each command of a [`Batch`] did, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Batched {
    /// One result per command.
    pub results: Vec<Written>,
}

/// Register every answer: a [`Written`] variant and the answer it holds, which names
/// the Environments it touched through [`Answer`].
macro_rules! written {
    ($($(#[doc = $doc:literal])* $variant:ident($answer:ty),)*) => {
        /// What a command did.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[serde(tag = "written", rename_all = "snake_case")]
        #[ts(rename = "ConfigWritten")]
        pub enum Written {
            $($(#[doc = $doc])* $variant($answer),)*
        }

        impl Answer for Written {
            fn touched(&self) -> Vec<Touched<'_>> {
                match self {
                    $(Self::$variant(answer) => answer.touched(),)*
                }
            }
        }
    };
}

written! {
    /// A Project was created.
    Project(ProjectCreated),
    ProjectRenamed(ProjectSummary),
    /// An Environment was created.
    Environment(EnvironmentCreated),
    /// A Service was created.
    Service(ServiceStaged),
    ServiceRenamed(ServiceStaged),
    /// A Service was removed from Working State.
    ServiceRemoved(ServiceStaged),
    /// A Volume was created or its draft storage changed.
    Volume(VolumeStaged),
    Restored(RestoreStaged),
    FailedOver(FailoverRecorded),
    StartedAnyway(StartAnywayRecorded),
    /// A Volume was removed from Working State.
    VolumeRemoved(VolumeStaged),
    VolumeRenamed(VolumeStaged),
    /// A Config was created, a file put or removed, or a mount changed.
    Config(ConfigStaged),
    /// A Config was deleted from Working State.
    ConfigRemoved(ConfigStaged),
    ConfigRenamed(ConfigStaged),
    Edited(Edited),
    Published(Published),
    Discarded(Discarded),
    /// A Saved revision was restored or undone into the draft.
    HistoryStaged(HistoryStaged),
    /// A Deployment admitted, started or cancelled, or what its runner recorded.
    Deployment(crate::DeploymentSummary),
    /// A public domain was given to a Service, or it already had it.
    DomainAdded(crate::DomainAdded),
    Applied(crate::AppliedRecorded),
    /// A public domain was changed or removed.
    Domain(crate::DomainStaged),
    /// What a system event made the Store do.
    Automated(crate::Automated),
    /// An Environment's automatic deploy rule was kept.
    Rule(Box<crate::RuleView>),
    /// The Build Order was set; it applies to the next build.
    BuildOrder(crate::BuildOrderView),
    /// A region was given a name.
    RegionNamed(crate::Region),
    /// Rows synced into another Environment.
    Synced(crate::Synced),
    /// The Default Environment changed: the Project's Environments after it.
    DefaultEnvironment(crate::EnvironmentsView),
    /// An Environment's settings for agents changed: which, and the Project's Environments
    /// after it.
    EnvironmentAsks(crate::EnvironmentAsksView),
    /// Where a removal stands.
    Removal(crate::Removal),
    RemovalCancelled(crate::RemovalCancelled),
    /// A PR plan changed: the Project's PR plans after it.
    PrPlans(crate::PrPlansView),
    /// What each command of a Batch did.
    Batch(Batched),
}

impl Written {
    /// The Environment whose config it wrote, if it wrote one that still exists.
    #[must_use]
    pub fn environment(&self) -> Option<&crate::EnvironmentId> {
        self.config()
    }
}

/// An Environment a write touched.
pub(crate) enum Touched<'a> {
    /// Its config: Working State, Saved State or a Deployment.
    Config(&'a crate::EnvironmentId),
    /// Its settings for agents, which are no config.
    Asks(&'a crate::EnvironmentId),
}

/// A command's answer, naming every Environment the command touched. A token
/// limited to some Environments writes only through an answer that names some, all
/// of them its own.
pub(crate) trait Answer {
    fn touched(&self) -> Vec<Touched<'_>>;

    /// The Environment whose config it wrote, if any.
    fn config(&self) -> Option<&crate::EnvironmentId> {
        self.touched()
            .into_iter()
            .find_map(|touched| match touched {
                Touched::Config(id) => Some(id),
                Touched::Asks(_) => None,
            })
    }
}

/// Each answer and the Environments it touched. Under `none`: a new Project or
/// Branch, which has no pull request yet, and the writes outside any one
/// Environment's config.
macro_rules! touched {
    (none: $($none:ty),*; $($answer:ty => |$it:ident| [$($touched:expr),*];)*) => {
        $(impl Answer for $answer {
            fn touched(&self) -> Vec<Touched<'_>> {
                let $it = self;
                vec![$($touched),*]
            }
        })*
        $(impl Answer for $none {
            fn touched(&self) -> Vec<Touched<'_>> {
                Vec::new()
            }
        })*
    };
}

touched! {
    none:
        ProjectCreated,
        ProjectSummary,
        crate::Automated,
        crate::BuildOrderView,
        crate::Region,
        crate::EnvironmentsView,
        crate::Removal,
        crate::RemovalCancelled,
        crate::PrPlansView;
    EnvironmentCreated => |it| [Touched::Config(&it.environment.id)];
    ServiceStaged => |it| [Touched::Config(&it.environment.id)];
    VolumeStaged => |it| [Touched::Config(&it.environment.id)];
    RestoreStaged => |it| [Touched::Config(&it.environment.id)];
    FailoverRecorded => |it| [Touched::Config(&it.environment.id)];
    StartAnywayRecorded => |it| [Touched::Config(&it.environment.id)];
    ConfigStaged => |it| [Touched::Config(&it.environment.id)];
    Edited => |it| [Touched::Config(&it.environment.id)];
    Published => |it| [Touched::Config(&it.environment.id)];
    Discarded => |it| [Touched::Config(&it.environment.id)];
    HistoryStaged => |it| [Touched::Config(&it.environment.id)];
    crate::DeploymentSummary => |it| [Touched::Config(&it.environment_id)];
    crate::RuleView => |it| [Touched::Config(&it.environment.id)];
    crate::DomainStaged => |it| [Touched::Config(&it.environment.id)];
    crate::DomainAdded => |it| [Touched::Config(&it.written.environment.id)];
    crate::AppliedRecorded => |it| [Touched::Config(&it.environment.id)];
    crate::Synced => |it| [Touched::Config(&it.into.id)];
    crate::EnvironmentAsksView => |it| [Touched::Asks(&it.environment)];
}

impl Answer for Batched {
    fn touched(&self) -> Vec<Touched<'_>> {
        self.results.iter().flat_map(Answer::touched).collect()
    }
}

/// Run `create` once for the caller-minted `ids`. Replaying the identical command
/// returns what the first run wrote; any of its IDs reused with another body, or
/// from another Organization, is `conflict`.
fn replayable<C: Tell + ?Sized>(
    at: &mut Call<'_>,
    command: &C,
    ids: &[&str],
    fits: impl FnOnce(&mut Call<'_>, &C::Written) -> Result<(), RpcError>,
    create: impl FnOnce(&mut Call<'_>) -> Result<C::Written, RpcError>,
) -> Result<C::Written, RpcError> {
    let body = command.to_command().to_string();
    let organization = at.who.organization.as_str();
    for id in ids {
        let rows = at.tx.query(
            "SELECT organization_id, command, written FROM config_create WHERE id = ?1",
            &[(*id).into()],
        )?;
        if let Some(row) = rows.first() {
            if row.text(0)? != organization || row.text(1)? != body {
                return Err(error::conflict(
                    "This ID was already used by a different create",
                    json!({ "id": id }),
                ));
            }
            let first = row.json(2, "create result")?;
            fits(at, &first)?;
            return Ok(first);
        }
    }
    let written = create(at)?;
    let written_json = json_text(&written);
    for id in ids {
        at.tx.execute(
            "INSERT INTO config_create (id, organization_id, command, written) \
             VALUES (?1, ?2, ?3, ?4)",
            &[
                (*id).into(),
                organization.into(),
                body.as_str().into(),
                written_json.as_str().into(),
            ],
        )?;
    }
    Ok(written)
}
