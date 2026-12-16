//! TypeScript declarations for `@ployz/sdk`, derived from the Rust wire types.
//!
//! The roots are the types the SDK façade names; every type they reference is
//! collected by walking `ts_rs` dependencies, so a type reaches the package by
//! being reachable, never by being listed.

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
};

use ts_rs::{Config, TS, TypeVisitor};

use ployz_core::{
    ClusterTeardown, ContractDescription, DataLossConfirmation, DeployEvent, DeployIntent,
    DeployOutcome, DeployPreview, ExecutionError, LocalMachineRemoved, MachineId, MachineTarget,
    Namespace, ObservedDataLoss, PlanOptions, RegisterRequest, Registered, RemoveVolumesRequest,
    RequestedServiceSpec, RpcError, ServiceObservation, VolumeRemoval,
};

const HEADER: &str =
    "// Generated from the Rust wire types by core/scripts/build-cloud-sdk.sh. Do not edit.\n\n";

struct Declarations {
    config: Config,
    seen: BTreeSet<TypeId>,
    by_name: BTreeMap<String, String>,
}

impl Declarations {
    fn add<T: TS + 'static + ?Sized>(&mut self) {
        if !self.seen.insert(TypeId::of::<T>()) {
            return;
        }
        // `output_path` is `Some` for types with their own declaration and `None`
        // for primitives and containers, which only contribute dependencies.
        if T::output_path().is_some() {
            let name = T::ident(&self.config);
            let declaration = T::decl(&self.config);
            if let Some(previous) = self.by_name.insert(name.clone(), declaration.clone()) {
                assert_eq!(
                    previous, declaration,
                    "two Rust types declare the TypeScript name {name}"
                );
            }
        }
        T::visit_dependencies(self);
    }
}

impl TypeVisitor for Declarations {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        self.add::<T>();
    }
}

impl Declarations {
    fn new() -> Self {
        Self {
            config: Config::new()
                .with_large_int("number")
                .with_array_tuple_limit(0),
            seen: BTreeSet::new(),
            by_name: BTreeMap::new(),
        }
    }

    fn render(&self, header: &str) -> String {
        let mut out = String::from(header);
        for declaration in self.by_name.values() {
            out.push_str("export ");
            out.push_str(
                &declaration
                    .lines()
                    .map(str::trim_end)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            out.push_str("\n\n");
        }
        out
    }
}

/// The template catalog's format, as getployz/templates compiles its templates against it:
/// committed at `templates/template-spec.d.ts` so that repository can fetch it by commit.
#[must_use]
pub fn template_spec_declarations() -> String {
    let mut declarations = Declarations::new();
    declarations.add::<ployz_store::TemplateSpec>();
    declarations.add::<ployz_store::TemplateIndex>();
    declarations.render(
        "// Generated from ployz-store's template types. Rerun the test that checks it with PLOYZ_BLESS=1.\n\n",
    )
}

/// Every declaration the SDK package exports, in name order.
fn typescript_declarations() -> String {
    let mut declarations = Declarations::new();
    declarations.add::<ployz_core::BuildGrantInspected>();
    declarations.add::<ployz_core::BuildGrantMinted>();
    declarations.add::<ClusterTeardown>();
    declarations.add::<ployz_core::InspectBuildGrantRequest>();
    declarations.add::<ployz_core::MintBuildGrantRequest>();
    declarations.add::<ContractDescription>();
    declarations.add::<DataLossConfirmation>();
    declarations.add::<DeployEvent>();
    declarations.add::<DeployIntent>();
    declarations.add::<DeployOutcome<ExecutionError>>();
    declarations.add::<DeployPreview>();
    declarations.add::<crate::connect::diagnostics::DialRecord>();
    declarations.add::<crate::drain::DrainReport>();
    declarations.add::<crate::service_move::ServiceMoveReport>();
    declarations.add::<crate::service_move::MoveSource>();
    declarations.add::<crate::sealing_backfill::BackfillSealingKeyRequest>();
    declarations.add::<crate::sealing_backfill::BackfillSealingKeyReport>();
    declarations.add::<crate::drain::DrainScope>();
    declarations.add::<super::VolumeStartQuery>();
    declarations.add::<super::VolumeStartFields>();
    declarations.add::<crate::ingress::DoorsChanged>();
    declarations.add::<crate::private_access::AccessChanged>();
    declarations.add::<crate::private_access::PrivateAccessOn>();
    declarations.add::<ployz_core::authority::JoinApproval>();
    declarations.add::<ployz_core::PendingJoins>();
    declarations.add::<ployz_core::authority::KeyApproval>();
    declarations.add::<ployz_core::authority::PasskeyJoinDraft>();
    declarations.add::<ployz_core::authority::PasskeyDeviceDraft>();
    declarations.add::<ployz_core::authority::PasskeyRemovalDraft>();
    declarations.add::<ployz_core::authority::KeyRef>();
    declarations.add::<ployz_core::authority::KeyMember>();
    declarations.add::<ployz_core::authority::PrivateAccessApproval>();
    declarations.add::<ployz_core::authority::PrivateAccessTerms>();
    declarations.add::<ployz_core::authority::CommitApproval>();
    declarations.add::<ployz_core::authority::TrashApproval>();
    declarations.add::<ployz_core::authority::TrashTerms>();
    declarations.add::<ployz_core::authority::TrashIntoApproval>();
    declarations.add::<ployz_core::authority::TrashIntoTerms>();
    declarations.add::<ployz_core::authority::RecoveryDeclaration>();
    declarations.add::<ployz_core::authority::Recover>();
    declarations.add::<ployz_core::WrapRecoveryCopyRequest>();
    declarations.add::<ployz_core::WrapRecoveryCopyResponse>();
    declarations.add::<ployz_core::RecoverWithCopyRequest>();
    declarations.add::<ployz_core::SealingKeyRecovered>();
    declarations.add::<ployz_core::authority::RemovalApproval>();
    declarations.add::<ployz_core::authority::RemovalTerms>();
    declarations.add::<ployz_core::authority::LoginApproval>();
    declarations.add::<ployz_core::authority::LoginTerms>();
    declarations.add::<ployz_core::authority::SessionGrant>();
    declarations.add::<ployz_core::authority::SessionTerms>();
    declarations.add::<ployz_core::EndSessionRequest>();
    declarations.add::<ployz_core::SessionEnded>();
    declarations.add::<ployz_core::VersionsAdmitted>();
    declarations.add::<ployz_core::SessionAdmitted>();
    declarations.add::<ployz_core::SessionSigned>();
    declarations.add::<ployz_core::SessionWitnessed>();
    declarations.add::<ployz_core::authority::ConfirmationStep>();
    declarations.add::<ployz_core::authority::ConfirmationTerms>();
    declarations.add::<ployz_core::authority::ConfirmationDraft>();
    declarations.add::<ployz_core::authority::SkippedHolder>();
    declarations.add::<ployz_core::authority::ConfirmedVolume>();
    declarations.add::<ployz_core::authority::ConfirmedMirror>();
    declarations.add::<ployz_core::authority::RetireStep>();
    declarations.add::<ployz_core::authority::RetireTerms>();
    declarations.add::<ployz_core::authority::RetireDraft>();
    declarations.add::<ployz_core::baton::ServiceBirth>();
    declarations.add::<crate::failover::FailoverChoice>();
    declarations.add::<crate::failover::ConfirmedStart>();
    declarations.add::<crate::failover::Retired>();
    declarations.add::<crate::sdk::FailoverTermsQuery>();
    declarations.add::<crate::sdk::StartAnywayQuery>();
    declarations.add::<ployz_core::authority::MirrorStopStep>();
    declarations.add::<ployz_core::authority::MirrorStopTerms>();
    declarations.add::<ployz_core::authority::MirrorStopDraft>();
    declarations.add::<ployz_core::authority::CopyTerms>();
    declarations.add::<ployz_core::authority::CopyDraft>();
    declarations.add::<ployz_core::TrashList>();
    declarations.add::<ployz_core::TrashEmptied>();
    declarations.add::<super::TrashRestores>();
    declarations.add::<ployz_core::TrashRestoredInto>();
    declarations.add::<super::KeyTrustAnswer>();
    declarations.add::<super::SessionEndAnswer>();
    declarations.add::<crate::ingress::IngressCheck>();
    declarations.add::<ExecutionError>();
    declarations.add::<LocalMachineRemoved>();
    declarations.add::<MachineId>();
    declarations.add::<ployz_core::MachineDetails>();
    declarations.add::<ployz_core::authority::ProposalApproval>();
    declarations.add::<ployz_core::authority::ApprovedChange>();
    declarations.add::<ployz_core::authority::AutoDeployRule>();
    declarations.add::<ployz_core::authority::RuleTerms>();
    declarations.add::<ployz_core::authority::RuleDraft>();
    declarations.add::<ployz_core::authority::version_draft::VersionsDraft>();
    declarations.add::<ployz_core::authority::version_draft::SourceNeed>();
    declarations.add::<ployz_core::authority::HeldContainer>();
    declarations.add::<ployz_core::MachineUpdate>();
    declarations.add::<ployz_core::MachineUpdated>();
    declarations.add::<ployz_core::RequestMachineUpgradeRequest>();
    declarations.add::<ployz_core::MachineUpgradeAttempt>();
    declarations.add::<ployz_core::SetManagementClientResponse>();
    declarations.add::<MachineTarget>();
    declarations.add::<ployz_core::PruneTarget>();
    declarations.add::<ployz_core::PublishCertificateMaterialRequest>();
    declarations.add::<ployz_core::CertificateMaterialPublished>();
    declarations.add::<ObservedDataLoss>();
    declarations.add::<PlanOptions>();
    declarations.add::<Namespace>();
    declarations.add::<RegisterRequest>();
    declarations.add::<Registered>();
    declarations.add::<ployz_core::EnrollStage>();
    declarations.add::<ployz_core::EnrollmentAssignment>();
    declarations.add::<ployz_core::EnrollmentSnapshot>();
    declarations.add::<RemoveVolumesRequest>();
    declarations.add::<RequestedServiceSpec>();
    declarations.add::<RpcError>();
    declarations.add::<ployz_core::StorageCapacityError>();
    declarations.add::<ployz_core::RuntimeChange>();
    declarations.add::<ployz_core::MachineObservation>();
    declarations.add::<ServiceObservation>();
    declarations.add::<ployz_core::BuildConcurrency>();
    declarations.add::<ployz_core::authority::Timestamp>();
    declarations.add::<super::LiveLogRecord>();
    declarations.add::<VolumeRemoval>();
    declarations.add::<ployz_core::config::ServiceConfig>();
    declarations.add::<ployz_core::config::SavedEnvironmentIntent>();
    declarations.add::<ployz_core::config::ChangeSetInput>();
    declarations.add::<ployz_core::config::RuntimeOutcomeProjection>();
    declarations.add::<ployz_core::config::CompiledEnvironmentIntent>();
    declarations.add::<ployz_core::config::ResolveVariablesInput>();
    declarations.add::<ployz_core::config::ResolveVariablesResult>();
    declarations.add::<ployz_core::config::ServiceSettingInput>();
    declarations.add::<ployz_core::config::ServiceSettingChange>();
    declarations.add::<ployz_store::Query>();
    declarations.add::<ployz_store::View>();
    declarations.add::<ployz_store::Command>();
    declarations.add::<ployz_store::Written>();
    declarations.add::<ployz_store::Committed>();
    declarations.add::<ployz_store::Converted>();
    declarations.add::<ployz_store::Trusted>();
    declarations.add::<ployz_store::OperationVerb>();
    declarations.add::<ployz_store::LegacyCount>();
    declarations.add::<ployz_store::SealedVariable>();
    declarations.add::<ployz_store::Resealed>();
    declarations.add::<ployz_store::TemplateIndex>();
    declarations.add::<ployz_store::GitSource>();
    declarations.add::<ployz_store::SystemEvent>();
    declarations.add::<ployz_store::GithubBuild>();
    declarations.add::<ployz_store::GithubHandOff>();
    declarations.add::<ployz_store::GithubOwed>();
    declarations.add::<ployz_store::GithubAsked>();
    declarations.add::<ployz_store::GithubRecorded>();
    declarations.add::<ployz_store::GithubCohort>();
    declarations.add::<ployz_store::GithubRerun>();
    declarations.add::<ployz_store::GithubSettled>();
    declarations.add::<ployz_store::GithubTreeQuery>();
    declarations.add::<ployz_store::GithubTreeView>();
    declarations.add::<ployz_store::GithubFileQuery>();
    declarations.add::<ployz_store::GithubFileView>();
    declarations.add::<ployz_store::GithubClaims>();
    declarations.add::<ployz_store::Unclaimed>();
    declarations.add::<ployz_store::OrganizationRemoved>();
    declarations.add::<ployz_store::AppliedVolume>();
    declarations.add::<super::CopyObservation>();
    declarations.add::<super::PlacesQuery>();
    declarations.add::<super::Places>();
    declarations.add::<super::MirrorAdded>();
    declarations.add::<super::MirrorRemoved>();
    declarations.add::<ployz_core::baton::SnapshotVolumeRequest>();
    declarations.add::<ployz_core::baton::VolumeSnapshotTaken>();
    declarations.add::<ployz_core::BucketBackups>();
    declarations.add::<ployz_core::BackupNowRequest>();
    declarations.add::<ployz_core::BackupNowDone>();
    declarations.add::<ployz_core::SetBackupBucketRequest>();
    declarations.add::<ployz_core::BackupBucketSet>();
    declarations.add::<ployz_core::authority::BucketRecord>();
    declarations.add::<ployz_core::baton::VolumeSnapshots>();
    declarations.add::<super::PreviewsSwept>();
    declarations.add::<super::PreviewHomes>();
    declarations.add::<ployz_store::OpenPreviewsQuery>();
    declarations.add::<ployz_store::OpenPreviewsView>();
    declarations.add::<ployz_store::PreviewRuleQuery>();
    declarations.add::<ployz_store::PreviewRuleView>();
    declarations.add::<ployz_store::PreviewPlan>();
    declarations.add::<ployz_core::InspectVolumeCopyRequest>();
    declarations.add::<ployz_core::SeedVolumeRequest>();
    declarations.add::<ployz_core::SeedCopyRequest>();
    declarations.add::<ployz_core::VolumeCopyView>();
    declarations.add::<ployz_core::SwitchError>();
    declarations.add::<ployz_core::SetVolumeCopyRequest>();
    declarations.add::<ployz_core::SetVolumeCopyReply>();
    declarations.add::<ployz_core::SetVolumeCopyRefused>();
    declarations.add::<ployz_core::SetVolumeSizeRequest>();
    declarations.add::<ployz_core::SetVolumeSizeReply>();
    declarations.add::<ployz_core::SetVolumeSizeRefused>();
    declarations.add::<ployz_core::EnsureContainerRequest>();
    declarations.add::<ployz_core::EnsuredContainer>();
    declarations.add::<ployz_agent_tools::ToolDef>();
    declarations.add::<ployz_agent_tools::PublishedCommand>();
    declarations.add::<ployz_agent_tools::CommandRun>();
    declarations.add::<ployz_agent_tools::Place>();
    declarations.add::<ployz_agent_tools::Step>();
    declarations.add::<ployz_agent_tools::Refusal>();
    declarations.add::<ployz_agent_tools::Fix>();
    declarations.add::<ployz_agent_tools::HeldOn>();
    declarations.add::<ployz_agent_tools::Answer>();
    declarations.add::<ployz_agent_tools::cloud::ServersAnswer>();
    declarations.add::<ployz_agent_tools::cloud::GithubAnswer>();
    declarations.add::<ployz_agent_tools::cloud::GithubWorkflow>();
    declarations.add::<ployz_agent_tools::cloud::WorkflowReadiness>();
    declarations.add::<ployz_agent_tools::cloud::ContainersAnswer>();
    declarations.add::<ployz_agent_tools::cloud::LogsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::StoredLogsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::MetricsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::CopiesAnswer>();
    declarations.add::<ployz_agent_tools::cloud::SnapshotsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::BackupsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::OperationsAnswer>();
    declarations.add::<ployz_agent_tools::cloud::EventsAnswer>();

    declarations.render(HEADER)
}

/// Every file the SDK package's `generated/` directory holds, by file name: the payload
/// declarations, `@ployz/sdk/capabilities` as a `CapabilityName` union and ES and CommonJS
/// modules listing every capability the daemon serves, the settings catalog, and
/// `@ployz/sdk/cloud-contract` as the constants Cloud chooses and the CLI matches.
#[must_use]
pub fn generated_files() -> [(&'static str, String); 8] {
    let catalog = ployz_store::catalog::schema(None).expect("the whole catalog always renders");
    let catalog = serde_json::to_string_pretty(&catalog).expect("a JSON value serializes");
    let [declarations, esm, cjs] = capabilities_files();
    let [contract_declarations, contract_esm, contract_cjs] = cloud_contract_files();
    [
        ("payloads.d.ts", typescript_declarations()),
        declarations,
        esm,
        cjs,
        ("catalog.json", format!("{catalog}\n")),
        contract_declarations,
        contract_esm,
        contract_cjs,
    ]
}

/// A constant of `ployz_core::cloud_contract`, as TypeScript spells its value.
enum Constant {
    Number(i128),
    Text(&'static str),
    List(&'static [&'static str]),
}

impl Constant {
    fn value(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => format!("{text:?}"),
            Self::List(items) => format!("{items:?}"),
        }
    }
}

fn cloud_contract_constants() -> Vec<(&'static str, Constant)> {
    use Constant::{List, Number, Text};
    use ployz_core::cloud_contract as contract;
    vec![
        ("UPLOAD_LIMIT", Number(contract::UPLOAD_LIMIT as i128)),
        ("REVISION_HEADER", Text(contract::REVISION_HEADER)),
        ("REQUEST_KEY_HEADER", Text(contract::REQUEST_KEY_HEADER)),
        ("AGENT_HEADER", Text(contract::AGENT_HEADER)),
        ("SURFACE_HEADER", Text(contract::SURFACE_HEADER)),
        ("SURFACE_MCP", Text(contract::SURFACE_MCP)),
        ("ERROR_CODE_HEADER", Text(contract::ERROR_CODE_HEADER)),
        (
            "REFUSAL_REASON_HEADER",
            Text(contract::REFUSAL_REASON_HEADER),
        ),
        ("CLIENT_ID", Text(contract::CLIENT_ID)),
        ("MANIFEST_FORMAT", Number(contract::MANIFEST_FORMAT.into())),
        ("INGRESS_VERIFY_PATH", Text(contract::INGRESS_VERIFY_PATH)),
        ("HOSTNAME_VERIFY_PATH", Text(contract::HOSTNAME_VERIFY_PATH)),
        (
            "MIN_MANAGED_VOLUME_BYTES",
            Number(contract::MIN_MANAGED_VOLUME_BYTES.into()),
        ),
        (
            "MAX_LIFETIME_MILLIS",
            Number(contract::MAX_LIFETIME_MILLIS.into()),
        ),
        (
            "CLOCK_SKEW_MILLIS",
            Number(contract::CLOCK_SKEW_MILLIS.into()),
        ),
        ("ACK_WAIT_MILLIS", Number(contract::ACK_WAIT_MILLIS.into())),
        ("TEMPLATE_FEATURES", List(ployz_store::TEMPLATE_FEATURES)),
    ]
}

fn cloud_contract_files() -> [(&'static str, String); 3] {
    let constants = cloud_contract_constants();
    let declarations: String = constants
        .iter()
        .map(|(name, constant)| format!("export declare const {name}: {};\n", constant.value()))
        .collect();
    let esm: String = constants
        .iter()
        .map(|(name, constant)| format!("export const {name} = {};\n", constant.value()))
        .collect();
    let cjs: String = constants
        .iter()
        .map(|(name, constant)| format!("exports.{name} = {};\n", constant.value()))
        .collect();
    [
        ("cloud-contract.d.ts", format!("{HEADER}{declarations}")),
        ("cloud-contract.mjs", format!("{HEADER}{esm}")),
        (
            "cloud-contract.js",
            format!("{HEADER}\"use strict\";\n\n{cjs}"),
        ),
    ]
}

fn capabilities_files() -> [(&'static str, String); 3] {
    let names = ployz_core::served_capabilities();
    let union: String = names
        .iter()
        .map(|name| format!("  | \"{name}\"\n"))
        .collect();
    let list: String = names
        .iter()
        .map(|name| format!("  \"{name}\",\n"))
        .collect();
    [
        (
            "capabilities.d.ts",
            format!(
                "{HEADER}export type CapabilityName =\n{union};\n\nexport declare const capabilities: readonly CapabilityName[];\n"
            ),
        ),
        (
            "capabilities.mjs",
            format!("{HEADER}export const capabilities = Object.freeze([\n{list}]);\n"),
        ),
        (
            "capabilities.js",
            format!(
                "{HEADER}\"use strict\";\n\nexports.capabilities = Object.freeze([\n{list}]);\n"
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_committed_template_spec_matches_the_rust_types() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../templates/template-spec.d.ts");
        let text = super::template_spec_declarations();
        if std::env::var_os("PLOYZ_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap_or_default(),
            text,
            "rerun with PLOYZ_BLESS=1 and commit {}",
            path.display()
        );
    }
}
