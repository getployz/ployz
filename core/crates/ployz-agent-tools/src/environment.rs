//! Tools about one Environment as a whole: what is in it, pull request
//! Environments built from it, and what it needs before it can deploy.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::ToolId;
use super::act::new_environment_region;
use super::cloud::{ContainersAnswer, GithubAnswer, ServersAnswer};
use super::input::tool_input;
use super::machine::{Cx, Effect, Stop, Tool, store};
use super::refusal::{Call, Refusal, Writes, from_store};
use super::runtime::{status_of, watch_of};
use super::service::source;
use super::status::{ServiceStatus, Watch};
use super::step::{Ask, CloudQuery, DashboardPage};
use ployz_core::{Region, RpcErrorCode};
use ployz_store::catalog::NODE_NAME;
use ployz_store::{
    Change, ConfigsQuery, CreateEnvironment, DeploymentsQuery, DiffQuery, DomainName, DomainRow,
    DomainsQuery, Edit, EnvironmentId, EnvironmentName, EnvironmentRef, NamespaceQuery,
    ProjectsQuery, ProjectsView, ServicesQuery, SettingPath, SourceKind, SyncChanges, SyncQuery,
    SyncRow, TrashQuery, TrashView, VolumesQuery,
};

tool_input! {
    pub(crate) struct EnvironmentShow {
        @place(named),
    }
}

impl Tool for EnvironmentShow {
    const NAME: &'static str = "environment_show";
    const TITLE: &'static str = "Show an Environment";
    const DESCRIPTION: &'static str = "Show an Environment: its Services with source, domains and a status read from the Servers' reports, Volumes, Configs, how many changes are staged, broken references, latest Deployment and what waits, and revision. Also lists every Project with its Environments, and Trash.";
    const EFFECT: Effect = Effect::Read;

    fn example() -> Value {
        json!({ "environment": "staging" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let environment = cx.scope(&self);
        let asks = vec![
            store(&ProjectsQuery {})?,
            store(&ServicesQuery {
                environment: environment.clone(),
            })?,
            store(&VolumesQuery {
                environment: environment.clone(),
            })?,
            store(&ConfigsQuery {
                environment: environment.clone(),
            })?,
            store(&DomainsQuery {
                environment: environment.clone(),
                service: None,
            })?,
            store(&DiffQuery {
                environment: environment.clone(),
            })?,
            store(&DeploymentsQuery {
                environment: environment.clone(),
                limit: Some(1),
                cursor: None,
                service: None,
            })?,
            store(&TrashQuery {})?,
        ];
        let mut answers = cx.read(asks)?.into_iter();
        let projects = cx.view::<ProjectsQuery>(answers.next())?;
        let trash = in_trash(&cx.view::<TrashQuery>(answers.next_back())?);
        let services = answers.next();
        let ambiguous =
            matches!(&services, Some(Err(error)) if error.code == RpcErrorCode::Ambiguous);
        // With no Project named, an Organization with none or several answers its Projects and Trash; its scoped reads failed for it.
        if self.project.is_none() && (projects.projects.is_empty() || ambiguous) {
            let next = projects
                .projects
                .is_empty()
                .then(|| Call::to(ToolId::ProjectCreate, json!({})));
            return Ok(json!({
                "at": null,
                "revision": null,
                "projects": project_list(&projects),
                "services": [],
                "volumes": [],
                "configs": [],
                "staged": 0,
                "latest_deployment": null,
                "trash": trash,
                "next": next,
            }));
        }
        let services = cx.view::<ServicesQuery>(services)?;
        let volumes = cx.view::<VolumesQuery>(answers.next())?;
        let configs = cx.view::<ConfigsQuery>(answers.next())?;
        let domains = cx.view::<DomainsQuery>(answers.next())?;
        let diff = cx.view::<DiffQuery>(answers.next())?;
        let deployments = cx.view::<DeploymentsQuery>(answers.next())?;
        let projects = project_list(&projects);
        let reported = if cx.is_local() {
            None
        } else {
            Some(reported_statuses(cx, environment, &services.services)?)
        };
        let mut services = services_with_domains(&services.services, &domains.domains);
        let note = match reported {
            Some(Ok(statuses)) => {
                for (service, status) in services.iter_mut().zip(statuses) {
                    if let Some(service) = service.as_object_mut() {
                        service.insert("status".into(), json!(status));
                    }
                }
                None
            }
            Some(Err(unread)) => Some(unread),
            None => None,
        };
        let latest = deployments.latest.as_ref().map(|deployment| {
            let mut latest = serde_json::Map::new();
            latest.insert("number".into(), json!(deployment.number));
            latest.insert("status".into(), json!(deployment.status));
            super::deployment::say_waiting(&mut latest, deployment);
            latest
        });
        let mut shown = json!({
            "at": diff.environment.to_string(),
            "revision": diff.environment.revision.0,
            "projects": projects,
            "services": services,
            "volumes": volumes.volumes.iter().map(|volume| &volume.volume.name).collect::<Vec<_>>(),
            "configs": configs.configs.iter().map(|config| &config.config.name).collect::<Vec<_>>(),
            "staged": diff.review_count(),
            "broken": diff.broken.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "latest_deployment": latest,
            "trash": trash,
        });
        if let (Some(note), Some(shown)) = (note, shown.as_object_mut()) {
            shown.insert("note".into(), json!(note));
        }
        Ok(shown)
    }
}

fn reported_statuses(
    cx: &mut Cx<'_>,
    environment: EnvironmentRef,
    listed: &[ployz_store::ServiceListing],
) -> Result<Result<Vec<ServiceStatus>, String>, Stop> {
    let mut answers = cx
        .read(vec![store(&NamespaceQuery { environment })?])?
        .into_iter();
    let namespace = match cx.view::<NamespaceQuery>(answers.next()) {
        Ok(namespace) => namespace,
        Err(Stop::Refuse(refusal)) => return Ok(Err(refusal.message)),
        Err(stop) => return Err(stop),
    };
    let mut answers = cx
        .read(vec![Ask::Cloud(CloudQuery::Containers {
            namespace: namespace.namespace.clone(),
            service: None,
        })])?
        .into_iter();
    let seen = match cx.cloud::<ContainersAnswer>(answers.next()) {
        Ok(seen) => seen,
        Err(Stop::Refuse(refusal)) => return Ok(Err(refusal.message)),
        Err(stop) => return Err(stop),
    };
    let watch = watch_of(&seen);
    if watch == Watch::Unreachable {
        return Ok(Err("No Server answered.".to_owned()));
    }
    let statuses = listed
        .iter()
        .map(|listing| {
            let applied = namespace.services.contains_key(&listing.service.name);
            status_of(listing, applied, &seen, watch).0
        })
        .collect();
    Ok(Ok(statuses))
}

fn project_list(projects: &ProjectsView) -> Vec<Value> {
    projects
        .projects
        .iter()
        .map(|project| json!({ "name": project.name, "environments": project.environments }))
        .collect()
}

fn in_trash(trash: &TrashView) -> Vec<String> {
    trash
        .entries
        .iter()
        .map(|entry| match &entry.environment {
            Some(environment) => format!("{}/{environment}", entry.project),
            None => entry.project.to_string(),
        })
        .collect()
}

fn services_with_domains(
    services: &[ployz_store::ServiceListing],
    domains: &[DomainRow],
) -> Vec<Value> {
    services
        .iter()
        .map(|listing| {
            let name = &listing.service.name;
            let domains = domains
                .iter()
                .filter(|row| row.domain.service == *name)
                .map(|row| domain_label(&row.domain.name))
                .collect::<Vec<_>>();
            json!({ "name": name, "source": source(listing.source), "domains": domains })
        })
        .collect()
}

/// A domain as an agent names it: its hostname, else a generated one's prefix.
pub(crate) fn domain_label(name: &DomainName) -> String {
    match name {
        DomainName::Generated {
            hostname: Some(hostname),
            ..
        } => hostname.clone(),
        DomainName::Generated { prefix, .. } => prefix.clone(),
        DomainName::Custom { hostname } => hostname.to_string(),
    }
}

tool_input! {
    pub(crate) struct EnvironmentCreate {
        /// Name for the new Environment, unique in its Project.
        #[schemars(with = "String", pattern(NODE_NAME), example = &"staging")]
        name: EnvironmentName,
        /// The Environment to copy, e.g. `production`. Leave it out for an empty one.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        from: Option<EnvironmentName>,
        /// Project name. Defaults to the one you are in.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        project: Option<ployz_store::ProjectName>,
        /// Stage from's changes into this existing Environment instead. Secrets stay out, listed in left_out.
        #[serde(default)]
        sync: bool,
        @key["A key you choose. Send it again and you get back the Environment it created, not a failure for a taken name."],
    }
}

impl Tool for EnvironmentCreate {
    const NAME: &'static str = "environment_create";
    const TITLE: &'static str = "Create an Environment";
    const DESCRIPTION: &'static str = "Create an Environment in a Project, empty or as a copy of another. A copy stages the other's Services, Volumes, Configs and plain variables, to run on their own with empty Volumes; its secrets arrive Not set, listed in not_set, until someone sets them. Nothing deploys until you deploy.";
    // A repeat with the same key replays the create; one without is refused as a taken name.
    const EFFECT: Effect = Effect::Change { idempotent: true };

    fn example() -> Value {
        json!({ "name": "staging", "from": "production", "request_key": "q8Lz3fWn2KcT" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if self.sync {
            let Some(from) = self.from else {
                return Err(Refusal::invalid(
                    "sync brings changes from another Environment; name it in from",
                    "from",
                )
                .into());
            };
            let into = cx.scope_in(self.project.as_ref(), Some(&self.name));
            return sync(cx, from, into);
        }
        let key = cx.request_key(self.request_key);
        let id: EnvironmentId = cx.mint_as(Self::NAME, &key)?;
        let region = match self.from {
            Some(_) => None,
            None => new_environment_region(cx)?,
        };
        let project = cx.scope_in(self.project.as_ref(), None).project;
        let created = cx.write(&CreateEnvironment {
            id,
            project,
            name: self.name,
            region,
            from: self.from,
        })?;
        let not_set = created
            .not_set
            .iter()
            .map(|variable| format!("{}.env.{}", variable.service, variable.key))
            .collect::<Vec<_>>();
        Ok(json!({
            "at": created.environment.to_string(),
            "copied_from": created.copied_from,
            "staged": created.staged,
            "not_set": not_set,
            "next": Call::to(
                ToolId::EnvironmentShow,
                json!({
                    "project": created.environment.project,
                    "environment": created.environment.name,
                }),
            ),
        }))
    }
}

pub(super) fn refuse_unknown_regions(
    cx: &mut Cx<'_>,
    named: &BTreeSet<Region>,
) -> Result<(), Stop> {
    if named.is_empty() || cx.is_local() {
        return Ok(());
    }
    let answer = cx
        .read(vec![Ask::Cloud(CloudQuery::Servers { only: None })])?
        .into_iter()
        .next();
    if let Some(regions) = cx.cloud::<ServersAnswer>(answer)?.regions {
        for region in named {
            ployz_store::refuse_unknown_region(region, &regions)
                .map_err(|error| from_store(error, cx.call(), Writes::None))?;
        }
    }
    Ok(())
}

tool_input! {
    pub(crate) struct EnvironmentSetup {
        /// Set the region the Environment's Services run in, as the Servers' `region` label names it, e.g. `fsn` or `default`, instead of checking what it needs. Staged until the next deploy, which moves each Service to a Server in the region; a Service whose Volume is on a Server outside it is not started until the Volume is moved.
        #[serde(default)]
        #[schemars(with = "Option<String>", example = &"fsn")]
        region: Option<Region>,
        @place(named),
    }
}

/// Cloud's answer about Servers, with the Cluster Domain a Cloud that knows it names
/// beside them.
#[derive(Deserialize)]
struct SetupServers {
    #[serde(flatten)]
    answer: ServersAnswer,
    #[serde(default)]
    cluster_domain: Option<String>,
}

impl Tool for EnvironmentSetup {
    const NAME: &'static str = "environment_setup";
    const TITLE: &'static str = "Set up an Environment";
    const DESCRIPTION: &'static str = "Check what an Environment still needs before it can deploy: Servers, a Cluster Domain, and a GitHub connection if a Service builds from a repository. Returns whether it is ready and the dashboard page for each thing missing. With region, set the region its Services run in instead.";
    const EFFECT: Effect = Effect::Change { idempotent: true };

    fn example() -> Value {
        json!({ "environment": "production", "region": "fsn" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let environment = cx.scope(&self);
        if let Some(region) = self.region {
            return set_region(cx, environment, region);
        }
        if cx.is_local() {
            return Err(Refusal::not_here(Some(Call::to(
                ToolId::EnvironmentShow,
                Value::Object(cx.place_args()),
            )))
            .into());
        }
        let mut answers = cx
            .read(vec![
                Ask::Cloud(CloudQuery::Servers { only: None }),
                Ask::Cloud(CloudQuery::GithubConnection { workflows: false }),
                store(&ServicesQuery { environment })?,
            ])?
            .into_iter();
        let servers = cx.cloud::<SetupServers>(answers.next())?;
        let github_unless_unclaimed = cx.cloud::<GithubAnswer>(answers.next());
        let services = cx.view::<ServicesQuery>(answers.next())?;
        let builds = services
            .services
            .iter()
            .any(|listing| listing.source == SourceKind::Git);
        let unconnected = builds && !github_unless_unclaimed?.connected;
        let needs = [
            (
                servers.answer.servers.is_empty(),
                "servers",
                DashboardPage::Servers,
            ),
            (
                servers.cluster_domain.is_none(),
                "cluster domain",
                DashboardPage::Servers,
            ),
            (unconnected, "GitHub connection", DashboardPage::Github),
        ]
        .into_iter()
        .filter(|(missing, ..)| *missing)
        .map(|(_, what, page)| json!({ "what": what, "where": page }))
        .collect::<Vec<_>>();
        Ok(json!({
            "at": services.environment.to_string(),
            "ready": needs.is_empty(),
            "needs": needs,
        }))
    }
}

fn set_region(cx: &mut Cx<'_>, environment: EnvironmentRef, region: Region) -> Result<Value, Stop> {
    let path = SettingPath::REGION;
    refuse_unknown_regions(cx, &BTreeSet::from([region.clone()]))?;
    let change = Change::Set {
        path,
        value: json!(region),
    };
    let edited = cx.write(&Edit {
        environment,
        expect: None,
        changes: vec![change],
    })?;
    Ok(json!({
        "at": edited.environment.to_string(),
        "region": region,
        "staged": !edited.staged.is_empty(),
    }))
}

fn sync(cx: &mut Cx<'_>, from: EnvironmentName, into: EnvironmentRef) -> Result<Value, Stop> {
    let from = EnvironmentRef {
        project: into.project.clone(),
        environment: Some(from),
    };
    let view = cx.one(&SyncQuery {
        from: from.clone(),
        into: into.clone(),
    })?;
    let (secrets, rows): (Vec<&SyncRow>, Vec<&SyncRow>) =
        view.rows.iter().partition(|row| row.secret);
    let left_out = secrets
        .iter()
        .map(|row| row.at.to_string())
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Ok(json!({
            "at": view.into.to_string(),
            "from": view.from.name,
            "landed": [],
            "left_out": left_out,
            "staged": false,
        }));
    }
    let synced = cx.write(&SyncChanges {
        from,
        into,
        rows: rows.iter().map(|row| row.pick()).collect(),
        values: Default::default(),
    })?;
    let clashed = synced
        .clashed
        .iter()
        .map(|clash| {
            clash
                .now
                .as_ref()
                .map_or_else(|| clash.row.to_string(), |now| now.text.clone())
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "at": synced.into.to_string(),
        "from": synced.from.name,
        "landed": synced.landed.iter().map(|row| row.text.clone()).collect::<Vec<_>>(),
        "clashed": clashed,
        "left_out": left_out,
        "staged": !synced.landed.is_empty(),
    }))
}
