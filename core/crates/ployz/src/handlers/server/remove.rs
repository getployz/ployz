use std::collections::BTreeSet;

use crate::cloud;
use clap::ArgMatches;
use ployz_core::{
    Hint, LiveServices, Machine, MachineId, MachineTarget, QualifiedService, RpcError, RpcErrorCode,
};

use super::super::route::Reached;
use super::super::runtime;
use super::forget::already_forgotten;
use super::{ConnectionOptions, target};
use crate::cli::Rerun;
use crate::cloud::login::CredentialStore;
use crate::cluster::{CloudHold, DeadConfirmed, Reply, refuse_last_managed};
use crate::connect::Client;
use crate::drain::{movable_services_on, replicated_services_on};
use crate::handlers::deploy::lost::{deploy_command, listed};
use crate::handlers::{
    Error,
    data_loss::{VolumeLabels, refusal_from_rpc, volume_label},
    leaf_matches,
};
use ployz_client::lost::{Held, Lost};
use ployz_core::{DataLoss, EnvironmentValues};
use serde_json::json;

/// Which command asked. Both take the Server out of the Cluster and revoke its keys,
/// and nothing reaches the Server itself: a removed Server is forgotten.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Removal {
    /// `server rm`.
    Remove,
    /// `server forget <server>`.
    Forget,
}

impl Removal {
    /// The words of the command, in one place.
    fn doing(self) -> &'static str {
        match self {
            Self::Remove => "Removing",
            Self::Forget => "Forgetting",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Remove => "Remove",
            Self::Forget => "Forget",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Remove => "Removed",
            Self::Forget => "Forgot",
        }
    }
}

pub(in crate::handlers) fn remove(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    leave(root, Removal::Remove, out)
}

pub(super) fn forget(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    leave(root, Removal::Forget, out)
}

/// Refuse, before anything is asked or sent, a removal the entry would refuse: the
/// Forget goes to the entry, and needs this CLI there as an approved Device, over SSH, or
/// on the local socket.
fn refuse_without_device(
    client: &Client,
    machines: &[ployz_core::MachineObservation],
    selected: &Machine,
    entry: MachineId,
    removal: Removal,
    matches: &ArgMatches,
) -> Result<(), Error> {
    let device = super::holds_device_key(matches)?;
    let Some(unreached) = (entry != selected.id)
        .then_some(entry)
        .and_then(|id| machines.iter().find(|observed| observed.machine.id == id))
        .filter(|observed| !client.reaches_full(&observed.machine.id, device))
    else {
        return Ok(());
    };
    Err(Error::detailed(
        RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        format!(
            "{} Server {} needs an approved device: Server {} refuses it otherwise. Run it \
             from an approved device, or over SSH on a Server. No changes made.",
            removal.doing(),
            selected.name,
            unreached.machine.name
        ),
        json!({
            "capability": ployz_core::FORGET_MACHINE_CAPABILITY,
            "server": { "id": selected.id, "name": selected.name },
            "needs_device_on": unreached.machine.name,
        }),
    ))
}

/// What `selected` is when a removal starts: the Cluster as the entry lists it, and what
/// the Cluster holds of the Server.
struct Chosen {
    machines: Vec<ployz_core::MachineObservation>,
    selected: Machine,
    reply: Reply,
}

impl Chosen {
    /// The last Server: no other is left to forget it, so the Cluster goes with it.
    fn last(&self) -> bool {
        self.machines.len() == 1
    }

    /// The Server did not answer, so the removal can't list what only it holds.
    fn dead(&self) -> bool {
        matches!(self.reply, Reply::Dead)
    }
}

/// What the Cluster says the removal touches.
struct Surveyed {
    observed: ployz_core::ObservedDataLoss,
    movable: Vec<QualifiedService>,
    short: LeftShort,
    /// What only it ran when it didn't answer, by the copies the others keep, or `None` when
    /// it may be up, or another Server that can't be checked may run it.
    lost: Option<Vec<Lost>>,
}

/// The Data Loss the operator accepted, and what they call each Volume of it.
struct Confirmed {
    confirmation: ployz_core::DataLossConfirmation,
    labels: VolumeLabels,
    /// This command again, which asks again.
    retry: Rerun,
}

fn leave(
    root: &ArgMatches,
    removal: Removal,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let options = ConnectionOptions::from_matches(root)?;
    let matches = leaf_matches(root);
    let selector = target(matches, "server")?.to_owned();
    let machine_target = MachineTarget::parse(&selector)
        .map_err(|_| Error::usage("Name a Server by name or ID."))?;
    let runtime = runtime()?;
    // A Cloud that couldn't hand out the connections is retried.
    let reached = runtime
        .block_on(super::super::route::connect_or_unanswered(
            matches,
            options.context(),
        ))
        .map_err(|error| {
            if error.report().code == RpcErrorCode::Unavailable {
                error.hint(Rerun::again(root))
            } else {
                error
            }
        })?;
    let mut client = match reached {
        Reached::Client(client) => client,
        Reached::Unanswered(credential) => {
            return super::forget::forget_unanswered(&runtime, root, &credential, &selector, out);
        }
    };
    // Before anything is listed or confirmed: a removal that can't happen asks nothing.
    let chosen = runtime.block_on(async {
        let machines = client.machines().await?;
        let observation = crate::cluster::visible_machine(&machine_target, &machines)?;
        let selected = observation.machine.clone();
        // Another Server forgets this one, asked as a Device. A coding agent never removes
        // a Server: a person says yes first.
        #[expect(
            clippy::disallowed_methods,
            reason = "authority: an agent never removes a Server"
        )]
        let by_device = machines.len() > 1 && !crate::ui::agent_issued();
        let mut switched = false;
        if by_device {
            let current;
            (client, current, switched) = super::super::route::connect_full_avoiding(
                matches,
                options.context(),
                Some(&selected),
            )
            .await?;
            refuse_without_device(&client, &machines, &selected, current, removal, matches)?;
        }
        if refuse_last_managed(&client, &machines, selected.id).await? == CloudHold::Last {
            return Err(super::super::unavailable::through_cloud(
                "Removing the last Server Ployz Cloud manages",
            ));
        }
        let reply = client.reply(observation).await?;
        if let (Reply::Gone(unchecked), true) = (&reply, switched) {
            return Err(unchecked.clone().into());
        }
        Ok::<_, Error>(Chosen {
            machines,
            selected,
            reply,
        })
    })?;
    if let Reply::Gone(_) = &chosen.reply {
        return already_forgotten(&chosen.selected, out);
    }
    let surveyed = runtime.block_on(survey(&mut client, &chosen))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "authority: without Cloud to ask a person, an agent can't remove a Server"
    )]
    let agent = crate::ui::agent_issued();
    if agent {
        return Err(Error::detailed(
            RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
            format!(
                "{} Server {} needs a person here. A person runs this. No changes made.",
                removal.doing(),
                chosen.selected.name
            ),
            json!({ "server": { "id": chosen.selected.id, "name": chosen.selected.name } }),
        ));
    }
    warn_before(matches, &chosen, &surveyed);
    let confirmed = confirm(removal, root, &client, &chosen, &surveyed)?;
    runtime.block_on(depart(&mut client, &chosen, &confirmed))?;
    if *client.connection_source() == crate::context::ConnectionSource::Cloud {
        runtime.block_on(drop_from_cloud(matches, &chosen.selected));
    }
    report(removal, &options, &chosen, &surveyed, &confirmed, out)
}

async fn survey(client: &mut Client, chosen: &Chosen) -> Result<Surveyed, Error> {
    let Chosen {
        machines, selected, ..
    } = chosen;
    // A Server that doesn't answer can't list what it holds.
    let observed = if chosen.dead() {
        ployz_core::ObservedDataLoss {
            data_loss: Vec::new(),
        }
    } else {
        client
            .data_loss_if_machine_removed(&MachineTarget::from(&selected.id))
            .await?
    };
    let live = client
        .live_services_from(machines, EnvironmentValues::Redacted)
        .await?;
    let lost = match chosen.dead() {
        true => {
            let live = ployz_client::patch::read_live(client).await?;
            let mut found = ployz_client::lost::read(client, &live).await;
            let unsure = (found.unsure.iter()).any(|unsure| unsure.server == selected.name);
            if let Some(lost) = &mut found.lost {
                lost.retain(|lost| lost.server_id == selected.id);
            }
            found.lost.filter(|_| !unsure)
        }
        false => Some(Vec::new()),
    };
    let last = chosen.last();
    let movable = if last {
        Vec::new()
    } else {
        movable_services_on(&selected.id, &live)
    };
    let short = left_short(&selected.id, &live, last);
    Ok(Surveyed {
        observed,
        movable,
        short,
        lost,
    })
}

fn warn_before(matches: &ArgMatches, chosen: &Chosen, surveyed: &Surveyed) {
    let selected = &chosen.selected;
    if let Some((warning, drain)) = running_services(
        selected.name.as_str(),
        &surveyed.movable,
        crate::yes::said(matches),
    ) {
        crate::ui::warn(warning);
        if let Some(drain) = drain {
            crate::ui::hint(&drain);
        }
    }
    if chosen.last() {
        crate::ui::warn(format!(
            "Server {} is the last Server: removing it lets go of the Cluster, and nothing deploys until you add a Server.",
            selected.name
        ));
    }
}

/// The Volumes only the Server holds, accepted. Cloud asks the person itself when it
/// removes the Server; through a Device, with no Cloud in the way, this asks here.
fn confirm(
    removal: Removal,
    root: &ArgMatches,
    client: &Client,
    chosen: &Chosen,
    surveyed: &Surveyed,
) -> Result<Confirmed, Error> {
    let selected = &chosen.selected;
    let observed = &surveyed.observed;
    let labels = VolumeLabels::new();
    {
        let mut lines = Vec::new();
        if chosen.dead() {
            lines.push(format!(
                "Server {} did not answer in {}s, so Ployz can't list the Volumes only it holds.",
                selected.name,
                crate::connect::target_read_timeout().as_secs()
            ));
            lines.extend(gives_up(surveyed.lost.as_deref().unwrap_or_default()));
        } else {
            lines.push(super::super::data_loss::loss(
                observed,
                &labels,
                selected.name.as_str(),
                client.connection_source(),
            ));
        }
        crate::yes::ask(
            leaf_matches(root),
            &lines,
            &format!("{} Server {}?", removal.verb(), selected.name),
            "Nothing removed.",
            Rerun::again(root),
        )?;
    }
    let confirmation = observed
        .confirm_names(observed.data_loss.iter().map(DataLoss::name))
        .map_err(|unconfirmed| refusal_from_rpc(unconfirmed.into_rpc_error()))?;
    Ok(Confirmed {
        confirmation,
        labels,
        retry: Rerun::again(root),
    })
}

/// Take the Server out: the CLI has another Server forget it. The last Server has no
/// other: only this CLI's context lets go of it.
async fn depart(client: &mut Client, chosen: &Chosen, confirmed: &Confirmed) -> Result<(), Error> {
    let selected = &chosen.selected;
    if chosen.last() {
        return Ok(());
    }
    // The loss is read again as the removal runs: a Volume whose other copy went since
    // the operator looked needs naming too.
    if !chosen.dead() {
        client
            .data_loss_if_machine_removed(&MachineTarget::from(&selected.id))
            .await?
            .require(&confirmed.confirmation)
            .map_err(|unconfirmed| refusal_from_rpc(unconfirmed.into_rpc_error()))?;
    }
    client
        .remove_membership(
            &MachineTarget::from(&selected.id),
            if chosen.dead() {
                DeadConfirmed::Yes
            } else {
                DeadConfirmed::No
            },
            None,
        )
        .await
        .map_err(|error| {
            let late_dead = error.code == RpcErrorCode::ConfirmationRequired;
            let error = Error::from(error);
            if !late_dead {
                return error;
            }
            error.hint(confirmed.retry.clone())
        })?;
    Ok(())
}

async fn drop_from_cloud(matches: &ArgMatches, selected: &Machine) {
    let dropped = async {
        let store = CredentialStore::beside(&crate::handlers::config_path(matches)?);
        let credential = cloud::account::from_env(&store).await?;
        Ok::<_, Error>(cloud::account::drop_departed_row(&credential, &selected.id).await?)
    };
    let still_listed = format!(
        "Cloud still lists Server {} until it next reads the Cluster without it",
        selected.name
    );
    match dropped.await {
        Ok(true) => {}
        Ok(false) => crate::ui::warn(format!("{still_listed}.")),
        Err(error) => crate::ui::warn(format!("{still_listed}: {}", error.report().message)),
    }
}

/// Say how it went, before local cleanup can fail: the removal is committed.
fn report(
    removal: Removal,
    options: &ConnectionOptions,
    chosen: &Chosen,
    surveyed: &Surveyed,
    confirmed: &Confirmed,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let selected = &chosen.selected;
    let Surveyed {
        observed, short, ..
    } = surveyed;
    crate::ui::stream(format_args!("{} Server {}.", removal.done(), selected.name));
    for loss in &observed.data_loss {
        crate::ui::stream(format_args!(
            "Volume {} was only on {}; the Cluster no longer has it.",
            volume_label(&confirmed.labels, loss),
            selected.name
        ));
    }
    let still_running = chosen.last() && !chosen.dead();
    for warning in short.warnings() {
        crate::ui::warn(warning);
    }
    let environments: BTreeSet<String> = (surveyed.lost.iter().flatten())
        .filter(|lost| lost.held.is_none())
        .map(deploy_command)
        .collect();
    for deploy in &environments {
        crate::ui::hint(&Hint::Next(deploy.clone()));
    }
    if !short.no_copies.is_empty() && environments.is_empty() {
        crate::ui::hint(&Hint::Next("ployz deploy".to_owned()));
    }

    // The removal is committed: print it before local cleanup can fail.
    let done = out.json_only(&json!({
        "server": crate::enrollment::output::server_json(selected),
        "data_loss": observed.data_loss,
        "under_replicated": short.under_replicated,
        "no_copies": short.no_copies,
        "lost": surveyed.lost,
        "cloud_released": null,
        "cloud_kept": null,
        "still_running": still_running,
        "next": null,
    }))?;
    let config = options.load_or_empty_config().map_err(|error| {
        Error::from(error).context("Server removed; local context cleanup failed.")
    })?;
    if let Some(context_name) = config.context_name(options.context()).map(str::to_owned)
        && config.contexts.contains_key(&context_name)
    {
        config
            .update(|latest| {
                if let Some(context) = latest.contexts.get_mut(&context_name) {
                    context.drop_machine(&selected.id);
                }
                Ok::<_, Error>(())
            })
            .map_err(|error| error.context("Server removed; local context cleanup failed."))?;
    }
    Ok(done)
}

/// The warning that the Server runs Services a drain could move off it, with the drain
/// command only while the removal still asks: a typed `--confirm` goes ahead and leaves
/// no Server to drain.
fn running_services(
    server: &str,
    movable: &[QualifiedService],
    confirmed: bool,
) -> Option<(String, Option<Hint>)> {
    if movable.is_empty() {
        return None;
    }
    Some((
        format!(
            "Server {server} is running Services: {}.",
            super::super::joined(movable)
        ),
        (!confirmed).then(|| Hint::Next(format!("ployz server drain {server}"))),
    ))
}

/// What forgetting a Server that didn't answer means for the Services only it ran: those a
/// deploy can start on another Server, and those whose data goes with it.
fn gives_up(lost: &[Lost]) -> Vec<String> {
    let holds_data = |lost: &&Lost| matches!(lost.held, Some(Held::Data { .. }));
    let (data, rest): (Vec<&Lost>, Vec<&Lost>) = lost.iter().partition(holds_data);
    let mut lines = Vec::new();
    if !rest.is_empty() {
        lines.push(format!(
            "Only it ran {}. ployz deploy asks before starting them on another Server.",
            listed(&rest)
        ));
    }
    if !data.is_empty() {
        lines.push(format!(
            "Only it ran {}, whose data is on it. Forgetting it gives up what isn't backed up.",
            listed(&data)
        ));
    }
    lines
}

#[derive(Default)]
struct LeftShort {
    under_replicated: Vec<QualifiedService>,
    /// Those of `under_replicated` with every copy on the removed Server, as a listing
    /// every other Server answered shows.
    no_copies: Vec<QualifiedService>,
}

impl LeftShort {
    /// The removed Server is never told, so it may still run its replicas: only what the
    /// remaining Servers showed is claimed.
    fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if !self.no_copies.is_empty() {
            warnings.push(format!(
                "No copies of Replicated Services were seen on the remaining Servers: {}. Their replicas were not moved.",
                super::super::joined(&self.no_copies)
            ));
        }
        let rest: Vec<&QualifiedService> = self
            .under_replicated
            .iter()
            .filter(|service| !self.no_copies.contains(service))
            .collect();
        if !rest.is_empty() {
            warnings.push(format!(
                "Replicated Services may now be under-replicated: {}. Their replicas were not moved.",
                super::super::joined(&rest)
            ));
        }
        warnings
    }
}

/// The replicated user Services the removal leaves a replica short: none on the last
/// Server, whose removal stops everything.
fn left_short(removed: &MachineId, live: &LiveServices<RpcError>, last: bool) -> LeftShort {
    let mut short = LeftShort::default();
    if last {
        return short;
    }
    let others_answered = live
        .containers
        .failures
        .iter()
        .map(|failure| &failure.machine_id)
        .chain(&live.containers.omissions)
        .all(|machine| machine == removed);
    let services = live.services();
    for service in replicated_services_on(removed, live) {
        if service.namespace.is_system() {
            continue;
        }
        let elsewhere = services
            .iter()
            .filter(|observed| observed.identity == service)
            .flat_map(|observed| &observed.containers)
            .any(|copy| copy.as_observation().machine_id != *removed);
        if others_answered && !elsewhere {
            short.no_copies.push(service.clone());
        }
        short.under_replicated.push(service);
    }
    short
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        ContainerKind, ContainerObservation, ContainerRuntimeObservation, HealthObservation,
        LiveServices, MachineId, MachineSuccess, PartialResult, QualifiedService, RpcError,
        ServiceId, ServiceMode, ServiceName, derive_live_services,
    };
    use serde_json::json;

    use super::{left_short, movable_services_on, replicated_services_on, running_services};
    use crate::drain::services_on;
    use ployz_core::Hint;

    #[test]
    fn services_on_names_services_with_a_service_container_on_that_machine() {
        let live: LiveServices<RpcError> = derive_live_services(PartialResult {
            successes: vec![
                MachineSuccess {
                    machine_id: machine_id('a'),
                    value: vec![
                        observation('1', 'a', "api", ContainerKind::ServiceContainer, 'a'),
                        observation('2', 'a', "api", ContainerKind::ServiceContainer, 'a'),
                        observation('3', 'a', "hooked", ContainerKind::PreDeployHook, 'b'),
                    ],
                },
                MachineSuccess {
                    machine_id: machine_id('b'),
                    value: vec![observation(
                        '4',
                        'b',
                        "web",
                        ContainerKind::ServiceContainer,
                        'c',
                    )],
                },
            ],
            failures: Vec::new(),
            omissions: Vec::new(),
        });
        assert_eq!(
            services_on(&machine_id('a'), &live),
            [QualifiedService::parse("app/api").unwrap()]
        );
    }

    #[test]
    fn rm_suggests_a_drain_only_for_services_a_drain_can_move() {
        let ordinary = json!({
            "volumes": [{"reference": "data", "source": {"kind": "ordinary", "name": "app_data", "scope": {"namespace": "app", "logical_name": "data"}, "driver": {"name": "local", "options": {}}}}],
            "mounts": [{"volume": "data", "target": "/var/lib/postgresql"}]
        });
        let bind = json!({
            "volumes": [{"reference": "host", "source": {"kind": "bind", "machine_path": "/srv/files"}}],
            "mounts": [{"volume": "host", "target": "/files"}]
        });
        let mut ingress = observation('5', 'a', "ingress", ContainerKind::ServiceContainer, 'e');
        ingress
            .try_update(|parts| {
                parts.namespace = ployz_core::Namespace::parse("ployz-system").unwrap();
            })
            .unwrap();
        let live: LiveServices<RpcError> = derive_live_services(PartialResult {
            successes: vec![
                MachineSuccess {
                    machine_id: machine_id('a'),
                    value: vec![
                        observation('1', 'a', "api", ContainerKind::ServiceContainer, 'a'),
                        pinned('2', 'a', "db", 'b', &ordinary),
                        pinned('3', 'a', "files", 'c', &bind),
                        ingress,
                    ],
                },
                MachineSuccess {
                    machine_id: machine_id('b'),
                    value: vec![observation(
                        '4',
                        'b',
                        "api",
                        ContainerKind::ServiceContainer,
                        'a',
                    )],
                },
            ],
            failures: Vec::new(),
            omissions: Vec::new(),
        });
        assert_eq!(
            movable_services_on(&machine_id('a'), &live),
            [QualifiedService::parse("app/api").unwrap()]
        );
    }

    #[test]
    fn rm_warns_of_running_services_but_suggests_a_drain_only_while_it_still_asks() {
        let web = [QualifiedService::parse("app/web").unwrap()];
        let warning = "Server gamma is running Services: app/web.".to_owned();
        assert_eq!(
            running_services("gamma", &web, false),
            Some((
                warning.clone(),
                Some(Hint::Next("ployz server drain gamma".into()))
            ))
        );
        assert_eq!(running_services("gamma", &web, true), Some((warning, None)));
        assert_eq!(running_services("gamma", &[], false), None);
    }

    fn api_only_on_a_web_on_both() -> LiveServices<RpcError> {
        derive_live_services(PartialResult {
            successes: vec![
                MachineSuccess {
                    machine_id: machine_id('a'),
                    value: vec![
                        observation('1', 'a', "api", ContainerKind::ServiceContainer, 'a'),
                        observation('2', 'a', "web", ContainerKind::ServiceContainer, 'b'),
                    ],
                },
                MachineSuccess {
                    machine_id: machine_id('b'),
                    value: vec![observation(
                        '3',
                        'b',
                        "web",
                        ContainerKind::ServiceContainer,
                        'b',
                    )],
                },
            ],
            failures: Vec::new(),
            omissions: Vec::new(),
        })
    }

    #[test]
    fn rm_keeps_every_short_service_under_replicated_and_names_those_with_no_copies() {
        let short = left_short(&machine_id('a'), &api_only_on_a_web_on_both(), false);
        assert_eq!(
            short.no_copies,
            [QualifiedService::parse("app/api").unwrap()]
        );
        assert_eq!(
            short.under_replicated,
            [
                QualifiedService::parse("app/api").unwrap(),
                QualifiedService::parse("app/web").unwrap()
            ]
        );
    }

    #[test]
    fn a_removal_that_left_copies_running_says_only_what_the_remaining_servers_showed() {
        let short = left_short(&machine_id('a'), &api_only_on_a_web_on_both(), false);
        assert_eq!(
            short.warnings(),
            [
                "No copies of Replicated Services were seen on the remaining Servers: app/api. Their replicas were not moved.",
                "Replicated Services may now be under-replicated: app/web. Their replicas were not moved.",
            ]
        );
    }

    #[test]
    fn rm_claims_no_copies_only_when_every_other_server_answered() {
        let mut live = api_only_on_a_web_on_both();
        live.containers.omissions.push(machine_id('c'));
        let short = left_short(&machine_id('a'), &live, false);
        assert!(short.no_copies.is_empty());
        assert_eq!(
            short.under_replicated,
            [
                QualifiedService::parse("app/api").unwrap(),
                QualifiedService::parse("app/web").unwrap()
            ]
        );
    }

    #[test]
    fn the_last_server_leaves_nothing_short() {
        let mut live = api_only_on_a_web_on_both();
        live.containers.successes.truncate(1);
        let short = left_short(&machine_id('a'), &live, true);
        assert!(short.no_copies.is_empty());
        assert!(short.under_replicated.is_empty());
    }

    #[test]
    fn replicated_services_on_excludes_global_services() {
        let live: LiveServices<RpcError> = derive_live_services(PartialResult {
            successes: vec![MachineSuccess {
                machine_id: machine_id('a'),
                value: vec![
                    observation('1', 'a', "api", ContainerKind::ServiceContainer, 'a'),
                    {
                        let mut global =
                            observation('2', 'a', "caddy", ContainerKind::ServiceContainer, 'b');
                        global
                            .try_update(|parts| parts.resolved_spec.mode = ServiceMode::Global)
                            .unwrap();
                        global
                    },
                ],
            }],
            failures: Vec::new(),
            omissions: Vec::new(),
        });
        assert_eq!(
            replicated_services_on(&machine_id('a'), &live),
            [QualifiedService::parse("app/api").unwrap()]
        );
    }

    fn observation(
        id: char,
        machine: char,
        name: &str,
        kind: ContainerKind,
        service: char,
    ) -> ContainerObservation {
        observation_with(id, machine, name, kind, service, &json!({}))
    }

    /// A Service Container whose spec mounts `storage`'s Volumes.
    fn pinned(
        id: char,
        machine: char,
        name: &str,
        service: char,
        storage: &serde_json::Value,
    ) -> ContainerObservation {
        observation_with(
            id,
            machine,
            name,
            ContainerKind::ServiceContainer,
            service,
            storage,
        )
    }

    fn observation_with(
        id: char,
        machine: char,
        name: &str,
        kind: ContainerKind,
        service: char,
        storage: &serde_json::Value,
    ) -> ContainerObservation {
        let service_id = ServiceId::parse(service.to_string().repeat(32)).unwrap();
        let service_name = ServiceName::parse(name).unwrap();
        ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ployz_core::ContainerId::parse(id.to_string().repeat(64)).unwrap(),
            display_name: name.into(),
            created_at_unix_nanos: 0,
            machine_id: machine_id(machine),
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            kind,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec: {
                let mut spec = json!({
                    "service_id": service_id,
                    "name": service_name,
                    "mode": { "mode": "replicated", "replicas": 1 },
                    "container": { "image": "alpine:3.23.3", "pull_policy": "missing" }
                });
                if let (Some(spec), Some(storage)) = (spec.as_object_mut(), storage.as_object()) {
                    spec.extend(storage.clone());
                }
                serde_json::from_value(spec).unwrap()
            },
            address: None,
            labels: Default::default(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }

    fn machine_id(value: char) -> MachineId {
        MachineId::parse(value.to_string().repeat(32)).unwrap()
    }
}
