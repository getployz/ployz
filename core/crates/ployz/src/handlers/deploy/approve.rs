//! A Device's approval of one Deploy: when a Server of the Cluster enforces Device
//! approval, `ployz deploy` lowers the plan as Cloud's runner will, signs a version of
//! each Service with the digest of its spec, and admits the Deploy with them. Each
//! Server then creates only the specs a trusted Device signed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use clap::ArgMatches;
use ployz_core::authority::{
    Against, Approved, ApprovedChange, AutoDeployRule, Before, Births, Held, Mounts, ReceiptProof,
    ReceiptTrust, ReviewedSource, RuleBodyDigest, RuleId, RuleSummary, RuleTerms, SelectedCommit,
    ServiceVersion, SessionAdmission, Signed, SignedSource, SignerKey, Timestamp, Unknown, birth,
    deploy::{ChangeError, content_addressed},
    rule::Builder,
    rule_draft::{RuleSourceView, renewed_platform},
    version_draft::{PushBranch, SourceNeed, SourceOn, reopens, source_need, source_rule},
};
use ployz_core::{
    Claim, ContainerObservation, EnvironmentValues, Hint, InspectRequest, MachineId,
    MachineObservation, MachineTarget, Namespace, RequestedServiceSpec, RpcErrorCode,
    SELECTED_COMMIT_CAPABILITY, SIGNED_VERSION_CAPABILITY, SealingPublicKey, ServiceName,
    cluster_sealing_key, op,
};
use ployz_store::{
    CommitSha, EnvironmentRef, EnvironmentSummary, NodeChange, Parent, ParentQuery, Pick,
    PlanQuery, PostedVersion, RuleChange, RulePrior, RuleQuery, RuleView, SavedRule, SourcesQuery,
    TagPin,
};
use serde::Serialize;
use serde_json::json;

use super::super::key::members::Member;
use super::super::permissions::{Decision, Effect, deploy_decision};
use super::super::store::{Backend, Store};
use super::super::{Error, route};
use super::silent::{self, ServiceEdit};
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
    pub(in crate::handlers) selected: Vec<Signed<SelectedCommit>>,
    pub(in crate::handlers) replaced: Vec<crate::handlers::key::Replaced>,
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
    pub(in crate::handlers) cannot_check_picks: Vec<String>,
}

fn first_server(
    inventory: &[MachineObservation],
    namespace: &Namespace,
    spec: &RequestedServiceSpec,
) -> Option<MachineId> {
    let preferred = spec
        .preferences
        .as_ref()
        .and_then(|prefs| prefs.prefer.as_ref())
        .filter(|pick| pick.servers.len() == 1)
        .and_then(|pick| pick.servers.first());
    inventory
        .iter()
        .filter(|server| server.invites_rpc())
        .filter(|server| {
            ployz_core::requested_placement_eligibility(
                spec,
                namespace,
                &server.machine,
                server.storage.as_ref(),
            ) == ployz_core::ServicePlacementEligibility::Eligible
        })
        .min_by_key(|server| Some(&server.machine.name) != preferred)
        .map(|server| server.machine.id)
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

#[derive(Clone, Copy)]
pub(in crate::handlers) enum Consent<'a> {
    Terminal { names_removals: bool },
    Form(&'a dyn Fn(&[String]) -> Result<(), Error>),
}

/// Sign the versions a Deploy ships, when this CLI holds a key. None otherwise: Cloud holds
/// the Deploy for a person to approve, and a Server refuses what nobody approved. The
/// Servers are asked while the Store plans.
///
/// A CI or agent key always signs, with no person to ask, only an edit of
/// the last version a person approved, as [`silent::sign`] says. Otherwise this computer's
/// Device key signs Cloud's plan once the person says yes to the lines it shows, or with
/// `--yes`, which is their yes given up front.
///
/// # Errors
/// Refuses before admission when the person declines the lines it shows, or no terminal
/// can ask, when a tag image can't be pinned
/// (its registry wants credentials, can't be reached, or has no such tag), when no Server
/// answers or reports the Cluster's key, when a Server's row says it can't check what this
/// CLI signs, and
/// when the Store can't lower the plan; returns the plan's or the key's error.
///
/// [`silent::sign`]: super::silent::sign
pub(in crate::handlers) fn signed(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
    (edits, at): (&[ServiceEdit], &BTreeMap<ServiceName, CommitSha>),
    by: Consent<'_>,
) -> Result<Option<DeviceApproval>, Error> {
    let mut asks = Asks::IfNeeded;
    loop {
        match sign_asking(
            matches,
            store,
            (environment, services),
            (edits, at),
            by,
            asks,
        )? {
            Outcome::Done(approval) => return Ok(*approval),
            Outcome::AskWithServersEvidence => asks = Asks::Always,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    IfNeeded,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reader {
    Prompt,
    Form,
    Unread,
}

fn reader(form: bool, decided: Option<&Decision>, asks: Asks) -> Reader {
    match (form, decided) {
        (false, None) => Reader::Prompt,
        (false, Some(_)) => Reader::Unread,
        (true, _) if asks == Asks::Always => Reader::Form,
        (true, Some(decided)) if decided.effect != Effect::Allow => Reader::Form,
        (true, _) => Reader::Unread,
    }
}

enum Outcome {
    Done(Box<Option<DeviceApproval>>),
    AskWithServersEvidence,
}

fn sign_asking(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
    (edits, at): (&[ServiceEdit], &BTreeMap<ServiceName, CommitSha>),
    by: Consent<'_>,
    asks: Asks,
) -> Result<Outcome, Error> {
    let plan_query = PlanQuery {
        reapply: Vec::new(),
        environment: environment.clone(),
        services: services.to_vec(),
        target: true,
        deployment: None,
        at: at.clone(),
    };
    if let Some(key) = silent::key(matches)? {
        if !at.is_empty() {
            return Err(Error::usage(
                "A CI or agent key can't pick a version. Deploy it from your own device or \
                 Ployz Cloud.",
            ));
        }
        if !crate::agent_login::acting() && store.heard_as_agent()? {
            return Ok(Outcome::Done(Box::new(None)));
        }
        silent::refuse_forget(matches)?;
        let view = store
            .read(&RuleQuery {
                environment: environment.clone(),
                staged: true,
            })
            .ok();
        let widens = (view.as_ref())
            .and_then(RuleView::signs)
            .is_some_and(RuleChange::widens);
        if widens {
            return Err(Error::detailed(
                RpcErrorCode::ConfirmationRequired,
                keyed_rule(view.as_ref().is_some_and(|view| !pushed(view).is_empty())).reason,
                json!({ "decision": "ask" }),
            ));
        }
        silent::servers_ready(matches)?;
        let plan = store
            .retry_after_making_pending(environment, || store.try_read(&plan_query))
            .map_err(|error| store.fail(error))?;
        return silent::sign(matches, store, (environment, plan), edits, &key)
            .map(|approval| Outcome::Done(Box::new(Some(approval))));
    }
    let key = crate::device::key::path(&super::super::config_path(matches)?);
    let Ok(Some(signing)) = DeviceSigning::load(&key) else {
        if !at.is_empty() {
            return Err(Error::usage(
                "This computer has no device key to sign the version. Deploy it from Ployz \
                 Cloud. Nothing deployed.",
            ));
        }
        return Ok(Outcome::Done(Box::new(None)));
    };
    let (decide, decided) = std::sync::mpsc::channel();
    let evidence = {
        let matches = matches.clone();
        std::thread::spawn(move || evidence(&matches, &decided))
    };
    let (probe, plan) = std::thread::scope(|scope| {
        let probe = scope.spawn(|| probe(matches));
        let plan = store
            .retry_after_making_pending(environment, || store.try_read(&plan_query))
            .map_err(|error| store.fail(error));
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
        Probe::AwaitsRecovery(waiting) => return Err(awaits_recovery(&waiting, "the deploy")),
        Probe::Signing(enforcing) => enforcing,
    };
    admit(matches, &enforcing.behind, SIGNED_VERSION_CAPABILITY)?;
    let mut plan = plan?;
    let picks = std::mem::take(&mut plan.picks);
    if (!at.is_empty() || !picks.is_empty()) && !enforcing.cannot_check_picks.is_empty() {
        return Err(outdated(
            matches,
            &enforcing.cannot_check_picks,
            SELECTED_COMMIT_CAPABILITY,
        ));
    }
    if !at.is_empty() && picks.is_empty() {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            "Ployz Cloud can't deploy a version yet. Nothing deployed.",
        ));
    }
    if let Some(pick) = picks.iter().find(|pick| !asked_for(pick, at)) {
        return Err(Error::detailed(
            RpcErrorCode::InvalidArgument,
            format!(
                "Ployz Cloud asked to deploy {} at {}, which you didn't pick. Nothing deployed.",
                pick.builder_service, pick.commit
            ),
            json!({ "service": pick.builder_service, "commit": pick.commit }),
        ));
    }
    let (form, names_removals) = match by {
        Consent::Form(form) => (Some(form), false),
        Consent::Terminal { names_removals } => (None, names_removals),
    };
    let decided = match unasked(matches) || form.is_some() {
        true => Some(decision(store, &plan.environment, &plan.changes)?),
        false => None,
    };
    let reader = reader(form.is_some(), decided.as_ref(), asks);
    let person_answers = reader == Reader::Form;
    if let Some(decided) = &decided
        && (form.is_none() || decided.effect == Effect::Deny)
    {
        refused(decided)?;
    }
    let now = Timestamp::now();
    let seed = birth::seed();
    let signer = SignerKey::Device(signing.device_key());
    let refresh: Vec<ServiceName> = (picks.iter())
        .filter(|pick| pick.refresh)
        .map(|pick| pick.builder_service.clone())
        .collect();
    let ruled = source(
        matches,
        store,
        (environment, &plan.version, &plan.sources),
        &refresh,
        &enforcing,
        (signer, &seed, now),
    );
    let mut target = ruled.building(plan.target)?.ok_or_else(unplanned)?;
    let sources = sourced(matches, store, environment, &ruled.sources, &target)?;
    let unpicked: Vec<RequestedServiceSpec> = (target.iter())
        .filter(|spec| !plan.pins.contains_key(&spec.name))
        .cloned()
        .collect();
    let mut pins = pin_tags(matches, &unpicked)?;
    pins.extend(
        (plan.pins.iter())
            .filter(|(name, _)| target.iter().any(|spec| spec.name == **name))
            .map(|(name, pin)| (name.clone(), pin.image.clone())),
    );
    let namespace = plan.namespace;
    let mounts = target.iter().any(named_mounts);
    let parents = parents(store, environment, &target);
    let _ = decide.send(Asked {
        mounts,
        provisioned: target
            .iter()
            .any(|spec| spec.volume_graph().has_mounted_provisioned_volume()),
        admissions: (parents.values())
            .filter_map(|parent| match parent {
                Parent::Signed { statement, .. } => SessionAdmission::of(statement),
                Parent::Missing { .. } => None,
            })
            .collect(),
    });
    let evidence = (evidence.join().ok().flatten())
        .filter(|evidence| evidence.entry.cluster == Some(enforcing.cluster));
    let relayed = evidence
        .as_ref()
        .is_some_and(|evidence| !evidence.answers_for_itself);
    let evidence =
        evidence.filter(|evidence| evidence.answers_for_itself || reader != Reader::Unread);
    let unweighed = relayed && evidence.is_none();
    if evidence.is_none() && mounts && decided.is_none() {
        crate::ui::warn(
            "Couldn't reach your servers to compare volumes with the version you approved, \
             so every volume shows in full and asks for your yes. Try again when they answer.",
        );
    }
    let before = bases(parents, &namespace, &evidence, enforcing.cluster);
    let minted = match birth::mint(
        &mut target,
        (&namespace, &plan.volumes, Some(&before)),
        now,
        |name| birth::nonce(&seed, name),
        |spec, name| {
            ruled
                .drafted
                .as_ref()
                .and_then(|draft| draft.births.get(name))
                .map_or_else(
                    || {
                        let listing = evidence.as_ref()?.listing.as_ref()?;
                        first_server(&listing.inventory, &namespace, spec)
                    },
                    |birth| birth.first_on,
                )
        },
    ) {
        Ok(minted) => minted,
        Err(_) if unweighed && form.is_some() => return Ok(Outcome::AskWithServersEvidence),
        Err(error) => {
            return Err(Error::caused(
                RpcErrorCode::InvalidArgument,
                "Can't sign this deploy",
                error,
            ));
        }
    };
    let held = evidence.as_ref().and_then(|evidence| {
        let listing = evidence.listing.as_ref()?;
        let unheard = (unanswered(&enforcing, evidence, listing).into_iter())
            .map(|(id, name)| {
                let why = listing.unheard.get(id).copied();
                (name, why.unwrap_or(ployz_core::Unheard::NoAnswer))
            })
            .collect();
        Some(Held::of(&namespace, &listing.containers, unheard))
    });
    let direct = evidence
        .as_ref()
        .is_some_and(|evidence| evidence.answers_for_itself);
    let adopted = birth::adopt(
        &mut target,
        (&namespace, &plan.volumes, held.as_ref().filter(|_| direct)),
        now,
        |name| birth::nonce(&seed, name),
    );
    let minted: ployz_core::authority::Births = minted.into_iter().chain(adopted).collect();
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
    let approved = match ApprovedChange::of(&target, &namespace, (&pins, &sources), &mounts) {
        Ok(approved) => approved,
        Err(ChangeError::Mounts(_)) if unweighed && form.is_some() => {
            return Ok(Outcome::AskWithServersEvidence);
        }
        Err(ChangeError::Digest(error)) => return Err(Error::command(error)),
        Err(ChangeError::Mounts(error)) => {
            return Err(Error::caused(
                RpcErrorCode::InvalidArgument,
                "Can't sign this deploy",
                error,
            ));
        }
    };
    show(&approved, flag(matches, "show-signed"));
    let removed = match names_removals {
        true => removals(&plan.changes),
        false => Vec::new(),
    };
    let moves = birth::moves(&target, &namespace, &before);
    let volumes = match moves.is_empty() {
        true => Vec::new(),
        false => {
            store
                .read(&ployz_store::VolumesQuery {
                    environment: environment.clone(),
                })?
                .volumes
        }
    };
    let replaced = moves
        .into_iter()
        .map(|moved| crate::handlers::key::Replaced {
            from: crate::handlers::key::lineage(&volumes, &moved.service, moved.from),
            service: moved.service,
            to: moved.to,
            from_name: moved.from_name,
            to_name: moved.to_name,
        })
        .collect();
    let forget_older = flag(matches, "forget-older");
    if forget_older {
        crate::ui::note(forgetting(&approved));
    }
    for row in picked(&picks) {
        crate::ui::note(crate::ui::escaped(&row));
    }
    let Ruled {
        signed: kept_signed,
        drafted: source,
        sources: built,
        ..
    } = ruled;
    let renewed_by_this_deploy = |pick: &Pick| {
        source
            .as_ref()
            .is_some_and(|drafted| drafted.rule.service(&pick.builder_service).is_some())
    };
    let selecting: Vec<&Pick> = (picks.iter())
        .filter(|pick| pick.signs || pick.refresh || renewed_by_this_deploy(pick))
        .collect();
    if let Some(pick) = selecting
        .iter()
        .find(|pick| pick.refresh && source.is_none())
    {
        return Err(Error::detailed(
            RpcErrorCode::InvalidArgument,
            format!(
                "{} needs its automatic deploys approved again to deploy this version. \
                 Deploy it from Ployz Cloud. Nothing deployed.",
                pick.builder_service
            ),
            json!({ "service": pick.builder_service }),
        ));
    }
    if approved.is_empty() && source.is_none() && selecting.is_empty() {
        if let (Some(form), Some(decided)) = (form, &decided)
            && (person_answers
                || !signs_unasked(
                    decided,
                    false,
                    (&approved, None, None),
                    store.again().switch("yes"),
                ))
        {
            if unweighed {
                return Ok(Outcome::AskWithServersEvidence);
            }
            form(&form_lines(
                (&namespace, &approved, None, &[]),
                None,
                (&picks, &plan.changes, &[]),
            ))?;
        }
        if form.is_none()
            && decided.is_none()
            && !removed.is_empty()
            && !flag(matches, "yes")
            && !crate::cli::approves_by_link(matches)
        {
            consent(
                (&namespace, &approved, None, &[]),
                (None, &removed),
                store.again().switch("yes"),
                |question, refusal, declined| crate::ui::confirm(question, refusal, declined),
            )?;
        }
        return Ok(Outcome::Done(Box::new(Some(DeviceApproval {
            versions: Vec::new(),
            version: plan.version,
            approved,
            rule: None,
            selected: Vec::new(),
            replaced: Vec::new(),
        }))));
    }
    let pushes = (source.as_ref())
        .filter(|drafted| on_push(&drafted.summary, &built))
        .map(|drafted| pushes(&drafted.summary));
    if let Some(drafted) = &source {
        super::super::github_rule::show(
            plan.environment.name.as_str(),
            &drafted.summary,
            pushes.is_some(),
        );
        for withdrawal in &drafted.withdrawals {
            super::super::github_rule::withdrawn(withdrawal);
        }
    }
    let picked_services: Vec<ServiceName> = (selecting.iter())
        .flat_map(|pick| pick.run_services.iter().cloned())
        .collect();
    for pick in &selecting {
        crate::ui::note(crate::ui::escaped(&format!(
            "Signs {} at {} for {} in {namespace}",
            pick.builder_service,
            pick.commit,
            listed(
                &pick
                    .run_services
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            ),
        )));
    }
    let signs_picks = !selecting.is_empty();
    let rule = source
        .as_ref()
        .map(|drafted| (&drafted.summary, drafted.change));
    let signed_at = match (form, &decided) {
        (Some(form), Some(decided)) => {
            let unasked = !person_answers
                && signs_unasked(
                    decided,
                    signs_picks,
                    (&approved, rule, pushes.as_deref()),
                    store.again().switch("yes"),
                );
            if !unasked {
                if unweighed {
                    return Ok(Outcome::AskWithServersEvidence);
                }
                let ruled: Vec<String> = (source.iter())
                    .flat_map(|drafted| {
                        super::super::github_rule::lines(
                            plan.environment.name.as_str(),
                            &drafted.summary,
                            pushes.is_some(),
                        )
                        .into_iter()
                        .chain(
                            (drafted.withdrawals.iter())
                                .map(super::super::github_rule::withdrawal_line),
                        )
                    })
                    .collect();
                form(&form_lines(
                    (
                        &namespace,
                        &approved,
                        rule.map(|(summary, _)| summary),
                        &picked_services,
                    ),
                    pushes.as_deref(),
                    (&picks, &plan.changes, &ruled),
                ))?;
            }
            Timestamp::now()
        }
        _ if decided.is_some() && !signs_picks => {
            let chosen = decided.as_ref().is_some_and(|decided| decided.chosen);
            #[expect(
                clippy::disallowed_methods,
                reason = "wording: an agent is told to check with its user before --yes"
            )]
            let agent = crate::ui::agent_issued();
            headless(
                (chosen, agent),
                (&approved, rule, pushes.as_deref()),
                store.again().switch("yes"),
            )?;
            Timestamp::now()
        }
        _ => consent(
            (
                &namespace,
                &approved,
                rule.map(|(summary, _)| summary),
                &picked_services,
            ),
            (pushes.as_deref(), &removed),
            store.again().switch("yes"),
            |question, refusal, declined| {
                if flag(matches, "yes") && !signs_picks {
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
                from: None,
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
                source: (change.source.as_ref()).map(|reviewed| reviewed.source.clone()),
            })
        })
        .collect::<Result<_, Error>>()?;
    let mut under: Vec<(AutoDeployRule, RuleBodyDigest)> = (kept_signed.iter())
        .filter_map(|signed| Some((signed.open().ok()?, RuleBodyDigest::of(signed))))
        .collect();
    let rule = source
        .map(|drafted| {
            let signed = signing.sign(&drafted.rule)?;
            under.insert(0, (drafted.rule, RuleBodyDigest::of(&signed)));
            Ok::<_, Error>(SavedRule {
                rule: Box::new(signed),
                births: drafted.births,
                prior: drafted.prior,
                withdrawals: (drafted.withdrawals.iter())
                    .map(|withdrawal| signing.sign(withdrawal))
                    .collect::<Result<_, _>>()?,
            })
        })
        .transpose()?;
    let selected = selecting
        .into_iter()
        .map(|pick| {
            let names = |(rule, _): &&(AutoDeployRule, RuleBodyDigest)| {
                rule.service(&pick.builder_service).is_some()
            };
            let Some((rule, digest)) = (under.iter().filter(names))
                .find(|(rule, _)| !rule.ended)
                .or_else(|| under.iter().find(names))
            else {
                return Err(unruled(pick));
            };
            let Some(github) = rule.source.github() else {
                return Err(unruled(pick));
            };
            if rule.namespace != namespace {
                return Err(unruled(pick));
            }
            let commit = ployz_core::authority::CommitSha::parse(pick.commit.as_str())
                .map_err(Error::command)?;
            signing.sign(&SelectedCommit {
                cluster: enforcing.cluster,
                namespace: rule.namespace.clone(),
                rule: rule.rule,
                generation: rule.generation,
                rule_body_sha256: *digest,
                repository_id: github.repository_id,
                commit,
                builder_service: pick.builder_service.clone(),
                run_services: pick.run_services.clone(),
                issued_at: signed_at,
                signer,
                proposal: None,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Outcome::Done(Box::new(Some(DeviceApproval {
        versions,
        version: plan.version,
        approved,
        rule,
        selected,
        replaced,
    }))))
}

fn unruled(pick: &Pick) -> Error {
    Error::detailed(
        RpcErrorCode::InvalidArgument,
        format!(
            "No automatic deploy rule builds {}, so this version can't deploy. Nothing deployed.",
            pick.builder_service
        ),
        json!({ "service": pick.builder_service }),
    )
}

/// Whether this Device's own `--at` named `pick`: its commit, for a Service it builds or
/// runs.
fn asked_for(pick: &Pick, at: &BTreeMap<ServiceName, CommitSha>) -> bool {
    pick.update
        || at.iter().any(|(service, commit)| {
            *commit == pick.commit
                && (pick.builder_service == *service || pick.run_services.contains(service))
        })
}

pub(super) fn picked(picks: &[Pick]) -> Vec<String> {
    let mut rows = Vec::new();
    for pick in picks {
        let commit = match &pick.running {
            Some(running) if *running != pick.commit => {
                format!("Commit {} → {}", running.short(), pick.commit.short())
            }
            _ => format!("Commit {}", pick.commit.short()),
        };
        rows.extend((pick.run_services.iter()).map(|service| format!("{service}  {commit}")));
        if pick.auto_deploy {
            rows.push("  Next push replaces it".to_owned());
        }
    }
    rows
}

pub(in crate::handlers) fn at(
    matches: &ArgMatches,
    store: &Store,
    (environment, services): (&EnvironmentRef, &[ServiceName]),
) -> Result<BTreeMap<ServiceName, CommitSha>, Error> {
    let Some(given) = matches.try_get_one::<String>("at").ok().flatten() else {
        return Ok(BTreeMap::new());
    };
    let [service] = services else {
        return Err(Error::usage(
            "Name one service to deploy at a commit, like: ployz deploy web --at 3f2a91c",
        ));
    };
    let prefix = commit_prefix(given)?;
    if let Ok(full) = CommitSha::parse(prefix.clone()) {
        return Ok(BTreeMap::from([(service.clone(), full)]));
    }
    let view = store.read(&RuleQuery {
        environment: environment.clone(),
        staged: true,
    })?;
    let source = (view.sources.iter())
        .find(|source| source.service == *service || source.shared_by.contains(service))
        .ok_or_else(|| {
            Error::detailed(
                RpcErrorCode::InvalidArgument,
                format!("{service} doesn't build from a repository, so it has no commit to pick"),
                json!({ "service": service }),
            )
        })?;
    let resolved: Resolved = super::super::github::read_repository(
        matches,
        "commit",
        &json!({ "repository": source.repository, "ref": prefix }),
    )?;
    match CommitSha::parse(resolved.sha) {
        Ok(full) if full.as_str().starts_with(&prefix) => {
            Ok(BTreeMap::from([(service.clone(), full)]))
        }
        _ => Err(Error::detailed(
            RpcErrorCode::NotFound,
            format!("No commit {prefix} in {}", source.repository),
            json!({ "service": service, "commit": prefix }),
        )),
    }
}

#[derive(serde::Deserialize)]
struct Resolved {
    sha: String,
}

fn commit_prefix(given: &str) -> Result<String, Error> {
    let prefix = given.trim().to_ascii_lowercase();
    if (4..=40).contains(&prefix.len()) && prefix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(prefix);
    }
    Err(Error::usage(
        "--at takes a commit SHA or its first digits, like 3f2a91c, or an image digest, like sha256:…",
    ))
}

/// An automatic deploy rule drafted for this Device to sign with a Deploy's versions.
struct Drafted {
    rule: AutoDeployRule,
    change: RuleChange,
    births: Births,
    prior: Option<RulePrior>,
    summary: RuleSummary,
    withdrawals: Vec<AutoDeployRule>,
}

#[derive(Default)]
struct Ruled {
    kept: Vec<AutoDeployRule>,
    signed: Vec<Signed<AutoDeployRule>>,
    drafted: Option<Drafted>,
    /// Where each Saved Git Service builds from, as this review stands.
    sources: Vec<RuleSourceView>,
    changed: Vec<ServiceName>,
    /// Why the rule couldn't be read for this review, when it couldn't.
    unread: Option<&'static str>,
}

impl Ruled {
    /// The specs of `target` this Device signs a version of: all but the Git Services that
    /// build under the rule that stands once the Deploy is admitted.
    fn building(
        &self,
        target: Option<Vec<RequestedServiceSpec>>,
    ) -> Result<Option<Vec<RequestedServiceSpec>>, Error> {
        let Some(target) = target else {
            return Ok(None);
        };
        let drafted = self.drafted.as_ref().map(|drafted| &drafted.rule);
        let replaced = |kept: &AutoDeployRule| {
            drafted.is_some_and(|drafted| drafted.rule == kept.rule)
                || (self.drafted.iter())
                    .flat_map(|drafted| &drafted.withdrawals)
                    .any(|withdrawal| withdrawal.rule == kept.rule)
        };
        let standing: Vec<(&AutoDeployRule, bool)> = (drafted.into_iter().map(|rule| (rule, true)))
            .chain(
                (self.drafted.iter())
                    .flat_map(|drafted| &drafted.withdrawals)
                    .map(|rule| (rule, true)),
            )
            .chain(
                self.kept
                    .iter()
                    .filter(|kept| !replaced(kept))
                    .map(|kept| (kept, false)),
            )
            .collect();
        let mut signed = Vec::new();
        for spec in target {
            let name = &spec.name;
            if !built(&spec) {
                signed.push(spec);
                continue;
            }
            let approved =
                (standing.iter()).any(|(rule, drafted)| self.approves(rule, *drafted, name));
            let Some(why) = self.unread else {
                if !approved {
                    signed.push(spec);
                }
                continue;
            };
            return Err(Error::detailed(
                RpcErrorCode::InvalidArgument,
                format!("{why}, so {name} can't build under it. Nothing deployed."),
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

fn source(
    matches: &ArgMatches,
    store: &Store,
    (environment, version, sourced): (&EnvironmentRef, &str, &[ServiceName]),
    refresh: &[ServiceName],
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
        signed: view.rules.clone(),
        drafted,
        sources: view.sources.clone(),
        changed: view.changed.clone(),
        unread: None,
    };
    let renews = || {
        (basis.sources.iter())
            .find(|source| refresh.contains(&source.service))
            .and_then(|source| {
                Some(PushBranch {
                    repository_id: source.repository_id,
                    branch: source.branch.clone()?,
                })
            })
    };
    let on = reopens(&basis, sourced)
        .or_else(renews)
        .map(SourceOn::Branch);
    if on.is_none() && source_need(&basis) == SourceNeed::None {
        return ruled(None);
    }
    let terms = |kept: Option<&AutoDeployRule>| {
        let kept_builder = kept
            .and_then(|kept| kept.source.github())
            .map(|kept| kept.builder.clone());
        RuleTerms {
            cluster: enforcing.cluster,
            machines: enforcing.machines.clone(),
            owner_id: 0,
            builder: match (&on, kept_builder) {
                (None, Some(kept)) => kept,
                (Some(_), _) | (None, None) => Builder::pinned(),
            },
            platform: renewed_platform(kept),
            new_rule: RuleId::from_bytes(*seed),
            issued_at,
            signer,
        }
    };
    let mut rule = match source_rule(&mut basis, &terms, on.as_ref()) {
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
    let kept = basis.kept_branch(github.repository_id, &github.branch);
    let change = match &kept {
        Some(kept) if !kept.ended => {
            let builder =
                |rule: &AutoDeployRule| rule.source.github().map(|github| github.builder.clone());
            match kept.services == rule.services && builder(kept) == builder(&rule) {
                true => RuleChange::Renews,
                false => RuleChange::Widens,
            }
        }
        _ => RuleChange::Creates,
    };
    let summary = rule.summary(&basis);
    let prior = kept.map(|kept| RulePrior {
        rule: kept.rule,
        generation: kept.generation,
    });
    let withdrawals = rule.withdrawals(&basis);
    ruled(Some(Drafted {
        prior,
        births: basis.minted,
        rule,
        change,
        summary,
        withdrawals,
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
    use ployz_core::authority::RowRisk;
    let say = |line: String| crate::ui::note(crate::ui::escaped(&line));
    let shown: Vec<&ApprovedChange> = (approved.iter())
        .filter(|change| exact || !change.summary.is_unchanged())
        .collect();
    let width = (shown.iter())
        .map(|change| change.summary.service.as_str().chars().count())
        .max()
        .unwrap_or(0);
    let mut risky: Vec<_> = (shown.iter())
        .flat_map(|change| {
            (change.summary.rows.iter())
                .filter(|row| row.risk != RowRisk::None)
                .map(move |row| (change, row))
        })
        .collect();
    risky.sort_by_key(|(_, row)| row.risk);
    for (change, row) in risky {
        let tone = match row.risk {
            RowRisk::Loss => crate::ui::Tone::Bad,
            RowRisk::Warning | RowRisk::None => crate::ui::Tone::Change,
        };
        let line = format!(
            "! {:<width$}  {}",
            change.summary.service.as_str(),
            row_words(row)
        );
        crate::ui::note(tone.paint(crate::ui::escaped(&line)));
    }
    for change in &shown {
        let summary = &change.summary;
        let mut name = summary.service.to_string();
        for row in summary.rows.iter().filter(|row| row.risk == RowRisk::None) {
            let line = format!("  {name:<width$}  {}", row_words(row));
            match row.shows {
                ployz_core::authority::RowShows::Note => {
                    crate::ui::note(crate::ui::Tone::Muted.paint(crate::ui::escaped(&line)));
                }
                ployz_core::authority::RowShows::Value { .. }
                | ployz_core::authority::RowShows::Chips { .. }
                | ployz_core::authority::RowShows::Configs { .. }
                | ployz_core::authority::RowShows::Ports { .. } => say(line),
            }
            name.clear();
        }
        if let Some(reviewed) = &summary.source {
            let source = &reviewed.source;
            say(format!(
                "  {name:<width$}  Source  {} on {} at {}",
                reviewed.repository,
                source.git_ref,
                source.commit.short()
            ));
        }
        if exact {
            show_signed(summary, width);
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

fn rows(approved: &[ApprovedChange]) -> Vec<String> {
    let mut lines = Vec::new();
    for change in approved
        .iter()
        .filter(|change| !change.summary.is_unchanged())
    {
        let summary = &change.summary;
        for row in &summary.rows {
            let mark = match row.risk {
                ployz_core::authority::RowRisk::None => ' ',
                ployz_core::authority::RowRisk::Loss | ployz_core::authority::RowRisk::Warning => {
                    '!'
                }
            };
            lines.push(format!("{mark} {}  {}", summary.service, row_words(row)));
        }
        if let Some(reviewed) = &summary.source {
            lines.push(format!(
                "  {}  Source  {} on {} at {}",
                summary.service,
                reviewed.repository,
                reviewed.source.git_ref,
                reviewed.source.commit.short()
            ));
        }
    }
    lines
}

fn row_words(row: &ployz_core::authority::SummaryRow) -> String {
    use ployz_core::authority::{DiffSign, RowShows, VariableChange};
    let mark = |mark: Option<VariableChange>| match mark {
        None => "",
        Some(VariableChange::Added) => "+",
        Some(VariableChange::Changed) => "~",
        Some(VariableChange::Removed) => "-",
    };
    let shows = match &row.shows {
        RowShows::Value {
            before,
            after,
            digest,
            ..
        } => {
            let mut words = match before {
                Some(before) => format!("{before} → {after}"),
                None => after.clone(),
            };
            if let Some(digest) = digest {
                words.push_str(&format!("  {}", crate::ui::short_image_digest(digest)));
            }
            words
        }
        RowShows::Chips { chips } => (chips.iter())
            .map(|chip| {
                let lock = if chip.sealed { "sealed " } else { "" };
                format!("{lock}{}{}", mark(chip.mark), chip.text)
            })
            .collect::<Vec<_>>()
            .join("  "),
        RowShows::Configs { files } => (files.iter())
            .map(|file| {
                let changed = (file.lines.iter())
                    .filter(|line| matches!(line.sign, DiffSign::Added | DiffSign::Removed))
                    .count();
                match (file.mark, changed) {
                    (Some(VariableChange::Changed), 1) => format!("~{} (1 line)", file.name),
                    (Some(VariableChange::Changed), lines) if lines > 0 => {
                        format!("~{} ({lines} lines)", file.name)
                    }
                    (mark_of, _) => format!("{}{}", mark(mark_of), file.name),
                }
            })
            .collect::<Vec<_>>()
            .join("  "),
        RowShows::Ports { ports } => (ports.iter())
            .map(|port| {
                format!(
                    "{}{}:{} → {}/{}",
                    mark(port.mark),
                    port.hostname,
                    port.public,
                    port.container,
                    port.protocol
                )
            })
            .collect::<Vec<_>>()
            .join("  "),
        RowShows::Note => String::new(),
    };
    let mut words = String::new();
    if let Some(subject) = &row.subject {
        words.push_str(subject);
        words.push_str("  ");
    }
    words.push_str(&row.label);
    if !shows.is_empty() {
        words.push_str("  ");
        words.push_str(&shows);
    }
    words
}

fn show_signed(summary: &ployz_core::authority::ChangeSummary, width: usize) {
    use ployz_core::authority::{VariableChange, VariablePart, shown::Shown};
    let say = |line: String| crate::ui::note(crate::ui::escaped(&line));
    let row = |label: &str, value: String| say(format!("  {:width$}  {label:<10} {value}", ""));
    if summary.source.is_none() {
        let image = &summary.image;
        let mut shown = image.repository.clone();
        if let Some(tag) = &image.tag {
            shown = format!("{shown}:{tag}");
        }
        if let Some(digest) = &image.digest {
            shown = format!("{shown} (sha256:{digest})");
        }
        row("Image", shown);
    }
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
    for (label, value) in [
        ("Placement", &summary.placement),
        ("Command", &summary.command),
        ("Health", &summary.health),
    ] {
        if let Some(value) = value {
            row(label, value.clone());
        }
    }
    for (index, host) in summary.host.iter().enumerate() {
        row(if index == 0 { "Host" } else { "" }, host.clone());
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

const ONLY_A_PERSON_APPROVES_BUILDS: &str = "This approves builds from GitHub on your servers, \
     and only a person can: they approve this deploy by link.";

const DEFAULT_ALLOW: &str = "This deploy signs your changes with this computer's key. You're \
     allowed to do this. Continue with --yes if that's what the user wants, or show this to the \
     user first. To deploy without asking, an owner or admin sets the Environment's Agent \
     deploys to Allow: ployz env asks --agent-deploys allow. Nothing deployed.";

const DEFAULT_YES: &str = "This deploy signs your changes with this computer's key. Without a \
     terminal, run it again with --yes. Nothing deployed.";

#[derive(Serialize)]
pub(super) struct Preview {
    #[serde(flatten)]
    decision: Decision,
    /// A headless run that signs anything stops for `--yes`: an allow nobody chose, or a rule it signs.
    needs_yes: bool,
    automatic_deploys: Option<RuleChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pushes: Vec<String>,
}

impl Preview {
    pub(super) fn say(&self) {
        crate::ui::stream(format_args!(
            "Decision: {}. {}",
            self.decision.effect.as_str(),
            self.decision.reason
        ));
        if self.needs_yes && self.decision.effect == Effect::Allow {
            crate::ui::stream("Without a terminal it stops for --yes.");
        }
        if let Some(change) = self.automatic_deploys
            && change.widens()
            && !self.pushes.is_empty()
        {
            crate::ui::stream(format_args!(
                "Turns on automatic deploys: every push to {} deploys.",
                self.pushes.join(", ")
            ));
        }
    }
}

pub(super) fn preview(
    matches: &ArgMatches,
    store: &Store,
    (environment, plan): (&EnvironmentRef, &ployz_store::PlanView),
) -> Result<Preview, Error> {
    let view = store
        .read(&RuleQuery {
            environment: environment.clone(),
            staged: true,
        })
        .ok();
    let automatic_deploys = view.as_ref().and_then(RuleView::signs);
    let pushes = view.as_ref().map(pushed).unwrap_or_default();
    let mut decision = decision(store, &plan.environment, &plan.changes)?;
    let keyed = silent::key(matches)?.is_some();
    if keyed
        && automatic_deploys.is_some_and(RuleChange::widens)
        && decision.effect == Effect::Allow
    {
        decision = keyed_rule(!pushes.is_empty());
    }
    Ok(Preview {
        needs_yes: !keyed
            && decision.effect == Effect::Allow
            && (!decision.chosen || automatic_deploys.is_some()),
        decision,
        automatic_deploys,
        pushes,
    })
}

fn pushed(view: &RuleView) -> Vec<String> {
    let live: Vec<(u64, String)> = (view.basis().kept().iter())
        .filter(|kept| !kept.ended)
        .filter_map(|kept| kept.source.github())
        .map(|github| (github.repository_id, github.branch.clone()))
        .collect();
    (view.sources.iter())
        .filter(|source| source.auto_deploy != Some(false))
        .filter_map(|source| {
            let branch = source.branch.as_deref()?;
            let ruled =
                live.is_empty() || live.contains(&(source.repository_id, branch.to_owned()));
            ruled.then(|| format!("{branch} of {}", source.repository))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn keyed_rule(on_push: bool) -> Decision {
    Decision {
        effect: Effect::Ask,
        reason: match on_push {
            true => ployz_store::ONLY_A_PERSON_SIGNS_RULES,
            false => ONLY_A_PERSON_APPROVES_BUILDS,
        }
        .to_owned(),
        rule: None,
        chosen: false,
    }
}

fn unasked(matches: &ArgMatches) -> bool {
    crate::ui::unasked().is_some()
        && !flag(matches, "forget-older")
        && !flag(matches, "yes")
        && !crate::cli::approves_by_link(matches)
}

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

fn refused(decision: &Decision) -> Result<(), Error> {
    match decision.effect {
        Effect::Allow => Ok(()),
        Effect::Ask => Err(Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!("{} A person deploys it from a link.", decision.reason),
            json!({ "decision": "ask" }),
        )),
        Effect::Deny => Err(Error::detailed(
            RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
            format!("{} Nothing deployed.", decision.reason),
            json!({ "decision": "deny" }),
        )),
    }
}

fn removals(changes: &[NodeChange]) -> Vec<String> {
    (changes.iter())
        .filter(|change| change.lifecycle == ployz_core::config::ReviewLifecycleKind::Delete)
        .map(|change| change.name.clone())
        .collect()
}

pub(super) fn removals_need_yes(
    matches: &ArgMatches,
    store: &Store,
    environment: &EnvironmentRef,
    agent: bool,
) -> Result<(), Error> {
    if agent
        || crate::ui::unasked().is_none()
        || flag(matches, "yes")
        || crate::ci_key::from_env().is_some()
        || store.local().is_some() && no_servers(matches)
    {
        return Ok(());
    }
    let plan = store.read(&PlanQuery {
        reapply: Vec::new(),
        environment: environment.clone(),
        services: Vec::new(),
        target: false,
        deployment: None,
        at: BTreeMap::new(),
    })?;
    let removed = removals(&plan.changes);
    if removed.is_empty() {
        return Ok(());
    }
    Err(Error::detailed(
        RpcErrorCode::from(crate::ui::ALLOWED_NEEDS_CONFIRM),
        format!(
            "This deploy removes {}. Without a terminal, run it again with --yes. Nothing \
             deployed.",
            listed(&removed)
        ),
        json!({ "decision": "allow", "removes": removed }),
    )
    .hint(Hint::from(store.again().switch("yes"))))
}

fn no_servers(matches: &ArgMatches) -> bool {
    let Ok(config) = crate::handlers::config_path(matches) else {
        return false;
    };
    crate::connect::resolve_connections(
        &config,
        crate::cli::connection(matches),
        matches
            .try_get_one::<String>("context")
            .ok()
            .flatten()
            .map(String::as_str),
        &ployz_core::MachineLayout::production().socket(),
    )
    .is_err()
}

/// `agent` when a coding agent or the agent login runs this, whose words differ from a person's.
fn headless(
    (chosen, agent): (bool, bool),
    (approved, rule, pushes): (
        &[ApprovedChange],
        Option<(&RuleSummary, RuleChange)>,
        Option<&str>,
    ),
    yes: Rerun,
) -> Result<(), Error> {
    let marked = marked(approved, rule.map(|(summary, _)| summary));
    if !marked.is_empty() {
        return Err(Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "This deploy uses data only a person can approve: {}. A person approves it by \
                 link.",
                marked.join("; ")
            ),
            json!({ "decision": "ask", "confirm": marked }),
        ));
    }
    let Some((summary, change)) = rule else {
        return match chosen {
            true => Ok(()),
            false => Err(Error::detailed(
                RpcErrorCode::from(crate::ui::ALLOWED_NEEDS_CONFIRM),
                if agent { DEFAULT_ALLOW } else { DEFAULT_YES },
                json!({ "decision": "allow" }),
            )
            .hint(Hint::from(yes))),
        };
    };
    let services: Vec<&str> = (summary.services.iter())
        .map(|service| service.name.as_str())
        .collect();
    let services = services.join(", ");
    let from = built_from(summary);
    let what = match (pushes, change == RuleChange::Creates) {
        (Some(pushes), true) => format!(
            "This turns on automatic deploys: {pushes} builds and runs {services} on your servers."
        ),
        (Some(pushes), false) => format!(
            "This changes automatic deploys: {pushes} builds and runs {services} on your servers."
        ),
        (None, true) => {
            format!("This approves builds of {services} from {from} on your servers.")
        }
        (None, false) => {
            format!("This changes the approved builds of {services} from {from} on your servers.")
        }
    };
    Err(Error::detailed(
        RpcErrorCode::from(crate::ui::ALLOWED_NEEDS_CONFIRM),
        match agent {
            true => format!(
                "{what} You're allowed to do this. Continue with --yes if that's what the user \
                 wants, or show this to the user first. Nothing deployed."
            ),
            false => {
                format!("{what} Without a terminal, run it again with --yes. Nothing deployed.")
            }
        },
        json!({
            "decision": "allow",
            "automatic_deploys": change,
            "services": services,
            "pushes": pushes,
        }),
    )
    .hint(Hint::from(yes)))
}

fn services<'a>(
    approved: &'a [ApprovedChange],
    rule: Option<&'a RuleSummary>,
    picked: &'a [ServiceName],
) -> Vec<&'a str> {
    match (approved, rule) {
        ([], Some(rule)) => (rule.services.iter())
            .map(|service| service.name.as_str())
            .collect(),
        ([], None) => picked.iter().map(ServiceName::as_str).collect(),
        _ => (approved.iter())
            .map(|change| change.service.as_str())
            .collect(),
    }
}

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

fn on_push(rule: &RuleSummary, sources: &[RuleSourceView]) -> bool {
    let built: Vec<&RuleSourceView> = (sources.iter())
        .filter(|source| (rule.services.iter()).any(|service| service.name == source.service))
        .collect();
    match built.as_slice() {
        [] => true,
        built => built.iter().any(|source| source.auto_deploy != Some(false)),
    }
}

fn built_from(rule: &RuleSummary) -> String {
    match &rule.source {
        ployz_core::authority::SourceSummary::Github {
            repository, branch, ..
        } => format!("{branch} of {repository}"),
        ployz_core::authority::SourceSummary::Registry { repository } => repository.to_string(),
    }
}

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
/// naming `yes`, the same deploy with `--yes`; a person who says no deploys nothing. A yes
/// answers with the time it was given, which every version signed for it carries, so a
/// forget reaches each version signed before the yes, not only those signed before the
/// prompt.
fn consent(
    (namespace, approved, rule, picked): (
        &Namespace,
        &[ApprovedChange],
        Option<&RuleSummary>,
        &[ServiceName],
    ),
    (pushes, removed): (Option<&str>, &[String]),
    yes: Rerun,
    mut confirm: impl FnMut(&str, &dyn Fn(Unasked) -> Error, &'static str) -> Result<(), Error>,
) -> Result<Timestamp, Error> {
    let services = services(approved, rule, picked);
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
    let pushes = pushes.map_or_else(String::new, |pushes| format!(", then {pushes}"));
    let changed: Vec<&str> = match approved {
        [] => services.clone(),
        _ => (approved.iter())
            .filter(|change| !change.summary.is_unchanged())
            .map(|change| change.service.as_str())
            .collect(),
    };
    let question = match (changed.as_slice(), removed) {
        (_, []) => format!("Deploy {} to {namespace}{pushes}?", services.join(", ")),
        ([], _) => format!("Remove {} from {namespace}{pushes}?", listed(removed)),
        _ => format!(
            "Deploy {} and remove {} in {namespace}{pushes}?",
            changed.join(", "),
            listed(removed)
        ),
    };
    confirm(
        &question,
        &refusal,
        "Cancelled. Nothing signed or deployed.",
    )?;
    Ok(Timestamp::now())
}

fn signs_unasked(
    decided: &Decision,
    signs_picks: bool,
    signs: (
        &[ApprovedChange],
        Option<(&RuleSummary, RuleChange)>,
        Option<&str>,
    ),
    yes: Rerun,
) -> bool {
    decided.effect == Effect::Allow
        && !signs_picks
        && headless((decided.chosen, true), signs, yes).is_ok()
}

fn form_lines(
    (namespace, approved, rule, picked): (
        &Namespace,
        &[ApprovedChange],
        Option<&RuleSummary>,
        &[ServiceName],
    ),
    pushes: Option<&str>,
    (picks, changes, ruled): (&[Pick], &[NodeChange], &[String]),
) -> Vec<String> {
    let pushes = pushes.map_or_else(String::new, |pushes| format!(", then {pushes}"));
    use ployz_core::config::{EnvironmentNodeType, ReviewLifecycleKind};
    let removed: Vec<String> = (changes.iter())
        .filter(|change| change.lifecycle == ReviewLifecycleKind::Delete)
        .map(|change| change.name.to_string())
        .collect();
    let mut services: Vec<&str> = (approved.iter())
        .filter(|change| !change.summary.is_unchanged())
        .map(|change| change.service.as_str())
        .collect();
    if services.is_empty() {
        services = (changes.iter())
            .filter(|change| {
                change.node.node_type == EnvironmentNodeType::Service
                    && change.lifecycle != ReviewLifecycleKind::Delete
            })
            .map(|change| change.name.as_str())
            .collect();
    }
    if services.is_empty() && removed.is_empty() {
        services = self::services(approved, rule, picked);
    }
    let mut lines = vec![match (services.is_empty(), removed.is_empty()) {
        (true, true) => format!("Deploy to {namespace}{pushes}?"),
        (false, true) => format!("Deploy {} to {namespace}{pushes}?", services.join(", ")),
        (true, false) => format!("Remove {} from {namespace}{pushes}?", removed.join(", ")),
        (false, false) => format!(
            "Deploy {} and remove {} in {namespace}{pushes}?",
            services.join(", "),
            removed.join(", ")
        ),
    }];
    lines.extend(removed.iter().map(|name| format!("{name} (delete)")));
    lines.extend(rows(approved));
    lines.extend(ruled.iter().cloned());
    lines.extend(self::picked(picks));
    let marked = marked(approved, rule);
    if !marked.is_empty() {
        lines.push("Needs your yes:".to_owned());
        lines.extend(marked.iter().map(|line| format!("  {line}")));
    }
    lines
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

struct Asked {
    mounts: bool,
    provisioned: bool,
    admissions: Vec<SessionAdmission>,
}

struct Evidence {
    entry: Member,
    /// The entry's receipt for each version a session got admitted there, and the
    /// Members whose receipts it takes. Cloud vouches for neither.
    admitted: Vec<(SessionAdmission, ReceiptProof)>,
    receipts: Option<ReceiptTrust>,
    answers_for_itself: bool,
    /// Each Server this route knew of, by the name it reports.
    names: BTreeMap<MachineId, String>,
    listing: Option<Listing>,
}

struct Listing {
    inventory: Vec<MachineObservation>,
    /// The Servers whose listing came back.
    answered: BTreeSet<MachineId>,
    unheard: BTreeMap<MachineId, ployz_core::Unheard>,
    containers: Vec<ContainerObservation>,
}

fn evidence(matches: &ArgMatches, decided: &std::sync::mpsc::Receiver<Asked>) -> Option<Evidence> {
    let context = matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let runtime = super::super::runtime().ok()?;
    let (mut client, mut machines, details, answers_for_itself) = runtime.block_on(async {
        tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut client = route::connect_full(matches, context).await.ok()?;
            // The entry the dial confirmed, which every read below goes through.
            let entry = client.entry_machine()?;
            let answers_for_itself = client.answers_for_itself(&entry);
            let to = MachineTarget::from(&entry);
            let inspect = Call::once().to(&to);
            let details = client
                .call_shared::<op::Inspect>(InspectRequest::default(), inspect)
                .await
                .ok()?;
            let machines = client.machines().await.ok()?;
            Some((client, machines, details, answers_for_itself))
        })
        .await
        .ok()
        .flatten()
    })?;
    let names = (machines.iter())
        .map(|seen| (seen.machine.id, seen.machine.name.to_string()))
        .collect();
    let unlinked: BTreeSet<MachineId> = (crate::deploy::dead_links(&machines, None).into_iter())
        .map(|link| link.machine)
        .collect();
    let reported_full: BTreeSet<MachineId> = (machines.iter())
        .filter(|seen| (seen.machine.runtime.docker_disk()).is_some_and(|disk| disk.nearly_full))
        .map(|seen| seen.machine.id)
        .collect();
    let asked = decided.recv().ok();
    let (admitted, receipts) = match &asked {
        Some(asked) if !asked.admissions.is_empty() => {
            let answer = runtime
                .block_on(client.admitted(asked.admissions.clone()))
                .unwrap_or_default();
            let admitted = (asked.admissions.iter().copied().zip(answer.admitted))
                .filter_map(|(admission, held)| Some((admission, held?.receipt)))
                .collect();
            (admitted, answer.trust)
        }
        Some(_) | None => (Vec::new(), None),
    };
    let listing = if let Some(asked) = asked.filter(|asked| asked.mounts) {
        let (live, down_with_full_disk) = runtime.block_on(async {
            tokio::join!(
                client.live_services_from(&machines, EnvironmentValues::Redacted),
                client.down_with_full_disk(&machines)
            )
        });
        let live = live.ok()?.containers;
        if asked.provisioned {
            runtime.block_on(client.observe_machine_storage(&mut machines));
            let entry = client.entry_machine();
            machines.sort_by_key(|server| (Some(server.machine.id) != entry, server.machine.id));
        }
        Some(Listing {
            inventory: machines,
            answered: (live.successes.iter())
                .map(|success| success.machine_id)
                .collect(),
            unheard: (reported_full.iter())
                .map(|id| (*id, ployz_core::Unheard::ReportedFull))
                .chain(live.failures.iter().map(|failure| {
                    let link_down = unlinked.contains(&failure.machine_id);
                    let why = ployz_core::Unheard::of(&failure.error, link_down)
                        .or_reported_full(reported_full.contains(&failure.machine_id));
                    (failure.machine_id, why)
                }))
                .chain(
                    down_with_full_disk
                        .into_iter()
                        .map(|id| (id, ployz_core::Unheard::DiskFull)),
                )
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
        admitted,
        receipts,
        answers_for_itself,
        names,
        listing,
    })
}

fn parents(
    store: &Store,
    environment: &EnvironmentRef,
    target: &[RequestedServiceSpec],
) -> BTreeMap<ServiceName, Parent> {
    store
        .read(&ParentQuery {
            environment: environment.clone(),
            services: target.iter().map(|spec| spec.name.clone()).collect(),
        })
        .map(|parents| parents.services)
        .unwrap_or_default()
}

fn bases(
    parents: BTreeMap<ServiceName, Parent>,
    namespace: &Namespace,
    evidence: &Option<Evidence>,
    cluster: SealingPublicKey,
) -> BTreeMap<ServiceName, Before> {
    parents
        .into_iter()
        .map(|(service, parent)| {
            let before = match parent {
                Parent::Missing { deployed: false } => Before::New,
                Parent::Missing { deployed: true } => Before::Unknown(Unknown::NoRecord),
                Parent::Signed {
                    statement, spec, ..
                } => match evidence {
                    None => Before::Claimed(Unknown::Unread, spec),
                    Some(evidence) => {
                        let mut statement = statement;
                        // A receipt the version already carries stands: the entry may
                        // no longer hold one, or not answer.
                        if statement.admission.is_none() {
                            statement.admission =
                                SessionAdmission::of(&statement).and_then(|asked| {
                                    (evidence.admitted.iter())
                                        .find(|(admission, _)| *admission == asked)
                                        .map(|(_, receipt)| Box::new(*receipt))
                                });
                        }
                        Approved::verify(
                            &statement,
                            (*spec).clone(),
                            (&evidence.entry.trusted, cluster),
                            (namespace, &service),
                            evidence.receipts.as_ref(),
                        )
                        .map_or(Before::Claimed(Unknown::Unchecked, spec), Before::Approved)
                    }
                },
            };
            (service, before)
        })
        .collect()
}

/// Each Server the probe or `evidence`'s route knew of whose listing didn't come back, by
/// name. The two may enter through different Servers, so either roster may miss one.
fn unanswered<'a>(
    enforcing: &'a Enforcing,
    evidence: &'a Evidence,
    listing: &Listing,
) -> Vec<(&'a MachineId, String)> {
    let known: BTreeSet<&MachineId> = (enforcing.machines.iter())
        .chain(evidence.names.keys())
        .collect();
    known
        .into_iter()
        .filter(|id| !listing.answered.contains(id))
        .map(|id| {
            let name = (enforcing.names.get(id))
                .or_else(|| evidence.names.get(id))
                .map_or_else(|| id.to_string(), Clone::clone);
            (id, name)
        })
        .collect()
}

/// Whether `spec` mounts a named volume, which [`Mounts::lines`] checks.
fn named_mounts(spec: &RequestedServiceSpec) -> bool {
    spec.volume_graph()
        .mounted_volumes()
        .any(|volume| volume.source.docker_volume_name().is_some())
}

fn unplanned() -> Error {
    Error::coded(
        RpcErrorCode::Unsupported,
        "This Config Store can't plan a deploy for a device to approve. Upgrade it, then \
         deploy again.",
    )
}

fn sourced(
    matches: &ArgMatches,
    store: &Store,
    environment: &EnvironmentRef,
    views: &[RuleSourceView],
    target: &[RequestedServiceSpec],
) -> Result<BTreeMap<ServiceName, ReviewedSource>, Error> {
    let built: Vec<&RequestedServiceSpec> = target.iter().filter(|spec| built(spec)).collect();
    if built.is_empty() {
        return Ok(BTreeMap::new());
    }
    let states = store
        .read(&SourcesQuery {
            environment: environment.clone(),
        })?
        .sources;
    built
        .into_iter()
        .map(|spec| {
            let name = &spec.name;
            let refused = |message: String| {
                Error::detailed(
                    RpcErrorCode::Unavailable,
                    message,
                    json!({ "service": name }),
                )
            };
            let Some(view) = views.iter().find(|view| view.service == *name) else {
                return Err(refused(format!(
                    "{name} runs another service's build, which no automatic deploy rule \
                     covers. Turn on Deploy every push, then deploy again."
                )));
            };
            let latest = (states.iter())
                .filter(|state| {
                    state.service == view.service
                        && state.repository_id.get() == view.repository_id
                        && view.branch.as_deref() == Some(state.branch.as_str())
                })
                .find_map(|state| state.latest.as_ref())
                .map(|latest| latest.sha.as_str().to_owned())
                .or_else(|| branch_head(matches, view))
                .and_then(|sha| ployz_core::authority::CommitSha::parse(sha.as_str()).ok());
            let Some(commit) = latest else {
                return Err(refused(format!(
                    "No commit of {name}'s branch is known yet. Try again in a moment."
                )));
            };
            let source = SignedSource::of(view, spec, commit).map_err(Error::command)?;
            let repository = view.repository.clone();
            Ok((name.clone(), ReviewedSource { repository, source }))
        })
        .collect()
}

fn branch_head(matches: &ArgMatches, view: &RuleSourceView) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Commits {
        commits: Vec<Resolved>,
    }
    let branch = view.branch.as_deref()?;
    let listed: Commits = super::super::github::read_repository(
        matches,
        "commits",
        &json!({ "repository": view.repository, "branch": branch }),
    )
    .ok()?;
    listed.commits.into_iter().next().map(|commit| commit.sha)
}

/// The plan's target when a Device can sign every spec it ships, once its tags are pinned.
pub(super) fn signable(
    target: Option<Vec<RequestedServiceSpec>>,
) -> Result<Vec<RequestedServiceSpec>, Error> {
    let target = target.ok_or_else(unplanned)?;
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
pub(in crate::handlers) fn pin_tags(
    matches: &ArgMatches,
    target: &[RequestedServiceSpec],
) -> Result<BTreeMap<ServiceName, String>, Error> {
    let tagged: Vec<_> = target
        .iter()
        .filter(|spec| !content_addressed(&spec.container.image) && !built(spec))
        .collect();
    if tagged.is_empty() {
        return Ok(BTreeMap::new());
    }
    let unique: BTreeSet<&str> = tagged
        .iter()
        .map(|spec| spec.container.image.as_str())
        .collect();
    let unique_list: Vec<&str> = unique.into_iter().collect();
    let lookups = unique_list.iter().map(|image| pin_public(image));
    let found = super::super::runtime()?.block_on(futures_util::future::join_all(lookups));
    let mut resolved = BTreeMap::new();
    for (image, result) in unique_list.into_iter().zip(found) {
        match result {
            Ok(pin) => {
                resolved.insert(image, pin.as_str().to_owned());
            }
            Err(error) => {
                if let Some(spec) = tagged.iter().find(|spec| spec.container.image == image) {
                    return Err(unpinnable(matches, spec, error));
                }
            }
        }
    }
    Ok(tagged
        .into_iter()
        .filter_map(|spec| {
            resolved
                .get(spec.container.image.as_str())
                .map(|pin| (spec.name.clone(), pin.clone()))
        })
        .collect())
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

pub(in crate::handlers) fn awaits_recovery(names: &[String], what: &str) -> Error {
    Error::coded(
        RpcErrorCode::Unavailable,
        format!(
            "{} {} waiting for the cluster's key, so this device can't sign {what}. Give it the key from this computer, then try again.",
            names.join(", "),
            if names.len() == 1 { "is" } else { "are" },
        ),
    )
    .hint(Hint::Next(crate::recovery_copy::RECOVER_LINE.to_owned()))
}

/// What the Servers say about checking what this device signs.
#[derive(Debug, PartialEq)]
pub(in crate::handlers) enum Probe {
    Signing(Enforcing),
    /// None reported the Cluster's Sealing key.
    NoClusterKey,
    AwaitsRecovery(Vec<String>),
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
        .filter(|observed| observed.invites_rpc())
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
        let waiting: Vec<_> = observed
            .iter()
            .map(|observed| &observed.machine)
            .filter(|machine| {
                matches!(
                    machine.runtime.sealing,
                    Some(ployz_core::Sealing::AwaitsRecovery { .. })
                )
            })
            .map(|machine| machine.name.to_string())
            .collect();
        return if waiting.is_empty() {
            Probe::NoClusterKey
        } else {
            Probe::AwaitsRecovery(waiting)
        };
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
    let mut cannot_check_picks = Vec::new();
    for machine in observed.iter().map(|observed| &observed.machine) {
        if machine.runtime.claim(SELECTED_COMMIT_CAPABILITY) != Claim::Advertises {
            cannot_check_picks.push(machine.name.to_string());
        }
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
    for names in [
        &mut behind.outdated,
        &mut behind.unverified,
        &mut cannot_check_picks,
    ] {
        names.sort_unstable();
        names.dedup();
    }
    Probe::Signing(Enforcing {
        cluster,
        machines,
        names,
        behind,
        cannot_check_picks,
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
