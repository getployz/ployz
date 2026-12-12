//! Napi package `@ployz/sdk`. Public payloads are derived from the Rust wire types
//! (`ployz_client::sdk::generated_files`, written by the `sdk-generated` bin).
//!
//! The handwritten façade wraps the native Cloud session, the Config Store, and the
//! agent tools.
pub mod agent;
mod boundary;
pub mod config_store;

use boundary::{
    call_to_napi, from_js, from_js_echo, invalid_argument, parse_connections, parse_expect,
    rpc_to_napi, to_json, whole_numbers,
};
use napi::bindgen_prelude::*;
use napi_derive::napi;
use ployz_client::connect::diagnostics::{DialOutcome, DialRecord, DialTimings, should_emit};
use ployz_client::sdk;
use ployz_core::{
    DataLossConfirmation, ManagementClientLabel, Namespace, RemoveVolumesRequest, RpcError,
};

/// One cancellable connection attempt.
#[napi]
pub struct PendingConnection {
    connections: std::sync::Mutex<Option<Vec<ployz_client::context::Connection>>>,
    cancel: tokio_util::sync::CancellationToken,
    timed_out: std::sync::atomic::AtomicBool,
    timings: std::sync::Mutex<Option<serde_json::Value>>,
    sampled: bool,
    diagnose: bool,
    correlation: Option<String>,
    expect: Option<ployz_client::connect::ClusterExpectation>,
}

/// The stack each of the SDK's tokio threads gets, as the CLI's runner thread does: a
/// debug build's Deploy outgrows tokio's default 2 MiB once it stops an old copy, and
/// the overflow kills Cloud's worker mid-Deploy.
const THREAD_STACK: usize = 16 * 1024 * 1024;

#[napi::module_init]
fn init() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK)
        .build()
        .expect("the SDK's tokio runtime builds");
    napi::bindgen_prelude::create_custom_tokio_runtime(runtime);
}

static DIAL_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn dial_sample_rate() -> u64 {
    static RATE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RATE.get_or_init(|| {
        std::env::var("PLOYZ_DIAL_SAMPLE_N")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|rate| (1..=10_000).contains(rate))
            .unwrap_or(100)
    })
}

/// Parse the shared descriptor shape without reflecting capabilities in errors.
///
/// # Errors
/// Returns InvalidArgument for malformed or empty connections.
#[napi]
pub fn start_connections(
    #[napi(ts_arg_type = "readonly Connection[]")] connections: serde_json::Value,
    sample_dial_timing: Option<bool>,
    dial_correlation: Option<String>,
    #[napi(ts_arg_type = "ExpectedCluster | null")] expect: Option<serde_json::Value>,
) -> Result<PendingConnection> {
    // Cloud's container log keeps stderr; its own logger never sees these (#3786).
    ployz_client::sdk::stderr_log::install();
    let connections = parse_connections(connections)?;
    let expect = parse_expect(expect)?;
    if connections.is_empty() {
        return Err(invalid_argument("connections must not be empty"));
    }
    let diagnose = matches!(connections.as_slice(), [connection]
        if matches!(connection.transport(), ployz_client::context::Transport::Management(_)));
    Ok(PendingConnection {
        connections: std::sync::Mutex::new(Some(connections)),
        cancel: tokio_util::sync::CancellationToken::new(),
        timed_out: std::sync::atomic::AtomicBool::new(false),
        timings: std::sync::Mutex::new(None),
        sampled: diagnose
            && sample_dial_timing.unwrap_or_else(|| {
                DIAL_SEQUENCE
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    .wrapping_add(1)
                    .is_multiple_of(dial_sample_rate())
            }),
        diagnose,
        correlation: dial_correlation.filter(|value| {
            value.len() == 16
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        }),
        expect,
    })
}

fn classify_failure(error: &sdk::CallError, timed_out: bool, cancelled: bool) -> DialOutcome {
    if timed_out {
        DialOutcome::TimedOut
    } else if cancelled {
        DialOutcome::Cancelled
    } else if error.unanswered {
        DialOutcome::Unanswered
    } else {
        DialOutcome::Refused
    }
}

#[napi]
impl PendingConnection {
    /// Cancel this attempt; dropping the dial future closes its transport.
    #[napi]
    pub fn cancel(&self, timed_out: Option<bool>) {
        if timed_out == Some(true) && !self.cancel.is_cancelled() {
            self.timed_out
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.cancel.cancel();
    }

    /// Diagnostic stages from the completed attempt, present only when sampled, slow, or unanswered.
    #[napi(ts_return_type = "Record<string, unknown> | null")]
    pub fn dial_timings(&self) -> Option<serde_json::Value> {
        self.timings.lock().ok().and_then(|timings| timings.clone())
    }

    /// Await one confirmed session.
    ///
    /// # Errors
    /// Returns cancellation, connection failure, or an already-consumed attempt.
    #[napi]
    pub async fn wait(&self) -> Result<Client> {
        let connections = self
            .connections
            .lock()
            .map_err(|_| Error::from_reason("connection lock failed"))?
            .take()
            .ok_or_else(|| Error::from_reason("connection already awaited"))?;
        let connector = std::sync::Arc::new(ployz_client::connect::SystemConnector::default());
        let timings = std::sync::Arc::new(std::sync::Mutex::new(DialTimings::default()));
        let started = std::time::Instant::now();
        let result = tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(sdk::CallError {
                error: RpcError::unavailable("connection cancelled"),
                unanswered: true,
                target_unreached: false,
            }),
            result = ployz_client::connect::diagnostics::scope(std::sync::Arc::clone(&timings), sdk::connect_expecting(connections, connector, self.expect)) => result,
        };
        let total_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = match &result {
            Ok(_) => DialOutcome::Answered,
            Err(error) => classify_failure(
                error,
                self.timed_out.load(std::sync::atomic::Ordering::Relaxed),
                self.cancel.is_cancelled(),
            ),
        };
        if self.diagnose
            && should_emit(self.sampled, total_ms, outcome)
            && let Ok(timings) = timings.lock()
            && let Ok(record) = serde_json::to_value(DialRecord::new(
                timings.clone(),
                total_ms,
                outcome,
                self.correlation.clone(),
            ))
            && let Ok(mut slot) = self.timings.lock()
        {
            *slot = Some(record);
        }
        Ok(Client {
            inner: result.map_err(call_to_napi)?,
        })
    }
}

/// Session over one confirmed management connection.
#[napi]
pub struct Client {
    inner: sdk::Session,
}

/// Native runtime changes stream. The package façade exposes this as `runtime.changes()`.
#[napi]
pub struct RuntimeChangesStream {
    inner: sdk::RuntimeChanges,
}

/// Planned Deploy that has not executed. `confirm` runs these operations.
#[napi]
pub struct DeployPreviewHandle {
    inner: sdk::PreparedDeploy,
}

/// Native cancellable preparation retaining opaque image resources.
#[napi]
pub struct PreparationHandle {
    inner: sdk::RunningPreparation,
}

#[napi]
impl PreparationHandle {
    /// Request cancellation and await finished for termination evidence.
    #[napi]
    pub fn abort(&self) {
        self.inner.abort();
    }
    /// Bounded progress; lagging readers receive a truncation frame.
    #[napi(ts_return_type = "Promise<PreparationEvent | null>")]
    pub async fn next(&self) -> Option<serde_json::Value> {
        self.inner.next().await
    }
    /// Await preparation independently of progress consumption.
    ///
    /// # Errors
    /// Returns structured preparation failure or unknown outcome.
    #[napi]
    pub async fn finished(&self) -> Result<DeployPreviewHandle> {
        Ok(DeployPreviewHandle {
            inner: self.inner.finished().await.map_err(rpc_to_napi)?,
        })
    }
}

/// Native cancellable Image Build.
#[napi]
pub struct BuildHandle {
    inner: sdk::RunningBuild,
}

#[napi]
impl BuildHandle {
    /// Request cancellation and await finished for termination evidence.
    #[napi]
    pub fn abort(&self) {
        self.inner.abort();
    }
    /// Bounded progress; lagging readers receive a truncation frame.
    #[napi(ts_return_type = "Promise<PreparationEvent | null>")]
    pub async fn next(&self) -> Option<serde_json::Value> {
        self.inner.next().await
    }
    /// Await the `BuildOutcome` independently of progress consumption.
    ///
    /// # Errors
    /// Returns structured Build failure or unknown outcome.
    #[napi(ts_return_type = "Promise<BuildOutcome>")]
    pub async fn finished(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.finished().await.map_err(rpc_to_napi)?)
    }
}

/// In-flight execution of one Deploy Preview.
#[napi]
pub struct RunningDeployHandle {
    inner: sdk::RunningDeploy,
}

#[cfg(test)]
mod dial_diagnostic_tests {
    use super::*;

    #[test]
    fn only_a_fired_deadline_is_timed_out() {
        let failure = sdk::CallError {
            error: RpcError::unavailable("no answer"),
            unanswered: true,
            target_unreached: false,
        };
        assert_eq!(
            classify_failure(&failure, false, false),
            DialOutcome::Unanswered
        );
        assert_eq!(
            classify_failure(&failure, false, true),
            DialOutcome::Cancelled
        );
        assert_eq!(
            classify_failure(&failure, true, true),
            DialOutcome::TimedOut
        );
        let refused = sdk::CallError {
            unanswered: false,
            ..failure
        };
        assert_eq!(
            classify_failure(&refused, false, false),
            DialOutcome::Refused
        );
    }
}

#[napi]
impl Client {
    /// Clear this Machine's Management Client slot named `label`.
    ///
    /// # Errors
    /// Returns an invalid label or uncertain mutation failures.
    #[napi]
    pub async fn clear_management_client(&self, label: String) -> Result<()> {
        let label = ManagementClientLabel::parse(label).map_err(invalid_argument)?;
        self.inner
            .clear_management_client(label)
            .await
            .map_err(rpc_to_napi)
    }

    /// Set this Machine's Management Client slot named `label`; returns the secret
    /// `ployz1:` Management Capability for it. Do not log it.
    ///
    /// # Errors
    /// Returns an invalid label, transport errors or a non-participating Machine.
    #[napi]
    pub async fn set_management_client(&self, label: String) -> Result<String> {
        let label = ManagementClientLabel::parse(label).map_err(invalid_argument)?;
        self.inner
            .set_management_client(label)
            .await
            .map(|capability| capability.to_secret_string())
            .map_err(call_to_napi)
    }

    /// Point this Machine's log shipping, crash events and request pushes at `url`, or stop them with `null`.
    ///
    /// # Errors
    /// Returns `invalid_argument` for an unparseable URL or one the Machine will not
    /// push to, `unsupported` when the Machine predates push targets, and transport errors.
    #[napi]
    pub async fn set_push_target(&self, url: Option<String>) -> Result<()> {
        let url = url
            .map(|url| url.parse::<url::Url>())
            .transpose()
            .map_err(invalid_argument)?;
        self.inner.set_push_target(url).await.map_err(rpc_to_napi)
    }

    /// Name the Cluster, and answer the name the entry Machine now holds.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a name that is not one DNS label, `unsupported` when the
    /// Machine predates Cluster Names, and transport errors.
    #[napi(ts_return_type = "Promise<string | null>")]
    pub async fn set_cluster_name(&self, name: String) -> Result<Option<String>> {
        let name = ployz_core::ClusterName::parse(name).map_err(invalid_argument)?;
        self.inner
            .set_cluster_name(name)
            .await
            .map(|named| named.name.map(String::from))
            .map_err(rpc_to_napi)
    }

    /// The joins waiting on the entry Machine for a person to approve them, with the key
    /// each joiner said it waits for.
    ///
    /// # Errors
    /// Returns cancellation or transport errors.
    #[napi(ts_return_type = "Promise<PendingJoins>")]
    pub async fn pending_joins(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.pending_joins().await.map_err(rpc_to_napi)?)
    }

    /// When a Server admitted each of `versions` while its session was live, in order: null
    /// for one no session signed or none admitted.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed version, or transport errors.
    #[napi(ts_return_type = "Promise<(Timestamp | null)[]>")]
    pub async fn admitted_at(
        &self,
        #[napi(ts_arg_type = "Signed[]")] versions: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let versions: Vec<ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>> =
            from_js(versions).map_err(invalid_argument)?;
        to_json(
            &self
                .inner
                .admitted_at(&versions)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Hand the entry Machine `approval`, a signed approval of a join waiting there.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed approval, the Machine's refusal of it, or
    /// transport errors.
    #[napi(ts_args_type = "approval: Signed")]
    pub async fn approve_join(&self, approval: serde_json::Value) -> Result<()> {
        let approval = from_js(approval).map_err(invalid_argument)?;
        self.inner.approve_join(approval).await.map_err(rpc_to_napi)
    }

    /// What the dial confirmed about the entry's Cluster: null when the connect expected none.
    #[napi(ts_return_type = "{ verified: boolean; foreign: string[] } | null")]
    pub fn cluster(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.cluster())
    }

    /// Hand a key trust a person's passkey approved to each Server it names; each checks it
    /// itself. One answer per Server, refused or not.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] JSON payload when `step` is not a signed trust or the
    /// session is closed.
    #[napi(ts_return_type = "Promise<KeyTrustAnswer[]>")]
    pub async fn trust_key(
        &self,
        #[napi(ts_arg_type = "Signed")] step: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let step = from_js(step).map_err(invalid_argument)?;
        to_json(&self.inner.trust_key(step).await.map_err(rpc_to_napi)?)
    }

    /// Hand a key removal a person signed to one Server, which checks it itself.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] JSON payload when `step` is not a signed removal or
    /// the session is closed.
    #[napi(ts_return_type = "Promise<KeyTrustAnswer>")]
    pub async fn remove_key(
        &self,
        #[napi(ts_arg_type = "Signed")] step: serde_json::Value,
        machine: String,
    ) -> Result<serde_json::Value> {
        let step = from_js(step).map_err(invalid_argument)?;
        let machine = from_js(serde_json::Value::String(machine)).map_err(invalid_argument)?;
        to_json(
            &self
                .inner
                .remove_key(step, machine)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Hand a dashboard session's End, signed by the session's own key, to every Server;
    /// each checks it itself. One answer per Server, refused or not.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] JSON payload when `end` is not a signed End or the
    /// session is closed.
    #[napi(ts_return_type = "Promise<SessionEndAnswer[]>")]
    pub async fn end_session(
        &self,
        #[napi(ts_arg_type = "Signed")] end: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let end = from_js(end).map_err(invalid_argument)?;
        to_json(&self.inner.end_session(end).await.map_err(rpc_to_napi)?)
    }

    /// Hand one Server `signed`, a statement a browser's session signed that Cloud keeps, so
    /// it stands after the session.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] JSON payload when no session live on that Server
    /// signed it.
    #[napi(ts_return_type = "Promise<SessionWitnessed>")]
    pub async fn witness_session(
        &self,
        #[napi(ts_arg_type = "SessionSigned")] signed: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let signed = from_js(signed).map_err(invalid_argument)?;
        to_json(
            &self
                .inner
                .witness_session(signed)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Inspect identity and Management Client labels on this session.
    ///
    /// # Errors
    /// Returns transport or inspection errors.
    #[napi(ts_return_type = "Promise<MachineDetails>")]
    pub async fn inspect(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.inspect().await.map_err(rpc_to_napi)?)
    }

    /// Inspect `machine` through this session's entry.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Machine ID, or transport or inspection
    /// errors.
    #[napi(ts_return_type = "Promise<MachineDetails>")]
    pub async fn inspect_machine(&self, machine: String) -> Result<serde_json::Value> {
        to_json(
            &self
                .inner
                .inspect_machine(&machine)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Whether `machine`'s own daemon promises `capability` now, asked through this
    /// session's entry.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Machine ID, or transport or describe
    /// errors.
    #[napi]
    pub async fn machine_supports(&self, machine: String, capability: String) -> Result<bool> {
        self.inner
            .machine_supports(&machine, &capability)
            .await
            .map_err(rpc_to_napi)
    }

    /// Read enrollment facts from this confirmed Entry Machine.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, or missing enrollment facts.
    #[napi(ts_return_type = "Promise<EnrollmentSnapshot>")]
    pub async fn observe_enrollment(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.observe_enrollment().await.map_err(rpc_to_napi)?)
    }

    /// Send Register on this confirmed session without mutation replay.
    ///
    /// # Errors
    /// Returns invalid input, transport failures or Register domain errors.
    #[napi(ts_return_type = "Promise<Registered>")]
    pub async fn register(
        &self,
        #[napi(ts_arg_type = "EnrollmentAssignment")] assignment: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let assignment = from_js(assignment).map_err(invalid_argument)?;
        to_json(
            &self
                .inner
                .register(&assignment)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Publish or clear Certificate Material for a hostname or single-level wildcard.
    ///
    /// # Errors
    /// Returns malformed input, transport failures, or the Machine's refusal of the material.
    #[napi(ts_return_type = "Promise<CertificateMaterialPublished>")]
    pub async fn publish_certificate_material(
        &self,
        #[napi(ts_arg_type = "PublishCertificateMaterialRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        to_json(
            &self
                .inner
                .publish_certificate_material(request)
                .await
                .map_err(rpc_to_napi)?,
        )
    }

    /// Describe the entry Machine contract.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed
    /// or `DescribeContract` fails.
    #[napi(ts_return_type = "Promise<ContractDescription>")]
    pub async fn about(&self) -> Result<serde_json::Value> {
        let description = self.inner.about().await.map_err(rpc_to_napi)?;
        to_json(&description)
    }

    /// Read one Container's output through its owning Machine, scrubbed of the Sealed values
    /// `sealed` names.
    /// # Errors
    /// Returns malformed input and Machine transport failures.
    #[napi(ts_return_type = "Promise<ContainerLogStream>")]
    pub fn container_logs(
        &self,
        env: Env,
        #[napi(ts_arg_type = "unknown")] input: serde_json::Value,
        sealed: &SealedNames,
    ) -> Result<napi::JsObject> {
        let session = self.inner.clone();
        let names = sealed.inner.clone();
        env.spawn_future(async move {
            let input = from_js(input).map_err(invalid_argument)?;
            Ok(ContainerLogStream {
                inner: session
                    .scrubbed_logs(input, &names)
                    .await
                    .map_err(rpc_to_napi)?,
            })
        })
    }

    /// Open `ployz.runtime.changes.v1`: a snapshot, the rows, ready, then row ops. Fold
    /// every message with one `RuntimeRows`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload, `unsupported` with
    /// `details.capability` when the entry does not advertise the route, or when the
    /// session is closed or the stream cannot be opened.
    #[napi]
    pub async fn runtime_changes(&self) -> Result<RuntimeChangesStream> {
        let inner = self.inner.runtime_changes().await.map_err(rpc_to_napi)?;
        Ok(RuntimeChangesStream { inner })
    }

    /// Every Machine the entry lists, from `ListMachines`, which every 0.3 and later
    /// daemon serves.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed or the
    /// call fails.
    #[napi(ts_return_type = "Promise<MachineList>")]
    pub async fn list_machines(&self) -> Result<serde_json::Value> {
        let machines = self.inner.list_machines().await.map_err(rpc_to_napi)?;
        Ok(serde_json::json!({ "machines": to_json(&machines)? }))
    }

    /// Start preparation from frozen Cloud settings and checked-out source paths.
    ///
    /// # Errors
    /// Rejects malformed input or closed sessions.
    #[napi]
    pub fn prepare(
        &self,
        #[napi(ts_arg_type = "PreparationInput")] input: serde_json::Value,
    ) -> Result<PreparationHandle> {
        let input = from_js(input).map_err(invalid_argument)?;
        Ok(PreparationHandle {
            inner: self.inner.prepare(input).map_err(rpc_to_napi)?,
        })
    }

    /// Start one Image Build; `start_within_ms` withdraws it if not admitted in time.
    ///
    /// # Errors
    /// Rejects malformed input or closed sessions.
    #[napi]
    pub fn build(
        &self,
        #[napi(ts_arg_type = "PreparationInput")] input: serde_json::Value,
        start_within_ms: Option<u32>,
    ) -> Result<BuildHandle> {
        let input = from_js(input).map_err(invalid_argument)?;
        let start_within = start_within_ms.map(|ms| std::time::Duration::from_millis(ms.into()));
        Ok(BuildHandle {
            inner: self.inner.build(input, start_within).map_err(rpc_to_napi)?,
        })
    }

    /// Calculate a Deploy Preview for a Deploy Intent without executing it.
    ///
    /// Confirming executes these operations. It does not re-plan.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `intent` is not
    /// [`DeployIntent`](ployz_core::DeployIntent) data, the session is closed, or planning fails.
    #[napi]
    pub async fn preview(
        &self,
        #[napi(ts_arg_type = "DeployIntent")] intent: serde_json::Value,
    ) -> Result<DeployPreviewHandle> {
        let intent = from_js(intent).map_err(invalid_argument)?;
        let inner = self.inner.preview(intent).await.map_err(rpc_to_napi)?;
        Ok(DeployPreviewHandle { inner })
    }

    /// Calculate a Namespace-removal preview. Confirming executes these operations.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `namespace` is not
    /// a Namespace, the Namespace is reserved, the session is closed, or
    /// planning fails.
    #[napi]
    pub async fn preview_namespace_removal(
        &self,
        namespace: String,
        destroy_volumes: bool,
    ) -> Result<DeployPreviewHandle> {
        let namespace = Namespace::parse(namespace).map_err(invalid_argument)?;
        let volumes = volume_fate(destroy_volumes);
        let inner = self
            .inner
            .preview_namespace_removal(namespace, volumes)
            .await
            .map_err(rpc_to_napi)?;
        Ok(DeployPreviewHandle { inner })
    }

    /// Destroy named Docker Volumes. The list is the confirmation.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not
    /// [`RemoveVolumesRequest`] data, the session is closed, or listing
    /// Machines fails. Already-absent Volumes count as successful removals;
    /// every failure or omission retains its Docker Volume identity.
    #[napi(ts_return_type = "Promise<VolumeRemoval[]>")]
    pub async fn remove_volumes(
        &self,
        #[napi(ts_arg_type = "RemoveVolumesRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request: RemoveVolumesRequest = from_js(request).map_err(invalid_argument)?;
        let result = self
            .inner
            .remove_volumes(request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&result)
    }

    /// Remove superseded build images from each target Machine; per-Machine results.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `targets` is not a
    /// `PruneTarget` list or the session is closed.
    #[napi(ts_return_type = "Promise<ImageCleanupReport>")]
    pub async fn prune_images(
        &self,
        #[napi(ts_arg_type = "readonly PruneTarget[]")] targets: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let targets: Vec<ployz_core::PruneTarget> = from_js(targets).map_err(invalid_argument)?;
        let report = self
            .inner
            .prune_images(&targets)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&report)
    }

    /// Live Observation of Data Loss that removing `machine` would cause.
    ///
    /// Mutates nothing. Not a complete Cluster view.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is
    /// closed, `machine` is not a Machine Target, the Machine is not visible,
    /// or this observer cannot list Docker Volumes on that Machine.
    #[napi(ts_return_type = "Promise<ObservedDataLoss>")]
    pub async fn data_loss_if_machine_removed(&self, machine: String) -> Result<serde_json::Value> {
        let observed = self
            .inner
            .data_loss_if_machine_removed(&machine)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&observed)
    }

    /// Drain `machine` within `scope`.
    ///
    /// Resolves with the report even when it is partial or the session closes mid-drain.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `scope` is not a DrainScope, the
    /// session is closed, or the Drain refuses before anything moved.
    #[napi(ts_return_type = "Promise<DrainReport>")]
    pub async fn drain_machine(
        &self,
        machine: String,
        #[napi(ts_arg_type = "DrainScope")] scope: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let scope: ployz_client::drain::DrainScope = from_js(scope).map_err(invalid_argument)?;
        let report = self
            .inner
            .drain_machine(&machine, &scope)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&report)
    }

    /// Start the Ingress Proxy on `machine` once its ingress role is on.
    #[napi(ts_return_type = "Promise<IngressCheck>")]
    pub async fn start_ingress(&self, machine: String) -> Result<serde_json::Value> {
        let check = self
            .inner
            .start_ingress(&machine)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&check)
    }

    /// Open `doors` (`public`, `tunnel`, or both) on every Server with the ingress role,
    /// sealing the Cloudflare tunnel `token` to the Cluster when given.
    #[napi(ts_return_type = "Promise<DoorsChanged>")]
    pub async fn set_ingress_doors(
        &self,
        doors: Vec<String>,
        token: Option<String>,
    ) -> Result<serde_json::Value> {
        let changed = self
            .inner
            .set_ingress_doors(&doors, token.as_deref())
            .await
            .map_err(rpc_to_napi)?;
        to_json(&changed)
    }

    /// Turn Private Access on with the auth key `on` carries, sealed and approved in the
    /// person's browser, or off when `on` is null.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `on` is not
    /// `PrivateAccessOn` data, the session is closed, or observation fails.
    #[napi(ts_return_type = "Promise<AccessChanged>")]
    pub async fn set_private_access(
        &self,
        #[napi(ts_arg_type = "PrivateAccessOn | null")] on: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let on = on.map(from_js).transpose().map_err(invalid_argument)?;
        let changed = self
            .inner
            .set_private_access(on)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&changed)
    }

    /// `machine`'s Trash as it lists it now.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed, `machine`
    /// is not visible, its Ployz shows its Trash only on the Server, or it doesn't answer.
    #[napi(ts_return_type = "Promise<TrashList>")]
    pub async fn list_trash(&self, machine: String) -> Result<serde_json::Value> {
        let trash = self.inner.list_trash(&machine).await.map_err(rpc_to_napi)?;
        to_json(&trash)
    }

    /// Restore each entry `approval` names on `machine`, with the person's approval of
    /// exactly those entries there.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `approval` is not a signed
    /// restore, the session is closed, or `machine` is not visible. Each entry the Server
    /// refuses is one of the result's failures.
    #[napi(ts_return_type = "Promise<TrashRestores>")]
    pub async fn restore_trash(
        &self,
        machine: String,
        #[napi(ts_arg_type = "Signed")] approval: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let approval = from_js(approval).map_err(invalid_argument)?;
        let restored = self
            .inner
            .restore_trash(&machine, approval)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&restored)
    }

    /// Restore the one entry `approval` names on `machine` into the new Volume it names,
    /// bounded by `bound` bytes, with the person's approval of exactly that there.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `approval` is not a signed restore
    /// into a new Volume on `machine`, `bound` is not a positive byte count, the session is
    /// closed, `machine` is not visible or its Ployz predates it, or the Server refuses it
    /// or doesn't answer.
    #[napi(ts_return_type = "Promise<TrashRestoredInto>")]
    pub async fn restore_trash_into(
        &self,
        machine: String,
        #[napi(ts_arg_type = "number")] bound: serde_json::Value,
        #[napi(ts_arg_type = "Signed")] approval: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let bound = from_js(bound).map_err(invalid_argument)?;
        let approval = from_js(approval).map_err(invalid_argument)?;
        let restored = self
            .inner
            .restore_trash_into(&machine, bound, approval)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&restored)
    }

    /// Empty exactly the entries `approval` names on `machine`, with the person's approval
    /// of exactly those entries there.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `approval` is not a signed empty,
    /// the session is closed, or the Server refuses it or doesn't answer.
    #[napi(ts_return_type = "Promise<TrashEmptied>")]
    pub async fn empty_trash(
        &self,
        machine: String,
        #[napi(ts_arg_type = "Signed")] approval: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let approval = from_js(approval).map_err(invalid_argument)?;
        let emptied = self
            .inner
            .empty_trash(&machine, approval)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&emptied)
    }

    /// Stop and remove the Ingress Proxy on `machine` once its ingress role is off.
    #[napi]
    pub async fn stop_ingress(&self, machine: String) -> Result<()> {
        self.inner.stop_ingress(&machine).await.map_err(rpc_to_napi)
    }

    /// Take `machine` out of the Cluster without resetting it, carrying the person's
    /// `approval` of removing it when there is one.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed, the
    /// approval is malformed, or the Machine can't be taken out: not visible, the last one
    /// while held, or refused by the Server asked to forget it.
    #[napi]
    pub async fn remove_machine_membership(
        &self,
        machine: String,
        #[napi(ts_arg_type = "Signed | null")] approval: Option<serde_json::Value>,
    ) -> Result<()> {
        let approval = approval
            .filter(|approval| !approval.is_null())
            .map(from_js)
            .transpose()
            .map_err(invalid_argument)?;
        self.inner
            .remove_machine_membership(&machine, approval)
            .await
            .map_err(rpc_to_napi)
    }

    /// Send one Volume switch request (`{command, payload}`, one of the eleven Volume run
    /// verbs) to `machine` and answer the reply payload. Not retried.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a Volume
    /// switch request, the session is closed, or the Machine refuses; a fence refusal
    /// carries its `SwitchError` in `details`. One no Machine sent is `unanswered`: the
    /// Machine may have taken the request. One whose entry Machine could not dial
    /// `machine` is not, since `machine` never got it.
    #[napi(ts_return_type = "Promise<SetVolumeCopyReply | SetVolumeSizeReply | VolumeCopyView>")]
    pub async fn volume_switch(
        &self,
        machine: String,
        #[napi(ts_arg_type = "VolumeSwitchRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        #[expect(
            clippy::disallowed_methods,
            reason = "whole numbers first, as `from_js`"
        )]
        let switched = self
            .inner
            .volume_switch(&machine, whole_numbers(request))
            .await;
        switched.map_err(call_to_napi)
    }

    /// Where each of `volumes` lives, exactly as `ployz volume ls --json` says it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `volumes` is not a
    /// `PlacesQuery` list, the session is closed, or the Cluster's rows can't be read.
    #[napi(ts_return_type = "Promise<Places[]>")]
    pub async fn volume_places(
        &self,
        #[napi(ts_arg_type = "readonly PlacesQuery[]")] volumes: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let volumes: Vec<sdk::PlacesQuery> = from_js(volumes).map_err(invalid_argument)?;
        let places = self
            .inner
            .volume_places(volumes)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&places)
    }

    /// Start a Mirror of `volume` on the Server `to`, its Machine ID or else its name; its
    /// first copy goes on in the background.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `volume` is not a `PlacesQuery`,
    /// the session is closed, or a Server refuses.
    #[napi(ts_return_type = "Promise<MirrorAdded>")]
    pub async fn add_mirror(
        &self,
        #[napi(ts_arg_type = "PlacesQuery")] volume: serde_json::Value,
        to: String,
    ) -> Result<serde_json::Value> {
        let volume: sdk::PlacesQuery = from_js(volume).map_err(invalid_argument)?;
        let added = self
            .inner
            .add_mirror(volume, &to)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&added)
    }

    /// Stop the Mirror of `volume` on the Server `server`, its Machine ID or else its name;
    /// its copy goes to that Server's Trash. `approval` is the person's signed removal step a Management Client
    /// needs; the Servers refuse a removal from one without it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `volume` is not a `PlacesQuery`,
    /// the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<MirrorRemoved>")]
    pub async fn remove_mirror(
        &self,
        #[napi(ts_arg_type = "PlacesQuery")] volume: serde_json::Value,
        server: String,
        #[napi(ts_arg_type = "Signed | null")] approval: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let volume: sdk::PlacesQuery = from_js(volume).map_err(invalid_argument)?;
        let approval = approval
            .map(from_js)
            .transpose()
            .map_err(invalid_argument)?;
        let removed = self
            .inner
            .remove_mirror(volume, &server, approval)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&removed)
    }

    /// Each Server that could start `volume`'s Service from its Mirror past a Server that
    /// isn't answering, newest point first, with what a confirmation names for it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `volume` is not a `PlacesQuery`,
    /// the session is closed, or the Servers can't be listed.
    #[napi(ts_return_type = "Promise<FailoverChoice[]>")]
    pub async fn failover_choices(
        &self,
        #[napi(ts_arg_type = "PlacesQuery")] volume: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let volume: sdk::PlacesQuery = from_js(volume).map_err(invalid_argument)?;
        let choices = self
            .inner
            .failover_choices(volume)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&choices)
    }

    /// The terms a person signs to start a Service again on the Server that handed it to
    /// one that went silent (`StartAnywayQuery`), on its own Volumes at the points it gave
    /// them at, read from that Server's record of the pass. Sign them with
    /// the config wasm's `confirmation_step`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `query` is not a
    /// `StartAnywayQuery`, the session is closed, the Server can't be asked, or it handed no
    /// Service on exactly these Volumes to another Server.
    #[napi(ts_return_type = "Promise<ConfirmationTerms>")]
    pub async fn start_anyway_terms(
        &self,
        #[napi(ts_arg_type = "StartAnywayQuery")] query: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let query: sdk::StartAnywayQuery = from_js(query).map_err(invalid_argument)?;
        let terms = self
            .inner
            .start_anyway_terms(query)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&terms)
    }

    /// Hand a person's signed confirmation (`confirmationStep`, answered by a passkey) to
    /// the Server it names as its target: it takes the Service past the Server that isn't
    /// answering and lands each Volume from its Mirror. A Deploy then starts it there.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `step` is not a signed
    /// `ConfirmationStep`, the session is closed, or the target refuses it.
    #[napi(ts_return_type = "Promise<ConfirmedStart>")]
    pub async fn confirm_start(
        &self,
        #[napi(ts_arg_type = "Signed")] step: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let step = from_js(step).map_err(invalid_argument)?;
        let confirmed = self.inner.confirm_start(step).await.map_err(rpc_to_napi)?;
        to_json(&confirmed)
    }

    /// Hand a person's signed Retire to the Server it names, a Server a confirmation went
    /// past: what runs there on the Service's Volumes stops, and they stay read-only, Not
    /// in use.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `step` is not a signed
    /// `RetireStep`, the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<Retired>")]
    pub async fn retire(
        &self,
        #[napi(ts_arg_type = "Signed")] step: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let step = from_js(step).map_err(invalid_argument)?;
        let retired = self.inner.retire(step).await.map_err(rpc_to_napi)?;
        to_json(&retired)
    }

    /// Take a person's snapshot of a Volume on `machine`, the Server that writes it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// `SnapshotVolumeRequest`, the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<VolumeSnapshotTaken>")]
    pub async fn snapshot_volume(
        &self,
        machine: String,
        #[napi(ts_arg_type = "SnapshotVolumeRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        let taken = self
            .inner
            .snapshot_volume(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&taken)
    }

    /// The Cluster's bucket and every backup in it, as `machine` reads them.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed, `machine`
    /// is not visible, or the Server refuses, as it does with no bucket.
    #[napi(ts_return_type = "Promise<BucketBackups>")]
    pub async fn list_bucket_backups(&self, machine: String) -> Result<serde_json::Value> {
        let listed = self
            .inner
            .list_bucket_backups(&machine)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&listed)
    }

    /// Back up a Volume now on `machine`, the Server that writes it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// `BackupNowRequest`, the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<BackupNowDone>")]
    pub async fn backup_now(
        &self,
        machine: String,
        #[napi(ts_arg_type = "BackupNowRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        let done = self
            .inner
            .backup_now(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&done)
    }

    /// Hand `machine` a signed bucket record and the Recovery copy of the Sealing Key it
    /// writes to the bucket.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// `SetBackupBucketRequest`, the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<BackupBucketSet>")]
    pub async fn set_backup_bucket(
        &self,
        machine: String,
        #[napi(ts_arg_type = "SetBackupBucketRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        let set = self
            .inner
            .set_backup_bucket(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&set)
    }

    /// A Volume's snapshots on `machine`, the Server that writes it, newest first.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `docker_volume` is not a Docker
    /// Volume name, the session is closed, or the Server refuses.
    #[napi(ts_return_type = "Promise<VolumeSnapshots>")]
    pub async fn list_snapshots(
        &self,
        machine: String,
        docker_volume: String,
    ) -> Result<serde_json::Value> {
        let name = ployz_core::DockerVolumeName::parse(&docker_volume).map_err(invalid_argument)?;
        let listed = self
            .inner
            .list_snapshots(&machine, name)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&listed)
    }

    /// Every copy of every Volume on the session's Servers, by role (`CopyObservation`),
    /// read over this session rather than a dial of its own. Servers that don't answer
    /// are named, never assumed empty.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is closed or
    /// listing Machines fails.
    #[napi(ts_return_type = "Promise<CopyObservation>")]
    pub async fn observe_copies(&self) -> Result<serde_json::Value> {
        let observed = self.inner.observe_copies().await.map_err(rpc_to_napi)?;
        to_json(&observed)
    }

    /// Container `container` on `machine` with its spec's real environment values.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the target or Container ID is
    /// invalid, the session is closed, or the Machine does not know the Container.
    #[napi(ts_return_type = "Promise<{ container: ContainerObservation }>")]
    pub async fn inspect_container(
        &self,
        machine: String,
        container: String,
    ) -> Result<serde_json::Value> {
        self.inner
            .inspect_container(&machine, &container)
            .await
            .map_err(rpc_to_napi)
    }

    /// Copy the image Container `container` runs on `source` to `dest`, by its image ID.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when a target or the Container ID is
    /// invalid, the session is closed, or the copy fails.
    #[napi]
    pub async fn copy_container_image(
        &self,
        source: String,
        container: String,
        dest: String,
    ) -> Result<()> {
        self.inner
            .copy_container_image(&source, &container, &dest)
            .await
            .map_err(rpc_to_napi)
    }

    /// Apply one Machine policy edit (Machine Roles and build concurrency) to `machine`.
    ///
    /// `update` is a partial MachineUpdate; omitted fields keep their values.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `update` is not a
    /// MachineUpdate, the session is closed, or the Machine refuses the edit.
    #[napi(ts_return_type = "Promise<MachineUpdated>")]
    pub async fn update_machine(
        &self,
        machine: String,
        #[napi(ts_arg_type = "Partial<MachineUpdate>")] update: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let update: ployz_core::MachineUpdate = from_js(update).map_err(invalid_argument)?;
        let updated = self
            .inner
            .update_machine(&machine, update)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&updated)
    }

    /// Ask one Machine to Upgrade. Repeating the request with the same attempt ID returns that
    /// attempt, so resending it is the poll.
    #[napi(ts_return_type = "Promise<MachineUpgradeAttempt>")]
    pub async fn request_machine_upgrade(
        &self,
        machine: String,
        #[napi(ts_arg_type = "RequestMachineUpgradeRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request: ployz_core::RequestMachineUpgradeRequest =
            from_js(request).map_err(invalid_argument)?;
        let attempt = self
            .inner
            .request_machine_upgrade(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&attempt)
    }

    /// Give every Participating Machine of a Cluster founded before Sealing Keys the one
    /// Sealing Key. Each Machine RPC is bounded and safe to repeat; rerun after a
    /// `waiting` report or a failed Machine. The report carries no ciphertext.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// BackfillSealingKeyRequest, the session is closed, or the Cluster's Machines cannot
    /// be listed. A Machine's refusal is in the report.
    #[napi(ts_return_type = "Promise<BackfillSealingKeyReport>")]
    pub async fn backfill_sealing_key(
        &self,
        #[napi(ts_arg_type = "BackfillSealingKeyRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request: ployz_client::sealing_backfill::BackfillSealingKeyRequest =
            from_js(request).map_err(invalid_argument)?;
        let report = self
            .inner
            .backfill_sealing_key(request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&report)
    }

    /// Ask `machine`, which holds the Sealing Key, to copy it to the recipient a trusted
    /// passkey or Device declares.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// WrapRecoveryCopyRequest, the session is closed, or the Machine refuses it.
    #[napi(ts_return_type = "Promise<WrapRecoveryCopyResponse>")]
    pub async fn wrap_recovery_copy(
        &self,
        machine: String,
        #[napi(ts_arg_type = "WrapRecoveryCopyRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        let wrapped = self
            .inner
            .wrap_recovery_copy(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&wrapped)
    }

    /// Hand `machine`, which awaits the Sealing Key, the key a recovery copy held.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `request` is not a
    /// RecoverWithCopyRequest, the session is closed, or the Machine refuses it.
    #[napi(ts_return_type = "Promise<SealingKeyRecovered>")]
    pub async fn recover_with_copy(
        &self,
        machine: String,
        #[napi(ts_arg_type = "RecoverWithCopyRequest")] request: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let request = from_js(request).map_err(invalid_argument)?;
        let recovered = self
            .inner
            .recover_with_copy(&machine, request)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&recovered)
    }

    /// Live Observation of Data Loss that destroying `namespace` would cause.
    ///
    /// `destroy_volumes` false is empty. Mutates nothing.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `namespace` is not
    /// a Namespace, the Namespace is reserved, the session is closed, snapshot
    /// gathering fails, or destroying volumes is requested against a known
    /// incomplete snapshot.
    #[napi(ts_return_type = "Promise<ObservedDataLoss>")]
    pub async fn data_loss_if_namespace_destroyed(
        &self,
        namespace: String,
        destroy_volumes: bool,
    ) -> Result<serde_json::Value> {
        let observed = self
            .inner
            .data_loss_if_namespace_destroyed(&namespace, volume_fate(destroy_volumes))
            .await
            .map_err(rpc_to_napi)?;
        to_json(&observed)
    }

    /// Destroy `namespace` after an exact Data Loss confirmation.
    ///
    /// `confirm_data_loss` must be a DataLossConfirmation object, not a bare
    /// Data Loss list or an ObservedDataLoss read. Confirmed identities that
    /// disappeared are ignored.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `confirm_data_loss`
    /// is not a DataLossConfirmation object, the session is closed, the
    /// Namespace cannot be destroyed, or the confirmation does not cover the
    /// fresh Data Loss.
    #[napi(ts_return_type = "Promise<DeployOutcome<ExecutionError>>")]
    pub async fn destroy_namespace(
        &self,
        namespace: String,
        #[napi(ts_arg_type = "DataLossConfirmation")] confirm_data_loss: serde_json::Value,
        destroy_volumes: bool,
    ) -> Result<serde_json::Value> {
        let confirm_data_loss: DataLossConfirmation =
            from_js(confirm_data_loss).map_err(invalid_argument)?;
        let outcome = self
            .inner
            .destroy_namespace(&namespace, &confirm_data_loss, volume_fate(destroy_volumes))
            .await
            .map_err(rpc_to_napi)?;
        to_json(&outcome)
    }

    /// Live Observation of Data Loss that destroying this Cluster would cause.
    ///
    /// Mutates nothing. Not a complete Cluster view.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the session is
    /// closed or listing Machines fails.
    #[napi(ts_return_type = "Promise<ObservedDataLoss>")]
    pub async fn data_loss_if_cluster_destroyed(&self) -> Result<serde_json::Value> {
        let observed = self
            .inner
            .data_loss_if_cluster_destroyed()
            .await
            .map_err(rpc_to_napi)?;
        to_json(&observed)
    }

    /// Destroy this Cluster after an exact Data Loss confirmation.
    ///
    /// `confirm_data_loss` must be a DataLossConfirmation object, not a bare
    /// Data Loss list or an ObservedDataLoss read. Confirmed identities that
    /// disappeared are ignored.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when `confirm_data_loss`
    /// is not a DataLossConfirmation object, the session is closed, or the
    /// confirmation does not cover the fresh Data Loss.
    #[napi(ts_return_type = "Promise<ClusterTeardown>")]
    pub async fn destroy_cluster(
        &self,
        #[napi(ts_arg_type = "DataLossConfirmation")] confirm_data_loss: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let confirm_data_loss: DataLossConfirmation =
            from_js(confirm_data_loss).map_err(invalid_argument)?;
        let teardown = self
            .inner
            .destroy_cluster(&confirm_data_loss)
            .await
            .map_err(rpc_to_napi)?;
        to_json(&teardown)
    }

    /// Drop the Client and transport session. Aborts in-flight runtime changes and Deploys.
    #[napi]
    pub async fn close(&self) {
        self.inner.close().await;
    }
}

#[napi]
impl DeployPreviewHandle {
    /// Release unconfirmed retained images.
    #[napi]
    pub fn close(&self) {
        self.inner.close();
    }

    /// Private completed Build evidence; availability is rechecked before reuse.
    /// # Errors
    /// Returns when evidence cannot be encoded as JSON.
    #[napi(ts_return_type = "BuildReceipts")]
    pub fn build_receipts(&self) -> Result<serde_json::Value> {
        to_json(self.inner.build_receipts())
    }

    /// Machines and repositories Image Cleanup covers, as plain data.
    /// # Errors
    /// Returns when targets cannot be encoded as JSON.
    #[napi(ts_return_type = "PruneTarget[]")]
    pub fn prune_targets(&self) -> Result<serde_json::Value> {
        to_json(&self.inner.prune_targets())
    }

    /// Planned rows and warnings.
    ///
    /// # Errors
    ///
    /// Returns when the preview cannot be encoded as JSON.
    #[napi(ts_return_type = "DeployPreview")]
    pub fn payload(&self) -> Result<serde_json::Value> {
        to_json(&ployz_core::config::redacted_runtime_preview(
            self.inner.preview().clone(),
        ))
    }

    /// Execute these operations. Illegal after a previous confirm.
    /// `image_cleanup` is `"auto"` (default) or `"manual"`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when this preview already
    /// confirmed or `image_cleanup` is unknown.
    #[napi]
    pub fn confirm(
        &self,
        deployment_id: Option<String>,
        #[napi(ts_arg_type = "'auto' | 'manual'")] image_cleanup: Option<String>,
    ) -> Result<RunningDeployHandle> {
        let deployment_id = deployment_id
            .map(|id| id.parse::<ployz_core::DeploymentLogId>())
            .transpose()
            .map_err(|error| Error::from_reason(error.to_string()))?;
        let cleanup = image_cleanup
            .as_deref()
            .map(str::parse::<sdk::ImageCleanup>)
            .transpose()
            .map_err(rpc_to_napi)?
            .unwrap_or_default();
        let inner = self
            .inner
            .confirm_with_log_id(deployment_id, cleanup)
            .map_err(rpc_to_napi)?;
        Ok(RunningDeployHandle { inner })
    }
}

#[napi]
impl RunningDeployHandle {
    /// Cancel this Deploy. The outcome is a failed Deploy with `cancelled`.
    #[napi]
    pub fn abort(&self) {
        self.inner.abort();
    }

    /// Next progress or outcome event, or `null` when the stream ended.
    ///
    /// # Errors
    ///
    /// Returns when an event cannot be encoded as JSON.
    #[napi(ts_return_type = "Promise<DeployEvent | null>")]
    pub async fn next(&self) -> Result<Option<serde_json::Value>> {
        match self.inner.next().await {
            Some(event) => to_json(&event).map(Some),
            None => Ok(None),
        }
    }

    /// Wait for the Deploy Outcome. Progress events are still produced.
    ///
    /// # Errors
    ///
    /// Returns a typed error if session closure interrupts execution, or if JSON encoding fails.
    #[napi(ts_return_type = "Promise<DeployOutcome<ExecutionError>>")]
    pub async fn finished(&self) -> Result<serde_json::Value> {
        let outcome = self.inner.finished().await.map_err(rpc_to_napi)?;
        to_json(&outcome)
    }
}

#[napi]
impl RuntimeChangesStream {
    /// The next message, or `null` when this stream was cancelled.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] JSON payload when the stream fails or ends
    /// without cancellation: reconnect and keep folding into the same `RuntimeRows`.
    #[napi(ts_return_type = "Promise<RuntimeChange | null>")]
    pub async fn next(&self) -> Result<Option<serde_json::Value>> {
        loop {
            return match self.inner.next().await {
                Ok(Some(ployz_core::RuntimeChange::Unrecognized)) => continue,
                Ok(Some(ployz_core::RuntimeChange::Rows { mut ops, at })) => {
                    ops.retain(|op| !matches!(op, ployz_core::RowOp::Unrecognized));
                    to_json(&ployz_core::RuntimeChange::Rows { ops, at }).map(Some)
                }
                Ok(Some(change)) => to_json(&change).map(Some),
                Ok(None) => Ok(None),
                Err(error) => Err(rpc_to_napi(error)),
            };
        }
    }

    /// End this stream. The Client stays usable.
    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

/// Folds runtime changes across reconnects. Feed every message of every stream to one fold.
#[napi]
pub struct RuntimeRows {
    inner: std::sync::Mutex<ployz_core::RuntimeRows>,
}

#[napi]
impl RuntimeRows {
    #[napi(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(ployz_core::RuntimeRows::new()),
        }
    }

    /// The ops a reader of `view()` applies to stay equal: none during a snapshot, the
    /// diff at ready, each effective live op after.
    ///
    /// # Errors
    ///
    /// Throws `invalid_argument` for a message that isn't a runtime change, and
    /// `unavailable` when the stream broke its order: reconnect, keeping this fold.
    #[napi(ts_return_type = "RowOp[]")]
    pub fn apply(
        &self,
        #[napi(ts_arg_type = "RuntimeChange")] change: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let change: ployz_core::RuntimeChange = from_js_echo(change).map_err(|error| {
            rpc_to_napi(RpcError::invalid_argument("not a runtime change").with_cause(&error))
        })?;
        let ops = self.rows().apply(change).map_err(|error| {
            rpc_to_napi(RpcError::caused(
                ployz_core::RpcErrorCode::Unavailable,
                &error,
            ))
        })?;
        to_json(&ops)
    }

    /// Whether a snapshot has completed since this fold was made.
    #[napi]
    pub fn ready(&self) -> bool {
        self.rows().ready()
    }

    /// The current rows, with the Services, build concurrency and join times they derive.
    ///
    /// # Errors
    ///
    /// Returns when the view does not serialize.
    #[napi(ts_return_type = "RuntimeView")]
    pub fn view(&self) -> Result<serde_json::Value> {
        let rows = self.rows();
        let view = rows.view();
        let incomplete: Vec<_> = [
            ployz_core::RowKind::Machine,
            ployz_core::RowKind::Container,
            ployz_core::RowKind::Volume,
            ployz_core::RowKind::Certificate,
        ]
        .into_iter()
        .flat_map(|kind| {
            view.incomplete(kind)
                .map(move |key| serde_json::json!({ "kind": kind, "key": key }))
        })
        .collect();
        let effective_build_concurrency: std::collections::BTreeMap<_, _> = view
            .machines()
            .map(|row| (row.machine.id, row.machine.effective_build_concurrency()))
            .collect();
        let joined_at: std::collections::BTreeMap<_, _> = view
            .machines()
            .filter_map(|row| Some((row.machine.id, row.joined_at()?)))
            .collect();
        to_json(&serde_json::json!({
            "entry": view.entry(),
            "at": view.at(),
            "machines": view.machines().collect::<Vec<_>>(),
            "containers": view.containers().collect::<Vec<_>>(),
            "volumes": view.volumes().collect::<Vec<_>>(),
            "certificates": view.certificates().collect::<Vec<_>>(),
            "incomplete": incomplete,
            "services": view.services(),
            "effective_build_concurrency": effective_build_concurrency,
            "joined_at": joined_at,
        }))
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, ployz_core::RuntimeRows> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Default for RuntimeRows {
    fn default() -> Self {
        Self::new()
    }
}

fn volume_fate(destroy_volumes: bool) -> ployz_client::deploy::VolumeFate {
    if destroy_volumes {
        ployz_client::deploy::VolumeFate::Destroy
    } else {
        ployz_client::deploy::VolumeFate::Preserve
    }
}

/// Run the shared allocation policy inside the caller's storage transaction.
///
/// # Errors
/// Rejects invalid JSON, conflicting retry inputs or claims, invalid pools, and exhaustion.
#[napi(ts_return_type = "EnrollmentAssignment")]
pub fn allocate_enrollment(
    #[napi(ts_arg_type = "RegisterRequest")] request: serde_json::Value,
    #[napi(ts_arg_type = "EnrollmentSnapshot")] snapshot: serde_json::Value,
    #[napi(ts_arg_type = "EnrollmentAssignment[]")] saved: serde_json::Value,
) -> Result<serde_json::Value> {
    let request = from_js(request).map_err(invalid_argument)?;
    let snapshot = from_js(snapshot).map_err(invalid_argument)?;
    let saved: Vec<ployz_core::EnrollmentAssignment> = from_js(saved).map_err(invalid_argument)?;
    let assignment = ployz_core::allocate_enrollment(&request, &snapshot, &saved)
        .map_err(|error| rpc_to_napi(RpcError::conflict(error.to_string())))?;
    to_json(&assignment)
}

/// The refusal a `SetVolumeCopy` error carries in `details`, or null for any other error.
#[napi(ts_return_type = "SetVolumeCopyRefused | null")]
pub fn set_volume_copy_refusal(
    #[napi(ts_arg_type = "unknown")] details: serde_json::Value,
) -> Result<Option<serde_json::Value>> {
    from_js::<ployz_core::SetVolumeCopyRefused>(details)
        .ok()
        .map(|refused| to_json(&refused))
        .transpose()
}

/// Null when every member's answer proves what it holds of `volume`, else the first member
/// whose answer proves nothing and the refusal that names it.
///
/// # Errors
/// Rejects answers that don't decode.
#[napi(ts_return_type = "{ server: string; message: string } | null")]
pub fn judge_volume_census(
    volume: String,
    #[napi(
        ts_arg_type = "Array<{ id: string; server: string; answer: { kind: \"view\"; view: VolumeCopyView } | { kind: \"silent\"; why: string } }>"
    )]
    asked: serde_json::Value,
) -> Result<Option<serde_json::Value>> {
    let asked: Vec<ployz_decide::volume_census::Asked<String>> =
        from_js(asked).map_err(invalid_argument)?;
    ployz_decide::volume_census::judge(asked)
        .err()
        .map(|unproven| {
            to_json(&serde_json::json!({
                "server": unproven.server(),
                "message": unproven.message(&volume),
            }))
        })
        .transpose()
}

/// The daemon's Machine upgrade attempt ID for a UUID.
///
/// # Errors
/// Rejects a value that is not a UUID.
#[napi(ts_return_type = "MachineUpgradeAttemptId")]
pub fn machine_upgrade_attempt_id(uuid: String) -> Result<String> {
    ployz_core::MachineUpgradeAttemptId::from_uuid(&uuid)
        .map(String::from)
        .map_err(invalid_argument)
}

/// The digest each of `tags`, images on public registries, has on its registry, asked of
/// each registry anonymously, all at once: `tag@sha256:…`, which a person signs.
///
/// # Errors
/// Rejects with the first tag that can't be pinned, naming it.
#[napi(ts_return_type = "Promise<Array<{ tag: string; image: string }>>")]
pub async fn pin_images(tags: Vec<String>) -> Result<serde_json::Value> {
    let mut lookups = tokio::task::JoinSet::new();
    for tag in tags {
        lookups.spawn(async move {
            let pinned = ployz_client::pin_public(&tag).await;
            (tag, pinned)
        });
    }
    let mut pinned = Vec::new();
    while let Some(joined) = lookups.join_next().await {
        let (tag, image) = joined.map_err(|error| Error::from_reason(error.to_string()))?;
        let image = image.map_err(|error| match error {
            ployz_client::PinError::NotATag { .. }
            | ployz_client::PinError::NeedsCredentials { .. } => invalid_argument(error),
            ployz_client::PinError::TimedOut { .. } | ployz_client::PinError::Unread { .. } => {
                rpc_to_napi(RpcError::unavailable(error.to_string()))
            }
        })?;
        pinned.push(serde_json::json!({ "tag": tag, "image": image.as_str() }));
    }
    Ok(serde_json::Value::Array(pinned))
}

/// The ployz version fingerprints cover; a GitHub runner installs exactly this one.
#[napi]
#[must_use]
pub fn ployz_version() -> String {
    sdk::VERSION.to_owned()
}

/// The Sealed names one log request scrubs under. Feed it every read of the Store's
/// `sealed_names`; readers given it wait for the first read, and a read that fails lands nothing.
#[napi]
pub struct SealedNames {
    inner: sdk::SealedNames,
}
#[napi]
impl SealedNames {
    #[napi(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: sdk::SealedNames::new(),
        }
    }
    /// Start a read of the names. Ask the Store only after this returns.
    #[napi]
    #[must_use]
    pub fn begin(&self) -> NamesRead {
        NamesRead {
            read: std::sync::Mutex::new(Some(self.inner.begin())),
        }
    }
    /// Resolves once a reader needs names newer than the last read, or at once after `close`.
    #[napi]
    pub async fn wanted(&self) {
        self.inner.wanted().await;
    }
    /// End the request: every `wanted`, pending or later, resolves at once.
    #[napi]
    pub fn close(&self) {
        self.inner.close();
    }
}

impl Default for SealedNames {
    fn default() -> Self {
        Self::new()
    }
}

/// One read of the Sealed names in flight; it lands once, or never when the read fails.
#[napi]
pub struct NamesRead {
    read: std::sync::Mutex<Option<sdk::PendingNames>>,
}
#[napi]
impl NamesRead {
    /// The names the Store holds Sealed, or null when it owns no such Namespace.
    #[napi]
    pub fn done(
        &self,
        #[napi(ts_arg_type = "readonly string[] | null")] names: Option<Vec<String>>,
    ) {
        if let Some(read) = self.take() {
            read.done(names.map(|names| names.into_iter().collect()));
        }
    }
    fn take(&self) -> Option<sdk::PendingNames> {
        self.read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Cancellable Container log reader.
#[napi]
pub struct ContainerLogStream {
    inner: sdk::ScrubbedLogStream,
}
#[napi]
impl ContainerLogStream {
    /// Next output, or null at EOF/cancellation.
    /// # Errors
    /// Returns Machine transport or encoding failures.
    #[napi(ts_return_type = "Promise<LiveLogRecord | null>")]
    pub async fn next(&self) -> Result<Option<serde_json::Value>> {
        self.inner
            .next()
            .await
            .map_err(rpc_to_napi)?
            .map(|row| to_json(&row))
            .transpose()
    }
    /// Stop this reader without closing its session.
    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}
