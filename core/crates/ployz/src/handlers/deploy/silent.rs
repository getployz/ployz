use std::collections::BTreeMap;

use clap::ArgMatches;
use ployz_core::authority::{
    ApprovedChange, Mounts, PayloadDigest, ServiceVersion, SignerKey, Start, Timestamp,
    deploy::content_addressed,
};
use ployz_core::config::{EnvironmentNodeType, ReviewLifecycleKind};
use ployz_core::{
    EnvValue, Hint, Namespace, PARENT_VERSIONS_CAPABILITY, Region, RequestedServiceSpec,
    RpcErrorCode, SCOPED_KEYS_CAPABILITY, SealingPublicKey, ServiceName,
};
use ployz_store::{
    EnvironmentRef, EnvironmentSummary, NodeChange, Parent, ParentQuery, PlanView, PostedVersion,
    SettingPath, TagPin,
};
use serde_json::{Value, json};

use super::super::store::Store;
use super::super::{Error, route};
use super::approve::{Behind, DeviceApproval};
use crate::cli::Rerun;
use crate::device::DeviceSigning;
use crate::image::pin_public;

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::handlers) struct Typed {
    pub(in crate::handlers) image: Option<String>,
    pub(in crate::handlers) variables: BTreeMap<String, String>,
    pub(in crate::handlers) start: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::handlers) struct ServiceEdit {
    /// As typed: the name Setting paths address it by.
    pub(in crate::handlers) service: ServiceName,
    /// The name its spec runs under, which a rename leaves as it was.
    pub(in crate::handlers) runtime: ServiceName,
    pub(in crate::handlers) image: Option<ImageEdit>,
    pub(in crate::handlers) variables: BTreeMap<String, String>,
    pub(in crate::handlers) start: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::handlers) struct ImageEdit {
    /// As typed, which the Saved State keeps.
    pub(in crate::handlers) image: String,
    pub(in crate::handlers) pinned: String,
}

pub(in crate::handlers) fn typed(
    matches: &ArgMatches,
) -> Result<BTreeMap<ServiceName, Typed>, Error> {
    let mut typed: BTreeMap<ServiceName, Typed> = BTreeMap::new();
    let given = |flag: &str| {
        matches
            .try_get_many::<String>(flag)
            .ok()
            .flatten()
            .into_iter()
            .flatten()
    };
    for edit in given("image") {
        let Some((service, image)) = edit.split_once('=').filter(|(_, image)| !image.is_empty())
        else {
            return Err(Error::usage(
                "--image takes SERVICE=IMAGE, for example --image web=ghcr.io/acme/web:1.4",
            ));
        };
        let service = ServiceName::parse(service)?;
        let held = typed.entry(service.clone()).or_default();
        if held.image.is_some() {
            return Err(Error::usage(format!("--image names {service} twice")));
        }
        held.image = Some(image.to_owned());
    }
    for edit in given("var") {
        let Some((service, name, value)) = edit
            .split_once('=')
            .and_then(|(path, value)| {
                path.split_once('.')
                    .map(|(service, name)| (service, name, value))
            })
            .filter(|(_, name, _)| variable_name(name))
        else {
            return Err(Error::usage(
                "--var takes SERVICE.NAME=VALUE, for example --var web.APP_VERSION=1.4.2",
            ));
        };
        let service = ServiceName::parse(service)?;
        let held = typed.entry(service.clone()).or_default();
        if held
            .variables
            .keys()
            .any(|held| held.eq_ignore_ascii_case(name))
        {
            return Err(Error::usage(format!("--var names {service}.{name} twice")));
        }
        held.variables.insert(name.to_owned(), value.to_owned());
    }
    for edit in given("start-command") {
        let Some((service, command)) = edit
            .split_once('=')
            .filter(|(_, command)| !command.trim().is_empty())
        else {
            return Err(Error::usage(
                "--start-command takes SERVICE=COMMAND, for example --start-command \
                 web='npm run start'",
            ));
        };
        let service = ServiceName::parse(service)?;
        let held = typed.entry(service.clone()).or_default();
        if held.start.is_some() {
            return Err(Error::usage(format!(
                "--start-command names {service} twice"
            )));
        }
        held.start = Some(command.to_owned());
    }
    Ok(typed)
}

fn variable_name(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `typed`, each image pinned by its registry, all at once, with the name each Service
/// runs under in `runtime`. An image written by digest needs no lookup.
///
/// # Errors
/// Returns why an image can't be pinned, naming the `--image` that asked for it.
pub(in crate::handlers) fn pinned(
    typed: BTreeMap<ServiceName, Typed>,
    runtime: &BTreeMap<ServiceName, ServiceName>,
) -> Result<Vec<ServiceEdit>, Error> {
    let lookups = typed.values().map(|typed| async move {
        match typed.image.as_deref() {
            None => Ok(None),
            Some(image) if content_addressed(image) => Ok(Some(image.to_owned())),
            Some(image) => pin_public(image)
                .await
                .map(|pin| Some(pin.as_str().to_owned())),
        }
    });
    let found = super::super::runtime()?.block_on(futures_util::future::join_all(lookups));
    typed
        .into_iter()
        .zip(found)
        .map(|((service, typed), found)| match found {
            Ok(pinned) => Ok(ServiceEdit {
                runtime: runtime.get(&service).unwrap_or(&service).clone(),
                image: typed
                    .image
                    .zip(pinned)
                    .map(|(image, pinned)| ImageEdit { image, pinned }),
                variables: typed.variables,
                start: typed.start,
                service,
            }),
            Err(error) => Err(Error::detailed_caused(
                RpcErrorCode::Unavailable,
                format!("Couldn't pin the image --image gives {service}."),
                json!({ "service": service, "image": typed.image }),
                Some(error),
            )),
        })
        .collect()
}

/// The agent login's key when this process acts as the agent, else the key `PLOYZ_KEY`
/// holds, or `None` when it is unset.
///
/// # Errors
/// Returns why `PLOYZ_KEY` holds no key, and the agent login's error. A key is never
/// echoed.
pub(in crate::handlers) fn key(matches: &ArgMatches) -> Result<Option<Key>, Error> {
    if crate::agent_login::acting()
        && let Some(login) =
            crate::agent_login::AgentLogin::load(&super::super::config_path(matches)?)?
    {
        return login.signing().map(|signing| Some(Key::Agent(signing)));
    }
    if crate::agent_login::named() {
        return Ok(None);
    }
    match crate::ci_key::from_env() {
        None | Some(crate::ci_key::EnvKey::Sandbox(_)) => Ok(None),
        Some(crate::ci_key::EnvKey::Key(seed)) => {
            Ok(Some(Key::Ci(DeviceSigning::from_seed(&seed))))
        }
        Some(crate::ci_key::EnvKey::Legacy) => {
            Err(crate::cloud::login::LoginError::LegacyToken.into())
        }
        Some(crate::ci_key::EnvKey::Malformed) => {
            Err(crate::cloud::login::LoginError::TokenMalformed.into())
        }
    }
}

pub(in crate::handlers) enum Key {
    Agent(DeviceSigning),
    Ci(DeviceSigning),
}

impl Key {
    fn signing(&self) -> &DeviceSigning {
        match self {
            Self::Agent(signing) | Self::Ci(signing) => signing,
        }
    }

    pub(super) fn refuse(
        &self,
        refused: Refused,
        matches: &ArgMatches,
        again: Rerun,
        environment: Option<&EnvironmentSummary>,
    ) -> Error {
        match self {
            Self::Agent(_)
                if refused.code(imaged(matches)) == RpcErrorCode::ConfirmationRequired =>
            {
                Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    "An agent key can't sign this, so it waits for a person.",
                )
            }
            Self::Agent(_) | Self::Ci(_) => refused.error(matches, again, environment),
        }
    }
}

/// Refuse `--forget-older` before a CI or agent key reads anything: only a person forgets.
///
/// # Errors
/// Returns `confirmation_required` when `--forget-older` was given.
pub(in crate::handlers) fn refuse_forget(matches: &ArgMatches) -> Result<(), Error> {
    if !super::approve::flag(matches, "forget-older") {
        return Ok(());
    }
    Err(Error::coded(
        RpcErrorCode::ConfirmationRequired,
        "CI and agent keys can't use --forget-older. Run it on a Device. Nothing signed or \
         deployed.",
    ))
}

pub(in crate::handlers) fn refuse_over_cluster(matches: &ArgMatches) -> Result<(), Error> {
    if !route::names_cluster(matches) || crate::agent_login::acting() || key(matches)?.is_none() {
        return Ok(());
    }
    let store = crate::cloud::login::CredentialStore::beside(&super::super::config_path(matches)?);
    let named = crate::cloud::account::named_cloud(
        &store,
        true,
        crate::cloud::origin::CloudOrigin::named_by_env(),
    )?;
    match named {
        Some(_) => Ok(()),
        None => Err(Error::coded(
            RpcErrorCode::InvalidArgument,
            "A CI key deploys only through Ployz Cloud, and none is set for --connect or \
             --context. Set PLOYZ_CLOUD_URL, or run it again without them. Nothing signed or \
             deployed.",
        )),
    }
}

/// Check every Server can admit a CI or agent key's edit, as Cloud's list of them says.
/// Cloud can only make this refuse: a Server it says can, and can't, refuses the edit
/// itself. One Cloud saw without capabilities is named and signed past, as
/// [`admit`](super::approve::admit) says.
///
/// # Errors
/// Refuses naming the Servers that lack a capability; returns Cloud's error when it can't
/// list them.
pub(in crate::handlers) fn servers_ready(matches: &ArgMatches) -> Result<(), Error> {
    let runtime = super::super::runtime()?;
    let Some(credential) = route::cloud_runs(&runtime, matches)? else {
        return Err(Error::coded(
            RpcErrorCode::InvalidArgument,
            match route::names_cluster(matches) {
                true => {
                    "A CI or agent key signs only through Ployz Cloud, not over --connect or \
                     --context. Run it again without them. Nothing signed or deployed."
                }
                false => {
                    "A CI or agent key deploys only through Ployz Cloud, and this computer \
                     reaches none. Nothing signed or deployed."
                }
            },
        ));
    };
    let answer = super::super::cloud_read::servers(&credential)?;
    let mut behind = Behind::default();
    for server in &answer.servers {
        let name = server.name.to_string();
        match &server.capabilities {
            None => behind.unverified.push(name),
            Some(held)
                if !held.contains(SCOPED_KEYS_CAPABILITY)
                    || !held.contains(PARENT_VERSIONS_CAPABILITY) =>
            {
                behind.outdated.push(name);
            }
            Some(_) => {}
        }
    }
    super::approve::admit(matches, &behind, PARENT_VERSIONS_CAPABILITY)
}

/// # Errors
/// Refuses before signing anything, as [`pending`] and [`children`] say, and returns the
/// Store's error when it can't read the parents.
pub(in crate::handlers) fn sign(
    matches: &ArgMatches,
    store: &Store,
    (environment, plan): (&EnvironmentRef, PlanView),
    edits: &[ServiceEdit],
    key: &Key,
) -> Result<DeviceApproval, Error> {
    let refuse =
        |refused: Refused| key.refuse(refused, matches, store.again(), Some(&plan.environment));
    pending(&plan.changes, edits).map_err(refuse)?;
    moves(&plan.regions).map_err(refuse)?;
    let named = plan.target.map(|target| {
        target
            .into_iter()
            .filter(|spec| edits.iter().any(|edit| edit.runtime == spec.name))
            .collect()
    });
    let target = super::approve::signable(named)?;
    let parents = match edits.is_empty() {
        true => BTreeMap::new(),
        false => {
            store
                .read(&ParentQuery {
                    environment: environment.clone(),
                    services: edits.iter().map(|edit| edit.runtime.clone()).collect(),
                })?
                .services
        }
    };
    let children = children((&plan.namespace, &target), &parents, edits).map_err(refuse)?;
    let shown: Vec<RequestedServiceSpec> =
        children.iter().map(|child| child.planned.clone()).collect();
    let pins: BTreeMap<ServiceName, String> = children
        .iter()
        .filter_map(|child| Some((child.service.clone(), child.pin.as_ref()?.image.clone())))
        .collect();
    let now = Timestamp::now();
    let mounts = Mounts {
        namespace: &plan.namespace,
        volumes: &plan.volumes,
        minted: &BTreeMap::new(),
        now,
        against: None,
    };
    let approved = ApprovedChange::of(&shown, &plan.namespace, (&pins, &BTreeMap::new()), &mounts)
        .map_err(Error::command)?;
    super::approve::show(&approved, super::approve::flag(matches, "show-signed"));
    let versions = posted(children, key.signing(), now)?;
    // Only a person signs a rule: it stands for every future push.
    Ok(DeviceApproval {
        versions,
        version: plan.version,
        approved,
        rule: None,
        selected: Vec::new(),
        replaced: Vec::new(),
    })
}

/// `children` signed by `signing` at `now`, each naming its parent, with the pin it runs.
///
/// # Errors
/// Returns a command error when a body has no canonical form.
fn posted(
    children: Vec<Child>,
    signing: &DeviceSigning,
    now: Timestamp,
) -> Result<Vec<PostedVersion>, Error> {
    let signer = SignerKey::Device(signing.device_key());
    children
        .into_iter()
        .map(|child| {
            let statement = signing.sign(&ServiceVersion {
                cluster: child.cluster,
                namespace: child.namespace,
                service: child.service,
                digest: child.digest,
                signed_at: now,
                signer,
                proposal: None,
                forget_older: false,
                parent: Some(child.parent),
                from: Some(child.from),
            })?;
            Ok(PostedVersion {
                statement,
                pin: child.pin,
                births: BTreeMap::new(),
                source: None,
            })
        })
        .collect()
}

/// One Service's edit of the last version a person approved, ready to sign.
#[derive(Debug, PartialEq)]
pub(super) struct Child {
    pub(super) service: ServiceName,
    /// The parent's, so the edit names the Cluster and Namespace a person approved.
    pub(super) cluster: SealingPublicKey,
    pub(super) namespace: Namespace,
    pub(super) digest: PayloadDigest,
    pub(super) parent: PayloadDigest,
    pub(super) from: Start,
    /// Cloud's plan of it, its image as the Saved State writes it.
    pub(super) planned: RequestedServiceSpec,
    pub(super) pin: Option<TagPin>,
}

/// Why a silent deploy signs nothing. Each names the Service as `--image` addresses it.
#[derive(Debug, PartialEq)]
pub(super) enum Refused {
    /// `--image` names a Service the deploy doesn't ship.
    NotShipped(ServiceName),
    /// The deploy ships a staged image for a Service `--image` doesn't name.
    Unnamed {
        service: ServiceName,
        image: String,
    },
    Pending {
        node: String,
        field: Option<String>,
    },
    /// No Deployment ran a version of it a person approved; `deployed` when it runs one
    /// nobody signed.
    NoParent {
        service: ServiceName,
        deployed: bool,
    },
    /// The spec Cloud keeps for its parent doesn't come to the digest the parent signed.
    Forged(ServiceName),
    /// Cloud's plan changes its Volumes or mounts.
    Mounts(ServiceName),
    /// It runs its image by a tag, which only `--image` pins again.
    Unpinned {
        service: ServiceName,
        image: String,
    },
    /// Cloud's plan runs another image than the one `--image` gave it.
    Replaced {
        service: ServiceName,
        planned: String,
    },
    /// Cloud's plan of it differs from the parent with the edit at `field`.
    Differs {
        service: ServiceName,
        field: String,
    },
}

pub(super) fn pending(changes: &[NodeChange], edits: &[ServiceEdit]) -> Result<(), Refused> {
    for change in changes {
        let service = (change.node.node_type == EnvironmentNodeType::Service)
            .then(|| ServiceName::parse(&change.name).ok())
            .flatten();
        let edit = service
            .as_ref()
            .and_then(|service| edits.iter().find(|edit| edit.service == *service));
        let source = format!("{}.source", change.name);
        let node = match change.node.node_type {
            EnvironmentNodeType::Service => change.name.clone(),
            EnvironmentNodeType::Volume => format!("volumes.{}", change.name),
            EnvironmentNodeType::Config => format!("configs.{}", change.name),
        };
        let pending = |field: Option<&str>| Refused::Pending {
            node: node.clone(),
            field: field.map(str::to_owned),
        };
        if change.lifecycle != ReviewLifecycleKind::Update || change.settings.is_empty() {
            return Err(pending(None));
        }
        let swaps_image =
            |path: &str, before: &Value, after: &Value| path == source && image_only(before, after);
        if let Some(other) = change.settings.iter().find(|setting| {
            !swaps_image(&setting.path, &setting.before, &setting.after)
                && !edit.is_some_and(|edit| edit.stages_setting(&change.name, &setting.path))
        }) {
            return Err(pending(Some(&other.path)));
        }
        let unnamed = change.settings.iter().find(|setting| {
            swaps_image(&setting.path, &setting.before, &setting.after)
                && edit.is_none_or(|edit| edit.image.is_none())
        });
        if let Some(staged) = unnamed {
            return Err(match service {
                Some(service) => Refused::Unnamed {
                    service,
                    image: staged
                        .after
                        .get("image")
                        .and_then(Value::as_str)
                        .unwrap_or("<IMAGE>")
                        .to_owned(),
                },
                None => pending(Some(&staged.path)),
            });
        }
    }
    Ok(())
}

impl ServiceEdit {
    fn stages_setting(&self, name: &str, path: &str) -> bool {
        let Some(field) = path
            .strip_prefix(name)
            .and_then(|path| path.strip_prefix('.'))
        else {
            return false;
        };
        match field.strip_prefix("env.") {
            Some(variable) => self
                .variables
                .keys()
                .any(|typed| typed.eq_ignore_ascii_case(variable)),
            None => field == "startCommand" && self.start.is_some(),
        }
    }
}

/// Whether a `SERVICE.source` change, as the Store reports it, only swaps the image: both
/// sides an image source, alike in all else, such as registry credentials.
fn image_only(before: &Value, after: &Value) -> bool {
    let rest = |source: &Value| {
        let mut source = source.as_object()?.clone();
        (source.remove("type")? == "image").then_some(())?;
        source.remove("image")?;
        Some(source)
    };
    matches!((rest(before), rest(after)), (Some(before), Some(after)) if before == after)
}

/// Refuse a deploy that moves any Service to a staged region, as `regions` lists the
/// Services it moves. A move is a staged change no silent signer reviewed, so it waits
/// for a person, like any other.
pub(super) fn moves(regions: &BTreeMap<ServiceName, Option<Region>>) -> Result<(), Refused> {
    match regions.keys().next() {
        Some(service) => Err(Refused::Pending {
            node: service.to_string(),
            field: Some("@environment.region".to_owned()),
        }),
        None => Ok(()),
    }
}

pub(super) fn children(
    (namespace, target): (&Namespace, &[RequestedServiceSpec]),
    parents: &BTreeMap<ServiceName, Parent>,
    edits: &[ServiceEdit],
) -> Result<Vec<Child>, Refused> {
    edits
        .iter()
        .map(|edit| {
            let named = || edit.service.clone();
            let Some(planned) = target.iter().find(|spec| spec.name == edit.runtime) else {
                return Err(Refused::NotShipped(named()));
            };
            let (statement, approved) = match parents.get(&edit.runtime) {
                Some(Parent::Signed {
                    statement, spec, ..
                }) => (statement, spec),
                Some(Parent::Missing { deployed }) => {
                    return Err(Refused::NoParent {
                        service: named(),
                        deployed: *deployed,
                    });
                }
                None => {
                    return Err(Refused::NoParent {
                        service: named(),
                        deployed: false,
                    });
                }
            };
            let Ok(parent) = statement.open() else {
                return Err(Refused::Forged(named()));
            };
            if parent.service != edit.runtime
                || PayloadDigest::of(approved, &parent.namespace).ok() != Some(parent.digest)
            {
                return Err(Refused::Forged(named()));
            }
            let differs = |field: &str| Refused::Differs {
                service: named(),
                field: field.to_owned(),
            };
            let mut child = (**approved).clone();
            let pin = match &edit.image {
                Some(image) => {
                    if planned.container.image != image.image {
                        return Err(Refused::Replaced {
                            service: named(),
                            planned: planned.container.image.clone(),
                        });
                    }
                    child.container.image.clone_from(&image.pinned);
                    (!content_addressed(&image.image)).then(|| TagPin {
                        tag: image.image.clone(),
                        image: image.pinned.clone(),
                    })
                }
                None if planned.container.image == approved.container.image => None,
                None => {
                    return Err(Refused::Unpinned {
                        service: named(),
                        image: planned.container.image.clone(),
                    });
                }
            };
            for (name, value) in &edit.variables {
                let held = child
                    .container
                    .environment
                    .keys()
                    .find(|held| held.eq_ignore_ascii_case(name))
                    .cloned()
                    .unwrap_or_else(|| name.clone());
                child
                    .container
                    .environment
                    .insert(held, EnvValue::Text(value.clone()));
            }
            if let Some(line) = &edit.start {
                let runs = (
                    planned.container.entrypoint.clone(),
                    planned.container.command.clone(),
                );
                if Some(&runs) != start_form(line, approved).as_ref() {
                    return Err(differs("container.command"));
                }
                (child.container.entrypoint, child.container.command) = runs;
            }
            let mut runs = planned.clone();
            runs.container.image.clone_from(&child.container.image);
            if child.mount_graph != runs.mount_graph {
                return Err(Refused::Mounts(named()));
            }
            if parent.namespace != *namespace {
                return Err(differs("namespace"));
            }
            let digest = PayloadDigest::of(&child, &parent.namespace)
                .map_err(|_| Refused::Forged(named()))?;
            if PayloadDigest::of(&runs, namespace).ok() != Some(digest) {
                let (child, runs) = (json(&child), json(&runs));
                return Err(differs(
                    &first_difference(&child, &runs).unwrap_or_else(|| "spec".to_owned()),
                ));
            }
            Ok(Child {
                service: edit.runtime.clone(),
                cluster: parent.cluster,
                namespace: parent.namespace,
                digest,
                parent: parent.digest,
                from: Start::of(approved),
                planned: planned.clone(),
                pin,
            })
        })
        .collect()
}

fn start_form(line: &str, parent: &RequestedServiceSpec) -> Option<(Vec<String>, Vec<String>)> {
    let words = serde_json::from_str::<Vec<String>>(line)
        .ok()
        .or_else(|| ployz_core::config::split_start_command(line).ok())?;
    Some(match parent.container.entrypoint.is_empty() {
        true => (Vec::new(), words),
        false => (words, Vec::new()),
    })
}

fn json(spec: &RequestedServiceSpec) -> Value {
    serde_json::to_value(spec).unwrap_or(Value::Null)
}

/// The dotted path of the first place `left` and `right` differ, keys in order.
fn first_difference(left: &Value, right: &Value) -> Option<String> {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => {
            let mut keys: Vec<&String> = left.keys().chain(right.keys()).collect();
            keys.sort_unstable();
            keys.dedup();
            keys.into_iter().find_map(|key| {
                let (left, right) = (
                    left.get(key).unwrap_or(&Value::Null),
                    right.get(key).unwrap_or(&Value::Null),
                );
                first_difference(left, right).map(|below| match below.is_empty() {
                    true => key.clone(),
                    false => format!("{key}.{below}"),
                })
            })
        }
        _ if left == right => None,
        _ => Some(String::new()),
    }
}

fn imaged(matches: &ArgMatches) -> bool {
    typed(matches).is_ok_and(|typed| !typed.is_empty())
}

impl Refused {
    fn code(&self, imaged: bool) -> RpcErrorCode {
        match self {
            Self::NotShipped(_) => RpcErrorCode::InvalidArgument,
            Self::Unnamed { .. } | Self::Pending { .. } if imaged => RpcErrorCode::Conflict,
            Self::Forged(_) | Self::Replaced { .. } => RpcErrorCode::Conflict,
            Self::Unnamed { .. }
            | Self::Unpinned { .. }
            | Self::Pending { .. }
            | Self::NoParent { .. }
            | Self::Mounts(_)
            | Self::Differs { .. } => RpcErrorCode::ConfirmationRequired,
        }
    }

    /// The refusal, with `again`, this deploy's command line, to name what it lacks, in
    /// `environment`, the one it deploys.
    pub(super) fn error(
        self,
        matches: &ArgMatches,
        again: Rerun,
        environment: Option<&EnvironmentSummary>,
    ) -> Error {
        let imaged = imaged(matches);
        let code = self.code(imaged);
        let discard = |path: &str| match environment {
            Some(environment) => super::super::store::next_in(
                &environment.project,
                &environment.name,
                &["discard", path],
            ),
            None => super::super::store::next(matches, &["discard", path]),
        };
        let on_device = |service: &ServiceName| {
            Hint::Next(super::super::store::next(
                matches,
                &["deploy", service.as_str()],
            ))
        };
        match self {
            Self::NotShipped(service) => Error::detailed(
                code,
                format!(
                    "--image names {service}, which this deploy doesn't ship. Name it in the \
                     deploy too. Nothing signed or deployed."
                ),
                json!({ "service": service }),
            ),
            Self::Unnamed { service, image } => {
                let error = Error::detailed(
                    code,
                    format!(
                        "{service}'s saved image isn't in its last approved version. Name it with \
                         --image. Nothing signed or deployed."
                    ),
                    json!({ "service": service, "image": image }),
                )
                .hint(again.add("image", &format!("{service}={image}")));
                match imaged {
                    true => error.hint(Hint::Next(discard(&format!("{service}.image")))),
                    false => error,
                }
            }
            Self::Unpinned { service, image } => Error::detailed(
                code,
                format!(
                    "{service} runs {image} by tag, so name its image with --image too. Nothing \
                     signed or deployed."
                ),
                json!({ "service": service, "image": image }),
            )
            .hint(again.add("image", &format!("{service}={image}"))),
            Self::Pending { node, field } => {
                let at = field
                    .as_deref()
                    .map(|field| format!(" at {field}"))
                    .unwrap_or_default();
                let setting = field
                    .as_deref()
                    .filter(|field| SettingPath::parse(field).is_ok());
                let path = setting.unwrap_or(&node);
                let discarded = match setting {
                    Some(_) => "discard it".to_owned(),
                    None => format!("discard every staged change to {node}"),
                };
                Error::detailed(
                    code,
                    format!(
                        "{node} has a staged change{at}. CI and agent keys ship only what \
                         --image, --var and --start-command name, so deploy it from a Device or \
                         {discarded} first. Nothing signed or deployed."
                    ),
                    json!({ "node": node, "field": field }),
                )
                .hint(Hint::Next(discard(path)))
            }
            Self::NoParent {
                service,
                deployed: false,
            } => Error::detailed(
                code,
                format!(
                    "{service} has no version a person approved yet. Deploy it once on a \
                     Device. Nothing signed or deployed."
                ),
                json!({ "service": service }),
            )
            .hint(on_device(&service)),
            Self::NoParent {
                service,
                deployed: true,
            } => Error::detailed(
                code,
                format!(
                    "{service} runs a version no person approved, such as one built from \
                     source. Switch it to an image and deploy it once on a Device. Nothing \
                     signed or deployed."
                ),
                json!({ "service": service }),
            )
            .hint(Hint::Next(super::super::store::next(
                matches,
                &["set", &format!("{service}.image=IMAGE")],
            ))),
            Self::Forged(service) => Error::detailed(
                code,
                format!(
                    "Ployz Cloud's copy of {service}'s last approved version doesn't match its \
                     signature. Nothing signed or deployed."
                ),
                json!({ "service": service }),
            ),
            Self::Mounts(service) => Error::detailed(
                code,
                format!(
                    "This deploy changes {service}'s volumes or mounts. Deploy it on a \
                     Device. Nothing signed or deployed."
                ),
                json!({ "service": service }),
            )
            .hint(on_device(&service)),
            Self::Replaced { service, planned } => Error::detailed(
                code,
                format!(
                    "Ployz Cloud's plan runs {service} from {planned}, not the image --image \
                     gave it. Nothing signed or deployed."
                ),
                json!({ "service": service, "image": planned }),
            ),
            Self::Differs { service, field } => {
                let flag = match field.strip_prefix("container.environment.") {
                    Some(name) => Some(again.add("var", &format!("{service}.{name}=VALUE"))),
                    None if field == "container.command" => {
                        Some(again.add("start-command", &format!("{service}=COMMAND")))
                    }
                    None => None,
                };
                let error = Error::detailed(
                    code,
                    format!(
                        "{service} changes more than what --image, --var and --start-command \
                         typed, at {field}. Name it with them too, or deploy it on a Device. \
                         Nothing signed or deployed."
                    ),
                    json!({ "service": service, "field": field }),
                )
                .hint(on_device(&service));
                match flag {
                    Some(flag) => error.hint(flag),
                    None => error,
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "silent_tests.rs"]
mod tests;
