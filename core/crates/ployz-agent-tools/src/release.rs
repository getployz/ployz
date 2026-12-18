//! Tools that move Staged changes on: review them, discard them, deploy them
//! or save them for the next deploy.

use std::collections::BTreeMap;

use ployz_core::config::{ChangeKind, EnvironmentNodeType, ReviewLifecycleKind};
use ployz_core::{ConfigName, ServiceName};
use serde_json::{Value, json};

use super::deployment::{follow_call, redeploy};
use super::input::tool_input;
use super::machine::{Cx, DiffVerb, Effect, Stop, Tool, store, written};
use super::refusal::Refusal;
use super::step::{Ask, CloudQuery, Gate, version_for_loss};
use ployz_store::catalog::NODE_NAME;
use ployz_store::{
    Admit, BatchCommand, CommitSha, Deploy, DiffQuery, Discard, DomainChange, Latest, NodeChange,
    ONLY_A_PERSON_SIGNS_RULES, Publish, RuleQuery, ServicesQuery, SettingPath, VolumeName, Written,
};

/// The longest value a review line shows before it cuts.
const VALUE_CHARS: usize = 80;

tool_input! {
    pub(crate) struct Review {
        @place(named),
    }
}

impl Tool for Review {
    const NAME: &'static str = "review";
    const TITLE: &'static str = "Review staged changes";
    const DESCRIPTION: &'static str = "Show what the next deploy would apply: each staged change as a line, what it destroys, broken references and the latest Saved revision. Also gives the decision (allow, ask or deny), whether it turns on automatic deploys, the automatic deploy rules and whether each is on, and the version to pin a deploy to.";
    const EFFECT: Effect = Effect::Read;

    fn example() -> Value {
        json!({ "environment": "staging" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut answers = cx
            .read(vec![
                store(&DiffQuery {
                    environment: scope.clone(),
                })?,
                store(&RuleQuery {
                    environment: scope.clone(),
                    staged: true,
                })?,
                store(&RuleQuery {
                    environment: scope.clone(),
                    staged: false,
                })?,
            ])?
            .into_iter();
        let diff = cx.view::<DiffQuery>(answers.next())?;
        let rule = cx.view::<RuleQuery>(answers.next()).ok();
        let saved_rules = cx.view::<RuleQuery>(answers.next()).ok();
        let destroys = diff
            .effects
            .iter()
            .map(|effect| format!("{} {}", effect.kind.verb(), effect.name))
            .collect::<Vec<_>>();
        let automatic_deploys = rule.as_ref().and_then(ployz_store::RuleView::signs);
        let decision = match cx.is_local() {
            true => Decided {
                decision: Verdict::Allow,
                reason: "This computer runs the Config Store.".to_owned(),
                rule: None,
            },
            false => {
                let asked = cx.read(vec![Ask::Cloud(CloudQuery::DeployDecision {
                    environment: scope,
                    destroys: !destroys.is_empty(),
                })])?;
                let decided: Decided = cx.cloud(asked.into_iter().next())?;
                match automatic_deploys {
                    Some(change) if change.widens() && decided.decision == Verdict::Allow => {
                        Decided {
                            decision: Verdict::Ask,
                            reason: ONLY_A_PERSON_SIGNS_RULES.to_owned(),
                            rule: None,
                        }
                    }
                    _ => decided,
                }
            }
        };
        let labels = NodeChange::labels(&diff.changes);
        let region = diff.region.as_ref().map(|region| {
            let [before, after] = region.sides();
            format!("{}: {before} -> {after}", SettingPath::REGION)
        });
        Ok(json!({
            "at": diff.environment.to_string(),
            "revision": diff.environment.revision.0,
            "version": diff.version,
            "saved": diff.saved.map(|saved| json!({
                "revision": saved.0,
                "holds_staged": diff.published,
            })),
            "staged": diff.total_count,
            "lines": region.into_iter().chain(diff.changes.iter().flat_map(|change| lines(change, &labels))).collect::<Vec<_>>(),
            "decision": decision.decision,
            "reason": decision.reason,
            "rule": decision.rule,
            "automatic_deploys": automatic_deploys,
            "rules": saved_rules.as_ref().map(ployz_store::RuleView::listed).unwrap_or_default(),
            "destroys": destroys,
            "broken": diff.broken.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "warnings": (diff.changes.iter())
                .flat_map(|change| &change.public_domains)
                .map(|domain| format!("{domain} will be public, without Ployz login"))
                .collect::<Vec<_>>(),
        }))
    }
}

#[derive(serde::Deserialize)]
struct Decided {
    decision: Verdict,
    reason: String,
    rule: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Allow,
    Ask,
    Deny,
}

/// One node's change as plain lines: the node, then each Setting.
fn lines(change: &NodeChange, labels: &BTreeMap<String, String>) -> Vec<String> {
    let kind = match change.node.node_type {
        EnvironmentNodeType::Service => "service",
        EnvironmentNodeType::Volume => "volume",
        EnvironmentNodeType::Config => "config",
    };
    let verb = match change.lifecycle {
        ReviewLifecycleKind::Create => "create",
        ReviewLifecycleKind::Update => "update",
        ReviewLifecycleKind::Delete => "delete",
    };
    let mut head = format!("{verb} {kind} {}", change.name);
    if matches!(change.data, Some(ployz_store::DataEffect::Deleted)) {
        head.push_str(", deleting its data");
    }
    if !change.restarts.is_empty() {
        let restarts = change
            .restarts
            .iter()
            .map(ServiceName::as_str)
            .collect::<Vec<_>>();
        head.push_str(&format!(", restarting {}", restarts.join(", ")));
    }
    let mut lines = vec![head];
    for setting in &change.settings {
        if let Some(domains) = DomainChange::of(setting) {
            let service = setting.path.split('.').next().unwrap_or_default();
            lines.extend(
                domains
                    .iter()
                    .map(|domain| format!("  {service}.domains: {domain}")),
            );
            continue;
        }
        let path = labels.get(&setting.path).unwrap_or(&setting.path);
        lines.push(match setting.kind {
            ChangeKind::Add => format!("  set {path} = {}", shown(&setting.after)),
            ChangeKind::Remove => format!("  unset {path}"),
            ChangeKind::Update => format!(
                "  {path}: {} -> {}",
                shown(&setting.before),
                shown(&setting.after)
            ),
        });
    }
    lines
}

/// A value on one line, cut long.
pub(crate) fn shown(value: &Value) -> String {
    let text = match value {
        Value::String(text) => format!("{text:?}"),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    };
    match text.char_indices().nth(VALUE_CHARS) {
        Some((cut, _)) => format!("{}...", text.get(..cut).unwrap_or_default()),
        None => text,
    }
}

tool_input! {
    pub(crate) struct DiscardInput {
        /// Discard only this Service's changes, e.g. `web`. Give at most one of service, volume and config. With none, everything staged is discarded.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        /// Discard only this Volume's changes, e.g. `data`.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        volume: Option<VolumeName>,
        /// Discard only this Config's changes.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        config: Option<ConfigName>,
        /// Discard only this Setting's change, e.g. `web.env.LOG_LEVEL`.
        #[serde(default)]
        #[schemars(length(min = 1))]
        setting: Option<String>,
        @revision,
        @place(named),
    }
}

impl Tool for DiscardInput {
    const NAME: &'static str = "discard";
    const TITLE: &'static str = "Discard staged changes";
    const DESCRIPTION: &'static str = "Discard all staged changes, or only one Service's, Volume's or Config's, putting it back to what is deployed. A named one that differs only from Saved State goes back to Saved. Unsaved changes are lost.";
    // Sent again for one name, it can go a step further: the first puts a removed Service back to
    // Saved, the second takes that Saved Service away because it never deployed.
    const EFFECT: Effect = Effect::Remove { idempotent: false };

    fn example() -> Value {
        json!({ "service": "web" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let (path, what) = match (&self.service, &self.volume, &self.config, &self.setting) {
            (None, None, None, None) => (None, "everything".to_owned()),
            (Some(service), None, None, None) => {
                (Some(service.to_string()), format!("service {service}"))
            }
            (None, Some(volume), None, None) => (
                Some(format!("volumes.{volume}")),
                format!("volume {volume}"),
            ),
            (None, None, Some(config), None) => (
                Some(format!("configs.{config}")),
                format!("config {config}"),
            ),
            (None, None, None, Some(setting)) => {
                SettingPath::parse(setting).map_err(|_| {
                    Refusal::invalid(
                        "A setting is a path as review shows it, like web.env.LOG_LEVEL",
                        "setting",
                    )
                })?;
                (Some(setting.clone()), format!("setting {setting}"))
            }
            _ => {
                return Err(Refusal::invalid(
                    "Give one of service, volume, config or setting",
                    "service",
                )
                .into());
            }
        };
        let path = path
            .map(|path| SettingPath::parse(&path))
            .transpose()
            .map_err(|_| Refusal::internal("A discard path did not parse"))?;
        let scope = cx.scope(&self);
        let discard = Discard {
            paths: Vec::new(),
            environment: scope.clone(),
            target: None,
            path,
            version: None,
        };
        let results = cx.batch(
            &scope,
            self.expect_revision,
            vec![BatchCommand::Discard(discard)],
        )?;
        let discarded = written(results, |one| {
            if let Written::Discarded(discarded) = one {
                Some(discarded)
            } else {
                None
            }
        })?;
        Ok(json!({
            "at": discarded.environment.to_string(),
            "discarded": what,
            "changed": discarded.changed,
            "dropped": discarded.dropped,
            "saved_not_staged": discarded.reversed.iter().map(|reversal| json!({
                "name": reversal.change.name,
                "way_back": reversal.way_back,
            })).collect::<Vec<_>>(),
        }))
    }
}

tool_input! {
    pub(crate) struct DeployInput {
        /// Deploy only these Services, e.g. `["web"]`. Leave out to deploy every Service.
        #[serde(default)]
        #[schemars(with = "Vec<String>", inner(pattern(NODE_NAME)))]
        services: Vec<ServiceName>,
        /// What this ships, in a few words. Shown on the Deployment.
        #[serde(default)]
        #[schemars(length(max = 200))]
        message: Option<String>,
        // Not the @loss wording: a review hands this version out too, not only a refusal.
        /// The version a review or a refusal gave. Fails if what is staged changed since. Leave out to ship whatever is staged now. Required with accept_volume_loss.
        #[serde(default)]
        version: Option<String>,
        /// Volumes whose data the member agreed to lose, named as the refusal listed them.
        #[serde(default)]
        #[schemars(with = "Vec<String>", inner(pattern(NODE_NAME)))]
        accept_volume_loss: Vec<VolumeName>,
        @key,
        /// Save everything staged as a Saved revision for a later deploy, without starting a Deployment. Fails if services is given.
        #[serde(default)]
        skip_deploy: bool,
        /// When every Service deploys, keep running Services that are not in the Environment.
        #[serde(default)]
        no_prune: bool,
        /// The one Service named, at this full commit SHA or image digest.
        #[serde(default)]
        #[schemars(pattern("^([0-9a-f]{40}|sha256:[0-9a-f]{64})$"))]
        at: Option<String>,
        /// Deploy the named Services as last saved, at their branch's newest commit or their tag's newest image. Staged changes stay staged. Needs services.
        #[serde(default)]
        latest: bool,
        /// Redeploy the ended Deployment with this number, e.g. `12`, instead: a new Deployment ships its Saved revision and pinned commits again, whatever was saved since. Redeploying an older one rolls back the newer ones, and fails until you accept the loss of any Volume data it would delete. Takes only version, accept_volume_loss and request_key beside it.
        #[serde(default)]
        #[schemars(range(min = 1))]
        retry: Option<u64>,
        @place(named),
    }
}

impl Tool for DeployInput {
    const NAME: &'static str = "deploy";
    const TITLE: &'static str = "Deploy an Environment";
    const DESCRIPTION: &'static str = "Deploy an Environment: save everything staged and queue a Deployment of every Service, or only the ones named. Returns once the Deployment is queued, so check progress with `deployment_show`. Deploying every Service removes running Services that are not in the Environment, unless no_prune. With skip_deploy it only saves; with retry it redeploys an ended Deployment. Where approval is asked, every deploy waits for it; a save alone waits only if deploying it would destroy something.";
    const GATE: Gate = Gate::Store;
    // Two calls with different request_keys queue two Deployments.
    const EFFECT: Effect = Effect::Remove { idempotent: false };
    // The Deployment it queues builds on GitHub Actions and pulls images from
    // public registries.
    const OPEN_WORLD: bool = true;

    fn verb(input: &Value) -> DiffVerb {
        if input.get("retry").is_some_and(|retry| !retry.is_null()) {
            return DiffVerb::Retry;
        }
        match input.get("skip_deploy").and_then(Value::as_bool) {
            Some(true) => DiffVerb::Publish,
            _ => DiffVerb::Deploy,
        }
    }

    fn example() -> Value {
        json!({ "services": ["web"], "message": "Raise web's log level", "request_key": "h4Rv9sNb6YeD" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        version_for_loss(&self.accept_volume_loss, self.version.as_ref())?;
        let scope = cx.scope(&self);
        if let Some(number) = self.retry {
            if !self.services.is_empty()
                || self.message.is_some()
                || self.skip_deploy
                || self.no_prune
                || self.at.is_some()
                || self.latest
            {
                return Err(Refusal::invalid(
                    "retry ships what that Deployment shipped; give only version, accept_volume_loss and request_key beside it",
                    "retry",
                )
                .into());
            }
            return redeploy(
                cx,
                scope,
                number,
                self.request_key,
                self.version,
                self.accept_volume_loss,
            );
        }
        if self.skip_deploy {
            if !self.services.is_empty() {
                return Err(Refusal::invalid(
                    "skip_deploy saves everything staged; omit services",
                    "services",
                )
                .into());
            }
            if self.at.is_some() {
                return Err(Refusal::invalid("skip_deploy saves only; omit at", "at").into());
            }
            let saved = cx.write(&Publish {
                environment: scope,
                version: self.version,
                message: self.message,
                accept_volume_loss: self.accept_volume_loss,
                id: Some(cx.mint(self.request_key)?),
                rule: None,
            })?;
            return Ok(json!({
                "at": saved.environment.to_string(),
                "saved": {
                    "revision": saved.saved.map(|saved| saved.0),
                    "created": saved.created,
                },
            }));
        }
        let (digests, commits) = match (self.at, self.services.as_slice()) {
            (None, _) => (BTreeMap::new(), BTreeMap::new()),
            (Some(at), [service]) => match at.starts_with("sha256:") {
                true => {
                    let digest = ployz_core::ImageDigest::parse(&at)
                        .map_err(|_| Refusal::invalid("at isn't a digest or a commit", "at"))?;
                    (BTreeMap::from([(service.clone(), digest)]), BTreeMap::new())
                }
                false => {
                    let commit = CommitSha::parse(at)
                        .map_err(|_| Refusal::invalid("at isn't a digest or a commit", "at"))?;
                    (BTreeMap::new(), BTreeMap::from([(service.clone(), commit)]))
                }
            },
            (Some(_), _) => {
                return Err(Refusal::invalid(
                    "at deploys one Service: name only that one",
                    "services",
                )
                .into());
            }
        };
        let here = cx.one(&ServicesQuery {
            environment: scope.clone(),
        })?;
        if self.latest && !commits.is_empty() {
            return Err(Refusal::invalid(
                "latest deploys the newest commit; omit it to deploy the commit in at",
                "latest",
            )
            .into());
        }
        let admit = if self.latest || !digests.is_empty() {
            if self.services.is_empty() {
                return Err(
                    Refusal::invalid("latest deploys the services named", "services").into(),
                );
            }
            if self.no_prune || self.version.is_some() || !self.accept_volume_loss.is_empty() {
                return Err(Refusal::invalid(
                    "latest ships what is saved; omit no_prune, version and accept_volume_loss",
                    "latest",
                )
                .into());
            }
            Admit::Latest(Latest {
                id: cx.mint(self.request_key)?,
                environment: scope,
                services: self.services,
                message: self.message,
                at: digests,
            })
        } else {
            Admit::Deploy(Deploy {
                id: cx.mint(self.request_key)?,
                environment: scope,
                services: self.services,
                version: self.version,
                upload: None,
                accept_volume_loss: self.accept_volume_loss,
                message: self.message,
                prune: false,
                no_prune: self.no_prune,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: commits,
                selected: Vec::new(),
            })
        };
        let deployment = cx.write(&admit)?;
        Ok(json!({
            "at": here.environment.to_string(),
            "deployment": deployment.number,
            "status": deployment.status,
            "saved_revision": deployment.saved.0,
            "services": deployment.services,
            "prunes": deployment.prune,
            "next": follow_call(cx.place_args(), deployment.number),
        }))
    }
}
