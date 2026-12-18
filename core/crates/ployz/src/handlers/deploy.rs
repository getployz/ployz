//! `ployz deploy` and `ployz deployment`: ship an Environment from the Config Store,
//! and read, redeploy, start and cancel its Deployments. Cloud's runner runs a
//! Deployment admitted over HTTPS, and `deploy` follows it until it ends. With the
//! hidden in-process Store this CLI is the Deployment's runner: it claims it,
//! prepares and confirms it on the Cluster, and records what happened.

pub(super) mod approve;
#[cfg(test)]
mod follow_tests;
mod forget;
pub(super) mod latest;
pub(super) mod linked;
pub(crate) mod progress;
mod silent;
#[cfg(test)]
mod stage_tests;

use crate::ui::Next;
use crate::ui::progress::{Disposition, Frame, Progress, State};
use crate::ui::{self, Cell, Table, Tone};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Arg, ArgAction, ArgMatches, Command, ValueHint};
use ployz_core::{Hint, Region, ReplicaRowSpec, RpcErrorCode, ServiceName};
use ployz_store::{
    Admit, Cancel, Change, CiVerdict, ConfigStore, Deploy, DeployedNode, DeploymentId,
    DeploymentStatus, DeploymentSummary, DeploymentView, DeploymentsQuery, Edit, EnvironmentQuery,
    EnvironmentRef, EnvironmentSummary, NodeStatus, PlanQuery, Publish, RunnerId, SettingPath,
    Start, Unresolved, UploadBase, UploadedSource,
};

use super::store::{Store, environment, mint, next, scoped, store};
use super::{Error, leaf_matches, required, runtime};
use crate::cli::{Rerun, base, positional, switch, value};
use crate::cloud::account::StoreCallError;

pub(super) fn deploy_command(command: Command) -> Command {
    following(
        scoped(base(
            command,
            "Deploy everything staged and follow the Deployment",
        ))
        .arg(
            positional("service", false)
                .action(ArgAction::Append)
                .help("Deploy only these Services [default: every Service]"),
        )
        .arg(switch("plan", None).visible_alias("dry-run").help(
            "Show what would deploy, whether you may deploy it here, and whether it \
                     turns on automatic deploys; run nothing",
        ))
        .arg(
            switch("latest", None)
                .requires("service")
                .conflicts_with_all([
                    "plan",
                    "skip-deploy",
                    "no-prune",
                    "recreate",
                    "prune",
                    "image",
                    "var",
                    "start-command",
                    "forget-older",
                    "upload",
                ])
                .help(
                    "Deploy these Services as last saved, at their Git branch's newest commit \
                     or what their image tag points to now. Staged changes stay staged",
                ),
        )
        .arg(
            switch("skip-deploy", None)
                .conflicts_with_all(["service", "plan", "upload", "events", "detach"])
                .help("Save everything staged for the next deploy instead of deploying it"),
        )
        .arg(
            switch("no-prune", None)
                .conflicts_with_all(["service", "skip-deploy", "prune"])
                .help(
                    "Keep Services running in the Environment that it doesn't hold. A deploy of \
                     every Service removes them by default",
                ),
        )
        .arg(
            switch("recreate", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Replace every running container of the Services this deploy ships, even \
                     one whose settings are unchanged, so each Server admits and addresses it \
                     again",
                ),
        )
        // Hidden: kept so older scripts still run; a deploy of every Service prunes
        // without them.
        .arg(
            switch("prune", None)
                .conflicts_with_all(["service", "plan", "skip-deploy"])
                .hide(true),
        )
        .arg(crate::cli::yes(
            "Sign every change without asking, and delete the data of any Volume this \
             deploy deletes. Prints what it signs",
        ))
        .arg(
            crate::cli::repeated("image")
                .value_name("SERVICE=IMAGE")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Run SERVICE from IMAGE and save it to its settings. A CI key signs this, \
                     --var and --start-command",
                ),
        )
        .arg(
            crate::cli::repeated("var")
                .value_name("SERVICE.NAME=VALUE")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Set a variable of SERVICE and save it to its settings"),
        )
        .arg(
            crate::cli::repeated("start-command")
                .value_name("SERVICE=COMMAND")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Set SERVICE's start command and save it to its settings"),
        )
        .arg(
            switch("forget-older", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Have every server refuse a new container of an older version of what \
                     this deploy signs when it opens a secret, mounts a volume, pulls its image \
                     with a login or reaches its server. Running containers keep running. \
                     Automatic deploy rules for these services stop, and Ployz Cloud can't \
                     move or drain the containers a rule built, until you approve the rule \
                     again",
                ),
        )
        .arg(
            value("at", None)
                .value_name("VERSION")
                .requires("service")
                .conflicts_with_all([
                    "plan",
                    "skip-deploy",
                    "no-prune",
                    "recreate",
                    "prune",
                    "image",
                    "var",
                    "start-command",
                    "forget-older",
                    "upload",
                ])
                .help(
                    "Deploy the Service at this commit, by its SHA or first digits, or at \
                     this digest of its image, like sha256:…. Staged changes stay staged",
                ),
        )
        .arg(
            switch("show-signed", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Print every detail and the exact text your key signs"),
        )
        .arg(crate::cli::reviewed_version().hide(true))
        .arg(crate::cli::approve())
        .arg(crate::cli::no_wait())
        .arg(
            value("message", None)
                .value_name("TEXT")
                .help("Say what this Deploy ships; shown on the Deployment"),
        ),
    )
    .arg(
        value("upload", None)
            .value_name("DIR")
            .value_hint(ValueHint::DirPath)
            .hide(true)
            .help("Build Services without a source of their own from DIR"),
    )
}

/// `--events` and `--detach`, for every command that queues a Deployment and follows it.
pub(super) fn following(command: Command) -> Command {
    command.arg(events_arg()).arg(
        switch("detach", None)
            .conflicts_with("events")
            .help("Return the queued Deployment at once instead of following it"),
    )
}

/// `--events FILE`, for a command that follows its Deployments to the end.
pub(super) fn events_arg() -> Arg {
    value("events", None)
        .value_name("FILE")
        .value_hint(ValueHint::FilePath)
        .help("Also write progress to FILE as NDJSON")
}

/// Whether the command asked to return a queued Deployment at once. A command without
/// `--detach`, such as `key rotate`, always follows.
fn detaches(matches: &ArgMatches) -> bool {
    matches
        .try_get_one::<bool>("detach")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false)
}

/// How often `deploy` reads a Deployment Cloud runs while following it.
pub(super) const FOLLOW_POLL: Duration = Duration::from_secs(1);
const FOLLOW_READ_RETRIES: u8 = 3;
/// How long a followed Deployment may sit queued before the follow says why it waits.
fn unclaimed_wait() -> Duration {
    crate::env::seconds(crate::env::DEPLOY_UNCLAIMED_SECONDS).unwrap_or(Duration::from_secs(30))
}

pub(super) fn deployment_group(command: Command) -> Command {
    command.about("Read, follow, redeploy, start and cancel Deployments")
}

pub(super) fn approval_group(command: Command) -> Command {
    command.about("List, approve, deny and follow requests waiting for a person's approval")
}

pub(super) fn approval_wait_command(command: Command) -> Command {
    command
        .about("Wait for a person to approve a request, then follow it")
        .long_about(
            "Wait for a person to approve a request that stopped at its link, such as a \
             deploy run with --no-wait or a removal an agent asked for. A deploy is then \
             followed as deploy does; anything else runs in Ployz Cloud. Only the sign-in or \
             token that asked can wait on it.",
        )
        .arg(
            positional("id", true)
                .help("The approval's ID, from the command that printed its link"),
        )
}

pub(super) fn approval_wait(root: &ArgMatches, out: ui::Follow) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let proposal = required(matches, "id")?;
    match linked::awaited(&out, &store, &proposal).map_err(|error| store.fail(error))? {
        linked::Awaited::Deployment(admitted) => ship(matches, &store, &admitted, None, out),
        linked::Awaited::Approved => out
            .answer()
            .reply(
                &serde_json::json!({ "approval": { "id": proposal, "status": "approved" } }),
                || ui::note("Approved. Ployz Cloud runs it."),
            )
            .map_err(Into::into),
    }
}

pub(super) fn ls_command(command: Command) -> Command {
    scoped(command.about("List Deployments, newest first"))
        .arg(
            value("limit", None)
                .value_parser(clap::value_parser!(usize))
                .help("At most this many, 1-100 [default: 20]"),
        )
        .arg(value("cursor", None).help("The next_cursor of the previous page"))
        .arg(
            value("service", None)
                .value_name("SERVICE")
                .help("Only Deployments that ship this Service"),
        )
}

pub(super) fn show_command(command: Command) -> Command {
    scoped(command.about("Show a Deployment with its Deploy Preview and Node Outcomes")).arg(id())
}

pub(super) fn follow_command(command: Command) -> Command {
    scoped(command.about(
        "Follow an existing Deployment, or the one a push of a commit starts, until it ends",
    ))
    .arg(
        positional("id", false)
            .required_unless_present("commit")
            .help("The Deployment's ID, or its number in the Environment"),
    )
    .arg(
        value("commit", None)
            .value_name("SHA")
            .conflicts_with("id")
            .help(
                "Wait for the Deployment a push of this commit starts, by its full SHA, then \
                 follow it",
            ),
    )
}

pub(super) fn redeploy_command(command: Command) -> Command {
    following(scoped(base(
        command,
        "Deploy an ended Deployment's commit and settings again, and follow it. Redeploying \
         one older than a Deployment that ran rolls that back until the next deploy, so it \
         asks first. On Servers that enforce Device approval it also asks you to approve each \
         commit. A rollback that deletes Volume data asks too. --yes skips every ask. \
         Outside a terminal without --yes it fails with confirmation_required. When Ployz \
         Cloud asks a person to approve it, --approve link waits for their yes.",
    )))
    .arg(id())
    .arg(crate::cli::yes(
        "Roll back, approve the commits and delete Volume data without asking",
    ))
    .arg(crate::cli::approve())
    .arg(crate::cli::no_wait())
    .arg(crate::cli::reviewed_version().hide(true))
}

pub(super) fn start_command(command: Command) -> Command {
    following(scoped(base(
        command,
        "Hand a queued Deployment to a runner now, and follow it",
    )))
    .arg(id())
}

pub(super) fn cancel_command(command: Command) -> Command {
    scoped(command.about("Cancel a Deployment: a queued one never runs, a running one stops"))
        .arg(id())
}

fn id() -> clap::Arg {
    positional("id", true).help("The Deployment's ID, or its number in the Environment")
}

pub(super) fn deploy(root: &ArgMatches, out: ui::Follow) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let services = super::store::service_names(matches, "service")?;
    let source = matches
        .get_one::<String>("upload")
        .map(|dir| Path::new(dir).canonicalize())
        .transpose()?;
    let skip = matches.get_flag("skip-deploy");
    let no_prune = matches.get_flag("no-prune");
    if !skip && !matches.get_flag("plan") {
        silent::refuse_over_cluster(matches)?;
    }
    let store = store(root)?;
    if skip {
        return save(matches, &store, out.answer());
    }
    if matches.get_flag("plan") {
        return plan(matches, &store, services, no_prune, out.answer());
    }
    let at = picked(matches, &services)?;
    if matches.get_flag("latest") || !at.is_empty() {
        return latest::deploy(matches, &store, (services, at), out);
    }
    let events = open_events(matches)?;
    let request = Request {
        environment: environment(matches)?,
        services,
        version: matches.get_one::<String>("expect-version").cloned(),
        source,
        message: matches.get_one::<String>("message").cloned(),
        no_prune,
    };
    upload_and_ship(matches, &store, request, events, &out)?.finish(out.answer())
}

fn picked(
    matches: &ArgMatches,
    services: &[ServiceName],
) -> Result<BTreeMap<ServiceName, ployz_core::ImageDigest>, Error> {
    let Some(given) = matches.get_one::<String>("at") else {
        return Ok(BTreeMap::new());
    };
    if !given.starts_with("sha256:") {
        if matches.get_flag("latest") {
            return Err(Error::usage(
                "--latest deploys the newest commit; drop it to deploy the commit you named.",
            ));
        }
        return Ok(BTreeMap::new());
    }
    let [service] = services else {
        return Err(Error::coded(
            RpcErrorCode::InvalidArgument,
            "--at deploys one Service: name only that one.",
        ));
    };
    let digest = ployz_core::ImageDigest::parse(given.as_str()).map_err(|_| {
        Error::coded(
            RpcErrorCode::InvalidArgument,
            format!("{given} isn't a digest. Write it as sha256: and 64 hex characters."),
        )
    })?;
    Ok(BTreeMap::from([(service.clone(), digest)]))
}

/// The Services whose running Containers `deploy --recreate` replaces: those it names,
/// or every Service it ships.
fn recreates(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
) -> Result<Vec<ServiceName>, Error> {
    if !approve::flag(matches, "recreate") {
        return Ok(Vec::new());
    }
    if !services.is_empty() {
        return Ok(services.to_vec());
    }
    let plan = store.read(&PlanQuery {
        reapply: Vec::new(),
        environment: environment.clone(),
        services: Vec::new(),
        target: true,
        deployment: None,
        at: Default::default(),
    })?;
    Ok(plan
        .target
        .unwrap_or_default()
        .into_iter()
        .map(|spec| spec.name)
        .collect())
}

/// `deploy --skip-deploy`: save everything staged for the next deploy.
fn save(matches: &ArgMatches, store: &Store, out: ui::Answer) -> Result<ui::Done, Error> {
    let environment = environment(matches)?;
    let message = matches.get_one::<String>("message").cloned();
    let saved = store
        .confirming(
            matches.get_one::<String>("expect-version").cloned(),
            |accept_volume_loss, version| {
                store.publish(&Publish {
                    id: None,
                    environment: environment.clone(),
                    version,
                    message: message.clone(),
                    accept_volume_loss,
                    rule: None,
                })
            },
        )
        .map_err(|error| store.accepting(store.at_review(error, "diff")))?;
    let where_ = saved.environment.to_string();
    let Some(version) = saved.saved else {
        return out
            .done(
                &Next::new(&saved, None),
                format_args!("Nothing staged in {where_}."),
            )
            .map_err(Into::into);
    };
    let followed = Next::new(&saved, Some(next(matches, &["deploy"])));
    out.reply(&followed, || {
        if saved.created {
            ui::stream(format_args!(
                "Saved version #{version} of {where_}. Not deployed."
            ));
        } else {
            ui::stream(format_args!(
                "Version #{version} already holds everything staged in {where_}. Not deployed."
            ));
        }
        followed.say();
    })
    .map_err(Into::into)
}

/// What a Deploy admits; `source` is the directory it uploads first.
pub(super) struct Request {
    pub(super) environment: EnvironmentRef,
    pub(super) services: Vec<ServiceName>,
    pub(super) version: Option<String>,
    pub(super) source: Option<PathBuf>,
    pub(super) message: Option<String>,
    /// Keep every Service running in the Environment that this Store never held.
    pub(super) no_prune: bool,
}

/// Upload `request.source`, admit the Deployment, then run or follow it.
pub(super) fn upload_and_ship(
    matches: &ArgMatches,
    store: &Store,
    request: Request,
    events: Option<std::io::BufWriter<std::fs::File>>,
    out: &ui::Follow,
) -> Result<Shipped, Error> {
    let Request {
        environment,
        services,
        version,
        source,
        message,
        no_prune,
    } = request;
    refuse_local_detach(matches, store)?;
    if source.is_some() && store.local().is_none() {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            "Ployz Cloud can't deploy uploaded code. Push it to Git and turn on automatic deploys, or deploy an image from a computer you've approved.",
        ));
    }
    let listing = source
        .as_deref()
        .map(|dir| {
            ployz_build::checkout::UploadListing::read(dir)
                .map(|listing| (dir, listing))
                .map_err(unreadable(dir))
        })
        .transpose()?;
    let upload = listing
        .as_ref()
        .map(|(dir, listing)| uploaded_source(dir, listing))
        .transpose()?;
    let id = DeploymentId::parse(mint())?;
    let at = approve::at(matches, store, (&environment, &services))?;
    let staged = stage_typed(matches, store, (&environment, &services))?;
    let edits = &staged.edits;
    let link = crate::cli::approves_by_link(matches);
    let (device, asked) = match &listing {
        Some(_) => (None, None),
        None => match approve::signed(
            matches,
            store,
            (&environment, &services),
            (edits, &at),
            approve::Consent::Terminal {
                names_removals: true,
            },
        ) {
            // Unsigned, so Cloud makes a link a person approves and this waits on it.
            Err(error) if link && wants_a_person(matches, &error) => (None, None),
            Err(error) if ui::unasked().is_some() && wants_a_person(matches, &error) => {
                let reason = error.report().message;
                ui::note(&reason);
                (None, Some(reason))
            }
            Err(error) if wants_a_person(matches, &error) => {
                let error = error.hint(Hint::from(store.again().set("approve", "link")));
                return Err(staged.unstage(store, error));
            }
            signed => (signed.map_err(|error| staged.unstage(store, error))?, None),
        },
    };
    #[expect(
        clippy::disallowed_methods,
        reason = "authority: Cloud decides an agent's removals, so only a person's need --yes"
    )]
    let agent = ui::agent_issued();
    if listing.is_none()
        && services.is_empty()
        && let Err(error) = approve::removals_need_yes(matches, store, &environment, agent)
    {
        return Err(staged.unstage(store, error));
    }
    // Under `--forget-older` every version this Device signed is marked to forget.
    let forgets: Vec<_> = if approve::flag(matches, "forget-older") {
        let forgets: Vec<_> = device
            .iter()
            .flat_map(|device| &device.versions)
            .map(|posted| posted.statement.clone())
            .collect();
        if forgets.is_empty() {
            return Err(staged.unstage(store, unforgettable()));
        }
        forgets
    } else {
        Vec::new()
    };
    let version = version.or_else(|| device.as_ref().map(|device| device.version.clone()));
    let keyless = listing.is_none() && device.is_none() && approve::keyless(matches);
    if let Some((dir, listing)) = &listing {
        store
            .upload(&id, dir, listing)
            .map_err(|error| staged.unstage(store, error))?;
    }
    let approval = approval(matches);
    let recreate = recreates(matches, store, (&environment, &services))
        .map_err(|error| staged.unstage(store, error))?;
    let admitted = store
        .confirming(version, |accept_volume_loss, version| {
            let admit = Admit::Deploy(Deploy {
                copies: Vec::new(),
                id: id.clone(),
                environment: environment.clone(),
                services: services.clone(),
                version,
                upload: upload.clone().map(Box::new),
                accept_volume_loss,
                message: message.clone(),
                prune: false,
                no_prune,
                versions: device
                    .as_ref()
                    .map(|device| device.versions.clone())
                    .unwrap_or_default(),
                recreate: recreate.clone(),
                rule: (device.as_ref())
                    .and_then(|device| device.rule.clone())
                    .map(Box::new),
                at: at.clone(),
                selected: (device.as_ref())
                    .map(|device| device.selected.clone())
                    .unwrap_or_default(),
            });
            store
                .retry_after_making_pending(&environment, || store.admit(&admit))
                .or_else(|refused| {
                    if linked::links(&refused) {
                        staged.warn_while_awaiting_link();
                    }
                    match keyless {
                        true => linked::keyless(out, store, refused, &id, approval),
                        false => linked::admitted(out, store, refused, &id, approval),
                    }
                })
        })
        .map_err(|error| {
            let error = store.accepting(store.at_review(error, "diff"));
            match &asked {
                Some(reason) => error.with_detail("reason", reason.clone().into()),
                None => error,
            }
        })?;
    let forgot = (!forgets.is_empty())
        .then(|| forget::everywhere(matches, forgets))
        .transpose()?;
    let mut shipped = execute(matches, store, &admitted, source.as_deref(), events, out)?;
    if let Some(device) = &device
        && shipped.view.deployment.status == ployz_store::DeploymentStatus::Applied
    {
        let moved: Vec<_> = (device.replaced.iter())
            .filter(|replaced| moved_by(&shipped.view, &replaced.service))
            .cloned()
            .collect();
        crate::handlers::key::repoint(matches, &moved);
    }
    shipped.approved = device.map(|device| device.approved).unwrap_or_default();
    shipped.forgot = forgot;
    Ok(shipped)
}

fn moved_by(view: &DeploymentView, service: &ServiceName) -> bool {
    view.nodes.iter().any(|node| {
        node.outcome == NodeStatus::Deployed
            && matches!(&node.node, DeployedNode::Service { name, .. }
                if name == service || view.runtime_names.get(name) == Some(service))
    })
}

/// Whether a deploy Cloud answers with a link waits for it.
fn approval(matches: &ArgMatches) -> linked::Approval {
    linked::Approval::of(
        crate::cli::approves_by_link(matches),
        crate::cli::stops_at_link(matches),
        ui::unasked().is_none() && !detaches(matches),
    )
}

/// Whether signing refused only for want of a person's yes, which a link a person approves
/// gives instead. `--forget-older` needs this device's own signature, so no link stands in.
fn wants_a_person(matches: &ArgMatches, error: &Error) -> bool {
    error.report().code == RpcErrorCode::ConfirmationRequired
        && !approve::flag(matches, "forget-older")
        && matches.try_get_one::<String>("at").ok().flatten().is_none()
}

/// The plan event: the nodes `view`'s Deployment targets, as Cloud admitted it.
fn stream_plan(out: &ui::Follow, view: &DeploymentView) {
    let nodes: Vec<_> = view.nodes.iter().map(|node| &node.node).collect();
    out.event(
        "plan",
        serde_json::json!({
            "deployment": view.deployment.id,
            "environment": view.environment.to_string(),
            "nodes": nodes,
        }),
    );
}

/// The event that says this command follows `deployment`.
fn stream_started(out: &ui::Follow, deployment: &DeploymentSummary) {
    out.event(
        "deployment",
        serde_json::json!({
            "state": "started",
            "id": deployment.id,
            "number": deployment.number,
        }),
    );
}

struct Staged {
    edits: Vec<silent::ServiceEdit>,
    undo: Option<Edit>,
    kept: Vec<ServiceName>,
}

impl Staged {
    /// Set back what this deploy staged, because `error` refuses it before admission: a
    /// staged image left behind would refuse every later silent deploy. Only an image
    /// the deploy replaced goes back, and only while no edit came since; anything else
    /// stays staged, and a warning says so.
    fn unstage(&self, store: &Store, error: Error) -> Error {
        let mut kept: Vec<&str> = self.kept.iter().map(ServiceName::as_str).collect();
        if let Some(undo) = &self.undo
            && store.try_edit(undo).is_err()
        {
            kept.extend(self.edits.iter().map(|edit| edit.service.as_str()));
            kept.sort_unstable();
            kept.dedup();
        }
        if !kept.is_empty() {
            ui::warn(format!(
                "The new settings of {} stay staged. ployz diff shows what is staged.",
                kept.join(", ")
            ));
        }
        error
    }

    fn warn_while_awaiting_link(&self) {
        if !self.edits.is_empty() {
            let services: Vec<&str> = self
                .edits
                .iter()
                .map(|edit| edit.service.as_str())
                .collect();
            ui::warn(format!(
                "The new settings of {0} stay staged until the link is approved. Another \
                 deploy of {0} before then ships them. ployz diff shows what is staged.",
                services.join(", ")
            ));
        }
    }
}

fn stage_typed(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
) -> Result<Staged, Error> {
    let typed = silent::typed(matches)?;
    if typed.is_empty() {
        return Ok(Staged {
            edits: Vec::new(),
            undo: None,
            kept: Vec::new(),
        });
    }
    if let Some(service) = typed
        .keys()
        .find(|service| !services.is_empty() && !services.contains(service))
    {
        return Err(silent::Refused::NotShipped(service.clone()).error(
            matches,
            store.again(),
            None,
        ));
    }
    let runtime: BTreeMap<ServiceName, ServiceName> = store
        .read(&ployz_store::ServicesQuery {
            environment: environment.clone(),
        })?
        .services
        .into_iter()
        .map(|listing| (listing.service.name, listing.service.private_dns))
        .collect();
    let edits = silent::pinned(typed, &runtime)?;
    let mut wanted = Vec::new();
    for edit in &edits {
        let at = |field: &str| SettingPath::parse(&format!("{}.{field}", edit.service));
        if let Some(image) = &edit.image {
            wanted.push((&edit.service, at("image")?, &image.image, true));
        }
        for (name, value) in &edit.variables {
            wanted.push((&edit.service, at(&format!("env.{name}"))?, value, false));
        }
        if let Some(start) = &edit.start {
            wanted.push((&edit.service, at("startCommand")?, start, false));
        }
    }
    let working = store.read(&EnvironmentQuery {
        environment: environment.clone(),
        path: None,
        all: false,
    })?;
    let mut changes = Vec::new();
    let mut undo = Vec::new();
    let mut kept = Vec::new();
    for (service, path, value, image) in wanted {
        let value = serde_json::Value::String(value.clone());
        let before = working
            .settings
            .iter()
            .find(|row| row.path.to_string().eq_ignore_ascii_case(&path.to_string()))
            .map(|row| row.value.clone())
            .unwrap_or_default();
        match before {
            serde_json::Value::Null if image => kept.push(service.clone()),
            serde_json::Value::Null => undo.push(Change::Unset { path: path.clone() }),
            serde_json::Value::String(_) if before == value => {}
            serde_json::Value::String(_) => undo.push(Change::Set {
                path: path.clone(),
                value: before,
            }),
            serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_) => kept.push(service.clone()),
        }
        changes.push(Change::Set { path, value });
    }
    kept.dedup();
    let staging = Edit {
        environment: environment.clone(),
        expect: Some(working.environment.revision),
        changes,
    };
    // Another edit after the read could be overwritten and lost, so stop and let the
    // person deploy again over what is there now.
    let edited = match store.try_edit(&staging) {
        Ok(edited) => edited,
        Err(StoreCallError::Refused(refused)) if refused.code == RpcErrorCode::Conflict => {
            return Err(Error::coded(
                RpcErrorCode::Conflict,
                "Someone changed this environment while the deploy read it. Run the deploy \
                 again. Nothing staged or deployed.",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let undo = (!undo.is_empty()).then(|| Edit {
        environment: environment.clone(),
        expect: Some(edited.environment.revision),
        changes: undo,
    });
    Ok(Staged { edits, undo, kept })
}

/// The refusal of `--forget-older` on a deploy this Device doesn't sign: only a signed
/// version can ask a Server to forget.
fn unforgettable() -> Error {
    Error::coded(
        RpcErrorCode::InvalidArgument,
        "--forget-older needs this device to sign the deploy, and it didn't: your servers \
         don't enforce device approval, or this computer has no device key. Nothing deployed.",
    )
}

/// Refuse `--detach` on the hidden local Store before anything is queued: it runs
/// Deployments in this process, so nothing would run a detached one.
pub(super) fn refuse_local_detach(matches: &ArgMatches, store: &Store) -> Result<(), Error> {
    if store.local().is_some() && matches.get_flag("detach") {
        return Err(Error::usage(
            "The hidden local Store runs Deployments in this process, so it can't detach",
        ));
    }
    Ok(())
}

/// Open `--events` before queueing anything, so a bad path ships nothing.
pub(super) fn open_events(
    matches: &ArgMatches,
) -> Result<Option<std::io::BufWriter<std::fs::File>>, Error> {
    let Some(path) = matches.get_one::<String>("events") else {
        return Ok(None);
    };
    let file = std::fs::File::create(path).map_err(|error| {
        use std::io::ErrorKind;
        let kind = error.kind();
        let reason = if kind == ErrorKind::NotFound {
            "no such directory"
        } else if kind == ErrorKind::IsADirectory {
            "it is a directory"
        } else if kind == ErrorKind::PermissionDenied {
            "permission denied"
        } else {
            "it can't be created"
        };
        Error::detailed_caused(
            RpcErrorCode::InvalidArgument,
            format!("Can't write --events file {path}: {reason}"),
            serde_json::Value::Null,
            Some(error),
        )
    })?;
    Ok(Some(std::io::BufWriter::new(file)))
}

/// Run or follow a queued Deployment and report it. A failed Deploy exits 1; a failed
/// removal or shutdown, or an applied one missing a Server, exits 3.
fn ship(
    matches: &ArgMatches,
    store: &Store,
    admitted: &DeploymentSummary,
    events: Option<std::io::BufWriter<std::fs::File>>,
    out: ui::Follow,
) -> Result<ui::Done, Error> {
    let shipped = execute(matches, store, admitted, None, events, &out)?;
    let again = progress::removal_retry(&shipped.view, |words| Rerun::then(matches, words));
    shipped.finish(out.answer()).map_err(|error| match again {
        Some(again) => error.hint(again),
        None => error,
    })
}

/// A Deployment that ended, or was left to run: its view, the command to run next,
/// and whether it applied.
pub(super) struct Shipped {
    pub(super) view: DeploymentView,
    pub(super) hint: String,
    pub(super) ran: Result<(), Error>,
    /// The run found no upload or usable image, so `hint` uploads one.
    pub(super) needs_upload: bool,
    pub(super) presented: bool,
    /// What this Device approved for each Service, when a Server enforces Device approval.
    pub(super) approved: Vec<ployz_core::authority::ApprovedChange>,
    /// What each Member did with `--forget-older`.
    pub(super) forgot: Option<forget::Forgot>,
}

/// A Deployment's view with what this Device approved, under `--json`.
#[derive(serde::Serialize)]
struct WithApproved<'a> {
    #[serde(flatten)]
    view: &'a DeploymentView,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    approved: &'a [ployz_core::authority::ApprovedChange],
    #[serde(skip_serializing_if = "Option::is_none")]
    forgot: Option<&'a forget::Forgot>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    prune_skipped: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    unanswered: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    unobserved: BTreeSet<String>,
}

impl<'a> WithApproved<'a> {
    fn of(
        view: &'a DeploymentView,
        approved: &'a [ployz_core::authority::ApprovedChange],
        forgot: Option<&'a forget::Forgot>,
    ) -> Self {
        let skipped = prune_skipped(&view.deployment, view.preview.as_ref()).is_some();
        let unanswered = (view.deployment.warnings.iter())
            .filter_map(|warning| {
                let ployz_store::DeploymentWarning::Deploy {
                    warning:
                        ployz_core::DeployWarning::LeftRunning {
                            machine,
                            unanswered: true,
                            ..
                        },
                } = warning
                else {
                    return None;
                };
                Some(machine.clone())
            })
            .collect();
        let unobserved = (view.preview.iter())
            .flat_map(|preview| preview.warnings.iter())
            .chain(
                (view.deployment.warnings.iter())
                    .filter_map(ployz_store::DeploymentWarning::as_deploy),
            )
            .filter_map(|warning| match warning {
                ployz_core::DeployWarning::ObservationFailed {
                    gap,
                    machine_id,
                    machine_name,
                    ..
                } => Some(
                    (gap.as_ref().map(|gap| &gap.machine_name))
                        .or(machine_name.as_ref())
                        .map_or_else(|| machine_id.to_string(), ToString::to_string),
                ),
                ployz_core::DeployWarning::ObservationOmitted {
                    gap, machine_id, ..
                } => Some(gap.as_ref().map_or_else(
                    || machine_id.to_string(),
                    |gap| gap.machine_name.to_string(),
                )),
                ployz_core::DeployWarning::StorageHeadroom { .. }
                | ployz_core::DeployWarning::RetiredDiskDisclaimer
                | ployz_core::DeployWarning::StorageObservationUnknown { .. }
                | ployz_core::DeployWarning::IngressHostname { .. }
                | ployz_core::DeployWarning::ObserverRelativeHostnameConflict
                | ployz_core::DeployWarning::SkippedDependencyHealth { .. }
                | ployz_core::DeployWarning::ImagePortMismatch { .. }
                | ployz_core::DeployWarning::LeftRunning { .. }
                | ployz_core::DeployWarning::CleanupUnconfirmed { .. }
                | ployz_core::DeployWarning::MixedAfterReturn { .. }
                | ployz_core::DeployWarning::RouteReadUnanswered { .. }
                | ployz_core::DeployWarning::MovedOff { .. }
                | ployz_core::DeployWarning::CopiesShare { .. }
                | ployz_core::DeployWarning::NotInStore { .. }
                | ployz_core::DeployWarning::SnapshotMissed { .. }
                | ployz_core::DeployWarning::Moved { .. }
                | ployz_core::DeployWarning::WentBack { .. }
                | ployz_core::DeployWarning::Unrecognized => None,
            })
            .collect();
        Self {
            view,
            approved,
            forgot,
            prune_skipped: skipped,
            unanswered,
            unobserved,
        }
    }
}

impl Shipped {
    pub(super) fn finish(self, out: ui::Answer) -> Result<ui::Done, Error> {
        if let Some(skipped) = prune_skipped(&self.view.deployment, self.view.preview.as_ref()) {
            ui::warn(skipped);
        }
        let result = WithApproved::of(&self.view, &self.approved, self.forgot.as_ref());
        let next = Next::new(&result, Some(self.hint));
        let done = if self.presented {
            out.reply(&next, || say_unserved(&self.view))?
        } else {
            out.reply(&next, || say_view(&self.view))?
        };
        if self.needs_upload {
            next.say();
        }
        // A Member the forget missed keeps admitting older versions: part of the result.
        let missed = self
            .forgot
            .as_ref()
            .is_some_and(|forgot| !forgot.is_complete());
        self.ran.and(if missed {
            Err(Error::partial())
        } else {
            Ok(done)
        })
    }
}

/// What a Deploy that failed names to run again: `deploy` as typed; another command
/// that deployed names `deploy` of the Services it named.
fn again<'a>(store: &Store, named: &'a [&'a str], id: &DeploymentId) -> progress::Again<'a> {
    match store.command_path().as_str() {
        "deploy" => progress::Again::Typed(Box::new(store.again())),
        "approval wait" | "deployment follow" => progress::Again::Typed(Box::new(store.then(&[
            "deployment",
            "redeploy",
            id.as_str(),
        ]))),
        _ => progress::Again::Services(named),
    }
}

pub(super) fn execute(
    matches: &ArgMatches,
    store: &Store,
    admitted: &DeploymentSummary,
    source: Option<&Path>,
    events: Option<std::io::BufWriter<std::fs::File>>,
    out: &ui::Follow,
) -> Result<Shipped, Error> {
    execute_deployment(
        matches,
        store,
        FollowStart::Admitted(admitted),
        source,
        events,
        out,
    )
}

enum FollowStart<'a> {
    Admitted(&'a DeploymentSummary),
    Observed(Box<DeploymentView>),
}

impl FollowStart<'_> {
    fn deployment(&self) -> &DeploymentSummary {
        match self {
            Self::Admitted(summary) => summary,
            Self::Observed(view) => &view.deployment,
        }
    }
}

fn execute_deployment(
    matches: &ArgMatches,
    store: &Store,
    start: FollowStart<'_>,
    source: Option<&Path>,
    events: Option<std::io::BufWriter<std::fs::File>>,
    out: &ui::Follow,
) -> Result<Shipped, Error> {
    let deployment = start.deployment();
    let hint = match &start {
        FollowStart::Admitted(_) => hint_for(matches, deployment),
        FollowStart::Observed(view) => {
            in_environment(matches, "show", deployment, Some(&view.environment))
        }
    };
    stream_started(out, deployment);
    let (signal, _sigterm) = crate::cancellation::interrupted_or_terminated()?;
    let mut runner = match (&start, store.local()) {
        (FollowStart::Admitted(admitted), Some(local)) if admitted.status.in_flight() => {
            Some(run_here(matches, store, local, admitted, source)?)
        }
        _ => None,
    };
    let detached = runner.is_none() && detaches(matches);
    let followed = if detached {
        store
            .read(&ployz_store::DeploymentQuery {
                id: deployment.id.clone(),
            })
            .map(|view| Followed {
                view,
                progress: None,
                reported_live: None,
                successor: None,
            })
    } else {
        follow(matches, store, start, events, runner.as_ref(), &signal, out)
    };
    let mut followed = match followed {
        Ok(followed) => followed,
        Err(error) => {
            let cleanup = runner
                .as_mut()
                .map(|runner| runner.settle(true))
                .transpose();
            let error = match cleanup {
                Ok(_) => error,
                Err(cleanup) => error.with_diagnostic(crate::failure::Diagnostic {
                    failures: vec![crate::failure::Detail {
                        message: cleanup.to_string(),
                        causes: cleanup.causes(),
                    }],
                    ..Default::default()
                }),
            };
            return Err(if signal.is_cancelled() {
                error.interrupted()
            } else {
                error
            });
        }
    };
    if let Some(runner) = runner.as_mut() {
        let settled = runner.settle(signal.is_cancelled());
        runner.refresh(
            &mut followed,
            settled.as_ref().ok().and_then(Option::as_ref),
        );
        if let Err(error) = settled {
            let interrupted = signal.is_cancelled();
            // A newer Deployment that took over the Environment left this one unknown:
            // name it rather than the store's refusal to record.
            let newer = (!interrupted
                && followed.view.deployment.status == DeploymentStatus::Unknown)
                .then(|| taken_over_by(runner, &followed.view))
                .flatten();
            let error = match newer {
                Some(newer) => {
                    progress::replaced(&followed.view, &newer, |args| Rerun::then(matches, args))
                }
                None => error,
            };
            finish_progress(
                &mut followed,
                if interrupted {
                    Disposition::LocalInterrupted
                } else {
                    Disposition::Settled
                },
            );
            out.failing()
                .reply(&Next::new(&followed.view, Some(hint)), || {
                    say_unserved(&followed.view);
                })?;
            return Err(if interrupted {
                error.interrupted()
            } else {
                error
            });
        }
    }
    let interrupted = signal.is_cancelled();
    let disposition = if interrupted {
        if runner.is_some() {
            Disposition::LocalInterrupted
        } else if still_following(&followed.view.deployment) {
            Disposition::CloudContinues
        } else {
            Disposition::Settled
        }
    } else if progress::noop(&followed.view) {
        Disposition::UpToDate
    } else {
        Disposition::Settled
    };
    if !detached {
        finish_progress(&mut followed, disposition);
        for builder in progress::builders(&followed.view) {
            ui::note(builder);
        }
    }
    // A detached Deploy's result prints these with the rest of its view.
    for warning in progress::value_warnings(&followed.view)
        .into_iter()
        .chain(progress::ingress_warnings(&followed.view))
        .chain(progress::waiting(&followed.view))
    {
        if detached {
            ui::record_warning(warning);
        } else {
            ui::warn(warning);
        }
    }
    // A Deploy that failed carries these on its failure instead.
    if followed.view.deployment.status == DeploymentStatus::Applied {
        for hint in progress::beside_volumes(&followed.view, |args| Rerun::then(matches, args)) {
            ui::hint(&hint);
        }
    }
    let Followed {
        view, successor, ..
    } = followed;
    let ran = if interrupted {
        Err(Error::cancelled())
    } else if detached {
        Ok(())
    } else {
        let named: Vec<&str> = matches
            .try_get_many::<String>("service")
            .ok()
            .flatten()
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        progress::completion(
            &view,
            successor.as_ref(),
            again(store, &named, &view.deployment.id),
            |args| Rerun::then(matches, args),
        )
    };
    // A run that found no upload or usable image for its Services says to upload.
    let needs_upload = matches!(
        &view.deployment.outcome,
        Some(ployz_store::Outcome::NotExecuted { needs_upload, .. }) if !needs_upload.is_empty()
    );
    let hint = if needs_upload {
        upload_again(&view.environment)
    } else {
        hint
    };
    Ok(Shipped {
        view,
        hint,
        ran,
        needs_upload,
        presented: !detached,
        forgot: None,
        approved: Vec::new(),
    })
}

/// Run the Deployment in this process, as Cloud's runner does, on the Cluster the
/// command line or context names; `source` is its upload.
fn run_here<'store, 'matches>(
    matches: &ArgMatches,
    store: &'store Store<'matches>,
    local: &std::sync::Arc<ConfigStore>,
    admitted: &DeploymentSummary,
    source: Option<&Path>,
) -> Result<OwnedRunner<'store, 'matches>, Error> {
    let direct = crate::cli::connection(matches);
    let context = matches.get_one::<String>("context").map(String::as_str);
    let connections = match crate::connect::resolve_connections(
        &super::config_path(matches)?,
        direct,
        context,
        &ployz_core::MachineLayout::production().socket(),
    ) {
        Ok(selected) => selected.connections,
        // Nothing named and no Cluster to reach: the runner records that nothing ran.
        Err(_) if direct.is_none() && context.is_none() => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let runner = RunnerId::parse(format!("cli-{}", mint()))?;
    let sources = crate::sdk::Sources {
        checkouts: BTreeMap::new(),
        upload: source.map(Path::to_path_buf),
        readers: BTreeMap::new(),
    };
    let (local, id) = (std::sync::Arc::clone(local), admitted.id.clone());
    let lease = crate::sdk::RunLease::default();
    let work = lease
        .clone()
        .run_local(local, id, runner, connections, Ok(sources));
    OwnedRunner::start(store, admitted.id.clone(), lease, work)
}

/// A debug build's Deploy outgrows a spawned thread's default 2 MiB once it executes.
const RUNNER_STACK: usize = 16 * 1024 * 1024;

/// `ployz up` in this Environment, which uploads the directory it runs in. It names
/// the scope, so an unlinked directory never founds a new Project.
fn upload_again(environment: &ployz_store::EnvironmentSummary) -> String {
    super::store::next_in(&environment.project, &environment.name, &["up"])
}

/// Store work may still be blocked after the lease expires.
struct LeaseRuntime(Option<tokio::runtime::Runtime>);

impl LeaseRuntime {
    fn new() -> Result<Self, Error> {
        Ok(Self(Some(runtime()?)))
    }

    fn block_on<F: std::future::Future>(&self, work: F) -> F::Output {
        self.0
            .as_ref()
            .expect("runtime is still owned")
            .block_on(work)
    }
}

impl Drop for LeaseRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

struct OwnedRunner<'store, 'matches> {
    store: &'store Store<'matches>,
    id: DeploymentId,
    lease: crate::sdk::RunLease,
    runtime: LeaseRuntime,
    handle: Option<std::thread::JoinHandle<Result<DeploymentSummary, Error>>>,
    /// Cancelled when the runner thread returns, so following wakes at once.
    ended: tokio_util::sync::CancellationToken,
}

impl<'store, 'matches> OwnedRunner<'store, 'matches> {
    fn start(
        store: &'store Store<'matches>,
        id: DeploymentId,
        lease: crate::sdk::RunLease,
        work: impl std::future::Future<Output = Result<DeploymentSummary, ployz_core::RpcError>>
        + Send
        + 'static,
    ) -> Result<Self, Error> {
        let runtime = LeaseRuntime::new()?;
        let worker = LeaseRuntime::new()?;
        let ended = tokio_util::sync::CancellationToken::new();
        let done = ended.clone();
        let handle = std::thread::Builder::new()
            .name("ployz-runner".into())
            .stack_size(RUNNER_STACK)
            .spawn(move || {
                let _ended = done.drop_guard();
                let worker = worker;
                worker.block_on(work).map_err(Error::from)
            })?;
        Ok(Self {
            store,
            id,
            lease,
            runtime,
            handle: Some(handle),
            ended,
        })
    }

    fn call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ConfigStore, &ployz_store::Actor) -> Result<T, ployz_core::RpcError>
        + Send
        + 'static,
    ) -> Result<T, Error> {
        let super::store::Backend::Local(local, actor) = self.store.backend() else {
            unreachable!("an owned runner uses the local Store");
        };
        let actor = actor.clone();
        self.runtime
            .block_on(self.lease.wait(crate::sdk::store_call(local, move |store| {
                work(store, &actor)
            })))?
            .map_err(Error::from)
    }

    fn read(&self, id: DeploymentId) -> Result<DeploymentView, Error> {
        self.call(move |store, actor| store.read(actor, &ployz_store::DeploymentQuery { id }))
    }

    fn refresh(&self, followed: &mut Followed, summary: Option<&DeploymentSummary>) {
        if let Ok(view) = self.read(self.id.clone()) {
            followed.view = view;
        }
        if let Some(summary) = summary {
            followed.view.deployment = summary.clone();
        }
        if self.lease.expired()
            && followed.view.deployment.cleanup == Some(ployz_store::CleanupStatus::Pending)
        {
            followed.view.deployment.cleanup = Some(ployz_store::CleanupStatus::Unconfirmed);
        }
    }

    fn finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_none_or(|handle| handle.is_finished())
    }

    fn settle(&mut self, cancel: bool) -> Result<Option<DeploymentSummary>, Error> {
        let cancellation = if cancel && !self.finished() {
            let deployment = self.id.clone();
            self.call(move |store, actor| store.write(actor, &Cancel { deployment }).map(|_| ()))
        } else {
            Ok(())
        };
        let ended = self
            .handle
            .take()
            .map(|handle| {
                handle.join().map_err(|_| {
                    Error::coded(RpcErrorCode::Internal, "The Deployment runner stopped")
                })
            })
            .transpose()?;
        let summary = ended.transpose()?;
        if let Err(error) = cancellation
            && !summary
                .as_ref()
                .is_some_and(|summary| !summary.status.in_flight())
        {
            let view = self.read(self.id.clone());
            if !view.is_ok_and(|view| !view.deployment.status.in_flight()) {
                return Err(error.context("Could not confirm that local Deployment work stopped."));
            }
        }
        Ok(summary)
    }
}

impl Drop for OwnedRunner<'_, '_> {
    fn drop(&mut self) {
        if self.handle.is_some() {
            let _ = self.settle(true);
        }
    }
}

struct Followed {
    view: DeploymentView,
    progress: Option<Progress>,
    reported_live: Option<DeploymentId>,
    /// The newer Deployment that superseded it without shipping all of its Services.
    successor: Option<DeploymentSummary>,
}

impl Followed {
    fn report_live(&mut self, frame: &Frame) {
        let deployment = &self.view.deployment;
        if deployment.live_at.is_some()
            && self.reported_live.as_ref() != Some(&deployment.id)
            && !progress::noop(&self.view)
        {
            let line = format!("Deployment {} Live.", deployment.label());
            if let Some(progress) = &mut self.progress {
                progress.announce(line, frame.clone());
            } else {
                ui::note(line);
            }
            self.reported_live = Some(deployment.id.clone());
        }
    }
}

fn finish_progress(followed: &mut Followed, disposition: Disposition) {
    let frame = progress::frame(&followed.view);
    followed.report_live(&frame);
    let up_to_date = matches!(disposition, Disposition::UpToDate);
    if let Some(progress) = followed.progress.take() {
        progress.finish(frame, disposition);
    } else if !up_to_date {
        Progress::start(frame.clone()).finish(frame, disposition);
    }
    if up_to_date {
        ui::note(progress::up_to_date(&followed.view));
    }
}

fn tap(
    view: &DeploymentView,
    events: &mut Option<std::io::BufWriter<std::fs::File>>,
    last: &mut Option<serde_json::Value>,
) {
    let event = serde_json::json!({
        "type": "deployment",
        "id": view.deployment.id,
        "number": view.deployment.number,
        "status": view.deployment.status,
        "nodes": view.nodes,
    });
    if last.as_ref() != Some(&event) {
        if let Some(file) = events.as_mut() {
            let _ = writeln!(file, "{event}");
            let _ = file.flush();
        }
        *last = Some(event);
    }
}

fn follow(
    matches: &ArgMatches,
    store: &Store,
    start: FollowStart<'_>,
    mut events: Option<std::io::BufWriter<std::fs::File>>,
    runner: Option<&OwnedRunner<'_, '_>>,
    signal: &tokio_util::sync::CancellationToken,
    out: &ui::Follow,
) -> Result<Followed, Error> {
    let wait_runtime = runtime()?;
    let mut last = None;
    let mut planned = None;
    let mut followed: Option<Followed> = None;
    let mut tracked = start.deployment().clone();
    let mut id = tracked.id.clone();
    let mut initial = match start {
        FollowStart::Admitted(_) => None,
        FollowStart::Observed(view) => Some(*view),
    };
    let mut read_retries = FOLLOW_READ_RETRIES;
    let mut unclaimed = Some(std::time::Instant::now() + unclaimed_wait());
    let mut ended = runner
        .map(|runner| runner.ended.clone())
        .unwrap_or_default();
    loop {
        if signal.is_cancelled() && initial.is_none() {
            return followed.ok_or_else(Error::cancelled);
        }
        let read = match (initial.take(), runner) {
            (Some(view), _) => Ok(view),
            (None, Some(runner)) => runner.read(id.clone()),
            (None, None) => store.read(&ployz_store::DeploymentQuery { id: id.clone() }),
        };
        if signal.is_cancelled() {
            if let Ok(view) = read {
                tap(&view, &mut events, &mut last);
                if let Some(followed) = followed.as_mut() {
                    followed.view = view;
                } else {
                    followed = Some(Followed {
                        view,
                        progress: None,
                        reported_live: None,
                        successor: None,
                    });
                }
            }
            return followed.ok_or_else(Error::cancelled);
        }
        let view = match read {
            Ok(view) => {
                read_retries = FOLLOW_READ_RETRIES;
                view
            }
            Err(error) => {
                if let Some(runner) = runner
                    && followed.is_some()
                {
                    if runner.lease.expired() || runner.finished() {
                        return followed.ok_or(error);
                    }
                    if error.report().code == RpcErrorCode::Unavailable {
                        wait_for_follow(&wait_runtime, signal, &ended);
                        continue;
                    }
                }
                if store.local().is_none() && error.report().code == RpcErrorCode::Unavailable {
                    if read_retries == 0 {
                        return Err(error
                            .context(format!(
                                "Stopped following Deployment {}; it keeps running in Ployz Cloud.",
                                tracked.label()
                            ))
                            .hint(Hint::Inspect(in_environment(
                                matches,
                                "follow",
                                &tracked,
                                followed.as_ref().map(|followed| &followed.view.environment),
                            ))));
                    }
                    read_retries -= 1;
                    wait_for_follow(&wait_runtime, signal, &ended);
                    continue;
                }
                return Err(error);
            }
        };
        let current = if let Some(current) = followed.as_mut() {
            current.view = view;
            current
        } else {
            followed.insert(Followed {
                view,
                progress: None,
                reported_live: None,
                successor: None,
            })
        };
        let frame = progress::frame(&current.view);
        current.report_live(&frame);
        if let Some(progress) = current.progress.as_mut() {
            progress.update(frame);
        } else if progress::visible(&current.view) {
            current.progress = Some(Progress::start(frame));
        }
        let current = followed
            .as_ref()
            .expect("a successful read installed its view");
        if runner.is_none() && current.view.deployment.status == DeploymentStatus::Superseded {
            if signal.is_cancelled() {
                return followed.ok_or_else(Error::cancelled);
            }
            let newer = replacement(store, &current.view);
            if signal.is_cancelled() {
                return followed.ok_or_else(Error::cancelled);
            }
            let newer = newer.map_err(|error| {
                if error.report().code != RpcErrorCode::Unavailable {
                    return error;
                }
                error
                    .context(format!(
                        "Deployment {} was superseded, and Ployz Cloud stopped answering before its replacement could be read.",
                        tracked.label()
                    ))
                    .hint(Hint::Inspect(next(matches, &["deployment", "ls"])))
            })?;
            match newer {
                Some(Replacement::Follow(newer)) => {
                    stream_started(out, &newer);
                    id = newer.id.clone();
                    tracked = newer;
                    last = None;
                    continue;
                }
                Some(Replacement::Name(newer)) => {
                    if let Some(followed) = followed.as_mut() {
                        followed.successor = Some(newer);
                    }
                }
                None => {}
            }
        }
        let current = followed
            .as_ref()
            .expect("a successful read installed its view");
        if planned.as_ref() != Some(&current.view.deployment.id) {
            stream_plan(out, &current.view);
            planned = Some(current.view.deployment.id.clone());
        }
        tap(&current.view, &mut events, &mut last);
        if current.view.deployment.status != DeploymentStatus::Queued {
            unclaimed = None;
        } else if runner.is_none()
            && unclaimed.is_some_and(|after| std::time::Instant::now() >= after)
        {
            unclaimed = None;
            if let Some(ahead) = ahead(store, &current.view) {
                ui::note(format_args!(
                    "Deployment {} waits for Deployment {} to finish.",
                    current.view.deployment.label(),
                    ahead.label()
                ));
                ui::hint(&Hint::Inspect(hint_for(matches, &ahead)));
            } else {
                ui::note(format_args!(
                    "No Server has started Deployment {} yet; it stays queued until one does.",
                    current.view.deployment.label()
                ));
                ui::hint(&Hint::Inspect("ployz server ls".into()));
            }
        }
        if runner.is_some_and(OwnedRunner::finished) || !still_following(&current.view.deployment) {
            return followed.ok_or_else(Error::cancelled);
        }
        wait_for_follow(&wait_runtime, signal, &ended);
        // The thread may still be exiting; later reads fall back to the poll.
        if ended.is_cancelled() {
            ended = tokio_util::sync::CancellationToken::new();
        }
    }
}

fn wait_for_follow(
    runtime: &tokio::runtime::Runtime,
    signal: &tokio_util::sync::CancellationToken,
    ended: &tokio_util::sync::CancellationToken,
) {
    runtime.block_on(async {
        tokio::select! {
            () = signal.cancelled() => {},
            () = ended.cancelled() => {},
            () = tokio::time::sleep(FOLLOW_POLL) => {},
        }
    });
}

fn still_following(deployment: &DeploymentSummary) -> bool {
    deployment.status.in_flight()
        || (deployment.status != DeploymentStatus::Unrecognized
            && deployment.cleanup == Some(ployz_store::CleanupStatus::Pending))
}

/// The read of `environment`'s newest Deployments, with its latest and those in flight, that
/// the follow's lookups share.
fn deployments_of(environment: &EnvironmentSummary) -> DeploymentsQuery {
    DeploymentsQuery {
        environment: EnvironmentRef::of(environment),
        limit: None,
        cursor: None,
        service: None,
    }
}

/// The oldest Deployment in `view`'s Environment still in flight ahead of it, which it waits behind.
/// A failed read names none: the follow's next read reports it.
fn ahead(store: &Store, view: &DeploymentView) -> Option<DeploymentSummary> {
    let page = store.read(&deployments_of(&view.environment)).ok()?;
    let ours = view.deployment.number?;
    page.in_flight
        .into_iter()
        .filter(|older| older.number.is_some_and(|number| number < ours))
        .min_by_key(|older| older.number)
}

/// The newer Deployment that took `view`'s Environment over, among its newest page,
/// the latest and those in flight. None when none did or the read fails.
fn taken_over_by(runner: &OwnedRunner<'_, '_>, view: &DeploymentView) -> Option<DeploymentSummary> {
    let query = deployments_of(&view.environment);
    let page = runner
        .call(move |store, actor| store.read(actor, &query))
        .ok()?;
    let candidates: Vec<DeploymentSummary> = page
        .deployments
        .into_iter()
        .chain(page.latest)
        .chain(page.in_flight)
        .collect();
    progress::taker(view, &candidates).cloned()
}

/// What took superseded `view`'s place, among the latest and those in flight.
enum Replacement {
    /// The newest newer Deployment that ships every Service `view` targeted: follow it.
    Follow(DeploymentSummary),
    /// Else the newest newer one: name it.
    Name(DeploymentSummary),
}

fn replacement(store: &Store, view: &DeploymentView) -> Result<Option<Replacement>, Error> {
    let page = store.read(&deployments_of(&view.environment))?;
    let ours = &view.deployment.services;
    // The latest may ship other Services while an older one in flight ships ours:
    // the latest, then the in-flight ones newest first, whatever page they fall on.
    let latest = page.latest.as_ref().map(|latest| latest.id.clone());
    let in_flight = page
        .in_flight
        .into_iter()
        .filter(|newer| latest.as_ref() != Some(&newer.id));
    let mut newest = None;
    for newer in page.latest.into_iter().chain(in_flight) {
        if newer.number <= view.deployment.number {
            continue;
        }
        if newest.is_none() {
            newest = Some(newer.clone());
        }
        // A narrowed one also ships, as Service nodes, the Services its named ones
        // reference; a node it left unchanged or never reached ships nothing.
        let carries = if newer.services.is_empty() || ours.is_empty() {
            ships_all(ours, &newer.services)
        } else {
            let Ok(read) = store.read(&ployz_store::DeploymentQuery {
                id: newer.id.clone(),
            }) else {
                continue;
            };
            let shipped: Vec<ServiceName> = read
                .nodes
                .into_iter()
                .filter_map(|node| match (node.node, node.outcome) {
                    (
                        DeployedNode::Service { name, .. },
                        NodeStatus::Pending
                        | NodeStatus::Deployed
                        | NodeStatus::Failed
                        | NodeStatus::Unknown
                        | NodeStatus::Unrecognized,
                    ) => Some(name),
                    (
                        DeployedNode::Service { .. },
                        NodeStatus::Unchanged | NodeStatus::NotAttempted | NodeStatus::Removed,
                    )
                    | (
                        DeployedNode::Volume { .. }
                        | DeployedNode::Config { .. }
                        | DeployedNode::Unrecognized,
                        _,
                    ) => None,
                })
                .collect();
            ours.iter().all(|service| shipped.contains(service))
        };
        if carries {
            return Ok(Some(Replacement::Follow(newer)));
        }
    }
    Ok(newest.map(Replacement::Name))
}

/// Whether a Deployment targeting `newer` ships every Service one targeting `ours` would; empty targets every Service.
fn ships_all(ours: &[ServiceName], newer: &[ServiceName]) -> bool {
    newer.is_empty() || !ours.is_empty() && ours.iter().all(|service| newer.contains(service))
}

/// `ployz deploy --plan --json`: the plan, plus each domain change as people read it.
#[derive(serde::Serialize)]
struct Planned<'p> {
    #[serde(flatten)]
    plan: &'p ployz_store::PlanView,
    #[serde(flatten)]
    preview: &'p approve::Preview,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    domain_changes: Vec<super::store::DomainLine>,
    /// What the ingress step would do on each Server; `None` when it couldn't check.
    #[serde(skip_serializing_if = "Option::is_none")]
    ingress: Option<Vec<ployz_store::IngressRepair>>,
    /// Why ingress, or an ingress Server, went unchecked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ingress_unchecked: Vec<String>,
    /// The Services whose region no Server is in: the Deploy won't start them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unplaced: Vec<&'p ServiceName>,
    /// The regions of each Service's counts that no Server is in: the Deploy leaves the
    /// replicas there waiting.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    waiting: BTreeMap<&'p ServiceName, Vec<&'p Region>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    matches: BTreeMap<&'p ServiceName, Vec<RowMatch<'p>>>,
    /// Whether it also removes every other Service running in the Environment,
    /// which only the Servers can name.
    prunes: bool,
}

#[derive(serde::Serialize)]
struct RowMatch<'p> {
    #[serde(flatten)]
    row: &'p ReplicaRowSpec,
    servers: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shared: Vec<&'p ployz_core::MachineName>,
}

fn matched<'p>(
    rows: &'p [ReplicaRowSpec],
    machines: &'p [ployz_core::Machine],
) -> Vec<RowMatch<'p>> {
    rows.iter()
        .map(|row| {
            let on = machines
                .iter()
                .filter(|machine| row.admits(machine))
                .map(|machine| &machine.name)
                .collect::<Vec<_>>();
            let stacks = !on.is_empty() && on.len() < row.count.get() as usize;
            RowMatch {
                row,
                servers: on.len(),
                shared: if stacks { on } else { Vec::new() },
            }
        })
        .collect()
}

fn plan(
    matches: &ArgMatches,
    store: &Store,
    services: Vec<ServiceName>,
    no_prune: bool,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let prunes = services.is_empty() && !no_prune;
    let plan = store.read(&PlanQuery {
        reapply: Vec::new(),
        environment: environment(matches)?,
        services,
        target: false,
        deployment: None,
        at: Default::default(),
    })?;
    let hint = store
        .again()
        .without("plan")
        .set("expect-version", plan.version.as_str())
        .line();
    let preview = approve::preview(matches, store, (&environment(matches)?, &plan))?;
    let (ingress, ingress_unchecked, machines) = match ingress_check(matches) {
        Ok((check, machines)) => (Some(check.repairs), check.unchecked, machines),
        Err(Unchecked { cause, silent }) => {
            if let Some(silent) = silent {
                ui::warn(cant_run(&silent));
            }
            (None, vec![cause], None)
        }
    };
    let regions = machines
        .as_ref()
        .map(|machines| machines.iter().map(Region::of).collect::<BTreeSet<_>>());
    let unplaced = |region: &Region| regions.as_ref().is_some_and(|seen| !seen.contains(region));
    let row_matches: BTreeMap<_, _> = machines
        .iter()
        .flat_map(|machines| {
            plan.rows
                .iter()
                .map(|(service, rows)| (service, matched(rows, machines)))
        })
        .collect();
    let waiting: BTreeMap<_, Vec<_>> = plan
        .replicas
        .iter()
        .map(|(service, counts)| {
            (
                service,
                counts.keys().filter(|region| unplaced(region)).collect(),
            )
        })
        .filter(|(_, empty): &(_, Vec<_>)| !empty.is_empty())
        .collect();
    let shown = Planned {
        domain_changes: super::store::domain_changes(
            plan.changes.iter().flat_map(|change| &change.settings),
        ),
        plan: &plan,
        ingress,
        ingress_unchecked,
        unplaced: plan
            .regions
            .iter()
            .filter(|(_, region)| region.as_ref().is_some_and(&unplaced))
            .map(|(service, _)| service)
            .chain(
                waiting
                    .iter()
                    .filter(|(service, empty)| {
                        plan.replicas.get(**service).map(BTreeMap::len) == Some(empty.len())
                    })
                    .map(|(service, _)| *service),
            )
            .chain(
                row_matches
                    .iter()
                    .filter(|(_, rows)| rows.iter().all(|row| row.servers == 0))
                    .map(|(service, _)| *service),
            )
            .collect(),
        waiting,
        matches: row_matches,
        prunes,
        preview: &preview,
    };
    let followed = Next::new(&shown, Some(hint));
    out.reply(&followed, || {
        let where_ = plan.environment.to_string();
        if plan.changes.is_empty() && plan.regions.is_empty() {
            crate::ui::stream(format_args!("No authored changes to deploy in {where_}."));
        }
        for change in &plan.changes {
            crate::ui::stream(format_args!(
                "{} ({})",
                change.name,
                super::store::word(&change.lifecycle)
            ));
            for row in &change.settings {
                for line in super::store::changed(row, &change.settings) {
                    crate::ui::stream(format_args!("  {line}"));
                }
            }
            for domain in &change.public_domains {
                crate::ui::warn(format!("{domain} will be public, without Ployz login"));
            }
            super::review::restarts(change);
        }
        for (service, region) in &plan.regions {
            let region = region.clone().unwrap_or_default();
            if unplaced(&region) {
                crate::ui::stream(format_args!(
                    "{service} → {region}: won't start (no Server in {region})"
                ));
            } else {
                crate::ui::stream(format_args!("{service} → {region}"));
            }
        }
        for (service, empty) in &shown.waiting {
            if let Some(counts) = plan.replicas.get(*service) {
                crate::ui::stream(format_args!("{}", waits(service, counts, empty)));
            }
        }
        for (service, preferences) in &plan.preferences {
            crate::ui::stream(format_args!("{service}: {preferences}"));
        }
        for (service, rows) in &plan.rows {
            match shown.matches.get(service) {
                Some(matched) => {
                    for line in row_lines(service, matched) {
                        crate::ui::stream(format_args!("{line}"));
                    }
                }
                None => {
                    for row in rows {
                        crate::ui::stream(format_args!("{service} → {row} {}", row.count));
                    }
                }
            }
        }
        if prunes {
            crate::ui::stream(format_args!(
                "Also removes any other service running in this environment; --no-prune keeps them."
            ));
        }
        for repair in shown.ingress.iter().flatten() {
            let verb = progress::ingress_verb(repair.action);
            match &repair.failure {
                None => {
                    crate::ui::stream(format_args!("ingress on {}: would {verb}", repair.server))
                }
                Some(failure) => crate::ui::stream(format_args!(
                    "ingress on {}: won't {verb}: {}",
                    repair.server,
                    failure.cause()
                )),
            }
        }
        for cause in &shown.ingress_unchecked {
            crate::ui::stream(format_args!(
                "Couldn't check ingress: {}.",
                cause.trim_end_matches('.')
            ));
        }
        if let Some(undecided) = undecided(&plan.unresolved, !plan.regions.is_empty()) {
            ui::stream(format_args!("{undecided}"));
        }
        preview.say();
        followed.say();
    })
    .map_err(Into::into)
}

/// The plan's line for a Service whose counts name `empty`, regions no Server is in:
/// `api → fsn 2 · syd 1: 1 replica waits (no Server in syd)`.
fn waits(
    service: &ServiceName,
    counts: &BTreeMap<Region, std::num::NonZeroU8>,
    empty: &[&Region],
) -> String {
    let each = counts
        .iter()
        .map(|(region, count)| format!("{region} {count}"))
        .collect::<Vec<_>>()
        .join(" · ");
    let held: u32 = empty
        .iter()
        .filter_map(|region| counts.get(*region))
        .map(|count| u32::from(count.get()))
        .sum();
    let what = match held {
        _ if empty.len() == counts.len() => "won't start".to_owned(),
        1 => "1 replica waits".to_owned(),
        held => format!("{held} replicas wait"),
    };
    format!(
        "{service} → {each}: {what} (no Server in {})",
        crate::deploy::any_of(empty)
    )
}

fn row_lines(service: &ServiceName, matched: &[RowMatch<'_>]) -> Vec<String> {
    let none = matched.iter().all(|row| row.servers == 0);
    matched
        .iter()
        .map(
            |RowMatch {
                 row,
                 servers,
                 shared,
             }| {
                let what = match (servers, row.count.get()) {
                    (0, _) if none => "won't start (no matching Server)".to_owned(),
                    (0, 1) => "1 replica waits (no matching Server)".to_owned(),
                    (0, count) => format!("{count} replicas wait (no matching Server)"),
                    (_, count) if !shared.is_empty() => format!(
                        "{count} copies share {}, no other matching Server",
                        shared
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    (1, _) => "on 1 Server".to_owned(),
                    (servers, _) => format!("on {servers} Servers"),
                };
                format!("{service} → {row} {}: {what}", row.count)
            },
        )
        .collect()
}

/// The plan's line for what only the Servers decide, as people read it. A plan
/// that is `placed` already says where each Service runs.
fn undecided(unresolved: &[Unresolved], placed: bool) -> Option<String> {
    let unresolved: Vec<_> = unresolved
        .iter()
        .filter(|item| !(placed && **item == Unresolved::Operations))
        .map(|item| match item {
            Unresolved::Operations => "which containers start and stop",
            Unresolved::VolumeData => "which volume data is deleted",
            Unresolved::Other(other) => other,
        })
        .collect();
    if unresolved.is_empty() {
        return None;
    }
    Some(format!(
        "Decided by the Servers when it runs: {}.",
        unresolved.join(", ")
    ))
}

/// The plan's warning when no Server answers: the deploy waits on one.
fn cant_run(silent: &super::route::Silent) -> String {
    let until = if let [_] = silent.names() {
        "it does"
    } else {
        "one does"
    };
    format!(
        "{silent}, so this deploy can't run until {until}. {}",
        silent.next()
    )
}

/// Why ingress went unchecked, and whether that is because no Server answered.
struct Unchecked {
    cause: String,
    silent: Option<super::route::Silent>,
}

fn ingress_check(
    matches: &ArgMatches,
) -> Result<
    (
        crate::ingress::IngressCheck,
        Option<Vec<ployz_core::Machine>>,
    ),
    Unchecked,
> {
    let context = matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let unchecked = |cause| Unchecked {
        cause,
        silent: None,
    };
    runtime()
        .map_err(|error| unchecked(error.to_string()))?
        .block_on(async {
            let mut client = super::route::connect(matches, context)
                .await
                .map_err(|error| Unchecked {
                    cause: crate::ingress::unchecked(&error, None, None),
                    silent: super::route::Silent::of(&error),
                })?;
            let server = client.server();
            let check = crate::ingress::planned_slots(&mut client)
                .await
                .map_err(|error| unchecked(crate::ingress::unchecked(&error, server, None)))?;
            let machines = client.machines().await.ok().map(|machines| {
                machines
                    .into_iter()
                    .map(|machine| machine.machine)
                    .collect()
            });
            Ok((check, machines))
        })
}

/// "uploaded by nick, base abc1234 + changes": where `deployment`'s upload came from,
/// and whether that may still change before it starts.
fn provenance(deployment: &DeploymentSummary) -> Option<String> {
    let upload = deployment.upload.as_ref()?;
    let who = upload
        .uploader
        .as_ref()
        .map_or("this device", ployz_store::Principal::as_str);
    let digest = upload.digest.as_str();
    let digest = digest.get(..12).unwrap_or(digest);
    let source = match &upload.base {
        Some(base) => format!(
            "uploaded by {who}, base {}{}",
            base.commit.short(),
            if base.changed { " + changes" } else { "" }
        ),
        None => format!("uploaded by {who}, sha256 {digest}"),
    };
    Some(if deployment.chooses_upload_at_start {
        format!("{source} for now; chosen again when it starts")
    } else {
        source
    })
}

/// Why `dir` couldn't be read: its ignore rules are the user's input; a missing
/// directory is `not_found`; anything else is the CLI's own failure.
pub(super) fn unreadable(dir: &Path) -> impl Fn(ployz_build::checkout::Error) -> Error + '_ {
    move |error| {
        let message = format!("Could not read {}.", dir.display());
        let code = if matches!(error, ployz_build::checkout::Error::Invalid(_)) {
            RpcErrorCode::InvalidArgument
        } else if !dir.exists() {
            RpcErrorCode::NotFound
        } else {
            RpcErrorCode::Internal
        };
        Error::caused(code, message, error)
    }
}

/// `dir` as an Uploaded Source: its content digest, and the commit it was checked out
/// at, if any, with whether it holds changes that commit doesn't.
fn uploaded_source(
    dir: &Path,
    listing: &ployz_build::checkout::UploadListing,
) -> Result<UploadedSource, Error> {
    let digest = listing.digest().map_err(unreadable(dir))?;
    let digest =
        ployz_core::UploadDigest::parse(digest).expect("a content digest is a lowercase sha256");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let base = git(&["rev-parse", "--verify", "HEAD"])
        .and_then(|commit| ployz_store::CommitSha::parse(commit).ok())
        .map(|commit| UploadBase {
            commit,
            // ponytail: files Git ignores count as no change; the base is provenance only.
            changed: git(&["status", "--porcelain", "--", "."])
                .is_none_or(|status| !status.is_empty()),
        });
    Ok(UploadedSource {
        digest,
        base,
        uploader: None,
    })
}

pub(super) fn ls(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let service = matches
        .get_one::<String>("service")
        .map(|name| ServiceName::parse(name.as_str()))
        .transpose()
        .map_err(|refused| Error::usage(refused.to_string()))?;
    let page = store(root)?.read(&DeploymentsQuery {
        environment: environment(matches)?,
        limit: matches.get_one::<usize>("limit").copied(),
        cursor: matches.get_one::<String>("cursor").cloned(),
        service: service.clone(),
    })?;
    let hint = page.next_cursor.as_ref().map(|cursor| {
        let mut words = vec!["deployment", "ls", "--cursor", cursor.as_str()];
        let limit = matches.get_one::<usize>("limit").map(ToString::to_string);
        if let Some(limit) = &limit {
            words.extend(["--limit", limit.as_str()]);
        }
        if let Some(service) = &service {
            words.extend(["--service", service.as_str()]);
        }
        next(matches, &words)
    });
    let mut table = Table::new(
        ["DEPLOYMENT", "STATUS", "SAVED REVISION"],
        format!(
            "No Deployments in {}/{} yet.",
            page.environment.project, page.environment.name
        ),
    );
    for deployment in &page.deployments {
        table.row([
            Cell::from(deployment.label()),
            Cell::status(status_word(deployment), status_tone(deployment)),
            Cell::from(deployment.saved.to_string()),
        ]);
    }
    let followed = Next::new(&page, hint);
    let done = out.list(&followed, &table)?;
    followed.say();
    Ok(done)
}

/// A Deployment's status in a word or two; a push waiting for CI says how its CI stands,
/// and a running one without a Deploy Preview yet reads preparing.
fn status_word(deployment: &DeploymentSummary) -> String {
    match (deployment.status, deployment.ci) {
        (DeploymentStatus::WaitingForCi, Some(CiVerdict::Failed)) => "CI failed".to_owned(),
        (DeploymentStatus::WaitingForCi, _) => "waiting for CI".to_owned(),
        (DeploymentStatus::Running, _) if deployment.preparing => "preparing".to_owned(),
        (DeploymentStatus::Applied, _) => match &deployment.outcome {
            Some(ployz_store::Outcome::Executed { waiting, .. }) if deployment.all_waiting => {
                format!("nothing applied, {} waiting", waiting.len())
            }
            Some(ployz_store::Outcome::Executed { waiting, .. }) if !waiting.is_empty() => {
                format!("applied, {} waiting", waiting.len())
            }
            _ => super::store::word(&deployment.status),
        },
        (status, _) => super::store::word(&status),
    }
}

/// How a Deployment's status reads at a glance.
const fn status_tone(deployment: &DeploymentSummary) -> Tone {
    match deployment.status {
        DeploymentStatus::Applied if deployment.all_waiting => Tone::Change,
        DeploymentStatus::Applied => Tone::Good,
        DeploymentStatus::Failed | DeploymentStatus::Unknown => Tone::Bad,
        DeploymentStatus::WaitingForCi => match deployment.ci {
            Some(CiVerdict::Failed) => Tone::Bad,
            Some(CiVerdict::Pending | CiVerdict::Unrecognized) | None => Tone::Change,
        },
        DeploymentStatus::Queued
        | DeploymentStatus::Superseded
        | DeploymentStatus::Running
        | DeploymentStatus::Cancelling
        | DeploymentStatus::Cancelled
        | DeploymentStatus::Unrecognized => Tone::Change,
    }
}

/// Argument `arg`: a Deployment ID, or its number (`#N`) in the scoped Environment.
pub(super) fn deployment_id(
    matches: &ArgMatches,
    store: &Store,
    arg: &str,
) -> Result<DeploymentId, Error> {
    let given = required(matches, arg)?;
    let Ok(number) = given.trim_start_matches('#').parse::<u64>() else {
        return DeploymentId::parse(given)
            .map_err(|_| Error::usage("Expected a Deployment ID or number"));
    };
    let found = store.read(&ployz_store::NumberedDeploymentQuery {
        environment: environment(matches)?,
        number: Some(number),
    })?;
    Ok(found.deployment.id)
}

/// A refused redeploy, start or cancel points at the Deployment's current state,
/// unless the Store names what to run next, such as `ployz server add`.
fn refused<'a>(
    matches: &'a ArgMatches,
    store: &'a Store,
    id: &'a DeploymentId,
) -> impl FnOnce(StoreCallError) -> Error + 'a {
    move |error| {
        store.fail(super::store::with_next(
            error,
            |refusal| {
                refusal.code == RpcErrorCode::Conflict && refusal.details.get("next").is_none()
            },
            || {
                store
                    .read(&ployz_store::DeploymentQuery { id: id.clone() })
                    .ok()
                    .map_or_else(
                        || id_hint(matches, id),
                        |view| hint_for(matches, &view.deployment),
                    )
            },
        ))
    }
}

/// `ployz deployment show N` in this command's Project and Environment.
pub(super) fn show_hint(matches: &ArgMatches, number: u64) -> String {
    next(matches, &["deployment", "show", &number.to_string()])
}

/// `ployz deployment show` for `deployment`: by number once it queued, by ID while it waits for CI
/// or when this command names no Environment, as `approval wait`, so a number would read another's.
pub(super) fn hint_for(matches: &ArgMatches, deployment: &DeploymentSummary) -> String {
    let scoped = matches.try_get_one::<String>("env").is_ok();
    match deployment.number {
        Some(number) if scoped => show_hint(matches, number),
        _ => id_hint(matches, &deployment.id),
    }
}

fn id_hint(matches: &ArgMatches, id: &DeploymentId) -> String {
    Rerun::then(matches, &["deployment", "show", id.as_str()]).line()
}

fn in_environment(
    matches: &ArgMatches,
    verb: &str,
    deployment: &DeploymentSummary,
    environment: Option<&EnvironmentSummary>,
) -> String {
    if let (Some(number), Some(environment)) = (deployment.number, environment) {
        return Rerun::then(
            matches,
            &[
                "deployment",
                verb,
                &number.to_string(),
                "--project",
                environment.project.as_str(),
                "--env",
                environment.name.as_str(),
            ],
        )
        .line();
    }
    Rerun::then(matches, &["deployment", verb, deployment.id.as_str()]).line()
}

pub(super) fn redeploy(root: &ArgMatches, out: ui::Follow) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let yes = matches.get_flag("yes");
    silent::refuse_over_cluster(matches)?;
    let store = store(root)?;
    let source = deployment_id(matches, &store, "id")?;
    refuse_local_detach(matches, &store)?;
    // The Store refuses when what it rolls back changed after the ask.
    let rolls_back = match yes {
        true => None,
        false => Some(confirm_rollback(&store, &source)?),
    };
    let events = open_events(matches)?;
    let id = DeploymentId::parse(mint())?;
    let approval = approval(matches);
    let admitted = store
        .confirming(
            matches.get_one::<String>("expect-version").cloned(),
            |accept_volume_loss, version| {
                store
                    .admit(&Admit::Retry(ployz_store::Retry {
                        id: id.clone(),
                        deployment: source.clone(),
                        rolls_back: rolls_back.clone(),
                        version,
                        accept_volume_loss,
                        versions: Vec::new(),
                        copies: Vec::new(),
                    }))
                    .or_else(|refused| linked::admitted(&out, &store, refused, &id, approval))
            },
        )
        .map_err(|error| {
            let asks = matches!(&error, StoreCallError::Refused(refusal)
                if refusal.code == RpcErrorCode::ConfirmationRequired);
            match asks {
                true => store.accepting(store.at_review(error, "diff")),
                false => refused(matches, &store, &source)(error),
            }
        })?;
    ship(matches, &store, &admitted, events, out)
}

/// Ask before redeploying `source` rolls back the Deployments that ran after it.
/// Returns what the person confirmed it rolls back.
fn confirm_rollback(store: &Store, source: &DeploymentId) -> Result<Vec<u64>, Error> {
    let view = store.read(&ployz_store::DeploymentQuery { id: source.clone() })?;
    let Some(undoes) = crate::yes::deployments(&view.rolls_back) else {
        return Ok(Vec::new());
    };
    // Only a Deployment that ran can be rolled back to, and every one that ran is numbered.
    let number = view.deployment.label();
    ui::note(format!("Redeploying {number} undoes {undoes}."));
    ui::confirm(
        &format!("Roll back to {number}?"),
        |why| {
            Error::detailed(
                RpcErrorCode::ConfirmationRequired,
                format!("Rolling back to {number} needs your yes, and {why}. Nothing deployed."),
                serde_json::json!({ "deployment": view.deployment.number, "rolls_back": view.rolls_back }),
            )
            .hint(store.again().switch("yes"))
        },
        "Cancelled. Nothing deployed.",
    )?;
    Ok(view.rolls_back)
}

/// What a Deployment of every Service says of its prune: that it keeps what the
/// Environment lacks, when admitted with `--no-prune`, or why the Servers skipped
/// the prune. Nothing when it prunes, since each Service it removes is named.
fn prune_line(
    deployment: &DeploymentSummary,
    preview: Option<&ployz_core::DeployPreview>,
) -> Option<String> {
    if !deployment.services.is_empty() {
        return None;
    }
    if !deployment.prune {
        return Some("  Keeps services not in this environment.".to_owned());
    }
    prune_skipped(deployment, preview).map(|skipped| format!("  {skipped}"))
}

/// Why a Deployment admitted to prune removed nothing it lacks, said as the deploy
/// ends: a plain deploy prunes, so a skipped prune must not pass in silence.
fn prune_skipped(
    deployment: &DeploymentSummary,
    preview: Option<&ployz_core::DeployPreview>,
) -> Option<String> {
    if !deployment.prune || !deployment.services.is_empty() {
        return None;
    }
    Some(match preview?.prune_refusal.as_ref()? {
        ployz_core::PruneRefusal::IncompleteSnapshot => "Prune skipped: not every Server \
            answered, so services not in this environment stay until a deploy can check \
            them all."
            .to_owned(),
        ployz_core::PruneRefusal::Unadmitted => "Prune skipped: this deploy found services \
            to remove that its review didn't cover, so it kept them all. Deploy again to \
            review them."
            .to_owned(),
        ployz_core::PruneRefusal::UnrecordedAdmission => "Prune skipped (upgrade the runner): \
            this deployment was queued before Ployz recorded what it may remove, so every \
            service not in this environment stays."
            .to_owned(),
        refusal @ (ployz_core::PruneRefusal::SelectedServices
        | ployz_core::PruneRefusal::RemovalsOnly
        | ployz_core::PruneRefusal::Unrecognized) => format!("Prune skipped: {refusal}"),
    })
}

pub(super) fn start(root: &ArgMatches, out: ui::Follow) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let id = deployment_id(matches, &store, "id")?;
    refuse_local_detach(matches, &store)?;
    let events = open_events(matches)?;
    let queued = store
        .try_write_checked(
            &Start {
                deployment: id.clone(),
            },
            &["deployment", "ls"],
        )
        .map_err(refused(matches, &store, &id))?;
    ship(matches, &store, &queued, events, out)
}

pub(super) fn cancel(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let id = deployment_id(matches, &store, "id")?;
    store
        .try_write_checked(
            &Cancel {
                deployment: id.clone(),
            },
            &["deployment", "ls"],
        )
        .map_err(refused(matches, &store, &id))?;
    let view = store.read(&ployz_store::DeploymentQuery { id })?;
    out.reply(
        &Next::new(&view, Some(hint_for(matches, &view.deployment))),
        || {
            say_view(&view);
        },
    )
    .map_err(Into::into)
}

pub(super) fn show(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let id = deployment_id(matches, &store, "id")?;
    let view = store.read(&ployz_store::DeploymentQuery { id })?;
    out.reply(&Next::new(&view, None), || say_view(&view))
        .map_err(Into::into)
}

pub(super) fn resume_follow(root: &ArgMatches, out: ui::Follow) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let view = match matches.get_one::<String>("commit") {
        Some(commit) => wait_for_push_deployment(matches, &store, commit)?,
        None => {
            let given = required(matches, "id")?;
            if let Ok(number) = given.trim_start_matches('#').parse::<u64>() {
                store.read(&ployz_store::NumberedDeploymentQuery {
                    environment: environment(matches)?,
                    number: Some(number),
                })?
            } else {
                let id = DeploymentId::parse(given)
                    .map_err(|_| Error::usage("Expected a Deployment ID or number"))?;
                store.read(&ployz_store::DeploymentQuery { id })?
            }
        }
    };
    execute_deployment(
        matches,
        &store,
        FollowStart::Observed(Box::new(view)),
        None,
        None,
        &out,
    )?
    .finish(out.answer())
}

const PUSH_START_WAIT: Duration = Duration::from_secs(300);
const PUSH_CI_WAIT: Duration = Duration::from_secs(30 * 60);
const PUSH_POLL: Duration = Duration::from_secs(2);

fn wait_for_push_deployment(
    matches: &ArgMatches,
    store: &Store,
    commit: &str,
) -> Result<DeploymentView, Error> {
    let commit = ployz_store::CommitSha::parse(commit.to_ascii_lowercase()).map_err(|_| {
        Error::usage("Expected the commit's full SHA, as `git rev-parse HEAD` prints it")
    })?;
    let listed = DeploymentsQuery {
        environment: environment(matches)?,
        limit: None,
        cursor: None,
        service: None,
    };
    let wait = runtime()?;
    let signal = crate::cancellation::interrupted()?;
    let give_up = std::time::Instant::now() + PUSH_START_WAIT;
    let mut ci_give_up = None;
    loop {
        let page = store.read(&listed)?;
        let found = page.deployments.into_iter().find(|deployment| {
            deployment
                .push
                .as_ref()
                .is_some_and(|push| push.head == commit)
        });
        match found {
            Some(held)
                if held.status == DeploymentStatus::WaitingForCi
                    && held.ci == Some(CiVerdict::Failed) =>
            {
                return Err(Error::conflict(format!(
                    "CI failed for {}, so its Deployment waits; a re-run that passes deploys it.",
                    commit.short()
                ))
                .hint(Hint::Inspect(next(
                    matches,
                    &["deployment", "show", held.id.as_str()],
                ))));
            }
            Some(held) if held.status == DeploymentStatus::WaitingForCi => {
                let deadline = *ci_give_up.get_or_insert_with(|| {
                    ui::note(format_args!(
                        "Deployment {} waits for CI to pass.",
                        held.label()
                    ));
                    std::time::Instant::now() + PUSH_CI_WAIT
                });
                if std::time::Instant::now() >= deadline {
                    return Err(Error::unavailable(format!(
                        "CI checks on {} are still pending after {} minutes.",
                        commit.short(),
                        PUSH_CI_WAIT.as_secs() / 60
                    ))
                    .hint(Hint::Inspect(next(
                        matches,
                        &["deployment", "show", held.id.as_str()],
                    ))));
                }
            }
            Some(started) => {
                return store.read(&ployz_store::DeploymentQuery { id: started.id });
            }
            None if std::time::Instant::now() >= give_up => {
                return Err(Error::not_found(format!(
                    "No deploy started for {} in {}/{} within {} minutes. A push deploys \
                     nothing when no rule deploys its branch or Auto-deploy is off, when it \
                     changed no watch path, or when the deploy waits for a person's approval.",
                    commit.short(),
                    page.environment.project,
                    page.environment.name,
                    PUSH_START_WAIT.as_secs() / 60
                ))
                .hint(Hint::Inspect(next(matches, &["deployment", "ls"]))));
            }
            None => {}
        }
        wait.block_on(async {
            tokio::select! {
                () = signal.cancelled() => {},
                () = tokio::time::sleep(PUSH_POLL) => {},
            }
        });
        if signal.is_cancelled() {
            return Err(Error::cancelled());
        }
    }
}

/// A Deployment as human text.
pub(super) fn say_view(view: &DeploymentView) {
    crate::ui::stream(format_args!(
        "Deployment {} of {}/{}: {}",
        view.deployment.label(),
        view.environment.project,
        view.environment.name,
        status_word(&view.deployment)
    ));
    if let Some(at) = view.deployment.live_at {
        let at = chrono::DateTime::from_timestamp(at, 0)
            .map_or_else(|| at.to_string(), |at| at.to_rfc3339());
        ui::stream(format_args!("  Live at {at}"));
    }
    if view.deployment.cleanup == Some(ployz_store::CleanupStatus::Unconfirmed) {
        ui::stream("  Could not confirm cleanup ended.");
    }
    if let Some(provenance) = provenance(&view.deployment) {
        crate::ui::stream(format_args!("  {provenance}"));
    }
    if let Some(line) = prune_line(&view.deployment, view.preview.as_ref()) {
        crate::ui::stream(format_args!("{line}"));
    }
    for warning in progress::notices(view)
        .iter()
        .map(ToString::to_string)
        .chain(progress::value_warnings(view))
        .chain(progress::ingress_warnings(view))
    {
        crate::ui::stream(format_args!("  ! {}", crate::ui::escaped(&warning)));
    }
    if let Some((reason, cause)) = progress::failed_because(&view.deployment) {
        crate::ui::stream(format_args!("  {reason}"));
        if let Some(cause) = cause.last() {
            crate::ui::stream(format_args!("    cause: {cause}"));
        }
    }
    for line in progress::waiting(view) {
        crate::ui::stream(format_args!("  {line}"));
    }
    if let Some(ployz_store::Outcome::Executed { services, .. }) = &view.deployment.outcome {
        for line in service_outcome_lines(services, &BTreeMap::new()) {
            crate::ui::stream(format_args!("{line}"));
        }
    }
    if super::shared::accepted::left_on_old_servers(&view.deployment) {
        crate::ui::stream(format_args!(
            "  Left on old servers: no Server was left to take it off, so whatever ran there still runs"
        ));
    }
    for node in &view.nodes {
        crate::ui::stream(format_args!("{}", node_line(view, node)));
    }
    for line in untargeted_lines(&view.untargeted) {
        crate::ui::stream(format_args!("{line}"));
    }
    for build in &view.builds {
        let commit = build
            .commit
            .as_ref()
            .map_or("the upload", ployz_store::CommitSha::short);
        let reason = build
            .message
            .as_deref()
            .filter(|reason| !reason.is_empty())
            .map(|reason| format!(": {reason}"))
            .unwrap_or_default();
        crate::ui::stream(format_args!(
            "  {} {} from {commit}{reason}",
            build.service,
            progress::build_word(build)
        ));
        if let Some(why) = &build.github_skipped {
            crate::ui::stream(format_args!("    GitHub skipped it: {why}"));
        }
    }
    for line in step_lines(view) {
        crate::ui::stream(format_args!("{line}"));
    }
}

/// Each step the Deployment ran, when it started after the first and how long it took.
fn step_lines(view: &DeploymentView) -> Vec<String> {
    let Some(first) = view.steps.iter().map(|step| step.started_at).min() else {
        return Vec::new();
    };
    let left_running: BTreeSet<&ServiceName> = view
        .deployment
        .warnings
        .iter()
        .filter_map(|warning| {
            let ployz_store::DeploymentWarning::Deploy {
                warning: ployz_core::DeployWarning::LeftRunning { service, .. },
            } = warning
            else {
                return None;
            };
            Some(&service.name)
        })
        .collect();
    // Old copies retire after the Deploy applied, so their step may still run.
    let running = matches!(
        view.deployment.status,
        DeploymentStatus::Running | DeploymentStatus::Cancelling
    );
    let open = |step: &ployz_core::deploy_steps::DeploymentStep| {
        if running
            || (view.deployment.cleanup == Some(ployz_store::CleanupStatus::Pending)
                && step.name == ployz_core::deploy_steps::StepName::StoppingOld
                && !step
                    .service
                    .as_ref()
                    .is_some_and(|service| left_running.contains(service)))
        {
            "running"
        } else if view.deployment.status == DeploymentStatus::Applied
            && step.name == ployz_core::deploy_steps::StepName::StoppingOld
        {
            if step
                .service
                .as_ref()
                .is_some_and(|service| left_running.contains(service))
            {
                "left running"
            } else {
                "not seen gone"
            }
        } else {
            "stopped here"
        }
    };
    let named: Vec<String> = view
        .steps
        .iter()
        .map(|step| match &step.service {
            Some(service) => format!("{} {service}", step.name),
            None => step.name.to_string(),
        })
        .collect();
    let width = named.iter().map(String::len).max().unwrap_or(0);
    let mut lines = vec!["  Steps:".to_owned()];
    for (step, name) in view.steps.iter().zip(named) {
        let took = step.ended_at.map_or_else(
            || open(step).to_owned(),
            |ended| millis(ended - step.started_at),
        );
        lines.push(format!(
            "    {name:<width$}  +{:<7}  {took}",
            millis(step.started_at - first)
        ));
    }
    lines
}

fn millis(ms: i64) -> String {
    if ms.abs() < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// One node's outcome, with the replicas of a Service the Deploy left waiting.
fn node_line(view: &DeploymentView, node: &ployz_store::NodeOutcome) -> String {
    let build = match &node.node {
        DeployedNode::Service { name, .. } => {
            view.builds.iter().find(|build| build.service == *name)
        }
        DeployedNode::Volume { .. } | DeployedNode::Config { .. } | DeployedNode::Unrecognized => {
            None
        }
    };
    // A Pending node reads as the build that stopped it; the rest keep the Store's word.
    let state = progress::node_state(node, build);
    let outcome = if matches!(state, State::Cancelled | State::Failed | State::Interrupted) {
        state.word().to_owned()
    } else {
        super::store::word(&node.outcome)
    };
    let waiting = view
        .preview
        .as_ref()
        .zip(match &node.node {
            DeployedNode::Service { name, .. } => Some(name),
            DeployedNode::Volume { .. }
            | DeployedNode::Config { .. }
            | DeployedNode::Unrecognized => None,
        })
        .and_then(|(preview, name)| {
            preview.waiting_replicas(view.runtime_names.get(name).unwrap_or(name))
        })
        .map(|entry| format!(" ({})", progress::waiting_detail(entry)))
        .unwrap_or_default();
    format!("  {}: {outcome}{waiting}", node.node.name())
}

/// How many Servers removed each Service the Deployment's Store doesn't hold.
fn untargeted_lines(
    untargeted: &BTreeMap<ServiceName, Vec<ployz_store::ServerRow>>,
) -> Vec<String> {
    untargeted
        .iter()
        .map(|(service, rows)| {
            let removed = rows
                .iter()
                .filter(|row| row.state == ployz_store::RowState::Completed)
                .count();
            format!(
                "  {service}: removed {removed}/{} (not in this environment)",
                rows.len()
            )
        })
        .collect()
}

/// After a deploy's progress, says where each Service ended when one doesn't serve its new copies.
pub(super) fn say_unserved(view: &DeploymentView) {
    for line in unserved_outcome_lines(&view.deployment.outcome, &moved_off(view)) {
        crate::ui::stream(format_args!("{line}"));
    }
}

/// Each Service whose copies moved off a Server this Deploy skipped, by its name when
/// admitted, with the Servers it skipped.
fn moved_off(view: &DeploymentView) -> BTreeMap<ServiceName, String> {
    let mut skipped: BTreeMap<ServiceName, BTreeSet<&str>> = BTreeMap::new();
    let warnings = view.preview.iter().flat_map(|preview| &preview.warnings);
    for warning in warnings {
        let ployz_core::DeployWarning::MovedOff {
            service, machine, ..
        } = warning
        else {
            continue;
        };
        let name = view
            .runtime_names
            .iter()
            .find(|(_, runtime)| **runtime == service.name)
            .map_or(&service.name, |(name, _)| name);
        skipped
            .entry(name.clone())
            .or_default()
            .insert(machine.as_str());
    }
    skipped
        .into_iter()
        .map(|(service, machines)| (service, machines.into_iter().collect::<Vec<_>>().join(", ")))
        .collect()
}

/// Where each Service ended, after a deploy's progress: only when one doesn't serve its new copies,
/// since the progress already shows a deploy that shipped everything. `moved` names the Servers a
/// Service's copies moved off, as [`moved_off`] reads them.
fn unserved_outcome_lines(
    outcome: &Option<ployz_store::Outcome>,
    moved: &BTreeMap<ServiceName, String>,
) -> Vec<String> {
    let Some(ployz_store::Outcome::Executed { services, .. }) = outcome else {
        return Vec::new();
    };
    let shipped = services.iter().all(|service| {
        matches!(
            service.result,
            ployz_core::ServiceResult::New | ployz_core::ServiceResult::Updated
        )
    });
    if shipped {
        return Vec::new();
    }
    service_outcome_lines(services, moved)
}

fn service_outcome_lines(
    services: &[ployz_core::ServiceOutcome],
    moved: &BTreeMap<ServiceName, String>,
) -> Vec<String> {
    services
        .iter()
        .map(|ployz_core::ServiceOutcome { service, result }| {
            let words = match result {
                ployz_core::ServiceResult::New => "serves its new copies",
                ployz_core::ServiceResult::Old => "not switched to its new copies",
                ployz_core::ServiceResult::Updated => "serves its copies, updated in place",
                ployz_core::ServiceResult::NotStarted => "not started",
                ployz_core::ServiceResult::Unconfirmed => {
                    "may serve its new copies: the switch was not confirmed"
                }
                ployz_core::ServiceResult::Newer => "a newer deploy serves it",
                ployz_core::ServiceResult::Unrecognized => {
                    "ended in a way this version of Ployz can't show"
                }
            };
            let started = matches!(
                result,
                ployz_core::ServiceResult::New | ployz_core::ServiceResult::Unconfirmed
            );
            match moved.get(service).filter(|_| started) {
                Some(skipped) => format!(
                    "  {service}: {words}; {skipped} skipped, any copy on {skipped} still answers"
                ),
                None => format!("  {service}: {words}"),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        Tone, WithApproved, matched, open_events, provenance, prune_line, prune_skipped, row_lines,
        service_outcome_lines, ships_all, status_tone, status_word, step_lines, undecided,
        unserved_outcome_lines, untargeted_lines,
    };
    use ployz_core::{RpcErrorCode, ServiceName};

    /// The retry a Volume-loss confirmation suggests still forgets the older versions, so
    /// following it raises the floors the first run would have.
    #[test]
    fn a_volume_loss_retry_keeps_forget_older() {
        use crate::cloud::account::StoreCallError;
        use crate::handlers::store::{Backend, Store};
        use ployz_core::Hint;
        use ployz_store::{Actor, ConfigStore, OrganizationId, SealingKey};

        let root = crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "deploy",
                "web",
                "--forget-older",
                "--env",
                "staging",
            ])
            .unwrap();
        let local =
            ConfigStore::open("sqlite::memory:", SealingKey::new(b"test").unwrap()).unwrap();
        let store = Store::for_test(
            Backend::Local(
                std::sync::Arc::new(local),
                Actor::system(OrganizationId::parse("local").unwrap()),
            ),
            &root,
        );
        let refused =
            ployz_core::RpcError::confirmation_required("This Deploy deletes the data of data")
                .with_details(serde_json::json!({ "version": "3:1:0.1", "accept": ["data"] }));

        let hints = store.accepting(StoreCallError::Refused(refused)).hints();

        let [Hint::Retry(retry)] = &hints[..] else {
            panic!("no retry: {hints:?}");
        };
        let reparsed = crate::cli::command()
            .try_get_matches_from(shell_words::split(retry.command()).unwrap())
            .unwrap_or_else(|error| panic!("{retry}: {error}"));
        assert!(
            super::approve::flag(crate::handlers::leaf_matches(&reparsed), "forget-older"),
            "{retry}"
        );
    }

    #[test]
    fn a_deployment_speaks_of_its_prune_only_when_it_kept_services_or_the_servers_refused() {
        let deployment = |services: &[&str], prune: bool| -> ployz_store::DeploymentSummary {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-4000-8000-000000000101",
                "environment_id": "00000000-0000-4000-8000-000000000002",
                "number": 1, "status": "applied", "saved": 1, "services": services,
                "runner": null, "upload": null, "remove": false, "prune": prune,
                "admitted_by": null, "admitted_at": 0, "started_at": null, "ended_at": null,
                "message": null, "push": null, "ci": null, "in_flight": false, "outcome": null,
            }))
            .unwrap()
        };
        let preview = |refusal: Option<&str>| -> ployz_core::DeployPreview {
            serde_json::from_value(serde_json::json!({
                "namespace": "shop-production", "operations": [], "warnings": [],
                "would_remove": [], "preserved_volumes": [], "prune_refusal": refusal
            }))
            .unwrap()
        };
        let refused = preview(Some("incomplete_snapshot"));
        let skipped = "Prune skipped: not every Server answered, so services not in this \
                       environment stay until a deploy can check them all.";
        assert_eq!(
            prune_line(&deployment(&[], true), Some(&refused)),
            Some(format!("  {skipped}"))
        );
        assert_eq!(
            prune_skipped(&deployment(&[], true), Some(&refused)).as_deref(),
            Some(skipped)
        );
        assert_eq!(prune_skipped(&deployment(&[], false), Some(&refused)), None);
        assert_eq!(
            prune_skipped(&deployment(&["web"], true), Some(&refused)),
            None
        );
        // What it removed is listed by name, so a prune that ran says nothing more.
        assert_eq!(
            prune_line(&deployment(&[], true), Some(&preview(None))),
            None
        );
        assert_eq!(prune_line(&deployment(&[], true), None), None);
        assert_eq!(
            prune_line(&deployment(&[], false), None).as_deref(),
            Some("  Keeps services not in this environment.")
        );
        assert_eq!(
            prune_line(&deployment(&["web"], false), Some(&refused)),
            None
        );
    }

    #[test]
    fn the_plan_names_each_row_and_the_servers_it_matches() {
        let server = |seed: u8, labels: serde_json::Value| ployz_core::Machine {
            labels: serde_json::from_value(labels).unwrap(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: ployz_core::MachineId::parse(format!("{seed:032x}")).unwrap(),
            name: ployz_core::MachineName::parse(format!("s{seed}")).unwrap(),
            subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
            public_key: ployz_core::WireGuardPublicKey([seed; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        };
        let servers = [
            server(1, serde_json::json!({"region": "eu", "pool": "boat"})),
            server(
                2,
                serde_json::json!({"region": "eu", "pool": "boat", "spot": "yes"}),
            ),
            server(3, serde_json::json!({"region": "eu", "pool": "boat"})),
            server(4, serde_json::json!({"region": "us"})),
        ];
        let rows: Vec<ployz_core::ReplicaRowSpec> = serde_json::from_value(serde_json::json!([
            {"region": "eu", "pool": "boat", "count": 3},
            {"region": "eu", "pool": "boat", "without": ["spot"], "count": 1},
            {"region": "us", "count": 2},
            {"region": "eu", "pool": "bota", "count": 3},
        ]))
        .unwrap();
        let web = ServiceName::parse("web").unwrap();
        assert_eq!(
            row_lines(&web, &matched(&rows, &servers)),
            [
                "web → eu · pool boat 3: on 3 Servers",
                "web → eu · pool boat · without spot 1: on 2 Servers",
                "web → us 2: 2 copies share s4, no other matching Server",
                "web → eu · pool bota 3: 3 replicas wait (no matching Server)",
            ]
        );
        assert_eq!(
            row_lines(&web, &matched(rows.get(3..).unwrap(), &servers)),
            ["web → eu · pool bota 3: won't start (no matching Server)"]
        );
    }

    #[test]
    fn the_plan_says_what_the_servers_decide_in_plain_words() {
        let both: [ployz_store::Unresolved; 2] =
            serde_json::from_value(serde_json::json!(["operations", "volume data"])).unwrap();
        assert_eq!(undecided(&[], false), None);
        assert_eq!(undecided(&both[..1], true), None);
        assert_eq!(
            undecided(&both, true).as_deref(),
            Some("Decided by the Servers when it runs: which volume data is deleted.")
        );
        assert_eq!(
            undecided(&both, false).as_deref(),
            Some(
                "Decided by the Servers when it runs: which containers start and stop, \
                 which volume data is deleted."
            )
        );
    }

    #[test]
    fn an_events_path_that_cannot_be_written_names_the_flag_and_the_path() {
        let refused = |path: &str| {
            let root = crate::cli::command()
                .try_get_matches_from(["ployz", "deploy", "--events", path])
                .unwrap();
            open_events(super::leaf_matches(&root))
                .unwrap_err()
                .report()
        };
        let missing = refused("/nonexistent/dir/ev.ndjson");
        assert_eq!(missing.code, RpcErrorCode::InvalidArgument);
        assert_eq!(missing.cause.len(), 1, "{missing:?}");
        assert_eq!(
            missing.message,
            "Can't write --events file /nonexistent/dir/ev.ndjson: no such directory"
        );
        let directory = std::env::temp_dir();
        let directory = directory.to_str().unwrap();
        assert_eq!(
            refused(directory).message,
            format!("Can't write --events file {directory}: it is a directory")
        );
    }

    #[test]
    fn a_service_this_store_doesnt_hold_reads_how_many_copies_it_removed() {
        let rows: std::collections::BTreeMap<ServiceName, Vec<ployz_store::ServerRow>> =
            serde_json::from_value(serde_json::json!({
                "cache": [
                    {"machine_id": "a".repeat(32), "server": "alpha", "state": "completed", "started_at": 1, "finished_at": 2},
                    {"machine_id": "b".repeat(32), "server": "beta", "state": "not_attempted", "started_at": null, "finished_at": 2}
                ],
                "db": [
                    {"machine_id": "a".repeat(32), "server": "alpha", "state": "completed", "started_at": 1, "finished_at": 2}
                ]
            }))
            .unwrap();
        assert_eq!(
            untargeted_lines(&rows),
            [
                "  cache: removed 1/2 (not in this environment)",
                "  db: removed 1/1 (not in this environment)",
            ]
        );
    }

    /// NIC-128: a Service whose copies started elsewhere because a Server was skipped
    /// says which, and that a copy there still answers; one that started nothing doesn't.
    #[test]
    fn a_service_that_moved_off_a_skipped_server_ends_naming_it() {
        let services: Vec<ployz_core::ServiceOutcome> = serde_json::from_value(serde_json::json!([
            {"service": "web", "result": "unconfirmed"},
            {"service": "api", "result": "not_started"},
            {"service": "db", "result": "new"},
        ]))
        .unwrap();
        let moved = ["web", "api"]
            .map(|name| (ServiceName::parse(name).unwrap(), "machine-1".to_owned()))
            .into();
        assert_eq!(
            service_outcome_lines(&services, &moved),
            [
                "  web: may serve its new copies: the switch was not confirmed; machine-1 skipped, any copy on machine-1 still answers",
                "  api: not started",
                "  db: serves its new copies",
            ]
        );
    }

    #[test]
    fn a_deploy_ends_naming_each_service_only_when_one_isnt_serving_its_new_copies() {
        let outcome = |services: serde_json::Value| -> Option<ployz_store::Outcome> {
            Some(
                serde_json::from_value(serde_json::json!({
                    "type": "executed", "summary": {}, "services": services,
                }))
                .unwrap(),
            )
        };
        assert_eq!(
            unserved_outcome_lines(
                &outcome(serde_json::json!([
                    {"service": "a", "result": "new"},
                    {"service": "b", "result": "old"},
                    {"service": "c", "result": "not_started"},
                ])),
                &Default::default()
            ),
            [
                "  a: serves its new copies",
                "  b: not switched to its new copies",
                "  c: not started",
            ]
        );
        assert_eq!(
            unserved_outcome_lines(
                &outcome(serde_json::json!([
                    {"service": "a", "result": "unconfirmed"},
                ])),
                &Default::default()
            ),
            ["  a: may serve its new copies: the switch was not confirmed"]
        );
        assert_eq!(
            unserved_outcome_lines(
                &outcome(serde_json::json!([
                    {"service": "a", "result": "newer"},
                ])),
                &Default::default()
            ),
            ["  a: a newer deploy serves it"]
        );
        assert!(
            unserved_outcome_lines(
                &outcome(serde_json::json!([
                    {"service": "a", "result": "new"},
                    {"service": "b", "result": "updated"},
                ])),
                &Default::default()
            )
            .is_empty()
        );
        assert!(
            unserved_outcome_lines(&outcome(serde_json::json!([])), &Default::default()).is_empty()
        );
        assert!(unserved_outcome_lines(&None, &Default::default()).is_empty());
    }

    #[test]
    fn a_newer_deployment_carries_a_superseded_one_only_when_it_ships_its_services() {
        let names = |names: &[&str]| -> Vec<ServiceName> {
            names
                .iter()
                .map(|name| ServiceName::parse(*name).unwrap())
                .collect()
        };
        assert!(ships_all(&names(&[]), &names(&[])));
        assert!(ships_all(&names(&["web"]), &names(&[])));
        assert!(ships_all(&names(&["web"]), &names(&["web", "db"])));
        assert!(!ships_all(&names(&["web", "db"]), &names(&["web"])));
        assert!(!ships_all(&names(&[]), &names(&["web"])));
    }

    #[test]
    fn a_push_waiting_for_ci_reads_how_its_ci_stands() {
        let deployment = |status: &str, ci: Option<&str>| -> ployz_store::DeploymentSummary {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-4000-8000-000000000101",
                "environment_id": "00000000-0000-4000-8000-000000000002",
                "number": 1, "status": status, "saved": 1, "services": [],
                "runner": null, "upload": null, "remove": false, "admitted_by": null,
                "admitted_at": 0, "started_at": null, "ended_at": null, "message": null,
                "push": null, "ci": ci, "in_flight": false, "outcome": null,
            }))
            .unwrap()
        };
        let read = |status: &str, ci: Option<&str>| {
            let deployment = deployment(status, ci);
            (status_word(&deployment), status_tone(&deployment))
        };
        assert_eq!(
            read("waiting_for_ci", Some("pending")),
            ("waiting for CI".to_owned(), Tone::Change)
        );
        assert_eq!(
            read("waiting_for_ci", Some("failed")),
            ("CI failed".to_owned(), Tone::Bad)
        );
        assert_eq!(read("queued", None), ("queued".to_owned(), Tone::Change));
    }

    #[test]
    fn a_queued_deploy_without_an_upload_of_its_own_says_its_upload_may_change() {
        let deployment = |status: &str, at_start: bool| -> ployz_store::DeploymentSummary {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-4000-8000-000000000101",
                "environment_id": "00000000-0000-4000-8000-000000000002",
                "number": 1, "status": status, "saved": 1, "services": [], "runner": null,
                "upload": {"digest": "a".repeat(64), "base": null, "uploader": "nick"},
                "chooses_upload_at_start": at_start, "remove": false, "admitted_by": null,
                "admitted_at": 0, "started_at": null, "ended_at": null, "message": null,
                "push": null, "ci": null, "in_flight": true, "outcome": null,
            }))
            .unwrap()
        };
        assert_eq!(
            provenance(&deployment("queued", true)).as_deref(),
            Some("uploaded by nick, sha256 aaaaaaaaaaaa for now; chosen again when it starts")
        );
        assert_eq!(
            provenance(&deployment("running", false)).as_deref(),
            Some("uploaded by nick, sha256 aaaaaaaaaaaa")
        );
    }

    #[test]
    fn a_running_deployment_reads_preparing_until_it_has_a_deploy_preview() {
        let read = |status: &str, preparing: bool| {
            let deployment: ployz_store::DeploymentSummary =
                serde_json::from_value(serde_json::json!({
                    "id": "00000000-0000-4000-8000-000000000101",
                    "environment_id": "00000000-0000-4000-8000-000000000002",
                    "number": 1, "status": status, "saved": 1, "services": [],
                    "runner": "cloud-run", "upload": null, "preparing": preparing,
                    "remove": false, "admitted_by": null, "admitted_at": 0, "started_at": 0,
                    "ended_at": null, "message": null, "push": null, "ci": null,
                    "in_flight": true, "outcome": null,
                }))
                .unwrap();
            (status_word(&deployment), status_tone(&deployment))
        };
        assert_eq!(
            read("running", true),
            ("preparing".to_owned(), Tone::Change)
        );
        assert_eq!(read("running", false), ("running".to_owned(), Tone::Change));
    }

    /// A newer Cloud's step or phase reads as a generic one, and a row in it still runs.
    #[test]
    fn a_running_deployment_with_a_step_and_phase_from_a_newer_ployz_reads() {
        let view: ployz_store::DeploymentView = serde_json::from_value(serde_json::json!({
            "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "environment_id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "number": 7,
            "status": "running", "saved": 1, "services": [], "remove": false, "admitted_at": 1, "in_flight": true,
            "environment": {"id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "project": "shop", "name": "production", "revision": 1},
            "namespace": "shop-production", "preview": null, "builds": [], "runtime_names": {},
            "nodes": [{"type": "service", "id": "cccccccc-cccc-4ccc-8ccc-cccccccccccc", "name": "web", "outcome": "pending", "rows": [
                {"machine_id": "a".repeat(32), "server": "edge", "state": "running", "phase": "future_phase", "started_at": 1, "finished_at": null}
            ]}],
            "steps": [
                {"name": "planning", "started_at": 1_000, "ended_at": 1_500},
                {"name": "future_step", "service": "web", "started_at": 1_500}
            ]
        }))
        .unwrap();
        let row = view
            .nodes
            .first()
            .and_then(|node| node.rows.first())
            .unwrap();
        let state = super::progress::state_from_row(&row.state);
        assert!(state.active());
        assert_eq!(state.word(), "working");
        let lines = step_lines(&view);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("unrecognized web") && line.ends_with("running")),
            "{lines:?}"
        );
    }

    /// Old copies retire after the Deploy applied: their step reads as still going, or
    /// as a copy left running, never as where the Deploy stopped.
    #[test]
    fn an_applied_deployments_open_stopping_old_reads_as_retiring_not_stopped() {
        use ployz_core::deploy_steps::{DeploymentStep, StepName};
        let mut view: ployz_store::DeploymentView = serde_json::from_value(serde_json::json!({
            "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "environment_id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "number": 7,
            "status": "applied", "saved": 1, "services": [], "remove": false, "admitted_at": 1, "in_flight": false,
            "environment": {"id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "project": "shop", "name": "production", "revision": 1},
            "namespace": "shop-production", "preview": null, "builds": [], "runtime_names": {}, "nodes": []
        }))
        .unwrap();
        let step = |name, service: &str, ended_at| DeploymentStep {
            name,
            service: Some(ServiceName::parse(service).unwrap()),
            started_at: 1_000,
            ended_at,
        };
        view.steps = vec![
            step(StepName::Starting, "web", Some(2_000)),
            step(StepName::StoppingOld, "web", None),
            step(StepName::StoppingOld, "api", None),
        ];
        view.deployment.warnings = vec![ployz_store::DeploymentWarning::Deploy {
            warning: ployz_core::DeployWarning::LeftRunning {
                service: ployz_core::QualifiedService::new(
                    "shop-production".parse().unwrap(),
                    ServiceName::parse("api").unwrap(),
                ),
                container_id: ployz_core::ContainerId::parse("c".repeat(64)).unwrap(),
                machine: "edge".to_owned(),
                reason: "edge did not answer".to_owned(),
                unrouted: false,
                unanswered: true,
            },
        }];
        let lines = step_lines(&view);
        let reads = |name: &str| {
            lines.iter().find(|line| line.contains(name)).map(|line| {
                line.split_whitespace()
                    .skip(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        };
        assert_eq!(reads("stopping_old web").as_deref(), Some("not seen gone"));
        assert_eq!(reads("stopping_old api").as_deref(), Some("left running"));
    }

    #[test]
    fn json_says_prune_was_skipped_only_when_it_was_and_names_only_servers_that_did_not_answer() {
        let mut view: ployz_store::DeploymentView = serde_json::from_value(serde_json::json!({
            "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "environment_id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "number": 7,
            "status": "applied", "saved": 1, "services": [], "remove": false, "admitted_at": 1, "in_flight": false,
            "environment": {"id": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "project": "shop", "name": "production", "revision": 1},
            "namespace": "shop-production", "preview": null, "builds": [], "runtime_names": {}, "nodes": []
        }))
        .unwrap();
        let result = |view: &ployz_store::DeploymentView| {
            serde_json::to_value(WithApproved::of(view, &[], None)).unwrap()
        };
        assert_eq!(result(&view).get("prune_skipped"), None);
        assert_eq!(result(&view).get("unanswered"), None);
        assert_eq!(result(&view).get("unobserved"), None);
        let left = |container: char, machine: &str, reason: &str, unanswered| {
            ployz_store::DeploymentWarning::Deploy {
                warning: ployz_core::DeployWarning::LeftRunning {
                    service: "shop-production/api".parse().unwrap(),
                    container_id: ployz_core::ContainerId::parse(container.to_string().repeat(64))
                        .unwrap(),
                    machine: machine.to_owned(),
                    reason: reason.to_owned(),
                    unrouted: true,
                    unanswered,
                },
            }
        };
        view.deployment.warnings = vec![
            left('b', "busy", "docker is busy", false),
            left('c', "nodocker", "Docker is not available", false),
            ployz_store::DeploymentWarning::Deploy {
                warning: ployz_core::DeployWarning::LeftRunning {
                    service: "shop-production/api".parse().unwrap(),
                    container_id: ployz_core::ContainerId::parse("d".repeat(64)).unwrap(),
                    machine: "stale".to_owned(),
                    reason: "proxy on lagging did not confirm".to_owned(),
                    unrouted: false,
                    unanswered: false,
                },
            },
            ployz_store::DeploymentWarning::Deploy {
                warning: ployz_core::DeployWarning::MixedAfterReturn {
                    machine: "lagging".to_owned(),
                },
            },
        ];
        assert_eq!(result(&view).get("prune_skipped"), None);
        assert_eq!(result(&view).get("unanswered"), None);
        view.deployment
            .warnings
            .push(left('e', "edge", "edge did not answer", true));
        assert_eq!(
            result(&view).get("unanswered"),
            Some(&serde_json::json!(["edge"]))
        );
        let refused = |refusal: &str| -> ployz_core::DeployPreview {
            serde_json::from_value(serde_json::json!({
                "namespace": "shop-production", "operations": [], "would_remove": [],
                "preserved_volumes": [], "prune_refusal": refusal,
                "warnings": [{
                    "type": "observation_omitted", "kind": "container", "machine_id": "d".repeat(32),
                    "gap": {"machine_name": "fsn-2", "reason": "down"}
                }, {
                    "type": "observation_failed", "kind": "container", "machine_id": "e".repeat(32),
                    "machine_name": "machine-3",
                    "message": "it didn't answer before the deploy was planned"
                }, {
                    "type": "observation_failed", "kind": "volume", "machine_id": "e".repeat(32),
                    "machine_name": "machine-3", "message": "it didn't answer"
                }]
            }))
            .unwrap()
        };
        view.preview = Some(refused("incomplete_snapshot"));
        assert_eq!(result(&view).get("prune_skipped"), None);
        view.deployment.prune = true;
        let pruned = result(&view);
        assert_eq!(pruned.get("prune_skipped"), Some(&serde_json::json!(true)));
        assert_eq!(pruned.get("unanswered"), Some(&serde_json::json!(["edge"])));
        assert_eq!(
            pruned.get("unobserved"),
            Some(&serde_json::json!(["fsn-2", "machine-3"]))
        );
        view.preview = Some(refused("unadmitted"));
        assert_eq!(
            result(&view).get("prune_skipped"),
            Some(&serde_json::json!(true))
        );
        view.deployment.services = vec![ServiceName::parse("api").unwrap()];
        assert_eq!(result(&view).get("prune_skipped"), None);
    }
}
