use crate::cluster::{Call, Wait};
use clap::ArgMatches;
use ployz_core::{
    EnrollAs, EnrollRequest, EnrollmentSnapshot, Hint, InspectRequest, LocalMachinePhase, Machine,
    MachineId, MachineName, RegisterRequest, WireGuardPublicKey, op,
};

use super::super::{connect_context_chosen, runtime};
use super::{ConnectionOptions, helpers, target};
use serde_json::json;

use crate::enrollment::machine;
use crate::handlers::{Error, leaf_matches};

pub(in crate::handlers) fn add(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let policy = super::enrollment_policy(matches)?;
    let options = ConnectionOptions::from_matches(root)?;
    let (config, context_name) = options.active_config()?;
    let destination = target(matches, "destination")?;
    let connection = destination.parse()?;
    let mut connection = helpers::configure_ssh_key(
        connection,
        matches.get_one::<String>("ssh-key").map(String::as_str),
    )?;
    let requested_name = helpers::requested_name(matches)?;
    let token_request = helpers::token_request(matches)?;
    let pinned = machine::pinned(&token_request);
    let wireguard_mtu = matches.get_one::<u32>("wg-mtu").copied();
    let reset_asks =
        (!matches.get_flag("yes")).then(|| crate::cli::Rerun::again(root).switch("yes"));
    let storage = super::provision::resolve_storage(root)?;
    let no_install = matches.get_flag("no-install");
    let runtime = runtime()?;
    let assigned = runtime.block_on(async {
        let mut entry = connect_context_chosen(matches, options.context()).await?;
        let entry_id = entry
            .call::<op::Inspect>(
                InspectRequest::default(),
                Call::read().waiting(Wait::standard()),
            )
            .await?
            .id;
        let own_device = crate::device::key::load(&crate::device::key::path(config.path()))?
            .map(|secret| crate::device::key::public(&secret));
        let entry_answers = entry.answers_for_itself(&entry_id);
        require_a_pin(own_device.is_some() || entry_answers, destination)?;
        if !no_install {
            super::provision::provision(root, &storage).await?;
        }
        let members = entry.machine_list_uncapped().await?;
        let snapshot = crate::enrollment::enrollment_snapshot(members.clone())?;
        let mut target_client = if no_install {
            helpers::connect_direct(matches, &connection).await?
        } else {
            helpers::reconnect_direct(matches, &connection).await?
        };
        let (details, mut token) =
            machine::inspect_token(&mut target_client, token_request.clone()).await?;
        require_another_entry(entry_id, token.id, destination)?;
        // Before the reset, so a taken name leaves the Server as it was.
        let name = machine::machine_name(requested_name, &token);
        require_free_name(&snapshot, token.id, &name, destination)?;
        // A Server still joining under this identity resumes: an approved join stays unlisted
        // until its confirmation is relayed below.
        let joining = (details.phase == LocalMachinePhase::Joining)
            .then_some(details.machine.as_ref())
            .flatten()
            .filter(|machine| machine.id == token.id && machine.public_key == token.public_key);
        let listed = listed(&snapshot, token.id, token.public_key);
        if details.phase != LocalMachinePhase::Uninitialized
            && joining.is_none()
            && listed.is_none()
        {
            machine::confirm(
                reset_asks.clone(),
                "Reset the Server before adding it to this Cluster?",
            )?;
            machine::leave(&mut target_client, &details).await?;
            target_client = helpers::reconnect_direct(matches, &connection).await?;
            token = machine::inspect_token(&mut target_client, token_request)
                .await?
                .1;
        }
        let policy = policy.settle(listed.or(joining), |args| {
            crate::handlers::rerun(matches, args)
        })?;
        let claimed = crate::enrollment::claims(&token.runtime);
        let first_key = token.first_key;
        let history = config.path().with_extension("enrollment");
        let admitter = match (own_device, joining.and_then(admitted_by)) {
            (Some(_), Some(admitting)) => Some(admitting),
            (Some(_), None) => crate::enrollment::admitter_for(&members, token.id)
                .map(|pick| {
                    crate::enrollment::local::admitter(&history, token.id, pick, |saved| {
                        members
                            .machines
                            .iter()
                            .any(|observed| observed.machine.id == saved && observed.can_be_asked())
                    })
                })
                .transpose()?,
            (None, _) => None,
        }
        .filter(|admitting| *admitting != entry_id);
        let snapshot = match admitter {
            Some(admitting) => {
                crate::enrollment::observe_enrollment(
                    &mut entry,
                    Some(&ployz_core::MachineTarget::from(&admitting)),
                )
                .await?
            }
            None => snapshot,
        };

        let assignment = crate::enrollment::local::save_assignment(
            &history,
            &RegisterRequest {
                join_approval: None,
                join_confirmation: None,
                machine_id: token.id,
                assigned_subnet: None,
                initial_policy: policy,
                name,
                storage: storage.choice(),
                public_key: token.public_key,
                public_ip: token.public_ip,
                advertised_endpoints: token.advertised_endpoints,
                runtime: token.runtime,
                capabilities: Vec::new(),
                first_key: None,
                adding_cli_approves: false,
            },
            &snapshot,
        )?;
        // This CLI runs the joiner's catch-up, so it claims what it honors. The saved
        // assignment never holds a claim, so it is set on the copy Register carries.
        let mut assignment = assignment;
        assignment.request.capabilities = claimed.into_iter().map(str::to_owned).collect();
        assignment.request.first_key = first_key;
        assignment.request.adding_cli_approves = own_device.is_some();
        let assigned = assignment.machine.clone();
        let registration =
            match crate::enrollment::publish_enrollment(&mut entry, &assignment, admitter).await {
                Err(error)
                    if error.enforcement().is_some_and(|gate| {
                        gate.capability == ployz_core::JOIN_APPROVAL_CAPABILITY
                        // A forgotten Server needs a new identity, not an approval.
                        && gate.reason != Some(ployz_core::GateReason::MemberRemoved)
                    }) =>
                {
                    let refused_after_draft = tokio::time::Instant::now();
                    let code = ployz_core::authority::join::code(assigned.id, assigned.public_key);
                    let expected = ployz_core::RegisterRequest {
                        assigned_subnet: Some(assigned.subnet),
                        ..assignment.request.clone()
                    };
                    let join_entry = if entry_answers {
                        crate::device::JoinEntry::Chosen {
                            pins_its_devices: admitter.is_none(),
                        }
                    } else {
                        crate::device::JoinEntry::relayed(config.path()).await?
                    };
                    let signing = crate::device::DeviceSigning::load(&crate::device::key::path(
                        config.path(),
                    ))?;
                    if let (Some(ployz_core::JoinDraft(body)), Some(signing)) =
                        (error.evidence::<ployz_core::JoinDraft>(), &signing)
                    {
                        let mut approved = assignment.clone();
                        approved.request.join_approval = Some(crate::device::sign_offered_join(
                            signing,
                            &expected,
                            body,
                            &join_entry,
                            admitter,
                        )?);
                        approved.request.adding_cli_approves = false;
                        crate::enrollment::publish_enrollment(&mut entry, &approved, admitter)
                            .await?
                    } else {
                        let signed = crate::device::within_approval_window(
                            refused_after_draft,
                            &assigned.name,
                            &code,
                            crate::device::sign_waiting_join(
                                &mut entry,
                                config.path(),
                                &expected,
                                join_entry,
                                admitter,
                            ),
                        )
                        .await?;
                        if !signed {
                            return Err(Error::from(error)
                                .hint(Hint::Next(format!("ployz device approve --join {code}"))));
                        }
                        assignment.request.adding_cli_approves = false;
                        crate::enrollment::publish_enrollment(&mut entry, &assignment, admitter)
                            .await?
                    }
                }
                result => result?,
            };
        let approved = registration.assigned_machine.join_approval.is_some();
        let pin = join_pin(
            own_device,
            (entry_answers && admitter.is_none()).then_some(&registration.devices),
        );
        let (_, join_confirmation) = machine::enroll_member(
            &mut target_client,
            EnrollRequest {
                role: EnrollAs::Member {
                    registration,
                    pin: Some(pin),
                },
                wireguard_mtu,
                pinned,
            },
        )
        .await?;
        if approved {
            let mut confirmed = assignment.clone();
            confirmed.request.join_confirmation =
                Some(join_confirmation.ok_or_else(machine::confirmation_missing)?);
            let answered =
                crate::enrollment::publish_enrollment(&mut entry, &confirmed, admitter).await?;
            // The daemon restarts after it enrolls, so this dials the same connection again.
            crate::enrollment::confirm_join(
                async || helpers::connect_direct(matches, &connection).await,
                confirmed
                    .request
                    .capabilities
                    .iter()
                    .any(|claim| claim == ployz_core::JOIN_TRUST_CAPABILITY),
                &answered,
            )
            .await?;
        }

        Ok::<_, Error>(assigned)
    })?;
    // The Machine joined: everything after is a follow-up that makes the result partial.
    let follow_up = (|| {
        connection = connection.with_machine_id(assigned.id);
        config.save_connection(&context_name, connection.clone())?;
        crate::ui::stream(format_args!("Added Server {}.", assigned.name));

        runtime.block_on(helpers::wait_direct_participating(
            matches,
            &connection,
            "added Server did not become ready",
        ))?;

        let catch_up = runtime.block_on(async {
            let mut entry = super::super::reconnect_client(matches, options.context()).await?;
            Ok::<_, Error>(crate::enrollment::catch_up::follow_globals(&mut entry, &assigned).await)
        })?;
        catch_up.map_err(|error| {
            crate::enrollment::catch_up::joined_catch_up_error(error, &assigned, |args| {
                crate::cli::Rerun::then(matches, args).set("context", &context_name)
            })
        })?;
        // The wait above may have printed retries; this line says it ended well.
        crate::ui::stream(format_args!("Server {} is ready.", assigned.name));
        Ok(())
    })();
    crate::ui::emit_committed(
        json!({ "server": crate::enrollment::output::server_json(&assigned) }),
        follow_up,
    )
}

fn admitted_by(joining: &Machine) -> Option<MachineId> {
    let approval = joining.join_approval.as_ref()?.open().ok()?;
    approval.admitting_machines.first().copied()
}

/// The Devices whose join approval the new Server accepts: this computer's own key, and the
/// keys the entry trusts when it answered over a route the person chose. Never the keys a
/// relayed reply names, so a capsule Cloud forged under its own Device is refused.
fn join_pin(
    own: Option<ployz_core::DeviceKey>,
    entry: Option<&Vec<ployz_core::DeviceKey>>,
) -> ployz_core::JoinPin {
    let mut devices: Vec<_> = own.into_iter().collect();
    for key in entry.into_iter().flatten() {
        if !devices.contains(key) {
            devices.push(*key);
        }
    }
    ployz_core::JoinPin { devices }
}

/// Refuse, before anything is asked of the Cluster, a join this CLI can't pin: it holds no
/// approved device key, and reaches the Cluster only through Ployz Cloud, which could hand
/// the new Server a capsule of its own.
fn require_a_pin(pinnable: bool, destination: &str) -> Result<(), Error> {
    if pinnable {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "{destination} can't join from here: this computer has no approved device key and reaches your Servers only through Ployz Cloud. Run it from an approved device, or add --connect ssh://USER@SERVER for a Server of the Cluster. Nothing was enrolled."
    )))
}

/// A Server that answers as the entry for its own add vouches only for its own state, which
/// a forgotten Server still holds; another Server's view decides whether it is a member.
fn require_another_entry(
    entry: MachineId,
    target: MachineId,
    destination: &str,
) -> Result<(), Error> {
    if entry != target {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "{destination} answered as the entry for its own add, so its membership can't be checked. Nothing was enrolled. Run it again with --connect naming another Server of the Cluster."
    )))
}

/// A Server's name names one Server: `ps`, `server rm` and the rest select by it.
fn require_free_name(
    snapshot: &EnrollmentSnapshot,
    id: MachineId,
    name: &MachineName,
    destination: &str,
) -> Result<(), Error> {
    let named = || {
        snapshot
            .machines
            .iter()
            .filter(|machine| machine.name == *name)
    };
    // A Server keeps a name it already holds, even one a concurrent add duplicated.
    if named().any(|machine| machine.id == id) {
        return Ok(());
    }
    let Some(holder) = named().next() else {
        return Ok(());
    };
    Err(Error::conflict(format!(
        "Server {name} already has that name (ID {}). Nothing was enrolled.",
        holder.id
    ))
    .hint(Hint::Next(format!(
        "ployz server add {destination} --name NAME"
    ))))
}

/// The Server the Cluster lists under this identity. Only a listed Server resumes its join. One
/// this computer assigned that the Cluster no longer lists was forgotten, and still holds the
/// state it had then.
fn listed(
    snapshot: &EnrollmentSnapshot,
    id: MachineId,
    public_key: WireGuardPublicKey,
) -> Option<&Machine> {
    snapshot
        .machines
        .iter()
        .find(|machine| machine.id == id && machine.public_key == public_key)
}

#[cfg(test)]
mod tests {
    use ployz_core::{Machine, MachineId, MachineName, WireGuardPublicKey};

    use super::*;

    #[test]
    fn catch_up_failure_after_add_reports_joined_membership() {
        let assigned = assigned_machine("edge", 'a');
        let failure = crate::enrollment::catch_up::joined_catch_up_error(
            crate::global_catch_up::CatchUpError::new(
                crate::failure::Failure::usage("deploy timed out".to_owned())
                    .hint(Hint::Next("ployz deploy".into())),
                vec![ployz_core::QualifiedService::system_ingress()],
            ),
            &assigned,
            crate::cli::Rerun::plain,
        );
        let message = failure.to_string();
        assert!(message.starts_with("Server joined"), "{message}");
        assert!(message.contains("remains a Cluster member"), "{message}");
        let hints = failure.hints();
        let command = hints
            .iter()
            .find_map(|hint| match hint {
                Hint::Retry(command) => Some(command),
                Hint::Next(_)
                | Hint::Inspect(_)
                | Hint::Undo(_)
                | Hint::Closest(_)
                | Hint::Valid(_) => None,
            })
            .unwrap();
        assert_eq!(
            shell_words::split(command.command()).unwrap(),
            [
                "ployz",
                "server",
                "set",
                &assigned.id.to_string(),
                "--accepts-ingress",
                "true"
            ]
        );
        assert_eq!(failure.causes(), ["deploy timed out"]);
        assert_eq!(
            failure.report().code,
            ployz_core::RpcErrorCode::InvalidArgument
        );
        assert!(hints.contains(&Hint::Next("ployz deploy".into())));
    }

    #[test]
    fn only_a_server_the_cluster_lists_resumes_its_join() {
        let history = tempfile::tempdir().unwrap();
        let survivor = assigned_machine("machine-2", 'b');
        let mut joined = EnrollmentSnapshot {
            network: "10.210.0.0/16".parse().unwrap(),
            machines: vec![survivor.clone()],
            target_versions: Default::default(),
            doors: None,
        };
        let returning = assigned_machine("machine-3", 'c');
        let saved = crate::enrollment::local::save_assignment(
            history.path(),
            &RegisterRequest {
                join_approval: None,
                join_confirmation: None,
                machine_id: returning.id,
                assigned_subnet: None,
                initial_policy: Default::default(),
                name: returning.name.clone(),
                storage: ployz_core::StorageChoice::None,
                public_key: returning.public_key,
                public_ip: None,
                advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                    "192.0.2.3:51820".parse().unwrap(),
                )],
                runtime: Default::default(),
                capabilities: Vec::new(),
                first_key: None,
                adding_cli_approves: false,
            },
            &joined,
        )
        .unwrap();
        joined.machines.push(saved.machine);
        assert!(
            listed(&joined, returning.id, returning.public_key).is_some(),
            "a Server the Cluster lists resumes its join"
        );

        let forgotten = EnrollmentSnapshot {
            machines: vec![survivor],
            ..joined
        };
        assert!(
            listed(&forgotten, returning.id, returning.public_key).is_none(),
            "a forgotten Server is reset, whatever this computer once assigned it"
        );
    }

    #[test]
    fn a_server_cannot_be_added_through_itself() {
        let target = assigned_machine("machine-3", 'c');
        let other = assigned_machine("machine-1", 'a');
        assert!(require_another_entry(other.id, target.id, "root@machine-3").is_ok());
        let refusal = require_another_entry(target.id, target.id, "root@machine-3").unwrap_err();
        let message = refusal.to_string();
        assert!(
            message.contains("root@machine-3 answered as the entry"),
            "a forgotten Server's own view can't vouch for it: {message}"
        );
        assert!(
            message.contains("--connect naming another Server"),
            "names --connect through another Server: {message}"
        );
    }

    #[test]
    fn a_server_cannot_take_a_name_another_server_has() {
        let live = assigned_machine("machine-1", 'a');
        let joining = assigned_machine("machine-3", 'c');
        let snapshot = EnrollmentSnapshot {
            network: "10.210.0.0/16".parse().unwrap(),
            machines: vec![live.clone(), joining.clone()],
            target_versions: Default::default(),
            doors: None,
        };
        let refusal =
            require_free_name(&snapshot, joining.id, &live.name, "root@machine-3").unwrap_err();
        let message = refusal.to_string();
        assert!(
            message.contains("Server machine-1 already has that name"),
            "names the Server that holds it: {message}"
        );
        assert!(
            refusal.hints().iter().any(|hint| matches!(
                hint,
                Hint::Next(next) if next == "ployz server add root@machine-3 --name NAME"
            )),
            "next: names --name: {:?}",
            refusal.hints()
        );
        assert!(
            require_free_name(&snapshot, joining.id, &joining.name, "root@machine-3").is_ok(),
            "a Server resuming its own join keeps its name"
        );
        let twin = Machine {
            name: live.name.clone(),
            ..joining.clone()
        };
        let duplicated = EnrollmentSnapshot {
            machines: vec![live, twin.clone()],
            ..snapshot.clone()
        };
        assert!(
            require_free_name(&duplicated, twin.id, &twin.name, "root@machine-3").is_ok(),
            "a Server whose name a concurrent add duplicated still resumes under it"
        );
        assert!(
            require_free_name(
                &snapshot,
                joining.id,
                &MachineName::parse("machine-4").unwrap(),
                "root@machine-3"
            )
            .is_ok()
        );
    }

    fn assigned_machine(name: &str, seed: char) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(seed.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: "10.210.1.0/24".parse().unwrap(),
            public_key: WireGuardPublicKey([seed as u8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }
}
