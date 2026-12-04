//! A Device's approval of one Deploy: when a Server of the Cluster enforces Device
//! approval, `ployz deploy` lowers the plan as Cloud's runner will, signs a version of
//! each Service with the digest of its spec, and admits the Deploy with them. Each
//! Server then creates only the specs a trusted Device signed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use clap::ArgMatches;
use ployz_core::authority::{
    Against, Approved, ApprovedChange, AutoDeployRule, Before, Births, Held, Mounts, RuleId,
    RuleSummary, RuleTerms, ServiceVersion, SignerKey, Timestamp, Unknown, birth,
    deploy::{ChangeError, content_addressed},
    rule::Builder,
    rule_draft::{RuleSourceView, renewed_platform},
    version_draft::source_rule,
};
use ployz_core::{
    Claim, ContainerObservation, EnvironmentValues, Hint, InspectRequest, MachineId,
    MachineObservation, MachineTarget, Namespace, RequestedServiceSpec, RpcErrorCode,
    SIGNED_VERSION_CAPABILITY, SealingPublicKey, ServiceName, cluster_sealing_key, op,
};
use ployz_store::{
    EnvironmentRef, EnvironmentSummary, NodeChange, Parent, ParentQuery, PlanQuery, PostedVersion,
    RuleChange, RulePrior, RuleQuery, SavedRule, TagPin,
};
use serde::Serialize;
use serde_json::json;

use super::super::key::members::Member;
use super::super::permissions::{Decision, Effect, deploy_decision};
use super::super::store::{Backend, Store};
use super::super::{Error, route};
use super::silent::{self, ImageEdit};
use crate::cli::Rerun;
use crate::cluster::Call;
use crate::connect::Client;
use crate::device::DeviceSigning;
use crate::image::{PinError, pin_public};
use crate::ui::Unasked;

/// A signed version of each Service with the image it pinned, the plan version it
/// approves, and what it approved.
pub(in crate::handlers) struct DeviceApproval {
    pub(in crate::handlers) versions: Vec<PostedVersion>,
    pub(in crate::handlers) version: String,
    pub(in crate::handlers) approved: Vec<ApprovedChange>,
    /// The automatic deploy rule this Device signed with the versions, for what the Deploy
    /// saves.
    pub(in crate::handlers) rule: Option<SavedRule>,
}

/// The Cluster as this Device sees it: the Sealing key every Server holds and the
/// Servers, when any of them enforces Device approval.
#[derive(Debug, PartialEq)]
pub(in crate::handlers) struct Enforcing {
    pub(in crate::handlers) cluster: SealingPublicKey,
    /// Every Server, which an automatic deploy rule's approval names.
    pub(in crate::handlers) machines: Vec<ployz_core::MachineId>,
    /// The name each Server reports, which a person reads its signed lines by.
    pub(in crate::handlers) names: BTreeMap<ployz_core::MachineId, String>,
    /// Each Server that can't be shown to check a signed version.
    pub(in crate::handlers) behind: Behind,
}

/// Servers that can't be shown to check what this Device signs, by name.
#[derive(Debug, Default, PartialEq)]
pub(in crate::handlers) struct Behind {
    /// Each runs a ployz too old to check a signed version, by its own row, so it would
    /// refuse every copy this Device signs. Signing refuses.
    pub(in crate::handlers) outdated: Vec<String>,
    /// Each was seen with no capabilities, as through a relay or still joining, and didn't
    /// answer when asked itself, or couldn't be asked. Signing names them and goes on: each
    /// checks a signature itself, so one that can't refuses only its own copies.
    pub(in crate::handlers) unverified: Vec<String>,
}

/// How long `ployz deploy` waits to learn whether a Server enforces Device approval.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Sign the versions a Deploy ships, when this CLI holds a key. None otherwise: Cloud holds
/// the Deploy for a person to approve, and a Server refuses what nobody approved. The
/// Servers are asked while the Store plans.
///
/// A CI or agent key always signs, with no person to ask, only an edit of
/// the last version a person approved, as [`silent::sign`] says. Otherwise this computer's
/// Device key signs Cloud's plan once the person says yes to the lines it shows, or with
/// `--yes`, which is their yes given up front. A run nobody can be asked in signs as
/// Cloud's rules decide, as [`headless`] says.
///
/// # Errors
/// Refuses before admission when the person declines the lines it shows, or no terminal
/// can ask, when a Service it ships builds from source and no automatic deploy rule
/// builds it, when a tag image can't be pinned
/// (its registry wants credentials, can't be reached, or has no such tag), when no Server
/// answers or reports the Cluster's key, when a Server's row says it can't check what this
/// CLI signs, and
/// when the Store can't lower the plan; returns the plan's or the key's error.
///
/// [`silent::sign`]: super::silent::sign
pub(in crate::handlers) fn sign(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
    edits: &[ImageEdit],
) -> Result<Option<DeviceApproval>, Error> {
    let plan_query = PlanQuery {
        environment: environment.clone(),
        services: services.to_vec(),
        target: true,
        deployment: None,
    };
    if let Some(key) = silent::key(matches)? {
        if !crate::agent_login::acting() && store.heard_as_agent()? {
            return Ok(None);
        }
        silent::refuse_forget(matches)?;
        let widens = store
            .read(&RuleQuery {
                environment: environment.clone(),
                staged: true,
            })?
            .signs()
            .is_some_and(RuleChange::widens);
        if widens {
            return Err(Error::detailed(
                RpcErrorCode::ConfirmationRequired,
                keyed_rule().reason,
                json!({ "decision": "ask" }),
            ));
        }
        silent::servers_ready(matches)?;
        let plan = store.read(&plan_query)?;
        return silent::sign(matches, store, (environment, plan), edits, &key).map(Some);
    }
    let key = crate::device::key::path(&super::super::config_path(matches)?);
    let Ok(Some(signing)) = DeviceSigning::load(&key) else {
        return Ok(None);
    };
    let (decide, decided) = std::sync::mpsc::channel();
    let evidence = {
        let matches = matches.clone();
        std::thread::spawn(move || evidence(&matches, &decided))
    };
    let (probe, plan) = std::thread::scope(|scope| {
        let probe = scope.spawn(|| probe(matches));
        let plan = store.read(&plan_query);
        (probe.join().unwrap_or(Probe::Unknown), plan)
    });
    let enforcing = match probe {
        Probe::Unknown => {
            return Err(Error::coded(
                RpcErrorCode::Unavailable,
                "Couldn't reach your servers, so this device can't sign the deploy. \
                 Nothing deployed.",
            )
            .hint(Hint::Inspect(super::super::rerun(matches, &["status"]))));
        }
        Probe::NoClusterKey => {
            return Err(Error::coded(
                RpcErrorCode::Unavailable,
                "None of your servers reported the cluster's key, so this device can't sign \
                 the deploy. Run ployz status, then deploy again.",
            ));
        }
        Probe::Signing(enforcing) => enforcing,
    };
    admit(matches, &enforcing.behind, SIGNED_VERSION_CAPABILITY)?;
    let plan = plan?;
    let now = Timestamp::now();
    let seed = birth::seed();
    let signer = SignerKey::Device(signing.device_key());
    let ruled = source(
        matches,
        store,
        (environment, &plan.version),
        &enforcing,
        (signer, &seed, now),
    );
    let mut target = signable(ruled.building(plan.target)?)?;
    let pins = pin_tags(matches, &target)?;
    let namespace = plan.namespace;
    let minted = birth::mint(&mut target, (&namespace, &plan.volumes), now, |name| {
        birth::nonce(&seed, name)
    })
    .map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            "Can't sign this deploy",
            error,
        )
    })?;
    let mounts = target.iter().any(named_mounts);
    let _ = decide.send(mounts);
    let evidence = (evidence.join().ok().flatten())
        .filter(|evidence| evidence.entry.cluster == Some(enforcing.cluster));
    if evidence.is_none() && mounts {
        crate::ui::warn(
            "Couldn't read your servers' keys and containers over a route that answers for \
             itself, so every volume shows in full and data from before births is refused. \
             Retry with --connect ssh://<server> or a direct context.",
        );
    }
    let before = bases(
        store,
        environment,
        (&target, &namespace),
        &evidence,
        enforcing.cluster,
    );
    let held = evidence.as_ref().and_then(|evidence| {
        let listing = evidence.listing.as_ref()?;
        let unanswered = unanswered(&enforcing, evidence, listing);
        Some(Held::of(&namespace, &listing.containers, unanswered))
    });
    let mounts = Mounts {
        namespace: &namespace,
        volumes: &plan.volumes,
        minted: &minted,
        now,
        against: Some(Against {
            before: &before,
            held: held.as_ref(),
        }),
    };
    let approved =
        ApprovedChange::of(&target, &namespace, &pins, &mounts).map_err(|error| match error {
            ChangeError::Digest(error) => Error::command(error),
            ChangeError::Mounts(error) => Error::caused(
                RpcErrorCode::InvalidArgument,
                "Can't sign this deploy",
                error,
            ),
        })?;
    show(&approved, flag(matches, "show-signed"));
    let forget_older = flag(matches, "forget-older");
    if forget_older {
        crate::ui::note(forgetting(&approved));
    }
    let source = ruled.drafted;
    if approved.is_empty() && source.is_none() {
        return Ok(Some(DeviceApproval {
            versions: Vec::new(),
            version: plan.version,
            approved,
            rule: None,
        }));
    }
    if let Some(drafted) = &source {
        super::super::github_rule::show(plan.environment.name.as_str(), &drafted.summary);
    }
    let rule = source
        .as_ref()
        .map(|drafted| (&drafted.summary, drafted.change));
    let signed_at = match unasked(matches, forget_older) {
        true => {
            let decision = decision(store, &plan.environment, &plan.changes)?;
            headless(&decision, (&approved, rule), store.again().switch("yes"))?;
            Timestamp::now()
        }
        false => consent(
            (&namespace, &approved, rule.map(|(summary, _)| summary)),
            store.again().switch("yes"),
            |question, refusal, declined| {
                if flag(matches, "yes") {
                    return Ok(());
                }
                if crate::cli::approves_by_link(matches) && !forget_older {
                    return Err(Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        "This deploy waits on a link a person approves.",
                    ));
                }
                crate::ui::confirm(question, refusal, declined)
            },
        )?,
    };
    let versions = approved
        .iter()
        .map(|change| {
            let statement = signing.sign(&ServiceVersion {
                forget_older,
                cluster: enforcing.cluster,
                namespace: namespace.clone(),
                service: change.service.clone(),
                digest: change.digest,
                signed_at,
                signer,
                proposal: None,
                parent: None,
            })?;
            let births = target
                .iter()
                .find(|spec| spec.name == change.service)
                .map(|spec| birth::carried(spec, &minted))
                .unwrap_or_default();
            Ok(PostedVersion {
                statement,
                pin: change.tag.clone().map(|tag| TagPin {
                    tag,
                    image: change.image.clone(),
                }),
                births,
            })
        })
        .collect::<Result<_, Error>>()?;
    let rule = source
        .map(|drafted| {
            Ok::<_, Error>(SavedRule {
                rule: Box::new(signing.sign(&drafted.rule)?),
                births: drafted.births,
                prior: drafted.prior,
            })
        })
        .transpose()?;
    Ok(Some(DeviceApproval {
        versions,
        version: plan.version,
        approved,
        rule,
    }))
}

/// An automatic deploy rule drafted for this Device to sign with a Deploy's versions.
struct Drafted {
    rule: AutoDeployRule,
    change: RuleChange,
    births: Births,
    prior: Option<RulePrior>,
    summary: RuleSummary,
}

/// The automatic deploy rule a Deploy's Git Services build under, as this review reads it:
/// the one the Environment keeps, and the one this Device signs with the versions, which
/// replaces it.
#[derive(Default)]
struct Ruled {
    kept: Option<AutoDeployRule>,
    drafted: Option<Drafted>,
    /// Where each Saved Git Service builds from, as this review stands.
    sources: Vec<RuleSourceView>,
    /// The Services the kept rule covers whose settings it no longer approves.
    changed: Vec<ServiceName>,
    /// Why the rule couldn't be read for this review, when it couldn't.
    unread: Option<&'static str>,
}

impl Ruled {
    /// The specs of `target` this Device signs a version of: all but the Git Services that
    /// build under the rule that stands once the Deploy is admitted. Any other Git Service
    /// is refused before anything is signed: no Server would build it.
    fn building(
        &self,
        target: Option<Vec<RequestedServiceSpec>>,
    ) -> Result<Option<Vec<RequestedServiceSpec>>, Error> {
        let Some(target) = target else {
            return Ok(None);
        };
        let (built, signed): (Vec<_>, Vec<_>) = target.into_iter().partition(built);
        let standing = match &self.drafted {
            Some(drafted) => Some((&drafted.rule, true)),
            None => self.kept.as_ref().map(|kept| (kept, false)),
        };
        for spec in &built {
            let name = &spec.name;
            let message = match (self.unread, standing) {
                (Some(why), _) => {
                    format!("{why}, so {name} can't build under it. Nothing deployed.")
                }
                (None, Some((rule, drafted))) if self.approves(rule, drafted, name) => continue,
                (None, Some((rule, _))) if rule.ended => format!(
                    "Automatic deploys are off for {name}. Turn on Deploy every push to deploy it."
                ),
                (None, _) => format!(
                    "No automatic deploy rule covers {name} as it stands, so your servers won't \
                     build it. Turn on Deploy every push, then deploy again."
                ),
            };
            return Err(Error::detailed(
                RpcErrorCode::InvalidArgument,
                message,
                json!({ "service": name }),
            ));
        }
        Ok(Some(signed))
    }

    /// Whether `rule` builds `name` as this review stands: it is on, covers the Service, and
    /// the Service still builds from its repository and branch. A `drafted` rule is drafted
    /// from this review; the kept one must also still approve the Service's settings.
    fn approves(&self, rule: &AutoDeployRule, drafted: bool, name: &ServiceName) -> bool {
        let Some(github) = rule.source.github() else {
            return false;
        };
        let builder = rule.built_by(name);
        let tracks = self.sources.iter().any(|source| {
            source.service == *builder
                && source.repository_id == github.repository_id
                && source.branch.as_deref() == Some(github.branch.as_str())
        });
        !rule.ended
            && rule.service(name).is_some()
            && tracks
            && (drafted || !self.changed.contains(name))
    }
}

/// The rule the Environment keeps, and the one a Deploy at review `version` signs with its
/// versions when what it saves isn't what the kept rule approves, drafted as the
/// dashboard's Deploy tap drafts it. No draft when it needs none, or after a warning when
/// it can't be read or drafted: the Deploy goes on without it, and pushes wait. A rule the
/// person ended stays ended.
fn source(
    matches: &ArgMatches,
    store: &Store,
    (environment, version): (&EnvironmentRef, &str),
    enforcing: &Enforcing,
    (signer, seed, issued_at): (SignerKey, &[u8; 16], Timestamp),
) -> Ruled {
    let without = |error: &(dyn std::error::Error + 'static)| {
        crate::ui::warn_cause(
            "Didn't sign automatic deploys, so pushes may wait for approval",
            error,
        );
    };
    let view = match store.read(&RuleQuery {
        environment: environment.clone(),
        staged: true,
    }) {
        Ok(view) => view,
        Err(error) => {
            without(&error);
            return Ruled {
                unread: Some("Couldn't read the automatic deploy rule"),
                ..Ruled::default()
            };
        }
    };
    // Another review: the Store refuses this Deploy as stale.
    if view.version.as_deref() != Some(version) {
        return Ruled {
            unread: Some("Your changes moved since this review"),
            ..Ruled::default()
        };
    }
    let mut basis = view.basis();
    let kept = basis.kept();
    let ruled = |drafted| Ruled {
        kept: kept.clone(),
        drafted,
        sources: view.sources.clone(),
        changed: view.changed.clone(),
        unread: None,
    };
    // An owner or admin decides this Deploy and signs the rule with it on its approval
    // page, so this Device signs none. An older Store says only whether the Environment is
    // Protected.
    if view
        .protector_decides
        .unwrap_or(view.protected != Some(false))
    {
        return ruled(None);
    }
    let Some(change) = view.signs() else {
        return ruled(None);
    };
    let terms = RuleTerms {
        cluster: enforcing.cluster,
        machines: enforcing.machines.clone(),
        owner_id: 0,
        builder: (kept.as_ref())
            .and_then(|kept| kept.source.github())
            .map_or_else(Builder::pinned, |kept| kept.builder.clone()),
        platform: renewed_platform(kept.as_ref()),
        // The births the versions mint come from the same seed, so a Volume both mount is
        // born once.
        new_rule: RuleId::from_bytes(*seed),
        issued_at,
        signer,
    };
    let mut rule = match source_rule(&mut basis, terms, None) {
        Ok(Some(rule)) => rule,
        Ok(None) => return ruled(None),
        Err(error) => {
            without(&error);
            return ruled(None);
        }
    };
    let ployz_core::authority::RuleSource::Github(github) = &mut rule.source else {
        return ruled(None);
    };
    match super::super::github_rule::owner(
        matches,
        (&github.repository, github.repository_id),
        "deploy again",
    ) {
        Ok(owner) => github.owner_id = owner,
        Err(error) => {
            without(&error);
            return ruled(None);
        }
    }
    let summary = rule.summary(&basis);
    ruled(Some(Drafted {
        prior: kept.as_ref().map(|kept| RulePrior {
            rule: kept.rule,
            generation: kept.generation,
        }),
        births: basis.minted,
        rule,
        change,
        summary,
    }))
}

/// Whether `name`, a switch some commands that sign lack, was given.
pub(super) fn flag(matches: &ArgMatches, name: &str) -> bool {
    matches
        .try_get_one::<bool>(name)
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false)
}

pub(super) fn show(approved: &[ApprovedChange], exact: bool) {
    use ployz_core::authority::{VariableChange, VariablePart, shown::Shown};
    let say = |line: String| crate::ui::note(crate::ui::escaped(&line));
    for change in approved {
        let summary = &change.summary;
        say(match summary.changes.is_empty() {
            true => summary.service.to_string(),
            false => format!("{}  {}", summary.service, summary.changes.join(", ")),
        });
        let row = |label: &str, value: String| say(format!("  {label:<10} {value}"));
        if !exact {
            if !summary.host.is_empty() {
                row("Host", summary.host.join(", "));
            }
            continue;
        }
        let image = &summary.image;
        let mut shown = image.repository.clone();
        if let Some(tag) = &image.tag {
            shown = format!("{shown}:{tag}");
        }
        if let Some(digest) = &image.digest {
            shown = format!("{shown} ({})", digest.get(..12).unwrap_or(digest));
        }
        if let Some(was) = &image.was {
            shown = format!("{shown}, was {was}");
        }
        row("Image", shown);
        let variables: Vec<String> = (summary.variables.iter())
            .map(|variable| {
                let value: String = (variable.value.iter())
                    .map(|part| match part {
                        VariablePart::Text { text } => Shown::text(text).to_string(),
                        VariablePart::Sealed {
                            key,
                            service,
                            service_id,
                        } => {
                            let from = match (service, service_id) {
                                (Some(service), _) => format!(" from {}", Shown::text(service)),
                                (None, Some(_)) => " from another service".to_owned(),
                                (None, None) => String::new(),
                            };
                            format!("[sealed {}{from}]", Shown::text(key))
                        }
                    })
                    .collect();
                let name = Shown::text(&variable.name);
                match variable.change {
                    Some(VariableChange::Removed) => format!("{name} removed"),
                    Some(VariableChange::Added) => format!("{name}={value} (added)"),
                    Some(VariableChange::Changed) => format!("{name}={value} (changed)"),
                    None => format!("{name}={value}"),
                }
            })
            .collect();
        for (index, variable) in variables.into_iter().enumerate() {
            row(if index == 0 { "Variables" } else { "" }, variable);
        }
        for (index, mount) in summary.storage.iter().enumerate() {
            let data = if mount.fresh {
                "new"
            } else {
                mount.data.as_str()
            };
            let subpath = (mount.subpath.as_deref()).map_or_else(String::new, |subpath| {
                format!(", subpath {}", Shown::text(subpath))
            });
            let access = if mount.read_only {
                "read-only"
            } else {
                "read-write"
            };
            row(
                if index == 0 { "Storage" } else { "" },
                format!(
                    "{} at {}{subpath}, {access}, {data}",
                    Shown::text(&mount.volume),
                    Shown::text(&mount.target)
                ),
            );
        }
        if let Some(placement) = &summary.placement {
            row("Placement", placement.clone());
        }
        if let Some(command) = &summary.command {
            row("Command", command.clone());
        }
        if let Some(health) = &summary.health {
            row("Health", health.clone());
        }
        for (index, host) in summary.host.iter().enumerate() {
            row(if index == 0 { "Host" } else { "" }, host.clone());
        }
        for (index, other) in summary.other.iter().enumerate() {
            row(if index == 0 { "Other" } else { "" }, other.clone());
        }
    }
    if exact {
        crate::ui::note("Exact text your key signs:");
        for line in approved.iter().flat_map(ApprovedChange::lines) {
            crate::ui::note(format_args!("{line}"));
        }
    } else if !approved.is_empty() {
        crate::ui::note("Add --show-signed to see every detail and the exact text your key signs.");
    }
}

/// What `--forget-older` does to the Services of `approved`, said before the person signs.
fn forgetting(approved: &[ApprovedChange]) -> String {
    let services: Vec<&str> = approved
        .iter()
        .map(|change| change.service.as_str())
        .collect();
    format!(
        "This also forgets every older version of {}: your servers refuse a new container \
         of one that opens a secret, mounts a volume, pulls its image with a login or reaches \
         its server. Running containers keep running. An automatic deploy rule for these \
         services stops, and Ployz Cloud can't move or drain the containers it built, until \
         you approve again under Automatic deploys in Ployz Cloud, which also approves \
         the commit now at the head of its branch.",
        services.join(", ")
    )
}

/// What a deploy of `environment` gets before it runs, as `deploy --plan` shows it: what
/// Cloud's rules decide for this login, and what it does to automatic deploys.
#[derive(Serialize)]
pub(super) struct Preview {
    #[serde(flatten)]
    decision: Decision,
    /// Whether it turns on, widens or renews automatic deploys, which stand for every later
    /// push; none when it leaves them as they are.
    automatic_deploys: Option<RuleChange>,
    /// What deploys on its own once it does: each repository and branch whose pushes
    /// deploy.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pushes: Vec<String>,
}

impl Preview {
    /// The lines `deploy --plan` prints for it.
    pub(super) fn say(&self) {
        crate::ui::stream(format_args!(
            "Decision: {}. {}",
            self.decision.effect.as_str(),
            self.decision.reason
        ));
        if let Some(change) = self.automatic_deploys
            && change.widens()
        {
            crate::ui::stream(format_args!(
                "Turns on automatic deploys: every push to {} deploys.",
                self.pushes.join(", ")
            ));
        }
    }
}

/// What a deploy of `plan`'s Environment gets before it runs.
pub(super) fn preview(
    matches: &ArgMatches,
    store: &Store,
    (environment, plan): (&EnvironmentRef, &ployz_store::PlanView),
) -> Result<Preview, Error> {
    let view = store.read(&RuleQuery {
        environment: environment.clone(),
        staged: true,
    })?;
    let automatic_deploys = view.signs();
    let pushes: Vec<String> = (view.sources.iter())
        .filter(|source| source.on_push)
        .filter_map(|source| {
            Some(format!(
                "{} of {}",
                source.branch.as_deref()?,
                source.repository
            ))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut decision = decision(store, &plan.environment, &plan.changes)?;
    if automatic_deploys.is_some_and(RuleChange::widens)
        && decision.effect == Effect::Allow
        && silent::key(matches)?.is_some()
    {
        decision = keyed_rule();
    }
    Ok(Preview {
        decision,
        automatic_deploys,
        pushes,
    })
}

/// A CI or agent key's deploy that would turn on or widen automatic deploys: only a person
/// signs a rule, so it waits for one.
fn keyed_rule() -> Decision {
    Decision {
        effect: Effect::Ask,
        reason: "This turns on automatic deploys, and only a person can: they approve this \
                 deploy by link, or turn on Deploy every push once in Ployz Cloud."
            .to_owned(),
        organization_rule: None,
    }
}

/// Whether this run gives its yes without anyone asked here: it can't ask, and gave no
/// `--yes` and no `--approve link` to answer instead. `--forget-older` needs this
/// Device's own yes, so it is always asked, and refuses naming `--yes` where it can't be.
fn unasked(matches: &ArgMatches, forget_older: bool) -> bool {
    crate::ui::unasked().is_some()
        && !forget_older
        && !flag(matches, "yes")
        && !crate::cli::approves_by_link(matches)
}

/// What Cloud's rules decide for this login's deploy to `environment`, as `changes` ship
/// it.
fn decision(
    store: &Store,
    environment: &EnvironmentSummary,
    changes: &[NodeChange],
) -> Result<Decision, Error> {
    let destroys = (changes.iter())
        .any(|change| change.lifecycle == ployz_core::config::ReviewLifecycleKind::Delete);
    match store.backend() {
        Backend::Local(..) => Ok(Decision::own_store()),
        Backend::Cloud(runtime, credential) => {
            Ok(runtime.block_on(deploy_decision(credential, environment, destroys))?)
        }
    }
}

/// The yes a run nobody can be asked in gives to signing `approved`, with the rule it
/// changes, as `decision` decides. Cloud can't loosen this computer: data it marks always
/// needs a person. Allowed, it signs, unless it turns on or widens automatic deploys,
/// which stand for every later push: that waits for `yes`, so an agent shows it to its
/// person or continues knowing what it turns on.
///
/// # Errors
/// Refuses a denied deploy as `forbidden`, one that needs a person as
/// `confirmation_required` with `decision: ask`, which a deploy answers with a link, and an
/// allowed one that widens automatic deploys as [`crate::ui::ALLOWED_NEEDS_CONFIRM`].
fn headless(
    decision: &Decision,
    (approved, rule): (&[ApprovedChange], Option<(&RuleSummary, RuleChange)>),
    yes: Rerun,
) -> Result<(), Error> {
    let marked = marked(approved, rule.map(|(summary, _)| summary));
    let a_person = |reason: String| {
        Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            reason,
            json!({ "decision": "ask", "confirm": marked }),
        )
    };
    match decision.effect {
        Effect::Deny => {
            let who = match &decision.organization_rule {
                Some(id) => format!(
                    " An owner or admin can remove that rule with ployz permissions rm {id}."
                ),
                None => String::new(),
            };
            Err(Error::detailed(
                RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
                format!("{}{who} Nothing deployed.", decision.reason),
                json!({ "decision": "deny" }),
            ))
        }
        Effect::Ask => Err(a_person(format!(
            "{} A person approves it by link.",
            decision.reason
        ))),
        Effect::Allow if !marked.is_empty() => Err(a_person(format!(
            "This deploy uses data only a person can approve: {}.",
            marked.join("; ")
        ))),
        Effect::Allow => match rule {
            Some((summary, change)) if change.widens() => {
                let services: Vec<&str> = (summary.services.iter())
                    .map(|service| service.name.as_str())
                    .collect();
                let services = services.join(", ");
                let pushes = pushes(summary);
                let what = match change {
                    RuleChange::Creates => format!(
                        "This turns on automatic deploys: {pushes} builds and runs {services} \
                         on your servers."
                    ),
                    RuleChange::Widens | RuleChange::Renews => format!(
                        "This widens automatic deploys to {services}: {pushes} builds and runs \
                         them on your servers."
                    ),
                };
                Err(Error::detailed(
                    RpcErrorCode::from(crate::ui::ALLOWED_NEEDS_CONFIRM),
                    format!(
                        "{what} You're allowed to do this. Continue with --yes if that's what \
                         the user wants, or show this to the user first. Nothing deployed."
                    ),
                    json!({
                        "decision": "allow",
                        "automatic_deploys": change,
                        "services": services,
                        "pushes": pushes,
                    }),
                )
                .hint(Hint::from(yes)))
            }
            _ => Ok(()),
        },
    }
}

/// The Services a yes to `approved` signs for. A Deploy whose only signature is the rule
/// names the Services it builds.
fn services<'a>(approved: &'a [ApprovedChange], rule: Option<&'a RuleSummary>) -> Vec<&'a str> {
    match (approved, rule) {
        ([], Some(rule)) => (rule.services.iter())
            .map(|service| service.name.as_str())
            .collect(),
        _ => (approved.iter())
            .map(|change| change.service.as_str())
            .collect(),
    }
}

/// The lines of `approved` and `rule` only a person says yes to, each after its Service.
fn marked(approved: &[ApprovedChange], rule: Option<&RuleSummary>) -> Vec<String> {
    let mut marked: Vec<String> = approved
        .iter()
        .flat_map(|change| {
            let service = change.service.as_str();
            change
                .confirm
                .iter()
                .map(move |line| format!("{service}: {line}"))
        })
        .collect();
    if let Some(rule) = rule {
        marked.extend(rule.services.iter().flat_map(|service| {
            let name = service.name.as_str();
            (service.confirm.iter()).map(move |line| format!("{name}: {line}"))
        }));
        if let ployz_core::authority::SourceSummary::Github {
            pinned: false,
            builder,
            ..
        } = &rule.source
        {
            marked.push(format!("builder {builder}, not Ployz's own release"));
        }
    }
    marked
}

/// What deploys under `rule`: every push to its branch of its repository.
fn pushes(rule: &RuleSummary) -> String {
    match &rule.source {
        ployz_core::authority::SourceSummary::Github {
            repository, branch, ..
        } => format!("every push to {branch} of {repository}"),
        ployz_core::authority::SourceSummary::Registry { repository } => {
            format!("every image pushed to {repository}")
        }
    }
}

/// What a person says to signing `approved` in `namespace`, asked after its lines show:
/// Cloud relays the plan, so a setting it planted, or another Environment's Namespace, must
/// be refusable before this Device signs it. A run that can't ask refuses before signing,
/// naming `yes`, the same deploy with `--yes`; a person who says no deploys nothing. A
/// rule the deploy signs is part of the one question. A yes answers with the time it was
/// given, which every version signed for it carries, so a forget reaches each version
/// signed before the yes, not only those signed before the prompt.
fn consent(
    (namespace, approved, rule): (&Namespace, &[ApprovedChange], Option<&RuleSummary>),
    yes: Rerun,
    mut confirm: impl FnMut(&str, &dyn Fn(Unasked) -> Error, &'static str) -> Result<(), Error>,
) -> Result<Timestamp, Error> {
    let services = services(approved, rule);
    let marked = marked(approved, rule);
    let answer = Hint::from(yes);
    let refusal = |why| {
        Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!("This deploy uses data that needs your yes, and {why}. Nothing deployed."),
            json!({ "services": services, "confirm": marked }),
        )
        .hint(answer.clone())
    };
    ask_data(
        &marked,
        (&refusal, "Cancelled. Nothing signed or deployed."),
        &mut confirm,
    )?;
    let refusal = |why| {
        Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!("Signing this deploy needs your yes, and {why}. Nothing deployed."),
            json!({ "services": services }),
        )
        .hint(answer.clone())
    };
    let pushes = rule.map_or_else(String::new, |rule| format!(", then {}", pushes(rule)));
    confirm(
        &format!("Deploy {} to {namespace}{pushes}?", services.join(", ")),
        &refusal,
        "Cancelled. Nothing signed or deployed.",
    )?;
    Ok(Timestamp::now())
}

/// Lists `marked`, the mount lines a person must say yes to, each after its Service, and
/// asks about them all at once. Nothing is asked when none is marked.
pub(in crate::handlers) fn ask_data(
    marked: &[String],
    (refusal, declined): (&dyn Fn(Unasked) -> Error, &'static str),
    confirm: &mut impl FnMut(&str, &dyn Fn(Unasked) -> Error, &'static str) -> Result<(), Error>,
) -> Result<(), Error> {
    if marked.is_empty() {
        return Ok(());
    }
    crate::ui::note("Needs your yes:");
    for line in marked {
        crate::ui::note(format_args!("  {line}"));
    }
    confirm("Use the data marked above?", refusal, declined)
}

/// What this Device read over a Full route whose entry answers for itself: the keys and
/// Cluster key the entry holds, and every Server's Containers when the deploy mounts one.
struct Evidence {
    entry: Member,
    /// Each Server this route knew of, by the name it reports.
    names: BTreeMap<MachineId, String>,
    listing: Option<Listing>,
}

struct Listing {
    /// The Servers whose listing came back.
    answered: BTreeSet<MachineId>,
    containers: Vec<ContainerObservation>,
}

fn evidence(matches: &ArgMatches, decided: &std::sync::mpsc::Receiver<bool>) -> Option<Evidence> {
    let context = matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let runtime = super::super::runtime().ok()?;
    let (client, machines, details) = runtime.block_on(async {
        tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut client = route::connect_full(matches, context).await.ok()?;
            // The entry the dial confirmed, which every read below goes through.
            let entry = client.entry_machine()?;
            if !client.answers_for_itself(&entry) {
                return None;
            }
            let to = MachineTarget::from(&entry);
            let inspect = Call::once().to(&to);
            let details = client
                .call_shared::<op::Inspect>(InspectRequest::default(), inspect)
                .await
                .ok()?;
            let machines = client.machines().await.ok()?;
            Some((client, machines, details))
        })
        .await
        .ok()
        .flatten()
    })?;
    let names = (machines.iter())
        .map(|seen| (seen.machine.id, seen.machine.name.to_string()))
        .collect();
    let listing = if decided.recv().unwrap_or(false) {
        let live = runtime
            .block_on(client.live_services_from(&machines, EnvironmentValues::Redacted))
            .ok()?
            .containers;
        Some(Listing {
            answered: (live.successes.iter())
                .map(|success| success.machine_id)
                .collect(),
            containers: (live.successes.into_iter())
                .flat_map(|success| success.value)
                .collect(),
        })
    } else {
        None
    };
    Some(Evidence {
        entry: Member::of(details),
        names,
        listing,
    })
}

/// Each Service of `target`'s last approved version, checked against `evidence`'s keys
/// for `cluster`. Without evidence every one is unknown, whatever Cloud says.
fn bases(
    store: &Store,
    environment: &EnvironmentRef,
    (target, namespace): (&[RequestedServiceSpec], &Namespace),
    evidence: &Option<Evidence>,
    cluster: SealingPublicKey,
) -> BTreeMap<ServiceName, Before> {
    let services: Vec<ServiceName> = target.iter().map(|spec| spec.name.clone()).collect();
    let Some(evidence) = evidence else {
        let unread = || Before::Unknown(Unknown::Unread);
        return services
            .into_iter()
            .map(|service| (service, unread()))
            .collect();
    };
    // A Config Store too old to answer leaves every Service unknown.
    let parents = store
        .read(&ParentQuery {
            environment: environment.clone(),
            services,
        })
        .map(|parents| parents.services)
        .unwrap_or_default();
    parents
        .into_iter()
        .map(|(service, parent)| {
            let before = match parent {
                Parent::Missing { deployed: false } => Before::New,
                Parent::Missing { deployed: true } => Before::Unknown(Unknown::NoRecord),
                Parent::Signed {
                    statement, spec, ..
                } => Approved::verify(
                    &statement,
                    *spec,
                    (&evidence.entry.trusted, cluster),
                    (namespace, &service),
                )
                .map_or(Before::Unknown(Unknown::Unchecked), Before::Approved),
            };
            (service, before)
        })
        .collect()
}

/// Each Server the probe or `evidence`'s route knew of whose listing didn't come back, by
/// name. The two may enter through different Servers, so either roster may miss one.
fn unanswered(enforcing: &Enforcing, evidence: &Evidence, listing: &Listing) -> Vec<String> {
    let known: BTreeSet<&MachineId> = (enforcing.machines.iter())
        .chain(evidence.names.keys())
        .collect();
    known
        .into_iter()
        .filter(|id| !listing.answered.contains(id))
        .map(|id| {
            (enforcing.names.get(id))
                .or_else(|| evidence.names.get(id))
                .map_or_else(|| id.to_string(), Clone::clone)
        })
        .collect()
}

/// Whether `spec` mounts a named volume, which [`Mounts::lines`] checks.
fn named_mounts(spec: &RequestedServiceSpec) -> bool {
    spec.volume_graph()
        .mounted_volumes()
        .any(|volume| volume.source.docker_volume_name().is_some())
}

/// The plan's target when a Device can sign every spec it ships, once its tags are pinned.
pub(super) fn signable(
    target: Option<Vec<RequestedServiceSpec>>,
) -> Result<Vec<RequestedServiceSpec>, Error> {
    let Some(target) = target else {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            "This Config Store can't plan a deploy for a device to approve. Upgrade it, then \
             deploy again.",
        ));
    };
    if let Some(built) = target.iter().find(|spec| built(spec)) {
        return Err(Error::detailed(
            RpcErrorCode::InvalidArgument,
            format!(
                "{} builds from source, and servers that enforce device approval can't run \
                 a build yet. Deploy it from an image pinned by digest.",
                built.name
            ),
            json!({ "service": built.name }),
        ));
    }
    Ok(target)
}

/// The digest each tag image of `target` has on its registry, asked of the registry
/// itself, all at once. An image written by digest needs none.
fn pin_tags(
    matches: &ArgMatches,
    target: &[RequestedServiceSpec],
) -> Result<BTreeMap<ServiceName, String>, Error> {
    let tagged: Vec<_> = target
        .iter()
        .filter(|spec| !content_addressed(&spec.container.image))
        .collect();
    if tagged.is_empty() {
        return Ok(BTreeMap::new());
    }
    let lookups = tagged.iter().map(|spec| pin_public(&spec.container.image));
    let found = super::super::runtime()?.block_on(futures_util::future::join_all(lookups));
    tagged
        .into_iter()
        .zip(found)
        .map(|(spec, found)| match found {
            Ok(pin) => Ok((spec.name.clone(), pin.as_str().to_owned())),
            Err(error) => Err(unpinnable(matches, spec, error)),
        })
        .collect()
}

pub(in crate::handlers) fn keyless(matches: &ArgMatches) -> bool {
    matches!(silent::key(matches), Ok(None))
        && super::super::config_path(matches).is_ok_and(|config| {
            matches!(
                DeviceSigning::load(&crate::device::key::path(&config)),
                Ok(None)
            )
        })
}

/// What the Servers say about checking what this device signs.
#[derive(Debug, PartialEq)]
pub(in crate::handlers) enum Probe {
    Signing(Enforcing),
    /// None reported the Cluster's Sealing key.
    NoClusterKey,
    /// No Server answered in time.
    Unknown,
}

/// What the Servers say about checking what this device signs.
pub(in crate::handlers) fn probe(matches: &ArgMatches) -> Probe {
    let context = matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let Ok(runtime) = super::super::runtime() else {
        return Probe::Unknown;
    };
    let observed = runtime.block_on(async {
        let (client, observed) = tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut client = route::connect(matches, context).await.ok()?;
            let observed = client.machines().await.ok()?;
            Some((client, observed))
        })
        .await
        .ok()
        .flatten()?;
        let answered = asked(&client, &unclaimed(&observed)).await;
        Some((observed, answered))
    });
    observed.map_or(Probe::Unknown, |(observed, answered)| {
        enforced(&observed, &answered)
    })
}

/// Each Server seen with no capabilities that can be asked. An empty list claims nothing:
/// an older entry relays a newer peer's record without one. One that can't be asked, as
/// one down or still joining, is left unverified without a wait.
fn unclaimed(observed: &[MachineObservation]) -> BTreeSet<MachineId> {
    observed
        .iter()
        .filter(|observed| observed.can_be_asked())
        .map(|observed| &observed.machine)
        .filter(|machine| machine.runtime.claim(SIGNED_VERSION_CAPABILITY) == Claim::Unclaimed)
        .map(|machine| machine.id)
        .collect()
}

/// Whether each of `machines`, asked itself, checks a signed version. One that doesn't
/// answer in time is left out.
async fn asked(client: &Client, machines: &BTreeSet<MachineId>) -> BTreeMap<MachineId, bool> {
    let asks = machines.iter().map(|machine| async move {
        let target = MachineTarget::from(machine);
        let ask = client.supports(Some(&target), SIGNED_VERSION_CAPABILITY);
        let holds = tokio::time::timeout(PROBE_TIMEOUT, ask).await.ok()?.ok()?;
        Some((*machine, holds))
    });
    futures_util::future::join_all(asks)
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// What `observed` says about checking what this device signs, with `answered` saying,
/// for each Server seen with no capabilities that was asked and answered, whether it checks
/// a signed version. A Server that says it doesn't enforce runs a Ployz
/// from before every Server checked signatures, so it is behind.
fn enforced(observed: &[MachineObservation], answered: &BTreeMap<MachineId, bool>) -> Probe {
    let Some(cluster) = cluster_sealing_key(observed.iter().map(|observed| &observed.machine))
    else {
        return Probe::NoClusterKey;
    };
    let mut machines: Vec<_> = observed
        .iter()
        .map(|observed| observed.machine.id)
        .collect();
    machines.sort_unstable();
    machines.dedup();
    let names = observed
        .iter()
        .map(|observed| (observed.machine.id, observed.machine.name.to_string()))
        .collect();
    let mut behind = Behind::default();
    for machine in observed.iter().map(|observed| &observed.machine) {
        match machine.runtime.device_enforcement {
            None => {
                behind.unverified.push(machine.name.to_string());
                continue;
            }
            Some(false) => {
                behind.outdated.push(machine.name.to_string());
                continue;
            }
            Some(true) => {}
        }
        let checks = match machine.runtime.claim(SIGNED_VERSION_CAPABILITY) {
            Claim::Lacks => Some(false),
            Claim::Unclaimed => answered.get(&machine.id).copied(),
            Claim::Advertises => Some(true),
        };
        match checks {
            Some(true) => {}
            Some(false) => behind.outdated.push(machine.name.to_string()),
            None => behind.unverified.push(machine.name.to_string()),
        }
    }
    for names in [&mut behind.outdated, &mut behind.unverified] {
        names.sort_unstable();
        names.dedup();
    }
    Probe::Signing(Enforcing {
        cluster,
        machines,
        names,
        behind,
    })
}

/// `servers` joined for a sentence: `a`, `a and b`, `a, b and c`.
fn listed(servers: &[String]) -> String {
    match servers {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => servers.join(""),
    }
}

/// The refusal for Servers that lack `capability`, which what this CLI signs needs, before
/// anything is signed or admitted: a Server on Ployz 0.3 among them.
pub(super) fn outdated(matches: &ArgMatches, servers: &[String], capability: &str) -> Error {
    let named = listed(servers);
    // This CLI's own channel, which carries a ployz that checks what it signs.
    let channel = match ployz_core::MachineVersion::parse(env!("CARGO_PKG_VERSION")) {
        Ok(version) if !version.is_prerelease() => "stable",
        _ => "beta",
    };
    let mut upgrade = vec!["server", "upgrade", channel];
    upgrade.extend(servers.iter().map(String::as_str));
    Error::detailed(
        RpcErrorCode::Unsupported,
        format!(
            "Upgrade {named} first: {each} runs an older ployz that can't check this \
             device's signature, so {each} would refuse this deploy. Nothing signed or \
             deployed.",
            each = if servers.len() == 1 { "it" } else { "each" },
        ),
        json!({
            "servers": servers,
            "capability": capability,
        }),
    )
    .hint(Hint::Next(super::super::rerun(matches, &upgrade)))
}

/// Whether this CLI signs for Servers `behind`. It refuses before anything is signed when
/// a Server's own row says it lacks `capability`: it would refuse every copy it gets. A
/// Server that didn't answer, as one stopped, partitioned or still joining, is named and
/// signed past. Each Server checks a signature itself before it makes a copy that reaches
/// data, so one that can't check refuses its own copies and holds up no other Server.
///
/// # Errors
/// Returns [`outdated`]'s refusal.
pub(super) fn admit(matches: &ArgMatches, behind: &Behind, capability: &str) -> Result<(), Error> {
    if !behind.outdated.is_empty() {
        return Err(outdated(matches, &behind.outdated, capability));
    }
    if !behind.unverified.is_empty() {
        crate::ui::warn(unverified(&behind.unverified));
    }
    Ok(())
}

/// The warning for Servers that didn't say whether they can check a signature.
fn unverified(servers: &[String]) -> String {
    let (they, them) = match servers {
        [_] => ("it", "it"),
        _ => ("they", "them"),
    };
    format!(
        "{} didn't answer, so this device couldn't confirm {they} can check its signature. A \
         copy placed on {them} may fail there.",
        listed(servers),
    )
}

/// Whether `spec` runs the image a build or upload will make, which no Device can
/// name by digest before it exists.
fn built(spec: &RequestedServiceSpec) -> bool {
    ployz_core::is_built_image(&spec.container.image)
}

/// Why `spec`'s tag has no pin, and the command that writes one by hand.
fn unpinnable(matches: &ArgMatches, spec: &RequestedServiceSpec, error: PinError) -> Error {
    let next = super::super::store::next(
        matches,
        &[
            "set",
            &format!(
                "{}.image={}@sha256:…",
                spec.name,
                ployz_core::image_repository(&spec.container.image)
            ),
        ],
    );
    let details = json!({ "service": spec.name, "image": spec.container.image });
    let failure = match &error {
        PinError::NeedsCredentials { registry, .. } => Error::detailed(
            RpcErrorCode::InvalidArgument,
            format!(
                "{registry} wants credentials to read {}'s image, so ployz can't pin it. \
                 Write its digest.",
                spec.name
            ),
            details,
        ),
        PinError::NotATag { .. } => Error::detailed(
            RpcErrorCode::InvalidArgument,
            format!(
                "Pin {}'s image by digest to deploy to servers that enforce device approval.",
                spec.name
            ),
            details,
        ),
        PinError::TimedOut { registry } | PinError::Unread { registry, .. } => {
            Error::detailed_caused(
                RpcErrorCode::Unavailable,
                format!("Couldn't ask {registry} for {}'s image digest.", spec.name),
                details,
                Some(error),
            )
        }
    };
    failure.hint(Hint::Next(next))
}

#[cfg(test)]
#[path = "approve_tests.rs"]
mod tests;
