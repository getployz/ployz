//! Cloud enrollment: what `ployz server add` with a token runs.

use crate::cloud;
use crate::cluster::{Call, Deadline, Wait};
use std::{future::Future, time::Duration};
use tracing::Instrument as _;

use ployz_core::{
    CloudEnrollToken, DescribeContractRequest, EnrollAs, EnrollRequest, Hint, InspectRequest,
    LocalMachinePhase, Machine, MachineDetails, MachineName, MachineToken, ManagementCapability,
    ManagementClientLabel, PinnedAddresses, RecoveryCode, SetManagementClientRequest,
    SetPushTargetRequest, StorageChoice, op,
};

use super::plan::ABANDON_SEALING_KEY;
use super::recovery::{KEEP_THE_CODE, RECOVERY_CODE_NOT_SAVED, wrap_sealing_key};
use super::{AskedPolicy, EnrollPlan, founding, machine};
use crate::cloud::enroll::{
    CloudPairing, EnrollIdentity, EnrollStage, Initialize, InitializeMode, Join, Outcome, Recovery,
};
use crate::cloud::origin::CloudOrigin;
use crate::connect::{Client, ConnectError};
use crate::context::{Connection, ContextError, SelectedConnections, Transport};
use crate::device::{self, JoinEntry};
use crate::failure::Failure as Error;
use crate::provisioning::Installation;
use crate::setup_report::{SetupReport, Step};
use crate::ui::{self, Fields};

/// An enrollment whose final callback succeeded: the Server is enrolled even when what
/// followed failed.
#[derive(Debug)]
pub(crate) struct Enrolled {
    pub(crate) printed: Result<ui::Done, Error>,
}

/// One Cloud enrollment: what it asks, the token Cloud issued, and
/// `install`, which installs this CLI's daemon version on the enrolling host.
pub(crate) struct Enrollment<'a, Install> {
    pub(crate) plan: &'a EnrollPlan,
    pub(crate) token: &'a CloudEnrollToken,
    pub(crate) cloud_url: &'a str,
    pub(crate) from: TokenFrom<'a>,
    pub(crate) passkeys: &'a [ployz_core::authority::Passkey],
    pub(crate) install: &'a Install,
    pub(crate) progress: &'a dyn Fn(&ui::Follow, EnrollStage),
    pub(crate) first_key: Option<LineFirstKey<'a>>,
}

/// Where `token` came from.
#[derive(Clone, Copy)]
pub(crate) enum TokenFrom<'a> {
    /// In this Organization, by this computer: a Cluster this founds over a connection the
    /// person chose is pinned for it.
    Here {
        organization: &'a str,
    },
    /// From an install code, with the Servers page where a person approves this Server.
    ByCode {
        servers_page: Option<&'a str>,
    },
    Elsewhere,
}

#[derive(Clone, Copy)]
pub(crate) struct LineFirstKey<'a> {
    pub(crate) data_dir: &'a std::path::Path,
    pub(crate) line: &'a ployz_core::first_key::LineKey,
}

/// How long after asking a person is likely still at the page that approves the join.
const APPROVAL_LIKELY: Duration = Duration::from_secs(2 * 60);

/// How long to wait before asking Cloud again, `waited` into waiting for approval.
fn approval_poll(waited: Duration) -> Duration {
    if waited < APPROVAL_LIKELY {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(10)
    }
}

/// Repeat `ask` until its answer is anything but that the join still needs approval.
async fn until_approved<Answer>(ask: impl Fn() -> Answer) -> Result<Outcome, cloud::enroll::Error>
where
    Answer: Future<Output = Result<Outcome, cloud::enroll::Error>>,
{
    let started = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(approval_poll(started.elapsed())).await;
        match ask().await {
            Err(error)
                if error.capability().as_deref() == Some(ployz_core::JOIN_APPROVAL_CAPABILITY) => {}
            answer => return answer,
        }
    }
}

/// The Server this enrollment asked Cloud for, as its daemon reported it.
struct Identified {
    details: MachineDetails,
    machine_token: MachineToken,
    name: MachineName,
    initial_policy: ployz_core::InitialMachinePolicy,
    identity: EnrollIdentity,
}

impl<Install, InstallFuture> Enrollment<'_, Install>
where
    Install: Fn(Installation) -> InstallFuture,
    InstallFuture: Future<Output = Result<(), Error>>,
{
    /// Enroll, reporting Joining only after the daemon accepts enrollment, then send Cloud
    /// the best-effort setup report for the outcome.
    pub(crate) async fn run(&self, out: ui::Follow) -> Result<Enrolled, Error> {
        let report_url = CloudOrigin::new(self.cloud_url).report_url();
        crate::setup_report::send_started(&report_url, self.token).await;
        let mut report = SetupReport::start();
        let setup = self.steps(out, &mut report).await;
        report
            .send(&report_url, self.token, setup.as_ref().err())
            .await;
        setup
    }

    async fn steps(&self, out: ui::Follow, report: &mut SetupReport) -> Result<Enrolled, Error> {
        let plan = self.plan;
        // First, so a failed first install still reports what it ran on.
        if dials_this_host(plan) {
            report.read_host();
        }
        let asked = plan.shaping().policy()?;
        let requested_name = plan.shaping().name()?;
        let cluster_name = plan.shaping().cluster_name()?;
        let requested_storage = plan.shaping().storage();
        // `--public-ip` and `--wg-endpoint` shape the identity Cloud registers, and pin what the
        // daemon would otherwise rediscover, as a direct join does (#3515).
        let token_request = plan.shaping().token_request()?;
        let pinned = machine::pinned(&token_request);
        // Before anything is installed or reset: Cloud forgets the old key only for a founder
        // that hands it the new key's backup, so the person must see the new code.
        if plan.shaping().abandons_sealing_key().is_some() && !shows_code(plan) {
            return Err(Error::usage(format!(
                "--{ABANDON_SEALING_KEY} starts a new Cluster with a new recovery code, which this add must show you. Run it at a terminal, or add --show-recovery-code to --json."
            )));
        }

        (self.progress)(&out, EnrollStage::Installing);
        if let Some(remote) = plan.remote_target()
            && !plan.no_install()
        {
            // A remote host is provisioned once, up front, with this CLI's release.
            crate::provisioning::provision_target(
                remote,
                &plan.shaping().version(),
                &requested_storage,
                &plan.docker_consent(),
            )
            .instrument(crate::trace::phase("install"))
            .await?;
        }
        let mut client = async {
            let client = connect_machine(plan, self.install).await?;
            synchronize_daemon(plan, client, self.install).await
        }
        .instrument(crate::trace::phase("joiner.connect"))
        .await?;
        if let Some(remote) = plan.remote_target() {
            // A Cluster this founds trusts this computer's Device from the start. A Server
            // whose disk already holds a key keeps it. After the dial, which already
            // accepted the Server's host key.
            let line = ployz_core::first_key::LineKey::Device {
                key: crate::handlers::device::own_key(&plan.reach().config())?,
            };
            crate::provisioning::arm_first_key(remote, &line).await?;
        }
        if plan.shaping().reset() {
            client = ensure_uninitialized(plan, client).await?;
        }
        if let Some(first_key) = self.first_key {
            crate::first_key_line::arm(first_key.data_dir, first_key.line)?;
        }
        report.step(Step::Enroll);
        let (identified, outcome) = self
            .identify(
                &out,
                &mut client,
                token_request,
                requested_name,
                requested_storage.choice(),
                &asked,
            )
            .await?;
        report.sizes_from(&identified.machine_token);
        report.step(Step::Storage);
        match outcome {
            Outcome::Join(_) if plan.shaping().abandons_sealing_key().is_some() => {
                Err(Error::conflict(format!(
                    "--{ABANDON_SEALING_KEY} starts a new Cluster, and Ployz Cloud answered with a Cluster to join, so this Server joined nothing. If you already started a new Cluster and never saw its recovery code, run ployz recovery rotate on its first Server. If you are locked out of the old key, follow Start over in Ployz Cloud from its first step."
                )))
            }
            Outcome::Join(join) => {
                report.enrolled(join.storage.choice(), false);
                if cluster_name.is_some() {
                    super::plan::joined_unnamed();
                }
                if plan.shaping().ingress_closed() {
                    super::plan::joined_open();
                }
                self.join(out, client, identified, *join, pinned, report)
                    .await
            }
            Outcome::Initialize(initialize) => {
                report.enrolled(initialize.storage.choice(), true);
                self.found(out, client, identified, pinned, initialize, report)
                    .instrument(crate::trace::phase("found"))
                    .await
            }
        }
    }

    async fn identify(
        &self,
        out: &ui::Follow,
        client: &mut Client,
        token_request: InspectRequest,
        requested_name: Option<MachineName>,
        requested_storage: StorageChoice,
        asked: &AskedPolicy,
    ) -> Result<(Identified, Outcome), Error> {
        let (plan, token) = (self.plan, self.token);
        let progress = |stage| (self.progress)(out, stage);
        let url = CloudOrigin::new(self.cloud_url).enroll_url();
        let (details, machine_token) = machine::inspect_token(client, token_request)
            .instrument(crate::trace::phase("joiner.inspect"))
            .await?;
        let initial_policy =
            asked.settle(existing(&details), |args| plan.reach().rerun(args).line())?;
        let name = machine::machine_name(requested_name, &machine_token);
        tracing::Span::current().record("ployz.server", name.as_str());
        let mut identity = EnrollIdentity::from_machine_token(
            name.clone(),
            &machine_token,
            requested_storage,
            initial_policy.clone(),
        )
        .abandoning(plan.shaping().abandons_sealing_key());
        if let Some(approval) = machine::joining(&details, &machine_token)
            .and_then(|machine| machine.join_approval.as_ref())
        {
            identity = identity.via(device::admitting_machine(approval)?);
        }
        progress(EnrollStage::Enrolling);
        let config = plan.reach().config();
        let approves = device::key::load(&device::key::path(&config))?.is_some();
        let asking = if approves {
            identity.approving()
        } else {
            identity.clone()
        };
        let outcome = match cloud::enroll::enroll(&url, token, &asking)
            .instrument(crate::trace::phase("cloud.enroll"))
            .await
        {
            Err(error)
                if error.capability().as_deref() == Some(ployz_core::JOIN_APPROVAL_CAPABILITY) =>
            {
                let refused_after_draft = tokio::time::Instant::now();
                let code = ployz_core::authority::join::code(
                    machine_token.id,
                    machine_token.public_key,
                    machine_token.waypost_key,
                );
                if approves {
                    let expected = ployz_core::RegisterRequest {
                        join_approval: None,
                        join_confirmation: None,
                        machine_id: machine_token.id,
                        assigned_subnet: None,
                        initial_policy: initial_policy.clone(),
                        name: name.clone(),
                        storage: requested_storage,
                        public_key: machine_token.public_key,
                        waypost_key: machine_token.waypost_key,
                        public_ip: machine_token.public_ip,
                        advertised_endpoints: machine_token.advertised_endpoints.clone(),
                        runtime: Default::default(),
                        capabilities: Vec::new(),
                        first_key: None,
                        adding_cli_approves: false,
                    };
                    // The join waits on the Server Cloud's Register reached. The one entry Cloud
                    // hands over is usually it; when it holds no such join, every Server is asked.
                    let signed =
                        device::within_approval_window(refused_after_draft, &name, &code, async {
                            for every in [false, true] {
                                let mut entry = if every {
                                    plan.reach()
                                        .any_entry()
                                        .instrument(crate::trace::phase("entry.connect"))
                                        .await?
                                } else {
                                    match plan
                                        .reach()
                                        .entry()
                                        .instrument(crate::trace::phase("entry.connect"))
                                        .await
                                    {
                                        Ok(entry) => entry,
                                        Err(error)
                                            if error.connect_error().is_some()
                                                || error.connect_failure().is_some() =>
                                        {
                                            continue;
                                        }
                                        Err(error) => return Err(error),
                                    }
                                };
                                let from = if crate::sealing_pin::SealTo::direct(&entry) {
                                    JoinEntry::Chosen {
                                        pins_its_devices: false,
                                    }
                                } else {
                                    JoinEntry::relayed(&config).await?
                                };
                                if let Some(admitting) =
                                    device::sign_waiting_join(&mut entry, &config, &expected, from)
                                        .instrument(crate::trace::phase("approve"))
                                        .await?
                                {
                                    return Ok(Some(admitting));
                                }
                            }
                            Ok(None)
                        })
                        .await?;
                    if let Some(admitting) = signed {
                        identity = identity.via(admitting);
                        cloud::enroll::enroll(&url, token, &identity)
                            .instrument(crate::trace::phase("cloud.enroll"))
                            .await?
                    } else {
                        return Err(error.into());
                    }
                } else if !dials_this_host(plan) {
                    return Err(unpinnable_join(&name));
                } else if plan.waits_for_approval() {
                    super::output::ask_approval(
                        match self.from {
                            TokenFrom::ByCode { servers_page } => servers_page,
                            TokenFrom::Here { .. } | TokenFrom::Elsewhere => None,
                        },
                        &code,
                    );
                    let wait = super::output::ApprovalWait::start();
                    let enrolled = until_approved(|| {
                        cloud::enroll::enroll(&url, token, &asking)
                            .instrument(crate::trace::phase("cloud.enroll"))
                    })
                    .await?;
                    wait.approved();
                    enrolled
                } else {
                    return Err(Error::from(error)
                        .hint(Hint::Next(format!("ployz device approve --join {code}"))));
                }
            }
            Err(error @ cloud::enroll::Error::TokenRefused)
                if plan
                    .shaping()
                    .abandons_sealing_key()
                    .and_then(|key| founded_in_place_of(&details, key))
                    .is_some() =>
            {
                return Err(Error::from(error).context(
                    "This Server already started a new Cluster, and the run that started it didn't show its recovery code. Run ployz recovery rotate now to make one.",
                ));
            }
            result => result?,
        };
        Ok((
            Identified {
                details,
                machine_token,
                name,
                initial_policy,
                identity,
            },
            outcome,
        ))
    }

    async fn join(
        &self,
        out: ui::Follow,
        mut client: Client,
        identified: Identified,
        join: Join,
        pinned: PinnedAddresses,
        report: &mut SetupReport,
    ) -> Result<Enrolled, Error> {
        let (plan, token) = (self.plan, self.token);
        let progress = |stage| (self.progress)(&out, stage);
        let Identified {
            details,
            initial_policy,
            identity,
            ..
        } = identified;
        let callback_url = CloudOrigin::new(self.cloud_url).callback_url();
        let enroll_url = CloudOrigin::new(self.cloud_url).enroll_url();
        let assigned = join.registration.assigned_machine.clone();
        machine::check_cluster([&assigned])?;
        let local = already_assigned(&details, &join.registration)?;
        if ployz_core::InitialMachinePolicy::from(&assigned) != initial_policy
            || local.is_some_and(|machine| {
                ployz_core::InitialMachinePolicy::from(machine) != initial_policy
            })
        {
            return Err(Error::conflict(
                "initial policy differs from the currently observed Server; enrollment does not edit an existing Server",
            ));
        }
        let pairing = join.pairing;
        // An approved join is published only once the joiner's confirmation comes back through
        // Cloud. A rerun that finds the Server still joining replays its Enroll to read it again.
        let relays =
            assigned.join_approval.is_some() && details.phase != LocalMachinePhase::Participating;
        let pin = cli_join_pin(plan, &assigned.name)?;
        let member = EnrollRequest {
            role: EnrollAs::Member {
                registration: join.registration,
                pin,
            },
            wireguard_mtu: plan.shaping().wg_mtu(),
            pinned,
        };
        if local.is_none() {
            client = ensure_uninitialized(plan, client).await?;
            progress(EnrollStage::Storage);
            client = provision_storage(plan, client, &join.storage, self.install)
                .instrument(crate::trace::phase("joiner.storage"))
                .await?;
        }
        report.step(Step::Join);
        let confirmed = if local.is_none() || relays {
            let (accepted, confirmation) =
                enroll_pushing(&mut client, self.cloud_url, assigned.id, member)
                    .instrument(crate::trace::phase("joiner.enroll"))
                    .await?;
            confirmation.map(|proof| (accepted.join_approval, proof))
        } else {
            None
        };
        if relays {
            let (approval, confirmation) = confirmed.ok_or_else(machine::confirmation_missing)?;
            let approval = approval.ok_or_else(|| {
                Error::conflict("The joining Server returned a confirmation without its approval.")
            })?;
            let identity = identity.via(device::admitting_machine(&approval)?);
            let answered =
                cloud::enroll::enroll(&enroll_url, token, &identity.confirming(confirmation))
                    .instrument(crate::trace::phase("cloud.confirm"))
                    .await?;
            let claimed = identity.claims(ployz_core::JOIN_TRUST_CAPABILITY);
            match answered {
                Outcome::Join(join) => {
                    // A retry can straddle the joiner's restart into private replication.
                    let via = client.connection().clone();
                    crate::enrollment::confirm_join(
                        async || {
                            machine::connect_direct_within(plan.reach().ssh_timeout(), &via).await
                        },
                        claimed,
                        &join.registration,
                    )
                    .instrument(crate::trace::phase("joiner.confirm"))
                    .await?;
                }
                Outcome::Initialize(_) if claimed => {
                    return Err(Error::conflict(
                        "Cloud answered this Server's join confirmation with a founding. Nothing joined; run the install command again.",
                    ));
                }
                Outcome::Initialize(_) => {}
            }
        }
        progress(EnrollStage::Joining);
        let mut ready = wait_phase(
            plan,
            Awaited::Enrolled {
                id: assigned.id,
                via: client.connection(),
            },
            "the joined Server did not become ready",
        )
        .instrument(crate::trace::phase("joiner.participating"))
        .await?;
        let sealing = sealing(&mut ready).await?;
        progress(EnrollStage::Publishing);
        // Mint a fresh capability; Cloud verifies replacements when enrollment resumes.
        let capability = set_cloud_management_client(plan, &mut ready)
            .instrument(crate::trace::phase("joiner.management_client"))
            .await?;
        let catch_up = async {
            let mut ready = with_server_access(ready, plan.reach().any_entry().await);
            super::catch_up::follow_globals(&mut ready, &assigned).await
        }
        .instrument(crate::trace::phase("globals"))
        .await;
        // Cloud may use the replacement after publication, revoking this key.
        // A committed join remains enrolled even when Global catch-up needs a separate retry.
        async {
            cloud::enroll::publish(
                &callback_url,
                token,
                assigned.id,
                &pairing.secret,
                &capability,
            )
            .await?;
            cloud::enroll::callback(
                &callback_url,
                token,
                assigned.id,
                &pairing.secret,
                sealing,
                None,
                None,
            )
            .await
        }
        .instrument(crate::trace::phase("cloud.publish"))
        .await?;
        ui::stream(format_args!("Joined Server {}.", assigned.name));
        // The join is committed; a catch-up failure makes it partial.
        let printed = out.answer().committed(
            serde_json::json!({ "server": super::output::server_json(&assigned), "founded": false }),
            catch_up.map_err(|error| {
                super::catch_up::joined_catch_up_error(error, &assigned, |args| {
                    Hint::from(plan.reach().rerun(args))
                })
            }),
        );
        Ok(Enrolled { printed })
    }

    async fn trust_passkeys(
        &self,
        ready: &Client,
        machine: &Machine,
    ) -> Vec<ployz_core::CheckCode> {
        if self.passkeys.is_empty() {
            return Vec::new();
        }
        let codes = self
            .passkeys
            .iter()
            .map(|passkey| passkey.public_key.check_code());
        match crate::handlers::device::passkey::trust_founded(
            ready,
            &self.plan.reach().config(),
            self.passkeys,
        )
        .await
        {
            Ok(()) => codes.collect(),
            Err(error) => {
                let commands: Vec<String> = codes
                    .map(crate::handlers::device::passkey::approve_command)
                    .collect();
                ui::warn(format!(
                    "{} didn't trust your passkeys: {error}. Approve them from this computer:\n  {}",
                    machine.name,
                    commands.join("\n  ")
                ));
                Vec::new()
            }
        }
    }

    async fn found(
        &self,
        out: ui::Follow,
        mut client: Client,
        identified: Identified,
        pinned: PinnedAddresses,
        initialize: Initialize,
        report: &mut SetupReport,
    ) -> Result<Enrolled, Error> {
        let (plan, token) = (self.plan, self.token);
        let progress = |stage| (self.progress)(&out, stage);
        let cloud_url = self.cloud_url;
        let Identified {
            details,
            machine_token,
            name,
            initial_policy,
            ..
        } = identified;
        let Initialize {
            mode,
            pairing,
            storage,
            recovery,
        } = initialize;
        let claim = pairing.secret.founding_claim();
        let abandons = plan.shaping().abandons_sealing_key();
        // Cloud committed this founder before its reply was lost: the given-up key is gone, and
        // the code that backed up the new one was never shown.
        let unseen_code = matches!(
            (&recovery, mode),
            (Some(Recovery::Seed(seed)), InitializeMode::Resume)
                if abandons.and_then(|key| founded_in_place_of(&details, key))
                    == Some((claim, seed.expected_public_key))
        );
        let (abandons, recovery) = if unseen_code {
            (None, None)
        } else {
            (abandons, recovery)
        };
        if let Some(key) = abandons
            && !matches!(recovery, Some(Recovery::BackUp))
        {
            // A Cloud that still waits for the old key, or never read the flag: found nothing.
            let released = match mode {
                InitializeMode::New => format!(
                    " {}.",
                    release_founding(cloud_url, token, details.id, &pairing).await
                ),
                InitializeMode::Resume => String::new(),
            };
            return Err(Error::conflict(format!(
                "Ployz Cloud didn't agree to start a new Cluster in place of the one with Sealing Key {key}, so this Server started nothing.{released} Check the key on Start over in Ployz Cloud, and that Ployz Cloud is up to date."
            )));
        }
        if let (Some(Recovery::Seed(seed)), TokenFrom::Here { organization }) =
            (&recovery, &self.from)
            && let Some(pin) = crate::sealing_pin::pinned_other_than(
                &crate::sealing_pin::Pins::beside(&plan.reach().config()),
                organization,
                seed.expected_public_key,
            )
            .map_err(Error::from)?
        {
            let released = match mode {
                InitializeMode::New => format!(
                    " {}.",
                    release_founding(cloud_url, token, details.id, &pairing).await
                ),
                InitializeMode::Resume => String::new(),
            };
            return Err(Error::conflict(seed_not_pinned(
                seed.expected_public_key,
                pin.public_key,
                &released,
            )));
        }
        let state = match (mode, details.phase) {
            (InitializeMode::Resume, LocalMachinePhase::Participating) => {
                if !resumes_founding(details.founding, claim) {
                    return Err(refuse_founding(
                        cloud_url,
                        token,
                        details.id,
                        &pairing,
                        "this Server is already in a Cluster this enrollment didn't found",
                        false,
                    )
                    .await);
                }
                FounderLocalState::Resume {
                    machine: Box::new(details.machine.ok_or_else(|| {
                        Error::conflict(
                            "the matching founding Server has no participating identity".to_owned(),
                        )
                    })?),
                }
            }
            (InitializeMode::Resume, LocalMachinePhase::Uninitialized)
            | (InitializeMode::New, LocalMachinePhase::Uninitialized) => {
                FounderLocalState::Initialize
            }
            (InitializeMode::New, phase) => {
                let found = format!(
                    "a new founding claim requires an uninitialized Server, but its local phase is {}",
                    phase.as_str().escape_debug()
                );
                return Err(
                    refuse_founding(cloud_url, token, details.id, &pairing, &found, true).await,
                );
            }
            (InitializeMode::Resume, phase) => {
                return Err(Error::conflict(format!(
                    "the matching founding Server cannot resume from local phase {}",
                    phase.as_str().escape_debug()
                )));
            }
        };
        if let FounderLocalState::Resume { machine } = &state
            && ployz_core::InitialMachinePolicy::from(&**machine) != initial_policy
        {
            return Err(Error::conflict(
                "initial policy differs from the currently observed Server; enrollment does not edit an existing Server",
            ));
        }
        // A rerun on the founded Server finishes or repeats the enrollment; it founds nothing.
        let founding = matches!(state, FounderLocalState::Initialize);
        let machine = match state {
            FounderLocalState::Resume { machine } => {
                report.step(Step::Join);
                progress(EnrollStage::Joining);
                *machine
            }
            FounderLocalState::Initialize => {
                client = ensure_uninitialized(plan, client).await?;
                progress(EnrollStage::Storage);
                client = provision_storage(plan, client, &storage, self.install).await?;
                report.step(Step::Join);
                let request = EnrollRequest {
                    role: EnrollAs::Founder {
                        initial_policy,
                        name,
                        cluster_network: plan.shaping().network(),
                        public_ip: machine_token.public_ip,
                        advertised_endpoints: machine_token.advertised_endpoints,
                        grant: Some(ployz_core::FoundingGrant::Claim { claim }),
                    },
                    wireguard_mtu: plan.shaping().wg_mtu(),
                    pinned,
                };
                let enrolled = match &recovery {
                    Some(Recovery::Seed(seed)) => {
                        machine::enroll_for_recovery(&mut client, request, seed.clone()).await
                    }
                    Some(Recovery::BackUp) | None => machine::enroll(&mut client, request).await,
                };
                let machine = match enrolled {
                    Err(error) if let Some(unkeyed) = unkeyed(&error) => {
                        // The storage it set up stands; the enroll is what was refused.
                        progress(EnrollStage::Enrolling);
                        return Err(refuse_unkeyed(
                            unkeyed, cloud_url, token, details.id, &pairing,
                        )
                        .await);
                    }
                    enrolled => enrolled?,
                };
                progress(EnrollStage::Joining);
                machine
            }
        };
        let mut ready = wait_phase(
            plan,
            Awaited::Enrolled {
                id: machine.id,
                via: client.connection(),
            },
            "the first Server did not become ready",
        )
        .await?;

        let unnamed = founding::name_cluster(&ready, plan.shaping().cluster_name()?, |args| {
            plan.reach().rerun(args).line()
        })
        .await
        .and_then(Result::err);
        let mut partial = None;
        if let Err(error) =
            founding::open_ingress(&mut ready, &machine, plan.shaping().ingress_closed()).await
        {
            // An Ingress Proxy that failed only on other Servers, as a resumed founding finds,
            // does not hold back publication, as a joiner's catch-up failure does not.
            let elsewhere = error.only_elsewhere(&machine.id);
            let error = ingress_incomplete(
                plan,
                super::output::ingress_hints(
                    error.into(),
                    |args| Hint::from(plan.reach().rerun(args)),
                    |args| plan.reach().rerun(args).line(),
                ),
            );
            if !elsewhere {
                return Err(error);
            }
            partial = Some(error);
        }
        if let Some(error) = unnamed {
            match &partial {
                Some(_) => ui::warn(error.to_string()),
                None => partial = Some(error),
            }
        }
        let prints_code =
            plan.shows_recovery_code() || plan.shaping().abandons_sealing_key().is_some();
        let code = match recovery {
            Some(Recovery::BackUp) if prints_code && shows_code(plan) => {
                Some(RecoveryCode::generate())
            }
            Some(Recovery::BackUp) => {
                ui::note(
                    "This computer keeps a copy of your Sealing Key. To print a recovery code as well, run ployz recovery rotate.",
                );
                None
            }
            Some(Recovery::Seed(_)) => {
                let awaits = format!(
                    "This Server waits for your Sealing Key. Give it the key from the computer you signed in on: {}",
                    crate::recovery_copy::RECOVER_LINE
                );
                match crate::recovery_copy::recover(&mut ready, &plan.reach().config()).await {
                    Ok(Some(_)) => ui::note("Recovered your Sealing Key."),
                    Ok(None) => ui::note(awaits),
                    Err(error) => {
                        tracing::debug!(%error, "this Device's recovery copy didn't recover the key");
                        ui::note(awaits);
                    }
                }
                None
            }
            None => None,
        };
        let sealing = sealing(&mut ready).await?;
        if matches!(recovery, Some(Recovery::BackUp)) {
            ready.confirmed_sealing(sealing);
            crate::recovery_copy::offer(None, &mut ready, &plan.reach().config()).await;
        }
        let backup = match &code {
            Some(code) => Some(wrap_sealing_key(&mut ready, code).await?),
            None => None,
        };
        progress(EnrollStage::Publishing);
        // Repeated Set stages a fresh capability; its first operational RPC completes rotation.
        let capability = set_cloud_management_client(plan, &mut ready)
            .await
            .map_err(|error| {
                error.context(format!(
                    "Server initialized; Cloud Pairing publication incomplete. {}.",
                    cloud::enroll::AGAIN
                ))
            })?;
        let callback_url = CloudOrigin::new(cloud_url).callback_url();
        cloud::enroll::publish(
            &callback_url,
            token,
            machine.id,
            &pairing.secret,
            &capability,
        )
        .await?;
        let reply = cloud::enroll::callback(
            &callback_url,
            token,
            machine.id,
            &pairing.secret,
            sealing,
            backup.as_ref(),
            abandons,
        )
        .await
        .map_err(Error::from)
        .map_err(|error| match (&backup, abandons) {
            // Cloud kept the old key: only this founder finishing makes the new one count.
            (Some(_), Some(_)) => {
                error.context(format!("Recovery code not saved. {}", cloud::enroll::AGAIN))
            }
            (Some(_), None) => error.context(RECOVERY_CODE_NOT_SAVED),
            (None, _) => error,
        })?;
        if let Some(backup) = &backup
            && reply.recovery_backup_digest != Some(backup.digest())
        {
            return Err(Error::unavailable(RECOVERY_CODE_NOT_SAVED));
        }
        if let TokenFrom::Here { organization } = self.from {
            let pins = crate::sealing_pin::Pins::beside(&plan.reach().config());
            if let Err(error) = crate::sealing_pin::pin_founded(
                &mut ready,
                &pins,
                organization,
                plan.shaping().abandons_sealing_key(),
            )
            .await
            {
                ui::warn(format!(
                    "This computer didn't pin the new Cluster's Sealing Key: {error}. Pin it with {}.",
                    crate::sealing_pin::PIN_COMMAND
                ));
            }
        }
        if unseen_code
            && let Some(other) = partial.replace(Error::unavailable(RECOVERY_CODE_NOT_SAVED))
        {
            ui::warn(other.to_string());
        }
        let passkeys = self.trust_passkeys(&ready, &machine).await;
        let printed = founder_result(&machine, founding, code, &passkeys)
            .and_then(|result| out.answer().committed(result, partial.map_or(Ok(()), Err)));
        Ok(Enrolled { printed })
    }
}

/// The joiner's client for Global catch-up: entered at the joiner over the enrollment's own
/// connection, holding the route `access` holds to each other Server by its exact Machine
/// ID, with the origin it came with. Without `access`, the other Servers stay unrouted and
/// catch-up names each as unreached.
fn with_server_access(joiner: Client, access: Result<Client, Error>) -> Client {
    match access {
        Ok(access) => joiner.with_routes(access.routes().clone()),
        Err(error) => {
            ui::warn(format!(
                "Couldn't reach your other Servers for Global catch-up: {error}"
            ));
            joiner
        }
    }
}

/// A joining Server replays its confirmation. For a participant Cloud returns the
/// directory assignment without a fresh capsule, even before its profile arrives.
fn already_assigned<'a>(
    details: &'a MachineDetails,
    registration: &ployz_core::Registered,
) -> Result<Option<&'a Machine>, Error> {
    let assigned = &registration.assigned_machine;
    let local = existing(details).filter(|machine| {
        machine.id == assigned.id
            && machine.public_key == assigned.public_key
            && machine.waypost_key == assigned.waypost_key
            && machine.subnet == assigned.subnet
    });
    if details.phase != LocalMachinePhase::Participating {
        return Ok(local);
    }
    let target = match &assigned.join_approval {
        Some(approval) => Some(approval.open().map_err(Error::command)?.cluster),
        None => assigned
            .runtime
            .sealing
            .and_then(ployz_core::Sealing::public_key),
    };
    if let (Some(held), Some(target)) = (
        details.sealing.and_then(ployz_core::Sealing::public_key),
        target,
    ) && held != target
    {
        return Err(Error::conflict(format!(
            "Server {} belongs to another Cluster. Remove it from that Cluster first, then add it here with a new token: run `ployz server add --command` where you're signed in, and run the line it prints on the Server.",
            assigned.name
        )));
    }
    let Some(local) = local else {
        return Err(Error::conflict(
            "This Server already participates with a different assignment. Check the Server and the Organization that issued the token. Nothing was enrolled.",
        ));
    };
    if registration.sealing_key.is_none() {
        return Ok(Some(local));
    }
    Err(Error::conflict(format!(
        "Server {} already participates, but Cloud doesn't list it as joined. If an add of this Server just stopped partway, run the same command again in a minute. If the Server was forgotten, this add's token now belongs to its old identity, which --reset replaces: make a new token with `ployz server add --command --reset` where you're signed in, and run the line it prints on the Server.",
        assigned.name
    )))
}

/// The Machine this host already is, which an add run again asks for as it stands. A host
/// with none, or resetting the one it had, becomes a new Server.
fn existing(details: &MachineDetails) -> Option<&Machine> {
    matches!(
        details.phase,
        LocalMachinePhase::Joining | LocalMachinePhase::Participating
    )
    .then_some(details.machine.as_ref())
    .flatten()
}

/// The pin a join run from this CLI carries: this computer's Device, so the new Server
/// refuses an approval Cloud forged under a Device of its own. Run over SSH from a computer
/// with no Device key, nothing could pin the join, so it is refused. Run on the Server itself
/// from Cloud's printed line, it is the install line's residual and goes unpinned.
fn cli_join_pin(
    plan: &EnrollPlan,
    name: &MachineName,
) -> Result<Option<ployz_core::JoinPin>, Error> {
    let own = device::key::load(&device::key::path(&plan.reach().config()))?
        .map(|secret| device::key::public(&secret));
    match own {
        Some(device) => Ok(Some(ployz_core::JoinPin {
            devices: vec![device],
        })),
        None if !dials_this_host(plan) => Err(unpinnable_join(name)),
        None => Ok(None),
    }
}

fn unpinnable_join(name: &MachineName) -> Error {
    Error::conflict(format!(
        "{name} can't join from here: this computer has no device key, so nothing tells the new Server which devices may approve its join. Run the same command from an approved device. Nothing was enrolled."
    ))
}

/// A rerun resumes a founding this claim made. The founding a daemon from before 0.3.15
/// never recorded resumes as it did then, and Cloud checks its Cluster before using it.
fn resumes_founding(founding: ployz_core::Founding, claim: ployz_core::FoundingClaim) -> bool {
    match founding {
        ployz_core::Founding::Claim { claim: founded } => founded == claim,
        ployz_core::Founding::Unrecorded => true,
        ployz_core::Founding::Joined | ployz_core::Founding::Standalone => false,
    }
}

/// Refuse to found on this Server, first letting go of the Founding Claim so the Organization
/// can start with another Server, or with this one once it is reset when `resettable`.
async fn refuse_founding(
    cloud_url: &str,
    token: &CloudEnrollToken,
    machine_id: ployz_core::MachineId,
    pairing: &CloudPairing,
    found: &str,
    resettable: bool,
) -> Error {
    let next = release_founding(cloud_url, token, machine_id, pairing).await;
    let or_this = if resettable {
        ", or add this Server: make a new token with `ployz server add --command --reset` and run the line it prints on this Server. The reset takes it out of its Cluster and removes every container Ployz runs on it"
    } else {
        ""
    };
    Error::conflict(format!(
        "{found}. An Organization's first Server starts a new Cluster. {next}, then add a Server that isn't in a Cluster with a new token{or_this}."
    ))
}

/// Whether this add shows a new recovery code: at a terminal, or under `--json` on request.
fn shows_code(plan: &EnrollPlan) -> bool {
    super::recovery::shows_code(
        plan.shows_recovery_code(),
        ui::json(),
        ui::stdout_is_terminal(),
    )
}

/// Why a founder refused to wait for `awaited`, a key other than the one this computer
/// pinned, and the two ways on: recover that key on the Server itself, which this computer's
/// pin doesn't gate, or start a new Cluster in its place.
fn seed_not_pinned(
    awaited: ployz_core::SealingPublicKey,
    pinned: ployz_core::SealingPublicKey,
    released: &str,
) -> String {
    format!(
        "Ployz Cloud asks this Server to wait for Sealing Key {awaited}, but this computer pinned {pinned} for your Organization, so this Server started nothing.{released} If you started over in Ployz Cloud on purpose, add the Server with ployz server add --command, run the line it prints on the Server, then recover the key there with a copy or a recovery code. To start a new Cluster instead, run this again with --abandon-sealing-key {awaited}, then pin its key with {}.",
        crate::sealing_pin::PIN_COMMAND
    )
}

/// The claim and Sealing Key of a Cluster this Server founded in place of `abandoned`, as an
/// earlier run of the line that gave it up leaves it.
fn founded_in_place_of(
    details: &MachineDetails,
    abandoned: ployz_core::SealingPublicKey,
) -> Option<(ployz_core::FoundingClaim, ployz_core::SealingPublicKey)> {
    let ployz_core::Founding::Claim { claim } = details.founding else {
        return None;
    };
    let held = details.sealing.and_then(ployz_core::Sealing::public_key)?;
    (details.phase == LocalMachinePhase::Participating && held != abandoned)
        .then_some((claim, held))
}

/// Let go of the Founding Claim, and say what that leaves the person to do.
async fn release_founding(
    cloud_url: &str,
    token: &CloudEnrollToken,
    machine_id: ployz_core::MachineId,
    pairing: &CloudPairing,
) -> &'static str {
    let released = cloud::enroll::release(
        &CloudOrigin::new(cloud_url).callback_url(),
        token,
        machine_id,
        &pairing.secret,
    )
    .await;
    if released {
        "Ployz Cloud let go of this founding attempt"
    } else {
        "In Ployz Cloud, reset the founding attempt"
    }
}

/// Why the Server refused to found with no key to trust: it already used its First Key, or
/// it never had one.
fn unkeyed(error: &Error) -> Option<ployz_core::GateReason> {
    match error.connect_error() {
        Some(ConnectError::Remote(remote)) => {
            remote.gate().and_then(|gate| gate.reason).filter(|reason| {
                matches!(
                    reason,
                    ployz_core::GateReason::FirstKeySpent | ployz_core::GateReason::NoFirstKey
                )
            })
        }
        _ => None,
    }
}

/// Refuse a founding on a Server with no key to trust. A token alone can't found there, or
/// Cloud could start a Cluster that trusts nobody, or steer a reset disk into a Cluster of its
/// own, so the way on is a line that names the key, confirmed at the Server's terminal.
async fn refuse_unkeyed(
    reason: ployz_core::GateReason,
    cloud_url: &str,
    token: &CloudEnrollToken,
    machine_id: ployz_core::MachineId,
    pairing: &CloudPairing,
) -> Error {
    let next = release_founding(cloud_url, token, machine_id, pairing).await;
    let why = if reason == ployz_core::GateReason::FirstKeySpent {
        "This Server already used its First Key"
    } else {
        "This Server has no First Key to trust"
    };
    Error::conflict(format!(
        "{why}, so a token alone can't make it found a Cluster. {next}. Nothing was founded."
    ))
    .hint(Hint::Next(
        "run ployz server add --command, then run the line it prints at a terminal on the Server"
            .into(),
    ))
}

enum FounderLocalState {
    Initialize,
    Resume { machine: Box<Machine> },
}

/// Whether the enrolled Machine holds its Cluster's Sealing Key, for Cloud to record at completion.
async fn sealing(client: &mut Client) -> Result<Option<ployz_core::Sealing>, Error> {
    Ok(client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?
        .sealing)
}

/// The first Server is enrolled but its Ingress Proxy deploy failed. `server add` finishes
/// when run again without `--reset`.
pub(crate) fn ingress_incomplete(plan: &EnrollPlan, error: Error) -> Error {
    super::output::ingress_incomplete(
        "Server initialized",
        error,
        plan.reach().again().without("reset").into(),
    )
}

fn founder_result(
    machine: &Machine,
    founding: bool,
    code: Option<RecoveryCode>,
    passkeys: &[ployz_core::CheckCode],
) -> Result<serde_json::Value, Error> {
    for passkey in passkeys {
        ui::stream(format_args!("Your servers trust passkey {passkey}."));
    }
    let next = founding.then_some("ployz deploy");
    if founding {
        ui::stream(format_args!(
            "Initialised Server {}. To deploy saved Environments to it, run ployz deploy or press Deploy in Ployz Cloud.",
            machine.name
        ));
    } else {
        ui::stream(format_args!("Enrolled Server {}.", machine.name));
    }
    let mut result = serde_json::json!({
        "server": super::output::server_json(machine),
        "founded": founding,
        "trusted_passkeys": passkeys,
        "next": next,
    });
    if let Some(code) = code {
        let code = code.reveal();
        if ui::json() {
            if let Some(object) = result.as_object_mut() {
                object.insert(
                    "recoveryCode".to_owned(),
                    serde_json::Value::String(code.to_string()),
                );
            }
        } else {
            ui::write_fields(&Fields::new().field("Recovery code", code.as_str())).map_err(
                |error| {
                    Error::caused(
                        ployz_core::RpcErrorCode::Unavailable,
                        RECOVERY_CODE_NOT_SAVED,
                        error,
                    )
                },
            )?;
            ui::note(KEEP_THE_CODE);
        }
    }
    if let Some(next) = next {
        ui::hint(&Hint::Next(next.to_owned()));
    }
    Ok(result)
}

/// Enroll a joiner with its Collector already pointed at Cloud, so the spans of the join after
/// its restart can wait in the Collector's queue until Cloud publishes the Machine and takes
/// them. The Server records the target and answers; its Collector starts on its own, off the
/// join's path, so spans sent before it runs are lost. Cloud sets the same target once it
/// publishes the Machine, so a target that fails to set only loses those spans. A failed Enroll
/// that left the Server uninitialized takes the target back, so it doesn't keep pushing to this
/// Cloud.
async fn enroll_pushing(
    client: &mut Client,
    cloud_url: &str,
    machine: ployz_core::MachineId,
    member: EnrollRequest,
) -> Result<
    (
        Machine,
        Option<ployz_core::authority::join::JoinConfirmation>,
    ),
    Error,
> {
    let target = CloudOrigin::new(cloud_url)
        .observe_url(machine)
        .parse()
        .ok();
    let sent = target.is_some();
    if sent {
        set_push_target(client, target).await;
    }
    let enrolled = machine::enroll_member(client, member).await;
    if sent && enrolled.is_err() && never_enrolled(client).await {
        set_push_target(client, None).await;
    }
    enrolled
}

/// Set the Server's push target. The Server may have taken it even when no answer came.
async fn set_push_target(client: &mut Client, url: Option<url::Url>) {
    let _ = client
        .call::<op::SetPushTarget>(SetPushTargetRequest { url }, Call::converging())
        .await;
}

/// Whether the Server reads as never enrolled, after an Enroll that failed.
async fn never_enrolled(client: &mut Client) -> bool {
    client
        .call::<op::Inspect>(InspectRequest::default(), Call::read())
        .await
        .is_ok_and(|details| details.phase == LocalMachinePhase::Uninitialized)
}

/// Take a fresh Management Capability for Cloud's `cloud` Management Client slot.
///
/// The Pairing Credential stays with the CLI; the daemon stores only public keys.
async fn set_cloud_management_client(
    plan: &EnrollPlan,
    client: &mut Client,
) -> Result<ManagementCapability, Error> {
    let response = client
        .call::<op::SetManagementClient>(
            SetManagementClientRequest::Set {
                label: ManagementClientLabel::cloud(),
            },
            Call::converging().waiting(Wait::standard()),
        )
        .await?;
    let capability = response.capability.ok_or_else(|| {
        Error::coded(
            ployz_core::RpcErrorCode::Internal,
            "Machine set the `cloud` Management Client without a Management Capability",
        )
    })?;
    if matches!(client.connection().transport(), Transport::Management(_)) {
        crate::context::Config::load(plan.reach().config())?
            .save_management_capability(&capability)?;
    }
    Ok(capability)
}

async fn provision_storage<Install, InstallFuture>(
    plan: &EnrollPlan,
    client: Client,
    storage: &ployz_core::StoragePreparation,
    install: &Install,
) -> Result<Client, Error>
where
    Install: Fn(Installation) -> InstallFuture,
    InstallFuture: Future<Output = Result<(), Error>>,
{
    let storage = cloud::enroll::storage_with_requested_device(storage, &plan.shaping().storage());
    crate::provisioning::announce_storage(&storage);
    if storage.choice() != StorageChoice::Zfs {
        return Ok(client);
    }
    if !installs_here(plan, &client) {
        return Err(Error::usage(format!(
            "zfs storage preparation requires running ployz server add on the Server itself; connected through {}",
            client.connection()
        )));
    }
    install(Installation::Host(storage)).await?;
    wait_matching_daemon(plan).await
}

async fn synchronize_daemon<Install, InstallFuture>(
    plan: &EnrollPlan,
    mut client: Client,
    install: &Install,
) -> Result<Client, Error>
where
    Install: Fn(Installation) -> InstallFuture,
    InstallFuture: Future<Output = Result<(), Error>>,
{
    let daemon = client
        .call::<op::DescribeContract>(
            DescribeContractRequest {},
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    if daemon.daemon_version == env!("CARGO_PKG_VERSION") {
        return Ok(client);
    }
    machine::require_release_line(&daemon.daemon_version)?;
    if !installs_here(plan, &client) {
        return Err(Error::usage(format!(
            "daemon version synchronization requires running ployz server add on the Server itself; connected through {}",
            client.connection()
        )));
    }
    install(Installation::Daemon).await?;
    wait_matching_daemon(plan).await
}

async fn wait_matching_daemon(plan: &EnrollPlan) -> Result<Client, Error> {
    let mut client = wait_client(plan).await?;
    let daemon = client
        .call::<op::DescribeContract>(
            DescribeContractRequest {},
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    if daemon.daemon_version != env!("CARGO_PKG_VERSION") {
        return Err(Error::unavailable(format!(
            "daemon version remained {} after installing CLI version {}",
            daemon.daemon_version,
            env!("CARGO_PKG_VERSION")
        )));
    }
    Ok(client)
}

/// The installer reaches the enrolling host: it runs there, or provisioned `DESTINATION`.
fn installs_here(plan: &EnrollPlan, client: &Client) -> bool {
    plan.destination().is_some() || matches!(client.connection().transport(), Transport::Unix(_))
}

/// Connect to the enrolling host: `DESTINATION`, else `--connect` or the local daemon.
async fn dial(plan: &EnrollPlan) -> Result<Client, ConnectError> {
    if let Some(destination) = plan.destination() {
        let mut connection: Connection = destination.parse()?;
        if matches!(connection.transport(), Transport::Ssh { .. })
            && let Some(key) = plan.ssh_key()
        {
            connection = connection.with_ssh_key_file(key)?;
        }
        return machine::connect_direct_within(plan.reach().ssh_timeout(), &connection).await;
    }
    crate::connect::connect_selected_in_order(
        local_selection(plan)?,
        std::sync::Arc::new(
            crate::connect::SystemConnector::default().with_ssh_timeout(plan.reach().ssh_timeout()),
        ),
    )
    .await
}

/// What a run with no destination dials: `--connect`, the current context or the local socket.
fn local_selection(plan: &EnrollPlan) -> Result<SelectedConnections, ConnectError> {
    let reach = plan.reach();
    crate::connect::resolve_connections(
        &reach.config(),
        reach.connect().as_deref(),
        None,
        &ployz_core::MachineLayout::production().socket(),
    )
}

/// Whether a run enrolls this host: it has no destination, and it dials only the local
/// socket or finds nothing to dial and so installs the daemon here (see `connect_machine`).
fn dials_this_host(plan: &EnrollPlan) -> bool {
    if plan.destination().is_some() {
        return false;
    }
    match local_selection(plan) {
        Ok(selected) => selected
            .connections
            .iter()
            .all(|connection| matches!(connection.transport(), Transport::Unix(_))),
        Err(error) => matches!(error, ConnectError::Context(ContextError::NoConfig)),
    }
}

async fn connect_machine<Install, InstallFuture>(
    plan: &EnrollPlan,
    install: &Install,
) -> Result<Client, Error>
where
    Install: Fn(Installation) -> InstallFuture,
    InstallFuture: Future<Output = Result<(), Error>>,
{
    match dial(plan).await {
        Ok(client) => Ok(client),
        Err(ConnectError::Context(ContextError::NoConfig)) => {
            install(Installation::Host(StorageChoice::None.into())).await?;
            wait_client(plan).await
        }
        Err(error) if error.is_setup_retryable() && dials_this_host(plan) => {
            if local_selection(plan)?.connections.iter().any(|connection| {
                matches!(connection.transport(), Transport::Unix(path) if !path.exists())
            }) {
                install(Installation::Host(StorageChoice::None.into())).await?;
            }
            wait_client(plan).await
        }
        Err(error) => Err(error.into()),
    }
}

fn retry_local_connect(error: &ConnectError) -> bool {
    matches!(error, ConnectError::Context(ContextError::NoConfig)) || error.is_setup_retryable()
}

async fn wait_client(plan: &EnrollPlan) -> Result<Client, Error> {
    crate::setup_retry::run(
        &mut (),
        &crate::setup_retry::WaitNotices,
        "Waiting for local daemon",
        crate::setup_retry::WAIT,
        retry_local_connect,
        async |_| dial(plan).await,
    )
    .await
    .map_err(Into::into)
}

async fn ensure_uninitialized(plan: &EnrollPlan, mut client: Client) -> Result<Client, Error> {
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    if details.phase == LocalMachinePhase::Uninitialized {
        return Ok(client);
    }
    if !plan.shaping().reset() {
        return Err(Error::conflict(
            "This Server is already initialised. This add's token now belongs to the Server's current identity, which --reset replaces: make a new token with `ployz server add --command --reset` where you're signed in, and run the line it prints on the Server, or run a signed-in `ployz server add USER@HOST --reset`, which makes its own token."
                .to_owned(),
        ));
    }
    machine::confirm(
        (!plan.shaping().yes()).then(|| Hint::from(plan.reach().again().switch("yes"))),
        "Reset this Server before joining the Cluster?",
    )?;
    machine::leave(&mut client, &details).await?;
    wait_phase(plan, Awaited::Uninitialized, "The Server did not reset.").await
}

/// What an enrollment waits for after leaving or joining.
#[derive(Clone, Copy)]
enum Awaited<'a> {
    /// The Server has left, ready to enroll afresh.
    Uninitialized,
    /// This enrollment's Machine participates and lists itself, reached again
    /// through the connection the enrollment used: a re-dial of the whole
    /// selection would stop at whichever earlier entry answers first.
    Enrolled {
        id: ployz_core::MachineId,
        via: &'a Connection,
    },
}

async fn wait_phase(
    plan: &EnrollPlan,
    awaited: Awaited<'_>,
    timeout_message: &str,
) -> Result<Client, Error> {
    let (phase, observer, wait): (_, &dyn crate::setup_retry::Observer, _) = match awaited {
        Awaited::Uninitialized => (
            LocalMachinePhase::Uninitialized,
            &crate::setup_retry::WaitNotices,
            Duration::from_secs(60),
        ),
        // The joiner can still be waiting for its assignment or catching up.
        Awaited::Enrolled { .. } => (
            LocalMachinePhase::Participating,
            &machine::Quiet,
            ployz_core::MACHINE_START_WAIT,
        ),
    };
    let mut joining = machine::Joining::default();
    crate::setup_retry::run(
        &mut joining,
        observer,
        &format!("Waiting for the {} phase", phase.as_str()),
        wait,
        ConnectError::is_start_retryable,
        async |joining| {
            if let Awaited::Enrolled { id, via } = awaited {
                let attempt = async {
                    let mut client =
                        machine::connect_direct_within(plan.reach().ssh_timeout(), via).await?;
                    check_enrolled(&mut client, id, joining).await?;
                    Ok(client)
                }
                .await;
                return joining.attempted(attempt);
            }
            let mut client = dial(plan).await?;
            let details = client
                .call::<op::Inspect>(
                    InspectRequest::default(),
                    Call::read().waiting(Wait::standard()),
                )
                .await?;
            if details.phase != phase {
                return Err(ConnectError::Attempt(
                    format!("Machine phase is {}", details.phase.as_str().escape_debug()).into(),
                ));
            }
            Ok(client)
        },
    )
    .await
    .map_err(|error| match awaited {
        Awaited::Enrolled { .. } => joining.failed(error, timeout_message),
        Awaited::Uninitialized => Error::from(error).context(timeout_message.to_owned()),
    })
}

/// One readiness attempt pinned to the enrolled Machine. A re-dial can fall
/// through to another Machine of the selection, which is not this enrollment's
/// Server even when it lists itself.
async fn check_enrolled(
    client: &mut Client,
    expected: ployz_core::MachineId,
    joining: &mut machine::Joining,
) -> Result<(), ConnectError> {
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::once().within(Deadline::SetupRead),
        )
        .await?;
    let reached = details.machine.map_or(details.id, |machine| machine.id);
    if reached != expected {
        return Err(ConnectError::Attempt(
            format!("reached Machine {reached}, not the enrolled Machine {expected}").into(),
        ));
    }
    joining.seen(&details.phase);
    machine::check_listed(client, joining).await
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
