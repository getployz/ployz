// The shapes the Config Store's views read, frozen from @ployz/sdk before the SDK
// dropped the Store. Temporary: PR-19 deletes this file with those views.

import type { BirthNonce, BuildMethod, CertificateHost, CertificateObservation, ClientSealedValue, CommitSha, ConfigFileName, ConfigName, DeployPreview, DeployWarning, DeviceKey, DockerVolumeId, DockerVolumeName, EnvironmentName, EnvironmentNodeType, FileMode, IngressFailure, IngressRepair, InputFormat, JsonValue, LogText, MachineId, MachineName, Namespace, OutOfMemory, PayloadDigest, PlacementPreferences, ProjectName, ProvisionedVolumeMaximumBytes, QualifiedService, Region, RegionWait, RegistrySource, ReplicaRowSpec, Replicas, RequestedServiceSpec, RestoredFrom, RestoredTrash, RowId, RuleId, RuleProof, RuleSource, SealedLogin, SealingPublicKey, ServiceBuildConfig, ServiceCommand, ServiceGitAccess, ServiceName, ServiceOutcome, ServiceRestartPolicy, ServiceRouteLogin, ServiceSettingChange, ServiceStopSignal, ServiceTemplate, Signed, SignedSource, SignerKey, SourceBuilt, StepName, Timestamp, TrustedGrant, TrustedPasskey, VolumeBirth, VolumeKind, VolumeName, VolumeOrigin } from "@ployz/sdk";

export type AddDomain = { environment: EnvironmentRef, service: ServiceName,
/**
 * A custom hostname; none generates one.
 */
hostname: Hostname | null,
/**
 * The generated domain's prefix; none picks a free one from the Service's
 * Private DNS name. Not with `hostname`.
 */
prefix?: DomainPrefix | null,
/**
 * The container port it reaches: omitted keeps a domain's own, `null` follows the
 * container's `PORT`, as does a new domain's when omitted.
 */
port?: number | null,
/**
 * The Ployz login it asks for: omitted keeps a domain's own, `null` removes it. A
 * new domain given none copies the login of the Service's first domain that has one.
 */
login?: ServiceRouteLogin | null,
/**
 * Refuse rather than change the port or login of a domain the Service already has.
 */
only_add?: boolean, };

export type Admit = { "admit": "deploy" } & Deploy | { "admit": "retry" } & Retry | { "admit": "remove" } & AdmitRemoval | { "admit": "shut_down" } & ShutDown | { "admit": "reapply" } & Reapply | { "admit": "latest" } & Latest;

export type AdmitRemoval = { id: DeploymentId, environment: EnvironmentRef, };

export type AgentVia = "local_mcp" | "remote_mcp" | "cli" | "ci" | "dashboard";

export type AppliedQuery = { environment: EnvironmentRef, };

export type AppliedRecorded = { environment: EnvironmentSummary, source: string, };

export type AppliedRoute = { hostname: Hostname,
/**
 * The runtime name of the Service serving it, as its containers carry it.
 */
service: ServiceName, kind: RouteKind, };

export type AppliedSummary = { source: string, commit: string | null, by: Principal | null,
/**
 * Seconds since the Unix epoch.
 */
at: number, };

export type AppliedView = { environment: EnvironmentSummary, applied: AppliedSummary | null, };

export type Apply = "staged" | "immediate";

export type Approval = "not_required" | "required" | { "approved": ApprovalDigest };

export type ApprovalDigest = string;

export type ApproveRule = { environment: EnvironmentRef, rule: Signed,
/**
 * The births the approval minted for Volumes its Services mount first, by the name
 * their specs declare each under. The Store records them, so every push's specs
 * carry them.
 */
births?: { [key in DockerVolumeName]: VolumeBirth }, };

export type AskOrAllow = "ask" | "allow";

export type AskSetting = "ask" | "allow" | "organization";

export type Asks = "destroys" | "every_deploy";

export type AttachConfig = { environment: EnvironmentRef, service: ServiceName, config: ConfigName,
/**
 * The absolute directory in the Service's containers.
 */
dir: string, };

export type AuthorizedRepository = {
/**
 * Its `owner/name`, as GitHub spells it.
 */
repository: RepositoryName, repository_id: RepositoryId,
/**
 * How Cloud reads it: publicly, or through a GitHub installation.
 */
access: ServiceGitAccess, default_branch: BranchName,
/**
 * Other branches Cloud saw exist.
 */
branches: Array<BranchName>, };

export type AutoDeployed = { environment: EnvironmentId, deployment: DeploymentSummary, };

export type Automated = {
/**
 * Deployments admitted: Cloud dispatches each to a runner.
 */
admitted: Array<AutoDeployed>,
/**
 * Environments that would have deployed but can't, and why.
 */
skipped: Array<Skipped>,
/**
 * Branches whose removal is due: Cloud admits it from the Servers under the
 * mark (`Admit { remove }`).
 */
closing: Array<EnvironmentSummary>,
/**
 * Environments deleted: nothing of them runs on the Servers any more.
 */
removed: Array<EnvironmentSummary>,
/**
 * Pull requests whose GitHub check Cloud publishes again.
 */
checks: Array<PullRequestRef>,
/**
 * Deployments cancelled without a runner, oldest first: their Cluster is gone.
 */
cancelled: Array<DeploymentId>, };

export type Batch = {
/**
 * The Environment every command writes. A command naming another is refused.
 */
environment: EnvironmentRef,
/**
 * The commands, applied in order.
 */
commands: Array<BatchCommand>,
/**
 * Refuse with `conflict` unless Working State is at this revision before the
 * first command.
 */
expect?: Revision | null, };

export type BatchCommand = { "command": "create_service" } & CreateService | { "command": "create_volume" } & CreateVolume | { "command": "stage_move" } & StageMove | { "command": "restore_volume" } & RestoreVolume | { "command": "create_config" } & CreateConfig | { "command": "put_config_file" } & PutConfigFile | { "command": "remove_config_file" } & RemoveConfigFile | { "command": "rename_config" } & RenameConfig | { "command": "delete_config" } & DeleteConfig | { "command": "attach_config" } & AttachConfig | { "command": "detach_config" } & DetachConfig | { "command": "add_domain" } & AddDomain | { "command": "edit" } & Edit | { "command": "discard" } & Discard | { "command": "remove_service" } & RemoveService | { "command": "remove_volume" } & RemoveVolume | { "command": "record_applied" } & RecordApplied;

export type Batched = {
/**
 * One result per command.
 */
results: Array<ConfigWritten>, };

export type Behind = { "state": "up_to_date" } | { "state": "commits", count: number, } | { "state": "older", count: number, } | { "state": "changed" };

export type BornVolume = { id: VolumeId, name: string, origin: string, };

export type BranchName = string;

export type BrokenReference = {
/**
 * The variable it reads, such as `URL` in `${{ redis.URL }}`.
 */
reads: string, } & ({ service: ServiceName, variable: string, } | { config: ConfigName, file: ConfigFileName, }) & ({ "missing": "service", from: ServiceName | null, } | { "missing": "variable", from: ServiceName, });

export type BuildLogQuery = { deployment: DeploymentId,
/**
 * Its name when admitted, or its Private DNS name.
 */
service: ServiceName, };

export type BuildLogView = { deployment: DeploymentId, log: string,
/**
 * The Service's name when admitted.
 */
service: ServiceName,
/**
 * The commit it builds; none when it builds from the Deployment's upload.
 */
commit: CommitSha | null, status: BuildStatus,
/**
 * Why it failed.
 */
message: string | null,
/**
 * When it first reported Building since it last waited for a Builder, in
 * Unix seconds.
 */
started_at: number | null,
/**
 * When it reached Built, Reused or Failed, in Unix seconds; cleared when a
 * later Builder starts it again or it waits for one.
 */
finished_at: number | null,
/**
 * The Server that built it, by name; none until one starts it, and when GitHub
 * builds it.
 */
server: string | null,
/**
 * Why GitHub passed it to the next Builder, when it did.
 */
github_skipped: string | null,
/**
 * Set on a Failed build that never reported how it ended: its Deployment ended,
 * or lost its runner, while the Servers built it. Sent as a marker beside
 * `failed` rather than a status of its own, so a reader from before it reads
 * Failed. Private, so no struct literal or assignment outside the Store sets it:
 * the Store's view sets it beside `status`. Decoding a `BuildView`, or changing
 * its `status` after, can still pair it with any status, so every reader asks
 * [`BuildView::is_interrupted`], which reads it only with Failed.
 */
interrupted?: boolean, };

export type BuildOrder = "servers-only" | "github-then-servers" | "servers-then-github" | "github-only";

export type BuildOrderQuery = Record<symbol, never>;

export type BuildOrderView = {
/**
 * None while it is Auto.
 */
build_order: BuildOrder | null, builders: Array<Builder>, };

export type BuildStatus = "pending" | "building" | "built" | "reused" | "failed" | "unrecognized";

export type BuildView = {
/**
 * The Service's name when admitted.
 */
service: ServiceName,
/**
 * The commit it builds; none when it builds from the Deployment's upload.
 */
commit: CommitSha | null, status: BuildStatus,
/**
 * Why it failed.
 */
message: string | null,
/**
 * When it first reported Building since it last waited for a Builder, in
 * Unix seconds.
 */
started_at: number | null,
/**
 * When it reached Built, Reused or Failed, in Unix seconds; cleared when a
 * later Builder starts it again or it waits for one.
 */
finished_at: number | null,
/**
 * The Server that built it, by name; none until one starts it, and when GitHub
 * builds it.
 */
server: string | null,
/**
 * Why GitHub passed it to the next Builder, when it did.
 */
github_skipped: string | null,
/**
 * Set on a Failed build that never reported how it ended: its Deployment ended,
 * or lost its runner, while the Servers built it. Sent as a marker beside
 * `failed` rather than a status of its own, so a reader from before it reads
 * Failed. Private, so no struct literal or assignment outside the Store sets it:
 * the Store's view sets it beside `status`. Decoding a `BuildView`, or changing
 * its `status` after, can still pair it with any status, so every reader asks
 * [`BuildView::is_interrupted`], which reads it only with Failed.
 */
interrupted?: boolean, };

export type Builder = "github" | "servers";

export type Cancel = { deployment: DeploymentId, };

export type CancelRemoval = { project: ProjectName, environment?: EnvironmentName | null, };

export type CanvasQuery = { environment: EnvironmentRef, };

export type CanvasView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * The latest Saved revision, if anything was ever published.
 */
saved: Revision | null, settings: EnvironmentView, services: ServicesView, diff: DiffView, volumes: VolumesView, configs: ConfigsView, namespace: NamespaceView, rule: RuleView, service_defaults: Array<SettingDefault>, };

export type Change = { "op": "set",
/**
 * The Setting.
 */
path: SettingPath, value: JsonValue, } | { "op": "unset",
/**
 * The Setting.
 */
path: SettingPath, } | { "op": "patch",
/**
 * The Service, as `SERVICE`.
 */
path: SettingPath,
/**
 * Its Settings by name.
 */
value: JsonValue, } | { "op": "rename",
/**
 * The variable, as `SERVICE.env.KEY`.
 */
path: SettingPath,
/**
 * Its new name.
 */
to: string,
/**
 * Switch the variables of this Environment that reference it to the new
 * name in the same edit. Without it, a referenced variable refuses with
 * `conflict`, naming them.
 */
update_references?: boolean, };

export type CiVerdict = "pending" | "failed" | "unrecognized";

export type CleanupStatus = "pending" | "unconfirmed" | "unrecognized";

export type ClosePreview = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null,
/**
 * The preview's Environment.
 */
environment: EnvironmentName, };

export type ClusterDomain = { name: Hostname, status: ClusterDomainStatus, };

export type ClusterDomainStatus = { "kind": "setting_up" } | { "kind": "ready" } | { "kind": "no_servers" } | { "kind": "no_public_ip" } | { "kind": "port_80", addresses: Array<string>, } | { "kind": "port_80_taken", addresses: Array<string>, } | { "kind": "ingress_down", servers: Array<string>, } | { "kind": "https_down" };

export type ConfigCommand = { "command": "create_project" } & CreateProject | { "command": "rename_project" } & RenameProject | { "command": "create_environment" } & CreateEnvironment | { "command": "create_service" } & CreateService | { "command": "create_git_service" } & CreateGitService | { "command": "rename_service" } & RenameService | { "command": "remove_service" } & RemoveService | { "command": "create_volume" } & CreateVolume | { "command": "stage_move" } & StageMove | { "command": "restore_volume" } & RestoreVolume | { "command": "restore_backup" } & RestoreBackup | { "command": "record_restore" } & RecordRestore | { "command": "restore_trash" } & RestoreTrash | { "command": "record_trash_restore" } & RecordTrashRestore | { "command": "set_volume_storage" } & SetVolumeStorage | { "command": "set_volume_shared_writes" } & SetVolumeSharedWrites | { "command": "remove_volume" } & RemoveVolume | { "command": "rename_volume" } & RenameVolume | { "command": "create_config" } & CreateConfig | { "command": "put_config_file" } & PutConfigFile | { "command": "remove_config_file" } & RemoveConfigFile | { "command": "rename_config" } & RenameConfig | { "command": "delete_config" } & DeleteConfig | { "command": "attach_config" } & AttachConfig | { "command": "detach_config" } & DetachConfig | { "command": "edit" } & Edit | { "command": "publish" } & Publish | { "command": "stage_history" } & StageHistory | { "command": "discard" } & Discard | { "command": "admit" } & Admit | { "command": "start" } & Start | { "command": "cancel" } & Cancel | { "command": "add_domain" } & AddDomain | { "command": "set_generated_domain" } & SetGeneratedDomain | { "command": "remove_domain" } & RemoveDomain | { "command": "sync" } & SyncChanges | { "command": "record_applied" } & RecordApplied | { "command": "set_build_order" } & SetBuildOrder | { "command": "name_region" } & NameRegion | { "command": "set_default_environment" } & SetDefaultEnvironment | { "command": "set_environment_asks" } & SetEnvironmentAsks | { "command": "remove" } & Remove | { "command": "cancel_removal" } & CancelRemoval | { "command": "delete_now" } & DeleteNow | { "command": "set_pr_plan" } & SetPrPlan | { "command": "approve_rule" } & ApproveRule | { "command": "deploy_preview" } & DeployPullRequestPreview | { "command": "close_preview" } & ClosePreview | { "command": "batch" } & Batch;

export type ConfigDomainEvidence = {
/**
 * The Organization's Cluster Domain, once reserved.
 */
cluster_domain: ClusterDomain | null,
/**
 * The Cluster's certificates as its Runtime Watch reported them; none when the
 * Cluster couldn't be observed.
 */
certificates: Array<CertificateObservation> | null,
/**
 * Certificates the Runtime Watch listed but couldn't read: unobserved, never absent.
 */
incomplete_certificates?: Array<CertificateHost>,
/**
 * How many Servers accept ingress, as the Runtime Watch reported them; none when the
 * Cluster or one of its Machines couldn't be read. Read only without a Cluster Domain,
 * whose status already says it.
 */
ingress_servers?: number,
/**
 * Public addresses of the Servers that accept ingress.
 */
ingress_addresses: Array<string>,
/**
 * What DNS answered just now, for the hostnames a check looked up.
 */
lookups: Array<DnsLookup>,
/**
 * Hostnames the Servers publish now, as the Runtime Watch last reported them.
 * Generated prefixes avoid those of other Namespaces, and a Deploy refuses one.
 */
published?: Array<PublishedHostname>,
/**
 * Set while the Cluster is served through a Cloudflare Tunnel: a custom hostname
 * then reaches the Servers through the tunnel, not their public addresses.
 */
tunnel?: TunnelEvidence, };

export type ConfigFileSummary = {
/**
 * Its path inside the Config.
 */
name: ConfigFileName,
/**
 * How many bytes its text is, as written, references unresolved.
 */
bytes: number, mode: FileMode, uid: number, gid: number,
/**
 * The Services its text references, by name.
 */
references: Array<string>, };

export type ConfigId = string;

export type ConfigItemQuery = { environment: EnvironmentRef,
/**
 * Its name, or `@UUID` for one exact identity.
 */
config: ConfigRef, };

export type ConfigItemView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * The lineage its Environment copies share.
 */
lineage: ConfigId,
/**
 * Each file's text as written, references by Service name.
 */
contents: { [key in ConfigFileName]: string },
/**
 * The Services mounting it in Working State.
 */
mounts: Array<ConfigMountAt>,
/**
 * Whether a Deploy applied it.
 */
deployed: boolean,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * Each Service whose mount of it the next Deploy changes, as `diff` shows it.
 */
mount_changes?: Array<ConfigMountChange>, id: ConfigId,
/**
 * Its name, which mount paths address it by.
 */
name: ConfigName,
/**
 * Sorted by path.
 */
files: Array<ConfigFileSummary>, };

export type ConfigListing = {
/**
 * The Services mounting it in Working State.
 */
mounts: Array<ConfigMountAt>,
/**
 * Whether a Deploy applied it.
 */
deployed: boolean,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * Each Service whose mount of it the next Deploy changes, as `diff` shows it.
 */
mount_changes?: Array<ConfigMountChange>, id: ConfigId,
/**
 * Its name, which mount paths address it by.
 */
name: ConfigName,
/**
 * Sorted by path.
 */
files: Array<ConfigFileSummary>, };

export type ConfigMountAt = { service: ServiceName,
/**
 * The absolute directory in its containers where the Config's files appear.
 */
dir: string, };

export type ConfigMountChange = { service: ServiceName,
/**
 * Where the last Deploy mounted it; none when it was not mounted.
 */
before: string | null,
/**
 * Where the next Deploy mounts it; none when it unmounts it.
 */
after: string | null, };

export type ConfigPermission = "org:read" | "org:settings" | "org:billing" | "org:delete" | "members:read" | "members:manage" | "tokens:create" | "tokens:manage" | "agents:manage" | "github:connect" | "approvals:answer" | "audit:read" | "project:read" | "project:create" | "project:edit" | "project:delete" | "environment:create" | "environment:delete" | "environments:approvals" | "trash:delete" | "changes:stage" | "changes:deploy" | "changes:destroy" | "changes:merge" | "services:control" | "variables:read" | "logs:read" | "metrics:read" | "volumes:read" | "volumes:delete-copy" | "servers:read" | "servers:add" | "servers:operate" | "servers:remove" | "servers:shell";

export type ConfigQuery = { "query": "canvas" } & CanvasQuery | { "query": "environment" } & EnvironmentQuery | { "query": "diff" } & DiffQuery | { "query": "history" } & HistoryQuery | { "query": "history_preview" } & HistoryPreviewQuery | { "query": "sealed_names" } & SealedNamesQuery | { "query": "sealing_targets" } & SealingTargetsQuery | { "query": "plan" } & PlanQuery | { "query": "rule" } & RuleQuery | { "query": "deployments" } & DeploymentsQuery | { "query": "deployment" } & DeploymentQuery | { "query": "numbered_deployment" } & NumberedDeploymentQuery | { "query": "uploads" } & UploadsQuery | { "query": "build_log" } & BuildLogQuery | { "query": "services" } & ServicesQuery | { "query": "service" } & ServiceQuery | { "query": "namespace" } & NamespaceQuery | { "query": "namespaces" } & NamespacesQuery | { "query": "domains" } & DomainsQuery | { "query": "domain" } & DomainQuery | { "query": "volumes" } & VolumesQuery | { "query": "volume" } & VolumeQuery | { "query": "removals" } & RemovalsQuery | { "query": "configs" } & ConfigsQuery | { "query": "config" } & ConfigItemQuery | { "query": "build_order" } & BuildOrderQuery | { "query": "regions" } & RegionsQuery | { "query": "new_region" } & NewRegionQuery | { "query": "sync" } & SyncQuery | { "query": "environments" } & EnvironmentsQuery | { "query": "projects" } & ProjectsQuery | { "query": "consented" } & ConsentedQuery | { "query": "due" } & DueQuery | { "query": "removed" } & RemovedQuery | { "query": "trash" } & TrashQuery | { "query": "pr_plans" } & PrPlansQuery | { "query": "pull_request" } & PullRequestQuery | { "query": "previews" } & PreviewsQuery | { "query": "open_previews" } & OpenPreviewsQuery | { "query": "preview_rule" } & PreviewRuleQuery | { "query": "versions" } & VersionsQuery | { "query": "parent" } & ParentQuery | { "query": "running" } & RunningQuery | { "query": "sources" } & SourcesQuery | { "query": "template_plan" } & TemplatePlanQuery | { "query": "project_plan" } & ProjectPlanQuery | { "query": "applied" } & AppliedQuery;

export type ConfigRef = string;

export type ConfigStaged = { config: ConfigSummary,
/**
 * The Environment, at its revision after the change.
 */
environment: EnvironmentSummary,
/**
 * What waits for a Deploy: the Config as `configs.NAME`, and each mount it
 * gained or lost as `SERVICE.configs.NAME`.
 */
staged: Array<SettingPath>, };

export type ConfigSummary = { id: ConfigId,
/**
 * Its name, which mount paths address it by.
 */
name: ConfigName,
/**
 * Sorted by path.
 */
files: Array<ConfigFileSummary>, };

export type ConfigTrusted = {
/**
 * Repositories the calling Organization may read, with the branches Cloud saw.
 */
repositories: Array<AuthorizedRepository>,
/**
 * What Cloud observed of the Organization's public domains and traffic.
 */
domains: ConfigDomainEvidence,
/**
 * Which Servers hold the Docker Volumes a Deploy would delete, when it deletes any.
 */
volumes?: VolumeObservation,
/**
 * The regions the Organization's Servers are in, as the caller saw their region
 * labels: an Environment's default region is refused unless it is one of them.
 * None when no one looked, which refuses none.
 */
regions?: Array<Region>,
/**
 * How many Servers the Organization has, as Cloud counts them: a Deployment is
 * admitted only when one could run it. None when the caller can't count them,
 * such as the hidden local Store, which runs its Deployments itself.
 */
servers?: number,
/**
 * The Servers that didn't answer Cloud just before a removal's admission: a
 * removal that failed goes again once one of them answers. None when Cloud
 * couldn't look, which says nothing of who answered.
 */
unanswered?: Array<MachineId>,
/**
 * The Services the Servers run, as Cloud observed them just before a full
 * Deploy's admission: what its prune removes, by name. None when Cloud didn't
 * look, so nothing names what a prune removes.
 */
running?: RunningObservation,
/**
 * The GitHub accounts of the Organization's members, as Cloud linked them: a pull
 * request deploys without approval only when one of them wrote it. None when Cloud
 * didn't look, which trusts no one.
 */
members?: Array<GithubUserId>,
/**
 * The permissions the caller holds, as Cloud grants them by role: a command
 * refuses unless the one it names is among them. None when no one checked, which
 * is only the hidden local Store, whose caller owns everything in it, and Cloud's
 * own automation. A named caller with none sent holds none ([`Self::held_by`]).
 */
permissions?: Array<ConfigPermission>,
/**
 * The one Environment the caller's token may write, by ID: a write to any other,
 * in this Project or another, is refused. None when its grant names none, so it may
 * write any it has permission to.
 */
environment?: EnvironmentId,
/**
 * The user Cloud authenticated, by their immutable id, a token by its owner's: what
 * makes a Deployment someone's own. A name may repeat; this never does. None for
 * Cloud's own automation and the hidden local Store.
 */
user?: string,
/**
 * The agent `user` wrote through, as Cloud identified it: who the changes this write
 * stages are staged by. None for a person writing themselves.
 */
agent?: StagingAgent,
/**
 * Whether a human must approve a publication that destroys something, and what they
 * approved.
 */
approval?: Approval,
/**
 * Which Deploys `approval` gates. Publish asks only when it destroys something.
 */
asks?: Asks,
/**
 * Whether the write came over HTTPS from the CLI, which seals its own secrets:
 * a plain-text secret from one that doesn't is refused with the update to run.
 */
from_cli?: boolean,
/**
 * Whether the Servers that run what this Store admits create a Container only under
 * a signature, as each does for a runner that isn't root on it: Cloud's. False for
 * the hidden local Store, whose CLI runs its Deployments as root on each Server.
 */
runs_signed?: boolean,
/**
 * The Servers a preview may open on, as Cloud read them: each takes Services and
 * serves previews. A preview whose Server isn't listed closes, and its pull request
 * opens one on a listed Server. None when Cloud didn't look, which opens no preview
 * and closes none for its Server.
 */
preview_homes?: Array<MachineId>,
/**
 * The Cluster's Sealing public key, as Cloud read it: what the Store seals a
 * generated secret to. None when the Cluster has no Server yet, which refuses a
 * generated secret unless `awaits_server`.
 */
sealing?: SealingRecipient,
/**
 * Cloud read that the Organization has no Server yet, so no Sealing key: a generated
 * secret waits as Pending, made in a person's browser or CLI at Deploy.
 */
awaits_server?: boolean,
/**
 * The keys a Server of the Cluster trusts, as Cloud read them from it: a preview
 * rule's signature checks against them before the Store keeps it. None when Cloud
 * didn't read them, which keeps no preview rule.
 */
signers?: Signers,
/**
 * How many seconds after a person's removal Trash keeps its target once it is off
 * the Servers, so it can be restored. None, as for Cloud's own automation and the
 * hidden local Store, deletes it as soon as nothing of it runs.
 */
trash?: number, };

export type ConfigView = { "view": "canvas" } & CanvasView | { "view": "environment" } & EnvironmentView | { "view": "diff" } & DiffView | { "view": "history" } & HistoryView | { "view": "history_preview" } & HistoryPreview | { "view": "sealed_names" } & SealedNamesView | { "view": "sealing_targets" } & SealingTargetsView | { "view": "plan" } & PlanView | { "view": "rule" } & RuleView | { "view": "deployments" } & DeploymentsView | { "view": "deployment" } & DeploymentView | { "view": "numbered_deployment" } & DeploymentView | { "view": "uploads" } & UploadsView | { "view": "build_log" } & BuildLogView | { "view": "services" } & ServicesView | { "view": "service" } & ServiceView | { "view": "namespace" } & NamespaceView | { "view": "namespaces" } & NamespacesView | { "view": "domains" } & DomainsView | { "view": "domain" } & DomainView | { "view": "volumes" } & VolumesView | { "view": "volume" } & VolumeView | { "view": "removals" } & RemovalsView | { "view": "configs" } & ConfigsView | { "view": "config" } & ConfigItemView | { "view": "build_order" } & BuildOrderView | { "view": "regions" } & RegionsView | { "view": "new_region" } & NewRegionView | { "view": "sync" } & SyncView | { "view": "environments" } & EnvironmentsView | { "view": "projects" } & ProjectsView | { "view": "consented" } & ConsentedView | { "view": "due" } & Array<Due> | { "view": "removed" } & RemovedView | { "view": "trash" } & TrashView | { "view": "pr_plans" } & PrPlansView | { "view": "pull_request" } & PullRequestView | { "view": "previews" } & PreviewsView | { "view": "open_previews" } & OpenPreviewsView | { "view": "preview_rule" } & PreviewRuleView | { "view": "versions" } & VersionsView | { "view": "parent" } & ParentView | { "view": "running" } & RunningView | { "view": "sources" } & SourcesView | { "view": "template_plan" } & TemplatePlanView | { "view": "project_plan" } & ProjectPlanView | { "view": "applied" } & AppliedView;

export type ConfigWritten = { "written": "project" } & ProjectCreated | { "written": "project_renamed" } & ProjectSummary | { "written": "environment" } & EnvironmentCreated | { "written": "service" } & ServiceStaged | { "written": "service_renamed" } & ServiceStaged | { "written": "service_removed" } & ServiceStaged | { "written": "volume" } & VolumeStaged | { "written": "restored" } & RestoreStaged | { "written": "volume_removed" } & VolumeStaged | { "written": "volume_renamed" } & VolumeStaged | { "written": "config" } & ConfigStaged | { "written": "config_removed" } & ConfigStaged | { "written": "config_renamed" } & ConfigStaged | { "written": "edited" } & Edited | { "written": "published" } & Published | { "written": "discarded" } & Discarded | { "written": "history_staged" } & HistoryStaged | { "written": "deployment" } & DeploymentSummary | { "written": "domain_added" } & DomainAdded | { "written": "applied" } & AppliedRecorded | { "written": "domain" } & DomainStaged | { "written": "automated" } & Automated | { "written": "rule" } & RuleView | { "written": "build_order" } & BuildOrderView | { "written": "region_named" } & NamedRegion | { "written": "synced" } & Synced | { "written": "default_environment" } & EnvironmentsView | { "written": "environment_asks" } & EnvironmentAsksView | { "written": "removal" } & Removal | { "written": "removal_cancelled" } & RemovalCancelled | { "written": "pr_plans" } & PrPlansView | { "written": "batch" } & Batched;

export type ConfigsQuery = { environment: EnvironmentRef, };

export type ConfigsView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * Its Configs, by name.
 */
configs: Array<ConfigListing>, };

export type ConsentedQuery = Record<symbol, never>;

export type ConsentedView = { volumes: Array<DockerVolumeName>, };

export type CreateConfig = {
/**
 * The new Config's ID, also its lineage.
 */
id: ConfigId, environment: EnvironmentRef,
/**
 * Its name, unique among the Environment's Configs.
 */
name: ConfigName,
/**
 * Where Services mount it.
 */
mounts: Array<ConfigMountAt>, };

export type CreateEnvironment = {
/**
 * Minted by the caller: sending the same command again with it returns the first
 * result.
 */
id: EnvironmentId,
/**
 * The Project to create it in; omitted means the Organization's only Project.
 */
project: ProjectName | null,
/**
 * Its name, unique in the Project.
 */
name: EnvironmentName,
/**
 * The region its Services run in until it says otherwise, as the Servers' `region`
 * label names it. Omitted means default.
 */
region?: string,
/**
 * Copy this Environment of the Project: its Services, Volumes, Configs, settings
 * and plain variables arrive as staged changes to review and deploy, and each
 * sealed variable arrives Not set. The new one keeps its name only as a label,
 * and runs its own Services with empty data. Omitted makes it Empty.
 */
from?: EnvironmentName, };

export type CreateGitService = {
/**
 * The new Service's ID, also its lineage.
 */
id: ServiceLineageId,
/**
 * The Environment to create it in.
 */
environment: EnvironmentRef,
/**
 * Its name, unique in the Environment.
 */
name: ServiceName,
/**
 * The GitHub repository, as `owner/name`.
 */
repository: RepositoryName,
/**
 * The branch to build; the repository's default branch when omitted.
 */
branch: BranchName | null, };

export type CreateProject = {
/**
 * Minted by the caller: sending the same command again with it returns the first
 * result.
 */
id: ProjectId,
/**
 * Its name, unique in the Organization.
 */
name: ProjectName,
/**
 * The ID of its Default Environment, created with it.
 */
default_environment: EnvironmentId,
/**
 * The region its Default Environment's Services run in until it says otherwise: what
 * [`CreateEnvironment::region`] says. Omitted means default.
 */
region?: string, };

export type CreateService = {
/**
 * The new Service's ID, also its lineage.
 */
id: ServiceLineageId, environment: EnvironmentRef,
/**
 * Its name, unique in the Environment.
 */
name: ServiceName,
/**
 * The container image it runs; none creates an empty Service.
 */
image?: string | null,
/**
 * The Service Template it is created from, if any.
 */
template?: ServiceTemplate, };

export type CreateVolume = {
/**
 * The new Volume's ID, also its lineage.
 */
id: VolumeId, environment: EnvironmentRef,
/**
 * Its name, unique among the Environment's Volumes.
 */
name: VolumeName,
/**
 * Managed storage by default; Docker storage is an explicit opt-out.
 */
storage: VolumeKind,
/**
 * Where Services mount it.
 */
mounts: Array<Mount>,
/**
 * Let more than one container write it; off refuses a second writer. Paused:
 * on is refused.
 */
shared_writes?: boolean,
/**
 * Fix its storage now, as a Deploy would. A restored Volume keeps the storage of the copy it lands on.
 */
storage_locked?: boolean,
/**
 * The restore point of another Volume in the Environment that its data comes
 * from. A review then says which of the source's changes it loses.
 */
restored_from?: RestoredFrom, };

export type DataEffect = "deleted" | "kept";

export type DeleteConfig = { environment: EnvironmentRef, config: ConfigName, };

export type DeleteNow = { project: ProjectName, environment?: EnvironmentName | null, };

export type Deploy = { id: DeploymentId, environment: EnvironmentRef,
/**
 * Deploy only these Services; none deploys every Service.
 */
services?: Array<ServiceName>,
/**
 * Refuse with `conflict` unless this is still the latest `diff` version, or the
 * version a refusal to delete data handed back.
 */
version?: string | null,
/**
 * A new upload for the target Services without a source of their own; without
 * one, each builds from the upload it last built from.
 */
upload?: UploadedSource | null,
/**
 * Deployed Volumes whose data this Deploy may delete, by name. A Deploy that
 * deletes data, or publishes a removal that will, refuses with
 * `confirmation_required` unless it names each one and passes the `version`
 * that refusal handed back.
 */
accept_volume_loss?: Array<VolumeName>,
/**
 * What this Deploy ships, in the admitter's words; shown on the Deployment.
 */
message?: string | null,
/**
 * What an older client sends to prune. A Deploy of every Service prunes
 * without it, so it changes nothing; refused with named Services or with
 * `no_prune`.
 */
prune?: boolean,
/**
 * Keep every Service running in the Namespace that this Store never held:
 * another Store's, or one deployed directly. Without it, a Deploy of every
 * Service removes them; one of named Services never does.
 */
no_prune?: boolean,
/**
 * A signed version of each Service a client signed for this Deploy, with the image
 * it pinned the Service's tag to. The Store keeps each for later runs and drains, and
 * this Deployment runs those pins.
 */
versions?: Array<PostedVersion>,
/**
 * The Copy step a person signed for each Volume this Deploy restores into a new one.
 * The Store records the birth each mints, so every spec that mounts the new Volume
 * carries it, even when this Deploy posts no version.
 */
copies?: Array<Signed>,
/**
 * Services whose running Containers it replaces even when their spec is unchanged,
 * so each Server admits them again under the versions this Deploy posts. A key
 * rotation names the Services it carries, so no Container stays kept under the key
 * it retires, and a Service they only reference stays as it runs.
 */
recreate?: Array<ServiceName>,
/**
 * The automatic deploy rule signed with this Deploy for what it saves, kept in the
 * Deploy's own transaction.
 */
rule?: SavedRule,
/**
 * The commit a person picked for each Git Service they named, which builds that
 * commit instead of its branch's head. Auto-deploy stays as it is.
 */
at?: { [key in ServiceName]: CommitSha },
/**
 * The person's signed pick of each commit of `at` that the plan says a tap signs.
 */
selected?: Array<Signed>, };

export type DeployPullRequestPreview = { repository_id: RepositoryId, number: PullRequestNumber,
/**
 * The head the person saw: refused once the pull request moved on.
 */
head: CommitSha,
/**
 * A person's approval of `head` for the preview Namespace its row named. Kept with
 * the preview's build, so its check-in relays it and every Server checks it.
 */
approval?: Signed, refuse_failed?: boolean, };

export type DeploymentId = string;

export type DeploymentQuery = { id: DeploymentId, };

export type DeploymentStatus = "waiting_for_ci" | "queued" | "superseded" | "running" | "applied" | "failed" | "unknown" | "cancelling" | "cancelled" | "unrecognized";

export type DeploymentStep = { name: StepName, service?: ServiceName,
/**
 * Unix milliseconds.
 */
started_at: number,
/**
 * Unix milliseconds; none while it runs, or when the Deploy stopped in it.
 */
ended_at?: number, };

export type DeploymentSummary = { id: DeploymentId, environment_id: EnvironmentId,
/**
 * Counts from 1 within its Environment, in the order Deployments queued. None
 * while it waits for CI, and ever after when it never queued.
 */
number: number | null, status: DeploymentStatus,
/**
 * The Saved revision it ships.
 */
saved: Revision,
/**
 * The Services it targets; empty targets every Service.
 */
services: Array<ServiceName>,
/**
 * Every Service it ships or takes down, as frozen at admission: the ones it
 * targets, the ones they reference and the ones it removes. Empty while it
 * waits for CI.
 */
ships: Array<ServiceName>,
/**
 * The runner that claimed it.
 */
runner: RunnerId | null,
/**
 * What its Services without a source of their own build from.
 */
upload: UploadedSource | null,
/**
 * Whether `upload` is chosen again as it starts: it sent none, so its Services
 * build from the upload each last ran then, which a Deployment ahead of it may
 * still change.
 */
chooses_upload_at_start?: boolean,
/**
 * Whether it runs but its runner hasn't recorded a Deploy Preview yet: it still
 * unpacks its upload, builds, and plans.
 */
preparing?: boolean,
/**
 * Whether it applied without deploying or removing a Service: the planner
 * left all it had to do waiting, so its Servers run what they ran before it.
 */
all_waiting?: boolean,
/**
 * Whether it removes the Environment from the Servers: it ships the empty
 * Environment ([`NOTHING`]) and deletes the data it accepted.
 */
remove: boolean,
/**
 * Whether it also removes every Service running in its Namespace that this
 * Store never held: another Store's, or one deployed directly. Without it, a
 * full Deploy removes only the Services this Store dropped.
 */
prune?: boolean,
/**
 * Who admitted it, as Cloud authenticated them; none when the Store's own
 * automation did, or the hidden local Store.
 */
admitted_by: Principal | null,
/**
 * When it was admitted, in Unix seconds.
 */
admitted_at: number,
/**
 * Who staged the changes it shipped, when people or agents did.
 */
staged_by?: Array<StagedBy>,
/**
 * When its runner claimed it, in Unix seconds.
 */
started_at: number | null,
/**
 * When the Deploy confirmed its traffic switch, in Unix seconds.
 */
live_at?: number,
/**
 * Cleanup can keep running after this Deployment releases its Environment.
 */
cleanup?: CleanupStatus,
/**
 * When it left flight, in Unix seconds; none while it waits for CI, is queued, or
 * is claimed and its runner lease holds. Its runner recording an outcome, or a
 * cancel, sets it then. A newer admission superseding it sets it then too, though
 * [`DeploymentStatus::ended`] doesn't count a superseded one as ended. One whose
 * runner was lost reads Unknown, ended at the earlier of its runner lease and when
 * that was found: a newer claim took it over, its runner claimed it again or gave
 * up after preparing, or its runner lease lapsed. Its runner may still act until
 * that lease. An Interrupted outcome its runner records after moves it to then.
 */
ended_at: number | null,
/**
 * What whoever admitted it said it ships.
 */
message: string | null,
/**
 * The push that admitted it; none for a manual Deploy, a retry or a removal.
 */
push: GitPush | null,
/**
 * What its commit's CI says, exactly while it waits for CI.
 */
ci: CiVerdict | null,
/**
 * Whether it waits for CI, or was cancelled while it did: it never froze what
 * it ships, so it can't be redeployed.
 */
held: boolean,
/**
 * Whether it may still run: queued, or claimed by a runner still there.
 */
in_flight: boolean,
/**
 * What its runner recorded at its end; none while it hasn't ended.
 */
outcome: Outcome | null,
/**
 * What its runner was warned of when it claimed it, and the Ingress Proxies its
 * Deploy left down or couldn't check.
 */
warnings?: Array<DeploymentWarning>,
/**
 * Each Server's Ingress Proxy it created or started.
 */
ingress?: Array<IngressRepair>, };

export type DeploymentView = { environment: EnvironmentSummary,
/**
 * The runtime Namespace it deploys into.
 */
namespace: Namespace,
/**
 * Every node it targets.
 */
nodes: Array<NodeOutcome>,
/**
 * The Deploy Preview its runner prepared, with environment values removed.
 */
preview: DeployPreview | null,
/**
 * Its Git Services' builds, once their commits are pinned.
 */
builds: Array<BuildView>,
/**
 * Each Service's runtime name (its Private DNS name) by its name when admitted,
 * for finding its containers.
 */
runtime_names: { [key in ServiceName]: ServiceName },
/**
 * The numbers of the Deployments after it that may have changed the Servers,
 * oldest first: what redeploying it rolls back. Empty when it rolls nothing back.
 */
rolls_back: Array<number>,
/**
 * Rows for runtime Services its preview removes as obsolete and no node targets,
 * by runtime name: Services this Store doesn't hold, which a full reconciliation
 * removes.
 */
untargeted?: { [key in ServiceName]: Array<ServerRow> },
/**
 * When each step of its Deploy ran, in the order they started.
 */
steps: Array<DeploymentStep>,
/**
 * The trace its Deploy's calls on the Servers joined, by [`DeploymentId::trace_id`].
 */
trace_id?: string, id: DeploymentId, environment_id: EnvironmentId,
/**
 * Counts from 1 within its Environment, in the order Deployments queued. None
 * while it waits for CI, and ever after when it never queued.
 */
number: number | null, status: DeploymentStatus,
/**
 * The Saved revision it ships.
 */
saved: Revision,
/**
 * The Services it targets; empty targets every Service.
 */
services: Array<ServiceName>,
/**
 * Every Service it ships or takes down, as frozen at admission: the ones it
 * targets, the ones they reference and the ones it removes. Empty while it
 * waits for CI.
 */
ships: Array<ServiceName>,
/**
 * The runner that claimed it.
 */
runner: RunnerId | null,
/**
 * What its Services without a source of their own build from.
 */
upload: UploadedSource | null,
/**
 * Whether `upload` is chosen again as it starts: it sent none, so its Services
 * build from the upload each last ran then, which a Deployment ahead of it may
 * still change.
 */
chooses_upload_at_start?: boolean,
/**
 * Whether it runs but its runner hasn't recorded a Deploy Preview yet: it still
 * unpacks its upload, builds, and plans.
 */
preparing?: boolean,
/**
 * Whether it applied without deploying or removing a Service: the planner
 * left all it had to do waiting, so its Servers run what they ran before it.
 */
all_waiting?: boolean,
/**
 * Whether it removes the Environment from the Servers: it ships the empty
 * Environment ([`NOTHING`]) and deletes the data it accepted.
 */
remove: boolean,
/**
 * Whether it also removes every Service running in its Namespace that this
 * Store never held: another Store's, or one deployed directly. Without it, a
 * full Deploy removes only the Services this Store dropped.
 */
prune?: boolean,
/**
 * Who admitted it, as Cloud authenticated them; none when the Store's own
 * automation did, or the hidden local Store.
 */
admitted_by: Principal | null,
/**
 * When it was admitted, in Unix seconds.
 */
admitted_at: number,
/**
 * Who staged the changes it shipped, when people or agents did.
 */
staged_by?: Array<StagedBy>,
/**
 * When its runner claimed it, in Unix seconds.
 */
started_at: number | null,
/**
 * When the Deploy confirmed its traffic switch, in Unix seconds.
 */
live_at?: number,
/**
 * Cleanup can keep running after this Deployment releases its Environment.
 */
cleanup?: CleanupStatus,
/**
 * When it left flight, in Unix seconds; none while it waits for CI, is queued, or
 * is claimed and its runner lease holds. Its runner recording an outcome, or a
 * cancel, sets it then. A newer admission superseding it sets it then too, though
 * [`DeploymentStatus::ended`] doesn't count a superseded one as ended. One whose
 * runner was lost reads Unknown, ended at the earlier of its runner lease and when
 * that was found: a newer claim took it over, its runner claimed it again or gave
 * up after preparing, or its runner lease lapsed. Its runner may still act until
 * that lease. An Interrupted outcome its runner records after moves it to then.
 */
ended_at: number | null,
/**
 * What whoever admitted it said it ships.
 */
message: string | null,
/**
 * The push that admitted it; none for a manual Deploy, a retry or a removal.
 */
push: GitPush | null,
/**
 * What its commit's CI says, exactly while it waits for CI.
 */
ci: CiVerdict | null,
/**
 * Whether it waits for CI, or was cancelled while it did: it never froze what
 * it ships, so it can't be redeployed.
 */
held: boolean,
/**
 * Whether it may still run: queued, or claimed by a runner still there.
 */
in_flight: boolean,
/**
 * What its runner recorded at its end; none while it hasn't ended.
 */
outcome: Outcome | null,
/**
 * What its runner was warned of when it claimed it, and the Ingress Proxies its
 * Deploy left down or couldn't check.
 */
warnings?: Array<DeploymentWarning>,
/**
 * Each Server's Ingress Proxy it created or started.
 */
ingress?: Array<IngressRepair>, };

export type DeploymentWarning = { config: ConfigName, file: ConfigFileName,
/**
 * The variable as the file references it, such as `api.TOKEN`.
 */
variable: string, } | { service: ServiceName,
/**
 * The variable's key, such as `TOKEN`.
 */
variable: string,
/**
 * Clients before broken references read it as Not set.
 */
broken?: boolean,
/**
 * The other variable without a value it reads, such as `db.TOKEN`: a name,
 * never a value. Clients before 0.3.13 read it as Not set.
 */
reads?: string,
/**
 * What `reads` names holds a value sealed for another Environment: a node
 * a Branch shares with its parent, whose secrets it never gets.
 */
sealed_elsewhere?: boolean, } | { config: ConfigName, file: ConfigFileName,
/**
 * The variable as the file references it, such as `api.TOKEN`.
 */
secret: string, broken?: boolean, } | { server: string, ingress: IngressFailure, } | { cause: string, } | { warning: DeployWarning, };

export type DeploymentsQuery = { environment: EnvironmentRef,
/**
 * At most this many, 1-100 [default: 20].
 */
limit: number | null,
/**
 * The `next_cursor` of the previous page.
 */
cursor: string | null,
/**
 * Only Deployments that ship this Service.
 */
service?: ServiceName, };

export type DeploymentsView = { environment: EnvironmentSummary, deployments: Array<DeploymentSummary>,
/**
 * Pass as `cursor` for the next page; none on the last.
 */
next_cursor: string | null,
/**
 * The Environment's newest numbered Deployment, whatever page it falls on:
 * holds waiting for CI take no number, so a burst of them never hides it.
 * None before the first Deploy.
 */
latest: DeploymentSummary | null,
/**
 * Its Deployments in flight (queued, running, cancelling), newest number
 * first, whatever page they fall on: holds made since push them down the
 * list, however few rows a page holds.
 */
in_flight: Array<DeploymentSummary>, };

export type DestructiveEffect = { kind: DestructiveKind,
/**
 * What a human calls the thing destroyed: the Service, the Volume, or the
 * domain's hostname.
 */
name?: string,
/**
 * The node's ID: a Service's, or a Volume's resource ID.
 */
node: string,
/**
 * The row it changes, as `diff` shows it.
 */
path: string,
/**
 * A detach that moves the Service onto a Volume restored from the detached
 * one: the writes it leaves behind.
 */
lost_after?: LostAfter, };

export type DestructiveKind = "removes_service" | "deletes_volume" | "detaches_volume" | "removes_domain" | "removes_server" | "removes_member" | "changes_role" | "revokes_invite" | "stops_service" | "restarts_service" | "removes_organization" | "restores_volume";

export type DetachConfig = { environment: EnvironmentRef, service: ServiceName, config: ConfigName, };

export type DiffQuery = { environment: EnvironmentRef, };

export type DiffView = { environment: EnvironmentSummary,
/**
 * Pass back to `deploy` or `discard` to act on exactly this review.
 */
version: string,
/**
 * The latest Saved revision, if anything was ever published.
 */
saved: Revision | null,
/**
 * Whether Saved State already holds this Working State.
 */
holds_staged: boolean, changes: Array<NodeChange>,
/**
 * The Environment's default region, when the next Deploy changes where its
 * Services run. No node holds it, so no row of `changes` names it.
 */
region?: RegionChange,
/**
 * How many changes there are, counting each node, each Setting and the region.
 */
total_count: number,
/**
 * Working State compared with the latest Saved revision, without Introduction fallback.
 */
draft_changes?: Array<NodeChange>,
/**
 * How many changes an explicit Save records, independent of the deployment
 * comparison: each node and Setting of `draft_changes`, and the change `region`
 * names until Saved State holds it.
 */
draft_count?: number,
/**
 * The default region of the latest Saved revision and of Working State, when they
 * differ: a bare replica count of `draft_changes` runs in them.
 */
draft_region?: RegionChange,
/**
 * Whether every Deploy of the latest Saved revision ran nothing, so none of what it
 * saved reached a Server. Its draft reversals are changes that never ran.
 */
saved_ran_nothing?: boolean,
/**
 * What deploying Working State destroys of Applied State and of what the Deployment
 * in flight puts in place, sorted; empty when nothing.
 */
effects?: Array<DestructiveEffect>,
/**
 * Each reference in Working State to a Service or variable that isn't there.
 */
broken?: Array<BrokenReference>,
/**
 * Who staged each change people wrote: first the rows the review lists, then rows
 * staged before that it no longer lists.
 */
staged_by?: Array<Staged>, };

export type Discard = { environment: EnvironmentRef,
/**
 * The comparison to return to. Head preserves the deployment baseline; Saved
 * abandons a draft reversal; Review returns everything to Saved, or to Head
 * before the first Save.
 * `None` returns everything to Head, and a path to its row's baseline: Saved
 * when only a draft reversal lists it, else Head.
 */
target?: DiscardTarget,
/**
 * `SERVICE`, `volumes.VOLUME`, `configs.CONFIG`, `SERVICE.SETTING`,
 * `SERVICE.env.KEY`, `SERVICE.mounts.VOLUME` or `SERVICE.configs.CONFIG`; none
 * discards everything.
 */
path: SettingPath | null,
/**
 * Several paths, as `path` names one, discarded together in order; a path inside a
 * node another one names goes with that node.
 */
paths?: Array<SettingPath>,
/**
 * Refuse with `conflict` unless this is still the latest `diff` version.
 */
version: string | null, };

export type DiscardTarget = "head" | "saved" | "review";

export type Discarded = { environment: EnvironmentSummary,
/**
 * The latest Saved revision, unchanged by Discard.
 */
saved: Revision | null,
/**
 * Whether every Deploy of that revision ran nothing, as [`DiffView::saved_ran_nothing`].
 */
saved_ran_nothing?: boolean,
/**
 * False when nothing it names was staged.
 */
changed: boolean,
/**
 * The draft reversals left after it, each with the discard that brings it back.
 */
reversed?: Array<Reversal>,
/**
 * Each staged change it dropped, by path: a Service, Volume or Config it no
 * longer makes or removes, or a changed Setting.
 */
dropped?: Array<string>, };

export type DnsLookup = { hostname: Hostname, cname: string | null, addresses: Array<string>, };

export type DnsRecord = { type: DnsRecordKind,
/**
 * Relative to the registrable domain; `@` is its apex.
 */
name: string, value: string, };

export type DnsRecordKind = "CNAME" | "A" | "AAAA";

export type Domain = { service: ServiceName,
/**
 * The container port it reaches; none follows the container's `PORT`.
 */
port: number | null,
/**
 * The Ployz login visitors pass first; none serves it open.
 */
login?: ServiceRouteLogin, } & ({ "kind": "generated", prefix: string, hostname: string | null, } | { "kind": "custom", hostname: Hostname, });

export type DomainAction = { "type": "deploy" } | { "type": "add_server" } | { "type": "dns", records: Array<DnsRecord>, };

export type DomainAdded = {
/**
 * Whether the Service lacked it; false when it already had it.
 */
added: boolean,
/**
 * A prefix free for another generated domain, when one was asked for without
 * a prefix and the Service already had one.
 */
free_prefix: DomainPrefix | null,
/**
 * For a domain this added, the Service's domain whose Ployz login it copies when
 * given none.
 */
gated_by?: string, environment: EnvironmentSummary, domain: Domain,
/**
 * Its Service, when this changed it; empty when it already was so.
 */
staged: Array<SettingPath>,
/**
 * The references to `PLOYZ_PUBLIC_DOMAIN` that removing the Service's last domain left broken.
 */
broken?: Array<BrokenReference>, };

export type DomainPrefix = string;

export type DomainQuery = { environment: EnvironmentRef,
/**
 * Its hostname, or a generated domain's prefix.
 */
domain: string, };

export type DomainRow = { status: DomainStatus,
/**
 * One short phrase on why, when it isn't plainly ready.
 */
reason: string | null, action: DomainAction | null,
/**
 * The records that point a custom domain here, whatever its status; empty for a
 * generated one, or when Cloud can't name them yet.
 */
records?: Array<DnsRecord>, service: ServiceName,
/**
 * The container port it reaches; none follows the container's `PORT`.
 */
port: number | null,
/**
 * The Ployz login visitors pass first; none serves it open.
 */
login?: ServiceRouteLogin, } & ({ "kind": "generated", prefix: string, hostname: string | null, } | { "kind": "custom", hostname: Hostname, });

export type DomainStaged = { environment: EnvironmentSummary, domain: Domain,
/**
 * Its Service, when this changed it; empty when it already was so.
 */
staged: Array<SettingPath>,
/**
 * The references to `PLOYZ_PUBLIC_DOMAIN` that removing the Service's last domain left broken.
 */
broken?: Array<BrokenReference>, };

export type DomainStatus = "ready" | "setting_up" | "needs_attention";

export type DomainView = { environment: EnvironmentSummary, domain: DomainRow, };

export type DomainsQuery = { environment: EnvironmentRef,
/**
 * Only this Service's.
 */
service: ServiceName | null, };

export type DomainsView = { environment: EnvironmentSummary, domains: Array<DomainRow>,
/**
 * Hostnames the Servers still serve, or a Deployment in flight ships, that `domains`
 * no longer lists: a removal or rename not deployed yet.
 */
deployed?: Array<string>, };

export type Due = { environment: EnvironmentSummary,
/**
 * The Servers its last removal failed on, when it failed.
 */
failed_on: Array<string>, };

export type DueQuery = Record<symbol, never>;

export type Edit = { environment: EnvironmentRef,
/**
 * Refuse with `conflict` unless Working State is still at this revision.
 */
expect: Revision | null,
/**
 * The changes, applied in order, except that image and repository changes go first.
 * Every Setting set must apply to the source the whole edit leaves, and no path is
 * changed twice.
 */
changes: Array<Change>, };

export type Edited = {
/**
 * The Environment, at its revision after the edit.
 */
environment: EnvironmentSummary,
/**
 * Settings changed in Working State, waiting for a Deploy.
 */
staged: Array<SettingPath>,
/**
 * Settings that took effect at once.
 */
immediate: Array<SettingPath>,
/**
 * Variables this edit set to a value with Typed Addresses, each with what to set
 * instead.
 */
typed_addresses: Array<TypedAddresses>,
/**
 * Settings this edit set whose value may not act, each with why.
 */
notes?: Array<SettingNote>, };

export type EnvironmentAsks = { agent_deploys: AskOrAllow | null, destructive_deploys: AskOrAllow | null, };

export type EnvironmentAsksView = { environment: EnvironmentId, project: ProjectSummary, environments: Array<EnvironmentListing>, };

export type EnvironmentCreated = { environment: EnvironmentSummary,
/**
 * The Environment it was copied from; none for an Empty one.
 */
copied_from?: EnvironmentName,
/**
 * The nodes a Copy staged.
 */
staged?: Array<NodeName>,
/**
 * Its sealed variables that arrived Not set: a Deploy leaves each out until
 * someone sets it.
 */
not_set?: Array<NotSetVariable>, };

export type EnvironmentId = string;

export type EnvironmentListing = { id: EnvironmentId, name: EnvironmentName,
/**
 * Whether it is the Project's Default Environment.
 */
default: boolean,
/**
 * The Environment it was copied from, as it was called then: a label only.
 */
copied_from: EnvironmentName | null,
/**
 * Its removal from the Servers: asked and waiting for the sweep, or its
 * latest Deployment when that removes it. None when neither.
 */
removal: EnvironmentRemoval | null,
/**
 * The pull request it previews, when it is a PR Environment.
 */
pull_request?: PullRequestRef,
/**
 * Whether it is a PR Environment whose pull request merged.
 */
merged: boolean,
/**
 * What an agent's deploys into it ask a person first.
 */
asks: EnvironmentAsks, };

export type EnvironmentQuery = { environment: EnvironmentRef,
/**
 * Narrow to one Service or one Setting; omitted means every Setting.
 */
path: SettingPath | null,
/**
 * Include Settings at their default across the whole Environment.
 */
all: boolean, };

export type EnvironmentRef = {
/**
 * The Project, by name.
 */
project: ProjectName | null,
/**
 * The Environment, by name within the Project.
 */
environment: EnvironmentName | null, };

export type EnvironmentRemoval = { "kind": "pending", because: RemovedBecause,
/**
 * When it was asked, in Unix seconds.
 */
since: number, } | { "kind": "deployment" } & DeploymentSummary;

export type EnvironmentSummary = { id: EnvironmentId, project: ProjectName,
/**
 * Its name within the Project.
 */
name: EnvironmentName,
/**
 * Working State's revision after the request.
 */
revision: Revision, };

export type EnvironmentView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * Every Setting asked for, by Service name then Setting.
 */
settings: Array<SettingRow>,
/**
 * For one Service: its Settings as one object, the shape `set --patch` takes.
 * Settings without a value are left out.
 */
values?: { [key in string]: JsonValue } | null,
/**
 * The Environment's region, whichever Settings were asked for. `settings` lists it
 * only when the read names `@environment.region`: a `ployz` from before regions
 * refuses a reply that holds a path it can't parse.
 */
region?: Region,
/**
 * How many Settings a read of the whole Environment left out for being at their
 * default; `all` lists them. Absent when none were, and from a Store from before it.
 */
hidden_defaults?: number, };

export type EnvironmentsQuery = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null, };

export type EnvironmentsView = { project: ProjectSummary, environments: Array<EnvironmentListing>, };

export type FailedAt = "build" | "pull" | "create" | "start" | "health" | "hook" | "stop" | "remove" | "volume" | "disk_full" | "unrecognized";

export type Fix = "use_cloud" | "connect_servers" | { "open_dashboard": { page: string, } } | "update_client" | { "server_remove": { server: string, } };

export type GitPush = { repository_id: RepositoryId, branch: BranchName, head: CommitSha, };

export type GithubTimestamp = string;

export type GithubUserId = number;

export type HeldUpload = { deployment: DeploymentId, environment_id: EnvironmentId,
/**
 * The upload's digest; none when the Deployment carries none.
 */
digest: string | null,
/**
 * Whether a Service still builds from it, or a Deployment that may still run does.
 */
kept: boolean, };

export type HistoryAction = "restore" | "undo";

export type HistoryPreview = { environment: EnvironmentSummary, revision: Revision, action: HistoryAction, change?: string,
/**
 * The exact current Diff version, required when staging this preview.
 */
version: string, changes: Array<NodeChange>, total_count: number, overwritten: Array<string>, };

export type HistoryPreviewQuery = { environment: EnvironmentRef, revision: Revision, action: HistoryAction,
/**
 * Undo only this change of the revision, by its path, and what it links.
 */
change?: string, };

export type HistoryQuery = { environment: EnvironmentRef,
/**
 * How many of the newest revisions to read; defaults to `HISTORY_PAGE`.
 */
limit?: number, };

export type HistoryStaged = { environment: EnvironmentSummary, saved: Revision | null, changed: boolean,
/**
 * Sealed variables the action brought back without a value.
 */
not_set: Array<NotSetVariable>, };

export type HistoryView = { environment: EnvironmentSummary, revisions: Array<SavedRevision>,
/**
 * Whether older revisions exist beyond `limit`.
 */
more: boolean,
/**
 * The revision the latest applied Deployment shipped: what the Servers run.
 */
live: Revision | null,
/**
 * The newest revision, when its latest Deployment failed.
 */
failed: Revision | null, };

export type Hostname = string;

export type ImageFreshness = {
/**
 * Its name in Saved State.
 */
service: ServiceName, id: string,
/**
 * Its Saved image, a tag.
 */
tag: string,
/**
 * The digest its last applied Deployment pinned the tag to, `sha256:…`. None when it
 * hasn't run, or ran the tag unpinned.
 */
running?: string,
/**
 * What the tag pointed to when Cloud last asked. None before it ever asked.
 */
latest?: ImageObservation,
/**
 * Cloud's last answer is older than it keeps one, or it has none: Cloud asks the
 * registry again before it answers.
 */
stale: boolean, auto_update: boolean, };

export type ImageObservation = { digest: string, checked_at: number, changed_at: number, };

export type Instead = { "kind": "reference", value: string, };

export type Latest = { id: DeploymentId, environment: EnvironmentRef,
/**
 * Each by its name in Saved State.
 */
services: Array<ServiceName>,
/**
 * As [`Deploy::message`].
 */
message?: string | null,
/**
 * A digest of its Saved image's repository for image Services it names, each run at
 * that digest whatever its tag points to. Saved State keeps the tag.
 */
at?: { [key in ServiceName]: string }, };

export type Left = { environment: EnvironmentSummary,
/**
 * The Deployment taking it off, once one is admitted.
 */
deployment: DeploymentSummary | null, status: LeftStatus,
/**
 * Why it waits or stalled; users read it.
 */
why: string | null, services: Array<ServiceName>, };

export type LeftStatus = "removing" | "waiting_turn" | "stalled";

export type LostAfter = {
/**
 * The restore point's time, in Unix seconds.
 */
at: number,
/**
 * The restored Volume's name.
 */
restored: string, };

export type MissingTemplateSecret = { serviceName: ServiceName, envKey: string, inputKey: string, required: boolean, };

export type Mount = { service: ServiceName,
/**
 * The absolute path in its containers.
 */
path: string, };

export type NameRegion = { key: string, name: RegionName,
/**
 * The `region` label value of each Server the caller sees: with the names given, the
 * regions there are.
 */
labels: Array<string>,
/**
 * Whether this names the region an enrollment makes, which no Server is in yet. Its
 * key must be the one `name` makes, and no region may have that key.
 */
creates?: boolean, };

export type NamedRegion = { key: string,
/**
 * The name it was given, else its built-in one (see [`shown`]).
 */
name: string, };

export type NamespaceQuery = { environment: EnvironmentRef, };

export type NamespaceView = { environment: EnvironmentSummary, namespace: Namespace,
/**
 * Each deployed Service's runtime name (its Private DNS name, as Applied State
 * has it), by the name it has now: a renamed Service's containers keep the name
 * it was created with, and a staged Private DNS change isn't live yet.
 */
services: { [key in ServiceName]: ServiceName },
/**
 * Every Service in Working State, deployed or not. Absent from an older Store.
 */
authored?: Array<ServiceName>,
/**
 * Every hostname the Namespace serves as Applied State has it, by what produced
 * it. A name the Servers publish that isn't here, no Deployment Cloud knows of put
 * there. Absent from an older Store.
 */
routes?: Array<AppliedRoute>, };

export type NamespacesQuery = Record<symbol, never>;

export type NamespacesView = { namespaces: Array<OwnedNamespace>, };

export type Needs = "version" | "rule" | "rebuild" | "digest";

export type NewRegionQuery = { name: RegionName,
/**
 * The `region` label value of each Server the caller sees.
 */
labels: Array<string>, };

export type NewRegionView = { key: string, };

export type NodeChange = { name: string,
/**
 * Its own Sync row, which joins it to what moved it.
 */
row: RowId, lifecycle: ReviewLifecycleKind,
/**
 * What `settings` compare against; `None` when nothing exists to compare.
 */
comparison: ReviewComparisonRole | null,
/**
 * Its changed Settings, by `SERVICE.SETTING` path.
 */
settings: Array<ServiceSettingChange>,
/**
 * What the change does to Volume data: `deleted` for a Volume it removes that is
 * deployed or mounted by a Deployment in flight, `kept` for a Service that stops
 * mounting a Volume that stays.
 */
data: DataEffect | null,
/**
 * For a Config changed in place, the deployed Services mounting it: they restart
 * to take its new files.
 */
restarts: Array<ServiceName>,
/**
 * Domains it opens to anyone: added beside a domain behind Ployz login, or with
 * their own login taken off.
 */
public_domains?: Array<string>, type: EnvironmentNodeType, id: string, };

export type NodeName = string;

export type NodeOutcome = { outcome: NodeStatus,
/**
 * The Deployment's cancel stopped its work, so it reads Cancelled. Set only
 * on a Failed `outcome`, which a reader from before Cancelled reads.
 */
cancelled?: boolean,
/**
 * Its work on each Server, once its runner started executing.
 */
rows: Array<ServerRow>, } & ({ "type": "service", id: ServiceLineageId, name: ServiceName, } | { "type": "volume", id: VolumeId, name: VolumeName, } | { "type": "config", id: ConfigId, name: ConfigName, });

export type NodeStatus = "pending" | "deployed" | "removed" | "failed" | "not_attempted" | "unchanged" | "unknown" | "unrecognized";

export type NotDeployed = { "kind": "full", live: number, limit: number, } | { "kind": "not_covered", service: ServiceName, } | { "kind": "off" } | { "kind": "merges_into_start_from" } | { "kind": "no_server" } | { "kind": "failed", message: string, };

export type NotSetVariable = { service: ServiceName, key: string, };

export type NumberedDeploymentQuery = { environment: EnvironmentRef,
/**
 * None: the latest Deployment that was numbered. A hold waiting for CI has
 * no number and is never the latest.
 */
number: number | null, };

export type ObservationFailure = { stage: ObservationStage,
/**
 * The observer's sentence for what failed.
 */
reason: string,
/**
 * Each source below `reason`, outermost first.
 */
cause?: Array<string>,
/**
 * The endpoint the check dialed, as the user gave it, when the observer doesn't
 * know which Server it is.
 */
endpoint?: string, };

export type ObservationStage = { "kind": "unreachable" } | { "kind": "answered", server?: MachineId, };

export type OpenPreviewsQuery = { namespaces: Array<Namespace>, };

export type OpenPreviewsView = { open: Array<Namespace>,
/**
 * Whether a PR plan keeps a preview rule or a preview is open. Without either, Cloud
 * has no preview to place or close, so it needn't ask the Servers.
 */
active: boolean, };

export type OperationVerb = "drain" | "set" | "clean" | "remove" | "forget" | "release" | "mirror" | "sync" | "remove_mirror" | "stop" | "restart" | "move" | "restore" | "rollback" | "resize" | "set_cluster_name" | "set_ingress_doors" | "set_private_access";

export type Outcome = { "type": "executed", summary: JsonValue, reason: string | null, cause: Array<string>, services: Array<ServiceOutcome>,
/**
 * What a failed replacement's compensation did to its new and old
 * Containers, one sentence each; users read it.
 */
compensation?: Array<string>,
/**
 * The Deployment's cancel stopped the operation `reason` names, so the
 * reason only repeats that it was cancelled.
 */
cancelled?: boolean,
/**
 * The Services the planner left waiting, whole or in some regions,
 * however the Deployment ended. One left whole reads Not attempted.
 * They fail nothing, so `reason` never names one. A Deployment that
 * did all it planned ends Applied with them.
 */
waiting?: Array<WaitingService>,
/**
 * As [`Outcome::NotExecuted`]'s: the operation `reason` names fails this way
 * again until something changes outside the deploy.
 */
same_again?: boolean, } | { "type": "not_executed", reason: string, cause: Array<string>, needs_upload: Array<ServiceName>,
/**
 * Deploying the same thing again fails this way again: against the same
 * Cluster, `reason` holds until something staged changes, so a retry alone
 * never gets past it. Absent from rows written before it, which read false.
 */
same_again?: boolean, } | { "type": "never_ran" } | { "type": "forgotten" } | { "type": "unrecognized" };

export type OwnedNamespace = { namespace: Namespace, project: ProjectName, environment: EnvironmentName,
/**
 * The region its Services run in as Working State has it, for the next Deploy; none
 * is default.
 */
region?: string,
/**
 * Working State could not be read, so `region` and `replica_regions` say nothing:
 * where its Services run next is unknown, not any.
 */
unread?: boolean,
/**
 * The regions each Service that sets its replicas by region runs in, by name. Such
 * a Service runs there whatever region the Environment names. Keyed by the Service's
 * name and its Private DNS name, the one its containers carry.
 */
replica_regions?: { [key in ServiceName]: Array<Region> },
/**
 * Its Project or Environment is in Trash or being removed, so nothing may be
 * restored into it.
 */
trashed?: boolean, };

export type Parent = { "parent": "signed", statement: Signed, spec: RequestedServiceSpec,
/**
 * The tag its Saved image names and what it was pinned to. None when the Saved
 * State names the image by digest.
 */
pin?: TagPin, } | { "parent": "missing", deployed: boolean, };

export type ParentQuery = { environment: EnvironmentRef,
/**
 * By the name its spec runs under.
 */
services: Array<ServiceName>, };

export type ParentView = { namespace: Namespace, services: { [key in ServiceName]: Parent }, };

export type Pick = {
/**
 * The Service that builds it, by the name it runs under.
 */
builder_service: ServiceName, commit: CommitSha,
/**
 * The commit the builder runs now, when a Deployment applied one.
 */
running?: CommitSha | null,
/**
 * Each Service that runs its build, by the name it runs under: the builder, and each
 * Service that runs its image.
 */
run_services: Array<ServiceName>,
/**
 * Whether the Deploy's tap signs a pick of it. Not when an image a Server verified for this commit, under the rule as it stands,
 * covers every Service that runs it.
 */
signs: boolean,
/**
 * Whether the automatic deploy rule needs a new generation in the same tap: it is
 * ended, pins an older builder than this release, or doesn't build each of
 * `run_services` from the builder.
 */
refresh: boolean,
/**
 * Whether the builder's Auto-deploy is on: its branch's next push replaces the pick.
 */
auto_deploy: boolean,
/**
 * Whether it is the commit the builder's `update` Setting picked, not one the Deploy
 * named itself.
 */
update?: boolean, };

export type PlanQuery = { environment: EnvironmentRef,
/**
 * Plan only these Services; none plans every Service.
 */
services: Array<ServiceName>,
/**
 * Also lower the plan as a runner would, for a Device to approve the spec each
 * Service runs. Needs write access to the Environment.
 */
target?: boolean,
/**
 * Plan a redeploy of this ended Deployment of the Environment instead: what it
 * froze, lowered as its redeploy's runner will lower it, for a Device to approve.
 * It names no Services and lists no changes.
 */
deployment?: DeploymentId,
/**
 * Plan a reapply of these deployed Services instead: each as it runs, its generated
 * domains under the Cluster Domain the caller holds now, lowered for a Device to
 * sign before a Door switch admits it.
 */
reapply?: Array<ServiceName>,
/**
 * With `target`, plan deploying each commit a person picked, by the Service they
 * named: the one that builds it, or one that runs its image.
 */
at?: { [key in ServiceName]: CommitSha }, };

export type PlanView = { environment: EnvironmentSummary,
/**
 * Pass to `deploy --expect-version` to ship exactly this.
 */
version: string, namespace: Namespace,
/**
 * The changes of the nodes this Deploy targets.
 */
changes: Array<NodeChange>,
/**
 * What the Deployment decides from the Servers: which containers start, stop or
 * move, and where.
 */
unresolved: Array<string>,
/**
 * The spec of each Service this Deploy ships, as its runner would ask a Server to
 * run it, when the query asked for `target`. A narrowed Deploy lists the Services
 * it names and those they reference.
 */
target?: Array<RequestedServiceSpec>,
/**
 * The region each Service this Deploy moves runs in next; none for one that leaves
 * a region, or its counts by region, to run on any Server. A Service that stays in
 * its region, or on any Server, is left out, as is one that sets its replicas by
 * region or by rows.
 */
regions?: { [key in ServiceName]: Region | null },
/**
 * The replica counts of each Service this Deploy ships that sets them by region.
 * Only the Servers say which of those regions can run it.
 */
replicas?: { [key in ServiceName]: { [key in Region]: number } },
/**
 * The rows of each Service this Deploy ships that sets its replicas by rows, as
 * lowering writes them. Only the Servers say which of them a Server matches. Absent
 * from an older Store.
 */
rows?: { [key in ServiceName]: Array<ReplicaRowSpec> },
/**
 * The Placement Preferences of each Service this Deploy ships that sets them.
 * Absent from an older Store.
 */
preferences?: { [key in ServiceName]: PlacementPreferences },
/**
 * The Volumes `target` may mount, by the name it declares each under, when the query
 * asked for `target`: which ones the approval mints a birth for.
 */
volumes?: { [key in DockerVolumeName]: PlannedVolume },
/**
 * When the query asked for `target`: each Service this Deploy ships that reaches data
 * and that no kept signed version covers as its claim would run it, with what it
 * needs. A person signs the ones that need a version. Absent from an older Store.
 */
unsigned?: Array<Unsigned>,
/**
 * When the query asked for `target`: each Service this Deploy ships, by the name it
 * runs under, that builds from a Git repository and that the live automatic deploy
 * rule doesn't approve as it stands, whether or not it reaches data. Only a Source
 * step signed with the Deploy builds it. Absent from an older Store.
 */
sources?: Array<ServiceName>,
/**
 * When the query asked for `target`: what deploying each commit of its `at` takes.
 * Absent from an older Store.
 */
picks?: Array<Pick>,
/**
 * For a reapply, the image each Service's tag runs as now; else the update a person
 * picked for it. The versions a client signs pin its tag to it.
 */
pins?: { [key in ServiceName]: TagPin },
/**
 * For a reapply: the digest of each Service's spec as its runner will send it, which
 * a signed version must name.
 */
sends?: { [key in ServiceName]: string }, };

export type PlannedTemplateGroup = { name: string, serviceIds: Array<ServiceLineageId>, volumeIds: Array<VolumeId>, configIds: Array<ConfigId>, children?: Array<PlannedTemplateGroup>, };

export type PlannedVolume = {
/**
 * What Ployz Cloud calls it now.
 */
name: string,
/**
 * No approval has mounted it and no Server can hold its data yet, so the approval
 * that first mounts it mints its birth.
 */
unborn?: boolean,
/**
 * A move fills it with the data of the Volume it replaces, so the Service moves with
 * its data.
 */
moved?: boolean, };

export type PostedVersion = { statement: Signed,
/**
 * None when the Saved State names the Service's image by digest.
 */
pin?: TagPin,
/**
 * The births the approval minted for Volumes this Service's spec mounts first, by the
 * name the spec declares each under. The Store records them, so every later spec of
 * those Volumes carries them.
 */
births?: { [key in DockerVolumeName]: VolumeBirth },
/**
 * The source a person signed for a Git Service, whose image token the signed spec
 * names in place of an image. The Store pins its commit as what the Service builds.
 */
source?: SignedSource, };

export type PrEnvironment = { environment: EnvironmentSummary,
/**
 * Its latest Deployment.
 */
deployment: DeploymentSummary | null,
/**
 * Its sealed variables without a value, which its Deploys leave out.
 */
not_set?: Array<NotSetVariable>, };

export type PrPlan = { repository: RepositoryName, repository_id: RepositoryId,
/**
 * The GitHub App installation its Services deploy through.
 */
installation_id: number,
/**
 * None until picked, or once that Environment is gone.
 */
start_from: EnvironmentName | null,
/**
 * Its preview rule, when one was kept.
 */
preview?: PreviewPlan, };

export type PrPlansQuery = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null, };

export type PrPlansView = { project: ProjectSummary, plans: Array<PrPlan>, };

export type PreviewLink = { project: ProjectName, repository: RepositoryName, outcome: PreviewOutcome, };

export type PreviewOutcome = { "state": "not_deployed",
/**
 * None when nothing stands in the way of a deploy.
 */
why?: NotDeployed, } | { "state": "deploying", environment: EnvironmentName, deployment: DeploymentId, head: CommitSha, } | { "state": "live", environment: EnvironmentName,
/**
 * Its generated address, once a Deployment that served one applied.
 */
address?: string,
/**
 * The head it runs.
 */
head: CommitSha,
/**
 * The Server it runs on, when it is one the rule or Cloud names.
 */
server?: MachineId,
/**
 * The pull request's head, when that isn't the one it runs.
 */
newer?: CommitSha, } | { "state": "closed" };

export type PreviewPlan = { rule: string, generation: number, cap: number, };

export type PreviewRow = { number: PullRequestNumber, title: string, author: string, author_id?: GithubUserId,
/**
 * Whether its author is a member, as Cloud last read the members.
 */
member: boolean,
/**
 * Whether it merges from another repository than its own.
 */
fork: boolean, head: CommitSha | null, updated: GithubTimestamp, open: boolean, preview: PreviewOutcome,
/**
 * The preview Namespace a person's approval of `head` names, when deploying it needs
 * one: it isn't a member's own pull request from the repository. Its open preview's
 * own, else a new one on the Server it would open on, which the Store opens it in.
 * None when no approval is needed, or no preview can open now.
 */
namespace?: Namespace, };

export type PreviewRuleQuery = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null, repository: RepositoryName,
/**
 * The Environment each preview copies, its Parent.
 */
start_from: EnvironmentName, };

export type PreviewRuleView = {
/**
 * The Parent's ID, the only Environment whose Sealed values a preview opens.
 */
parent: string, parent_name: EnvironmentName,
/**
 * The Parent's Namespace, which the rule names.
 */
namespace: Namespace,
/**
 * The preview Namespace `target` was lowered in.
 */
sample: Namespace,
/**
 * The repository's preview rule as kept, ended or not.
 */
rule?: Signed,
/**
 * Each of the Parent's Services that builds from a GitHub repository, this
 * repository's first: a preview can build no other's.
 */
sources: Array<RuleSourceView>,
/**
 * Each of the Parent's Services that runs a registry's image, which the rule pins.
 */
images: Array<RuleImageView>, target: Array<RequestedServiceSpec>,
/**
 * The Parent's Volumes, by the name `target` declares each under.
 */
volumes: { [key in DockerVolumeName]: PlannedVolume },
/**
 * Each Sealed variable a preview opens, as `service.KEY`.
 */
secrets: Array<string>,
/**
 * The Servers a preview may run on, then those the kept rule names that can't now.
 */
servers: Array<PreviewServer>,
/**
 * The most previews open at once.
 */
limit: number, };

export type PreviewServer = { machine_id: MachineId,
/**
 * Whether it can hold a preview now.
 */
holds: boolean, why?: string, };

export type PreviewSettings = { start_from: EnvironmentName,
/**
 * The Servers previews may run on.
 */
servers: Array<MachineId>, limit: number, generation: number, signer: SignerKey, issued_at: Timestamp, rule: Signed, };

export type PreviewsQuery = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null, repository: RepositoryName,
/**
 * A pull request listed whatever its state.
 */
number: PullRequestNumber | null, };

export type PreviewsView = { project: ProjectSummary, repository: RepositoryName, repository_id: RepositoryId,
/**
 * None while previews are off, or were never set up.
 */
settings: PreviewSettings | null,
/**
 * Previews deploying or live, across every Server of the plan.
 */
live: number, limit: number,
/**
 * The open pull requests, those with a preview and the asked one, newest change first.
 */
pull_requests: Array<PreviewRow>, };

export type Principal = string;

export type ProjectChange = { kind: ProjectChangeKind, node: ProjectNode, name: string, fields: Array<ProjectField>,
/**
 * Removes something whose data or history goes with it.
 */
destructive: boolean, };

export type ProjectChangeKind = "create" | "change" | "remove";

export type ProjectCreated = { project: ProjectSummary, environment: EnvironmentSummary, };

export type ProjectField = { field: string, from: JsonValue | null, to: JsonValue | null, changedSinceApplied: boolean, };

export type ProjectId = string;

export type ProjectListing = { id: ProjectId, name: ProjectName, default_environment: EnvironmentName,
/**
 * Its Environments, by name.
 */
environments: Array<EnvironmentName>,
/**
 * When it was created, in seconds since the Unix epoch; unknown for a Project from before
 * the Store kept it that never saved or deployed.
 */
created_at: number | null,
/**
 * Its newest Save, Deployment or creation, in seconds since the Unix epoch.
 */
active_at: number | null, };

export type ProjectNode = "service" | "volume" | "config";

export type ProjectPlanQuery = { environment: EnvironmentRef, spec: TemplateSpec,
/**
 * Where the spec came from, such as `ployz.ts`, recorded with it on apply.
 */
source: string,
/**
 * The commit the file was read at, recorded with it on apply.
 */
commit?: string,
/**
 * Secret input keys the caller holds and seals into `secretSlots` before
 * writing `batch`.
 */
secretInputsProvided: Array<string>, };

export type ProjectPlanView = { environment: EnvironmentSummary, batch: Batch, changes: Array<ProjectChange>, secretSlots: Array<TemplateSecretSlot>, missingSecrets: Array<MissingTemplateSecret>, postBatchDomains: Array<AddDomain>, };

export type ProjectSummary = { id: ProjectId, name: ProjectName, };

export type ProjectsQuery = Record<symbol, never>;

export type ProjectsView = { projects: Array<ProjectListing>, };

export type Publish = { environment: EnvironmentRef,
/**
 * Refuse with `conflict` unless this is still the latest `diff` version, or the
 * version a refusal to delete data handed back.
 */
version: string | null,
/**
 * What this saved revision changes, in the saver's words.
 */
message?: string | null,
/**
 * Deployed Volumes whose removal it may publish, by name: the next full Deploy
 * deletes their data. Publishing one refuses with `confirmation_required` unless
 * it names each one and passes the `version` that refusal handed back.
 */
accept_volume_loss?: Array<VolumeName>,
/**
 * Caller-minted: this save sent again with the same ID returns the first one's
 * answer instead of saving what is staged by then.
 */
id?: string | null,
/**
 * The automatic deploy rule the Save's tap signed for what it saves.
 */
rule?: SavedRule, };

export type Published = { environment: EnvironmentSummary,
/**
 * The Saved revision that now holds Working State; none when nothing was ever
 * published and nothing is staged.
 */
saved: Revision | null,
/**
 * False when Saved State already held it, or nothing is staged.
 */
created: boolean, };

export type PublishedHostname = { hostname: Hostname,
/**
 * The Namespace of the Service publishing it.
 */
namespace: Namespace,
/**
 * The Service publishing it, by its runtime name.
 */
service: ServiceName, };

export type PullRequest = { repository_id: RepositoryId, number: PullRequestNumber, title: string,
/**
 * Its author's login.
 */
author: string,
/**
 * Its author's account, which a rename keeps; none when Cloud couldn't read it.
 */
author_id: GithubUserId | null,
/**
 * Whether its author is a bot.
 */
bot: boolean,
/**
 * The branch it merges from.
 */
head_branch: BranchName,
/**
 * The repository that branch is in: a fork's own, or none once the fork is deleted.
 */
head_repository_id: RepositoryId | null,
/**
 * That branch's head commit.
 */
head: CommitSha,
/**
 * The branch it merges into.
 */
target_branch: BranchName, commits: number, open: boolean,
/**
 * Its merge commit, once merged.
 */
merge_commit: CommitSha | null,
/**
 * Its target branch's head as Cloud read it with the merge, when GitHub says it
 * contains the merge commit: a push that skipped past the merge reached it.
 */
target_head: CommitSha | null,
/**
 * When GitHub last changed it.
 */
updated: GithubTimestamp, };

export type PullRequestNumber = number;

export type PullRequestQuery = { repository_id: RepositoryId, number: PullRequestNumber, };

export type PullRequestRef = { repository_id: RepositoryId, number: PullRequestNumber, };

export type PullRequestView = {
/**
 * The latest facts Cloud reported; none before the first.
 */
pull_request: PullRequest | null,
/**
 * Its PR Environments, one per Project, not being closed.
 */
environments: Array<PrEnvironment>,
/**
 * Its preview in each Project whose plan keeps a preview rule for its repository.
 */
previews?: Array<PreviewLink>, };

export type PutConfigFile = { environment: EnvironmentRef, config: ConfigName,
/**
 * The file's path inside the Config.
 */
file: ConfigFileName,
/**
 * Its text, at most 256 KB.
 */
content: string,
/**
 * Its permission bits; `0444` unless given.
 */
mode?: FileMode | null,
/**
 * The user ID that owns it; `0` unless given.
 */
uid?: number | null,
/**
 * The group ID that owns it; `0` unless given.
 */
gid?: number | null, };

export type Reapply = { id: DeploymentId, environment: EnvironmentRef,
/**
 * Deployed Services, each by its name in Working State, or in Applied State
 * once Working State no longer has it.
 */
services: Array<ServiceName>,
/**
 * As [`Deploy::message`].
 */
message?: string | null,
/**
 * As [`Deploy::versions`], over what its plan lowered.
 */
versions?: Array<PostedVersion>, };

export type RecordApplied = { environment: EnvironmentRef, spec: TemplateSpec, source: string,
/**
 * The commit the file was read at, if it was in a repository.
 */
commit?: string, serial: number | null, };

export type RecordRestore = { environment: EnvironmentRef, step: Signed, };

export type RecordTrashRestore = { environment: EnvironmentRef, approval: Signed, };

export type RegionChange = {
/**
 * The region its Services ran in before; none is default.
 */
before: Region | null,
/**
 * The region they run in after; none is default.
 */
after: Region | null, };

export type RegionName = string;

export type RegionsQuery = {
/**
 * The `region` label value of each Server the caller sees.
 */
labels: Array<string>, };

export type RegionsView = { regions: Array<NamedRegion>, };

export type Removal = { "removal": "removed", residuals: Array<Residual>, } | { "removal": "trashed", id: RemovalId, deletes_at: number, residuals: Array<Residual>, } | { "removal": "removing", id: RemovalId, left: Array<Left>, waiting_on: Array<Waiting>, };

export type RemovalCancelled = { project: ProjectName, environment: EnvironmentName | null, cancelled: Array<DeploymentId>, };

export type RemovalId = string;

export type RemovalsQuery = { environment: EnvironmentRef,
/**
 * Ask about the Deploy that removes the Environment from the Servers, which
 * deletes every deployed Volume.
 */
remove: boolean,
/**
 * Ask about redeploying this Deployment instead: what rolling back to it
 * removes. Redeploying one that rolls nothing back reviews nothing.
 */
deployment?: DeploymentId | null, };

export type RemovalsView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * The Volumes it removes; empty when a Deploy deletes no data.
 */
volumes: Array<RemovedVolume>, };

export type Remove = { project: ProjectName,
/**
 * One Environment of the Project; none removes the Project.
 */
environment?: EnvironmentName | null,
/**
 * The version a `confirmation_required` refusal handed back.
 */
version?: string | null,
/**
 * Deployed Volumes whose data this may delete, by Environment and name.
 */
accept_volume_loss?: { [key in EnvironmentName]: Array<VolumeName> },
/**
 * Volumes whose every copy may go, wherever one turns up: a Server that didn't
 * answer may hold one.
 */
every_copy?: { [key in EnvironmentName]: Array<VolumeName> }, };

export type RemoveConfigFile = { environment: EnvironmentRef, config: ConfigName,
/**
 * The file's path inside the Config.
 */
file: ConfigFileName, };

export type RemoveDomain = { environment: EnvironmentRef,
/**
 * Its hostname, or a generated domain's prefix.
 */
domain: string, };

export type RemoveService = { environment: EnvironmentRef, service: ServiceName, };

export type RemoveVolume = { environment: EnvironmentRef, volume: VolumeName, };

export type RemovedBecause = "removed" | "pull_request" | "idle" | "synced" | "moved";

export type RemovedQuery = { id: RemovalId, };

export type RemovedView = { residuals: Array<Residual>,
/**
 * When Trash deletes it for good, in Unix seconds, while it waits there.
 */
deletes_at: number | null, };

export type RemovedVolume = { id: VolumeId, name: VolumeName,
/**
 * The Docker Volume each Server holds its data in.
 */
docker_volume: DockerVolumeName, };

export type RenameConfig = { environment: EnvironmentRef,
/**
 * Its current name.
 */
config: ConfigName,
/**
 * Its new name, unique among the Environment's Configs.
 */
name: ConfigName, };

export type RenameProject = {
/**
 * The Project, by its current name.
 */
project: ProjectName,
/**
 * Its new name, unique in the Organization.
 */
name: ProjectName, };

export type RenameService = { environment: EnvironmentRef,
/**
 * Its current name.
 */
service: ServiceName,
/**
 * Its new name, unique in the Environment.
 */
name: ServiceName, };

export type RenameVolume = { environment: EnvironmentRef,
/**
 * Its current name.
 */
volume: VolumeName,
/**
 * Its new name, unique among the Environment's Volumes.
 */
name: VolumeName, };

export type RepositoryId = number;

export type RepositoryName = string;

export type Residual = { environment: EnvironmentName, services: Array<ServiceName>, };

export type RestoreBackup = {
/**
 * The new Volume's ID, also its lineage.
 */
id: VolumeId, environment: EnvironmentRef, name: VolumeName, origin: string, manifest: string,
/**
 * The Server that seeds the copy: the only one whose copy starts the new Volume's
 * first writer.
 */
machine: string, bound: ProvisionedVolumeMaximumBytes, at: Timestamp, made_at: Timestamp, nonce: BirthNonce, replaces?: VolumeName,
/**
 * Refuse with `conflict` unless Working State is still at the revision the person
 * chose the mounts at.
 */
reviewed?: Revision, };

export type RestoreListing = {
/**
 * The source Volume's name; none once the source is gone from Working State.
 */
from?: VolumeName,
/**
 * When the point was taken, in Unix seconds.
 */
at: number,
/**
 * A move's: the Deploy that starts its Service copies it, so a Deploy is never
 * refused for it.
 */
moved: boolean, took_over_mounts?: boolean, state: RestoreState,
/**
 * The source Volume's physical name, which a pending restore's step names again
 * when it is retried.
 */
source?: string,
/**
 * The birth the source's points carry; none for data from before births.
 */
source_birth?: VolumeBirth, into?: string,
/**
 * The birth every retry of the restore signs; none for a move's.
 */
birth?: VolumeBirth, backup?: RestoredBackup,
/**
 * A restore from a Server's Trash: the entry and its Server. `source` is then none,
 * since the entry is in no Namespace.
 */
trash?: RestoredTrash, };

export type RestoreStaged = { volume: VolumeSummary, environment: EnvironmentSummary, staged: Array<SettingPath>, namespace: Namespace, source: string,
/**
 * The birth the restored Volume's points carry; none for data from before births.
 */
source_birth?: VolumeBirth, into: string,
/**
 * The birth the restore's Copy step names, on every retry.
 */
birth: VolumeBirth,
/**
 * The origin `birth` gives the new Volume, which a confirmation that lands it names.
 */
origin: VolumeOrigin, };

export type RestoreState = "pending" | "ready";

export type RestoreTrash = {
/**
 * The new Volume's ID, also its lineage.
 */
id: VolumeId, environment: EnvironmentRef, name: VolumeName, trash_id: string, machine: string,
/**
 * What the entry was, as the Trash names it: only a label.
 */
source_name: string, bound: ProvisionedVolumeMaximumBytes,
/**
 * When the entry went to the Trash.
 */
at: Timestamp, made_at: Timestamp, nonce: BirthNonce, };

export type RestoreVolume = {
/**
 * The new Volume's ID, also its lineage.
 */
id: VolumeId, environment: EnvironmentRef, volume: VolumeName,
/**
 * When the point was taken, in Unix seconds, as the snapshot list shows it.
 */
at: number,
/**
 * The new Volume's name; [`next_name`] of the old one when none.
 */
name?: VolumeName,
/**
 * Leave every mount on `volume`.
 */
keep_as_new?: boolean,
/**
 * The Server that holds the point and lands the copy: the only one whose copy starts
 * the new Volume's first writer.
 */
machine: string, };

export type RestoredBackup = { manifest: string, origin: string, };

export type Retry = { id: DeploymentId,
/**
 * The Deployment it ships again.
 */
deployment: DeploymentId,
/**
 * The newer Deployments the caller confirmed this rolls back, by number. It
 * refuses with `confirmation_required`, naming the fresh `rolls_back`, when
 * they changed. None checks nothing.
 */
rolls_back?: Array<number> | null,
/**
 * As [`Deploy::version`].
 */
version?: string | null,
/**
 * As [`Deploy::accept_volume_loss`]: a rollback reviews what it deletes
 * against what the Servers hold now, never its source's consent.
 */
accept_volume_loss?: Array<VolumeName>,
/**
 * As [`Deploy::versions`], over what its source ran.
 */
versions?: Array<PostedVersion>,
/**
 * As [`Deploy::copies`].
 */
copies?: Array<Signed>, };

export type Reversal = { way_back: WayBack, name: string,
/**
 * Its own Sync row, which joins it to what moved it.
 */
row: RowId, lifecycle: ReviewLifecycleKind,
/**
 * What `settings` compare against; `None` when nothing exists to compare.
 */
comparison: ReviewComparisonRole | null,
/**
 * Its changed Settings, by `SERVICE.SETTING` path.
 */
settings: Array<ServiceSettingChange>,
/**
 * What the change does to Volume data: `deleted` for a Volume it removes that is
 * deployed or mounted by a Deployment in flight, `kept` for a Service that stops
 * mounting a Volume that stays.
 */
data: DataEffect | null,
/**
 * For a Config changed in place, the deployed Services mounting it: they restart
 * to take its new files.
 */
restarts: Array<ServiceName>,
/**
 * Domains it opens to anyone: added beside a domain behind Ployz login, or with
 * their own login taken off.
 */
public_domains?: Array<string>, type: EnvironmentNodeType, id: string, };

export type ReviewComparisonRole = "head" | "saved" | "introduction";

export type ReviewLifecycleKind = "create" | "update" | "delete";

export type Revision = number;

export type Rollout = { stage: RolloutStage, effect: RolloutEffect,
/**
 * When its runner claimed it, in Unix seconds; none while it is queued.
 */
started_at: number | null, };

export type RolloutEffect = "starts" | "restarts" | "stops" | "deciding";

export type RolloutStage = "queued" | "running";

export type RouteKind = "generated" | "custom";

export type RowPhase = "starting" | "pulling_image" | "creating_container" | "starting_container" | "waiting_for_health" | "waiting_for_hook" | "waiting_for_switch" | "stopping_container" | "removing_container" | "removing_volume" | "updating_container" | "compensating" | "unrecognized";

export type RowRef = string;

export type RowTransition = { at: number, } & ({ "state": "pending" } | { "state": "running", phase: RowPhase, serving: boolean, wait?: ServerWait, } | { "state": "completed" } | { "state": "failed", reason: string, cause: Array<string>, step: FailedAt | null, log: LogText | null,
/**
 * The Server didn't answer, so it may succeed once it does. False when it
 * answered with this failure.
 */
unanswered?: boolean,
/**
 * Docker OOM-killed a process of the failed Container.
 */
out_of_memory?: OutOfMemory, cancelled?: boolean, interrupted?: boolean, } | { "state": "not_attempted" } | { "state": "unknown" } | { "state": "unrecognized" });

export type RuleImageView = { service: ServiceName,
/**
 * As Saved, such as `ghcr.io/acme/web@sha256:…`.
 */
image: string,
/**
 * The repository a registry rule would name for `image`, or none when no rule can.
 * For display: a draft reads `image` again.
 */
registry?: RegistrySource,
/**
 * Whether Auto-deploy is on and its new images wait for a live registry rule that
 * names it: it reaches data or ran signed, and no such rule approves it as Saved. For
 * display; none when the view wasn't lowered.
 */
paused?: boolean, };

export type RulePrior = { rule: RuleId, generation: number, };

export type RuleQuery = { environment: EnvironmentRef,
/**
 * Read what a Save would save, staged changes included, rather than the latest Saved
 * revision, with the review version that Save names.
 */
staged?: boolean, };

export type RuleSourceView = { service: ServiceName,
/**
 * `owner/name`.
 */
repository: string, repository_id: number,
/**
 * None when its branch is disconnected.
 */
branch: string | null, root_dir: string, build: ServiceBuildConfig,
/**
 * The Saved Services that run its image, which a rule covering it covers too.
 */
shared_by?: Array<ServiceName>,
/**
 * Whether Auto-deploy is on and its pushes wait for a live branch rule that names it:
 * it reaches data or ran signed, and no such rule approves it as Saved. For display;
 * none when the view wasn't lowered.
 */
paused?: boolean,
/**
 * Whether Auto-deploy is on, so a push to its branch deploys it. For display; none
 * when the view wasn't lowered.
 */
auto_deploy?: boolean, };

export type RuleView = { environment: EnvironmentSummary,
/**
 * The Namespace its Deployments run in.
 */
namespace: Namespace,
/**
 * Each rule a Device or a passkey last signed, ended or not: one per branch and one
 * per registry repository.
 */
rules: Array<Signed>,
/**
 * Each Saved Service that builds from a GitHub repository.
 */
sources: Array<RuleSourceView>,
/**
 * Each Saved Service that runs a registry's image, which a registry rule deploys.
 */
images: Array<RuleImageView>,
/**
 * The latest Saved revision lowered as a push's Deployment would: the settings a
 * rule approves, less each built image.
 */
target: Array<RequestedServiceSpec>,
/**
 * Services a live rule covers whose Saved settings it no longer approves.
 */
changed: Array<ServiceName>,
/**
 * The source of each live rule whose next push or image would be held back.
 */
held: Array<RuleSource>,
/**
 * The latest Saved revision's Volumes, by the name `target` declares each under.
 */
volumes: { [key in DockerVolumeName]: PlannedVolume },
/**
 * For a staged read, the review version a Save of what it read names.
 */
version?: string, };

export type RunState = "accepted" | "running" | "done" | "failed" | "unknown" | "superseded";

export type RunnerId = string;

export type Running = { spec: RequestedServiceSpec,
/**
 * The tag its Saved image names and what it was pinned to. None when the Saved
 * State names the image by digest.
 */
pin?: TagPin,
/**
 * A Server's build of the source `spec` names by its image token, which a creation
 * of `spec` runs in place of the token.
 */
built?: SourceBuilt,
/**
 * Newest first, at most as many as one request carries.
 */
versions: Array<Signed>, };

export type RunningObservation = {
/**
 * Each Service with a Container on a Server that answered.
 */
services: Array<QualifiedService>,
/**
 * Servers that should answer and did not: what they run is unknown. One already
 * marked down isn't asked, as a Deploy's prune leaves it alone.
 */
unanswered: Array<MachineId>,
/**
 * Why the observer couldn't check the Servers at all: then nothing was checked.
 */
failure?: ObservationFailure,
/**
 * Each of `unanswered`, by name, that didn't answer because the observer's entry
 * finds large packets to it dropped on its mesh path. It only explains: a Server
 * it leaves out is no less unanswered.
 */
dropped?: Array<MachineName>, };

export type RunningQuery = { environment: EnvironmentRef,
/**
 * By the name its spec runs under.
 */
services: Array<ServiceName>, };

export type RunningView = { namespace: Namespace,
/**
 * Each named Service a Deployment applied. One none applied is absent.
 */
services: { [key in ServiceName]: Running }, };

export type SavedRevision = { revision: Revision, message: string | null, saved_by: Principal | null,
/**
 * Who staged the changes the first Deployment of it shipped, when people or agents did.
 */
staged_by?: Array<StagedBy>,
/**
 * Seconds since the Unix epoch; absent on legacy snapshots.
 */
saved_at: number | null, predecessor: Revision | null, changes: Array<NodeChange>,
/**
 * The Environment's default region before this revision and in it, the same where
 * the save left it alone: a bare replica count of `changes` runs in them.
 */
region: RegionChange, total_count: number,
/**
 * Change path to how many changes undoing that one change reverses, for
 * changes the same save linked together. Absent means one.
 */
linked: { [key in string]: number }, };

export type SavedRule = { rule: Signed,
/**
 * As [`ApproveRule::births`].
 */
births?: { [key in DockerVolumeName]: VolumeBirth },
/**
 * The rule kept for the same branch or repository when the tap read the Save, none
 * when there was none. A Save that finds another kept refuses, as a stale review does,
 * and saves nothing.
 */
prior: RulePrior | null,
/**
 * The next generation of each other kept rule that gives up a Service to `rule`, each
 * signed in the same tap, so no Service stands under two rules.
 */
withdrawals?: Array<Signed>, };

export type SealedNamesQuery = { environment: EnvironmentRef, };

export type SealedNamesView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * Every name ever Sealed in it, and every template that reads one, across its
 * Services.
 */
names: Array<string>, };

export type SealingRecipient = { publicKey: SealingPublicKey, };

export type SealingService = { name: ServiceName,
/**
 * The Service's own ID in this Environment, not its lineage; `None` when it has
 * none a sealed value binds to.
 */
service: string | null,
/**
 * The image it pulls, which a registry login is sealed for; `None` for a Service
 * with no image, or from a Cloud that predates sealed logins.
 */
image?: string,
/**
 * Its variables' names, as it spells them.
 */
variables?: Array<string>, };

export type SealingTargetsQuery = { "target": "edit", environment: EnvironmentRef, } | { "target": "sync", from: EnvironmentRef,
/**
 * Where they land, in the same Project.
 */
into: EnvironmentRef,
/**
 * The rows given values, each by RowId or by name.
 */
rows: Array<RowRef>, };

export type SealingTargetsView = { "target": "edit", organization: string, environment: EnvironmentSummary,
/**
 * Its authored Services, each with the ID a sealed value binds to.
 */
services: Array<SealingService>, } | { "target": "sync", organization: string, into: EnvironmentSummary,
/**
 * Each row asked for, resolved as the Sync resolves it.
 */
values: Array<SyncSealingTarget>, };

export type SecretValue = string | ClientSealedValue;

export type ServerRow = {
/**
 * The Machine whose work this row records, independent of its display name.
 */
machine_id: MachineId,
/**
 * The Server's name, or its Machine ID when it has none.
 */
server: string,
/**
 * When its work started, in Unix seconds.
 */
started_at: number | null,
/**
 * When it finished, in Unix seconds.
 */
finished_at: number | null,
/**
 * Every state the row passed through, oldest first, a phase that recurs listed
 * again. Absent for rows recorded before history was kept and for Volume and
 * Config rows, which merge several Services' rows. The row's current state is
 * `state`, which can differ from the last entry when a lost run shows Unknown.
 */
history: Array<RowTransition> | null, } & ({ "state": "pending" } | { "state": "running", phase: RowPhase, serving: boolean, wait?: ServerWait, } | { "state": "completed" } | { "state": "failed", reason: string, cause: Array<string>, step: FailedAt | null, log: LogText | null,
/**
 * The Server didn't answer, so it may succeed once it does. False when it
 * answered with this failure.
 */
unanswered?: boolean,
/**
 * Docker OOM-killed a process of the failed Container.
 */
out_of_memory?: OutOfMemory, cancelled?: boolean, interrupted?: boolean, } | { "state": "not_attempted" } | { "state": "unknown" } | { "state": "unrecognized" });

export type ServerStep = "admitting" | "queued" | "pulling" | "creating" | "starting" | "settling" | "rotating" | "stopping" | "removing" | "preparing_volumes" | "unrecognized";

export type ServerWait = { step: ServerStep, };

export type ServiceLineageId = string;

export type ServiceListing = {
/**
 * Its node's row: what a Sync or Never sync names the whole Service by.
 */
row: RowId,
/**
 * Where its image comes from.
 */
source: SourceKind,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * Whether Applied State holds it: a Deploy confirmed it on the Servers.
 */
applied: boolean,
/**
 * What a Deployment in flight does to it; none when none changes it.
 */
rollout: Rollout | null,
/**
 * The Service Template it was created from, if any.
 */
template: ServiceTemplate | null,
/**
 * The Services of its Environment it reads, from a variable or a file of a
 * Config it mounts: the references that order a Deploy.
 */
references?: Array<ServiceReference>, id: ServiceLineageId,
/**
 * Its name, which Setting paths address it by.
 */
name: ServiceName,
/**
 * Its Private DNS name, fixed at creation.
 */
private_dns: ServiceName, };

export type ServiceQuery = { environment: EnvironmentRef, service: ServiceName, };

export type ServiceReference = { service: ServiceLineageId,
/**
 * Sorted.
 */
keys: Array<string>, };

export type ServiceStaged = {
/**
 * The Service, as it is named after the change.
 */
service: ServiceSummary,
/**
 * The Environment, at its revision after the change.
 */
environment: EnvironmentSummary,
/**
 * What waits for a Deploy: every Setting of a new Service, or the Service itself
 * for a rename or removal. Empty when nothing changed.
 */
staged: Array<SettingPath>,
/**
 * The references to a removed Service that its removal left broken.
 */
broken?: Array<BrokenReference>, };

export type ServiceSummary = { id: ServiceLineageId,
/**
 * Its name, which Setting paths address it by.
 */
name: ServiceName,
/**
 * Its Private DNS name, fixed at creation.
 */
private_dns: ServiceName, };

export type ServiceView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * The lineage its Environment copies share.
 */
lineage: ServiceLineageId,
/**
 * Its Settings as one object, the shape `set --patch` takes. A removed Service
 * shows what is deployed.
 */
values: { [key in string]: JsonValue },
/**
 * Its Settings the next Deploy changes.
 */
changes: Array<ServiceSettingChange>,
/**
 * Its node's row: what a Sync or Never sync names the whole Service by.
 */
row: RowId,
/**
 * Where its image comes from.
 */
source: SourceKind,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * Whether Applied State holds it: a Deploy confirmed it on the Servers.
 */
applied: boolean,
/**
 * What a Deployment in flight does to it; none when none changes it.
 */
rollout: Rollout | null,
/**
 * The Service Template it was created from, if any.
 */
template: ServiceTemplate | null,
/**
 * The Services of its Environment it reads, from a variable or a file of a
 * Config it mounts: the references that order a Deploy.
 */
references?: Array<ServiceReference>, id: ServiceLineageId,
/**
 * Its name, which Setting paths address it by.
 */
name: ServiceName,
/**
 * Its Private DNS name, fixed at creation.
 */
private_dns: ServiceName, };

export type ServicesQuery = { environment: EnvironmentRef, };

export type ServicesView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * Its Services, by name.
 */
services: Array<ServiceListing>, };

export type SetBuildOrder = { build_order: BuildOrder | null, };

export type SetDefaultEnvironment = { environment: EnvironmentRef, };

export type SetEnvironmentAsks = { environment: EnvironmentRef, agent_deploys?: AskSetting, destructive_deploys?: AskSetting, };

export type SetGeneratedDomain = { environment: EnvironmentRef, service: ServiceName,
/**
 * Which of the Service's generated domains, by hostname or prefix; needed
 * only when it has several.
 */
domain?: string | null,
/**
 * Unique among the Organization's generated domains and the hostnames other
 * Namespaces publish.
 */
prefix: DomainPrefix,
/**
 * The container port it reaches: omitted keeps it, `null` follows the
 * container's `PORT`.
 */
port?: number | null,
/**
 * The Ployz login it asks for: omitted keeps it, `null` removes it.
 */
login?: ServiceRouteLogin | null, };

export type SetPrPlan = {
/**
 * The Project; omitted means the Organization's only Project.
 */
project: ProjectName | null,
/**
 * The repository, like `acme/app`: one some Service of the Project deploys from.
 */
repository: RepositoryName,
/**
 * The Environment each preview copies.
 */
start_from: EnvironmentName | null,
/**
 * The preview rule a Device or a passkey signed for these pull requests: each then gets
 * a preview of the start-from Environment, its Parent, on one Server.
 */
preview_rule?: Signed,
/**
 * The most previews open at once; 5 until set.
 */
preview_cap?: number, };

export type SetVolumeSharedWrites = { environment: EnvironmentRef, volume: VolumeName,
/**
 * On is refused while shared writes are paused; off refuses while it has more
 * than one writer.
 */
shared_writes: boolean, };

export type SetVolumeStorage = { environment: EnvironmentRef,
/**
 * The draft Volume to edit, by name.
 */
volume: VolumeName,
/**
 * Its explicit storage choice and bound.
 */
storage: VolumeKind, };

export type SettingDefault = { setting: string, default: JsonValue, apply: Apply,
/**
 * Service source kinds this Setting applies to; absent means every source.
 */
sources?: Array<SourceKind>,
/**
 * Per-source default overrides when a Setting's default depends on the Service's source kind.
 */
source_defaults?: { [key in SourceKind]?: JsonValue },
/**
 * True when the Setting's default is the Service's own name (`privateDns`).
 */
default_is_service_name?: boolean, };

export type SettingNote = {
/**
 * The Setting, as SERVICE.SETTING.
 */
path: SettingPath, note: string, };

export type SettingPath = string;

export type SettingRow = { path: SettingPath,
/**
 * Its value in Working State; `null` when it has none.
 */
value: JsonValue,
/**
 * The value `unset` restores.
 */
default: JsonValue,
/**
 * Whether a change to it waits for a Deploy.
 */
apply: Apply,
/**
 * A variable's row, which [`crate::NeverSync`] names it by.
 */
row?: RowId,
/**
 * Why its value may not act, such as push policy on a repository Ployz may not hear.
 */
note?: string, };

export type ShutDown = { id: DeploymentId, environment: EnvironmentRef,
/**
 * As [`Deploy::version`].
 */
version?: string | null,
/**
 * As [`Deploy::accept_volume_loss`]. Naming any asks a human first.
 */
accept_volume_loss?: Array<VolumeName>, };

export type Signers = { devices: Array<DeviceKey>, passkeys: Array<TrustedPasskey>, grants?: Array<TrustedGrant>, };

export type Skipped = { environment: EnvironmentId,
/**
 * Users read it: it holds no secret.
 */
reason: string, };

export type SourceCommit = { sha: CommitSha,
/**
 * The first line of its message, as GitHub says.
 */
title: string | null,
/**
 * When it was committed, as GitHub says (RFC 3339).
 */
at: string | null, };

export type SourceKind = "empty" | "uploaded" | "git" | "image" | "image_from";

export type SourceState = {
/**
 * Its name in Saved State.
 */
service: ServiceName,
/**
 * Its node ID.
 */
id: string, repository: RepositoryName, repository_id: RepositoryId, access: ServiceGitAccess, branch: BranchName, auto_deploy: boolean,
/**
 * The commit its Applied Deployment built; none before one applied it.
 */
running: SourceCommit | null,
/**
 * The branch's head as Cloud last saw it; none before it saw one.
 */
latest: SourceCommit | null,
/**
 * How far Running is from Latest; none when unknown.
 */
behind: Behind | null, };

export type SourcesQuery = { environment: EnvironmentRef, };

export type SourcesView = { environment: EnvironmentSummary, sources: Array<SourceState>,
/**
 * Each image Service that runs a tag on a public registry.
 */
images: Array<ImageFreshness>, };

export type StageHistory = { environment: EnvironmentRef, revision: Revision, action: HistoryAction, change?: string, version: string, accept_overwrite?: boolean, };

export type StageMove = {
/**
 * The new Volume's ID, also its lineage.
 */
id: VolumeId, environment: EnvironmentRef, service: ServiceName,
/**
 * The Volume it moves with; needed only when it mounts more than one.
 */
volume?: VolumeName, to: string,
/**
 * The new Volume's name; [`next_name`] of the old one when none.
 */
name?: VolumeName,
/**
 * The longest gap the move may estimate before it stops the Service; 20 s when none.
 */
max_downtime_secs?: number,
/**
 * Keep a Mirror of the new Volume on the old Server. On when unset.
 */
keep_mirror?: boolean, };

export type Staged = { key: string,
/**
 * Its path among the review's changes, while one of them lists it.
 */
path?: string, by: StagedBy,
/**
 * When, in Unix seconds.
 */
at: number, };

export type StagedBy = {
/**
 * The user's immutable id.
 */
user: string, name: Principal, agent?: StagingAgent, };

export type StagingAgent = {
/**
 * The agent as people know it, such as `Claude Code`.
 */
client: string, via: AgentVia, };

export type Start = { deployment: DeploymentId, };

export type SyncChange = "new" | "edited";

export type SyncChanges = {
/**
 * As [`SyncQuery::from`].
 */
from: EnvironmentRef,
/**
 * As [`SyncQuery::into`].
 */
into: EnvironmentRef,
/**
 * The ticked rows, each with the fingerprint it was read at.
 */
rows: Array<SyncPick>,
/**
 * A value for each ticked secret, by RowId or by name: plain text sealed at
 * once, never shown back, or a value the browser sealed for the receiver.
 */
values?: { [key in RowRef]: SecretValue }, };

export type SyncClash = { row: RowId,
/**
 * The row as it is now, with its fresh fingerprint; none when nothing is left to
 * bring in, as when the receiver holds the same value now.
 */
now: SyncRow | null, };

export type SyncPick = { row: RowId,
/**
 * [`SyncRow::fingerprint`] as read.
 */
fingerprint: string, };

export type SyncQuery = {
/**
 * The Environment whose settings come in.
 */
from: EnvironmentRef,
/**
 * The Environment they land in, in the same Project.
 */
into: EnvironmentRef, };

export type SyncRow = {
/**
 * New in `into`, or an edit of what it has.
 */
change: SyncChange,
/**
 * The row in words, such as `web TIMEOUT 30 → 60`.
 */
text: string,
/**
 * The value that comes in; a secret reads `{"secret": true}`.
 */
from: JsonValue,
/**
 * The receiver's value now; null when it has none.
 */
into: JsonValue,
/**
 * Brought in unless someone unticks it.
 */
ticked: boolean,
/**
 * The row of the new node it is in: it lands only with that row.
 */
requires: RowId | null,
/**
 * A secret: only its name comes in. Give [`SyncChanges::values`] a value for
 * it, or it arrives Not set and the receiver's deploys leave it out.
 */
secret: boolean,
/**
 * Both values as read: pass it back in [`SyncPick::fingerprint`].
 */
fingerprint: string,
/**
 * What commands name it by; stable across renames.
 */
row: RowId,
/**
 * Its Service, Volume or Config.
 */
node: NodeName,
/**
 * Whether `node` is a Service, a Volume or a Config.
 */
kind: EnvironmentNodeType,
/**
 * Where in the node: `image`, `env.KEY`, `mounts.VOLUME`, `files.PATH`, `name`; none for the
 * node itself.
 */
name: string | null, };

export type SyncSealingTarget = {
/**
 * The row as the caller named it.
 */
asked: RowRef, row: RowId,
/**
 * The receiver's Service the row lands in, by its own ID.
 */
service: string,
/**
 * The variable's name.
 */
key: string,
/**
 * The row as the Sync names it in a refusal.
 */
label: string, };

export type SyncView = { from: EnvironmentSummary, into: EnvironmentSummary,
/**
 * Each row a Sync can bring in, in row order. Settings each Environment keeps as
 * its own (sizing, domains, generated addresses, the Git branch, Volume data)
 * never are, and nothing `into` has that `from` lacks is removed.
 */
rows: Array<SyncRow>, };

export type Synced = { from: EnvironmentSummary, into: EnvironmentSummary,
/**
 * The rows that landed, as they were brought in.
 */
landed: Array<SyncRow>,
/**
 * The rows that changed on either side since they were read: none of them landed.
 */
clashed: Array<SyncClash>,
/**
 * Nodes staged in `into`'s Working State.
 */
staged: Array<NodeName>, };

export type TagPin = {
/**
 * The whole Saved image reference, repository included, so another repository is
 * another tag.
 */
tag: string, image: string, };

export type TemplateBuild = { method?: BuildMethod, dockerfilePath?: string, command?: string, };

export type TemplateCommandHealthcheck = { command: ServiceCommand, timeoutSeconds?: number, };

export type TemplateConfig = { key: string, files: Array<TemplateConfigFile>, mounts: Array<TemplateMount>, };

export type TemplateConfigFile = { name: ConfigFileName, content: string, mode?: FileMode, uid?: number, gid?: number, };

export type TemplateDomain = { hostname: Hostname, port?: number,
/**
 * Its Ployz login: `true` or its options, `false` for none. Omitted, the Service's
 * `public.login`.
 */
login?: TemplateDomainLogin, };

export type TemplateDomainChoice = { "kind": "generated" } | { "kind": "custom", hostname: Hostname, } | { "kind": "none" };

export type TemplateDomainLogin = false | TemplateLogin;

export type TemplateEnvEntry = {
/**
 * Text with `${{ service.KEY }}` references, `${{ inputs.KEY }}`, or a generated
 * secret as the whole value: `${{ secret(32, "a-zA-Z0-9") }}` for random
 * characters, `${{ uuid() }}` for a random version 4 UUID, or
 * `${{ keypair("ed25519", "PUBLIC_KEY") }}` for an Ed25519 private key whose
 * public key goes in the plain variable `PUBLIC_KEY` of this Service, which other
 * Services can reference. A keypair's optional third argument is the encoding of
 * both halves: `"base64url"` (the default, unpadded), `"base64"` or `"hex"`. Each
 * is made, and sealed, where the template is installed, never in Ployz Cloud.
 */
value: string, exported?: boolean, secret?: boolean, };

export type TemplateFeature = "repository" | "domains" | "limits" | "login" | "domain_login" | "uuid" | "healthcheck_port" | "long_healthcheck";

export type TemplateGroup = { name: string, members: Array<string>, children?: Array<TemplateGroup>, };

export type TemplateHealthcheck = TemplateHttpHealthcheck | TemplateCommandHealthcheck;

export type TemplateHttpHealthcheck = { path: string,
/**
 * None probes `public.port`, else the port the domains share, else PORT.
 */
port?: number, timeoutSeconds?: number, };

export type TemplateIndexEntry = { id: string, version: number,
/**
 * The spec's `requires`, so a picker hides what it can't install without fetching it.
 */
requires?: Array<TemplateFeature>, name: string, description: string, kind?: TemplateKind, category: string, appVersion?: string,
/**
 * The icon's path, relative to `index.json`.
 */
icon: string,
/**
 * The builds a person picks from, the default first. Empty for a template with one spec.
 */
variants?: Array<TemplateVariant>, };

export type TemplateInput = { key: string, label: string, hint?: string, kind: TemplateInputKind, required: boolean, default?: JsonValue, min?: number, max?: number, options?: Array<string>, minLength?: number, maxLength?: number,
/**
 * A regular expression the whole value must match, in the syntax Rust's `regex` and
 * JavaScript share.
 */
pattern?: string, format?: InputFormat, };

export type TemplateInputKind = "string" | "number" | "boolean" | "select" | "secret";

export type TemplateKind = "template" | "database";

export type TemplateLogin = true | ServiceRouteLogin;

export type TemplateMount = { service: string, path: string, };

export type TemplatePlanQuery = { environment: EnvironmentRef, spec: TemplateSpec, name?: string, inputs: { [key in string]: JsonValue },
/**
 * Secret input keys the caller holds locally and will seal into the returned
 * `secret_slots` before committing `batch`. Plaintext secret values are never
 * sent to `TemplatePlanQuery`.
 */
secretInputsProvided: Array<string>, domains: { [key in string]: TemplateDomainChoice }, };

export type TemplatePlanView = { environment: EnvironmentSummary, batch: Batch, secretSlots: Array<TemplateSecretSlot>, groups: Array<PlannedTemplateGroup>, postBatchDomains: Array<AddDomain>, missingSecrets: Array<MissingTemplateSecret>, services: { [key in string]: ServiceName }, volumes: { [key in string]: VolumeName }, configs: { [key in string]: ConfigName }, };

export type TemplatePublic = { port?: number, login?: TemplateLogin, };

export type TemplateSecretKind = { "kind": "generated", generator: string, } | { "kind": "user_input", inputKey: string, };

export type TemplateSecretSlot = { serviceId: ServiceLineageId, serviceName: ServiceName, envKey: string, kind: TemplateSecretKind, exported: boolean, };

export type TemplateService = { key: string, source: TemplateSource, build?: TemplateBuild, template?: ServiceTemplate, startCommand?: ServiceCommand, replaceEntrypoint?: boolean, preDeployCommand?: ServiceCommand, preDeployTimeout?: number, healthcheck?: TemplateHealthcheck, replicas?: Replicas, stopGracePeriod?: number, stopSignal?: ServiceStopSignal, restartPolicy?: ServiceRestartPolicy, public?: TemplatePublic, domains?: Array<TemplateDomain>,
/**
 * Most vCPUs each replica may use.
 */
cpuLimit?: number,
/**
 * Most memory each replica may use, in GB.
 */
memLimit?: number,
/**
 * Keys of the template's services this one starts after.
 */
after?: Array<string>, env: { [key in string]: TemplateEnvEntry }, };

export type TemplateSource = { "kind": "image", image: string, } | { "kind": "repository", repository: RepositoryName,
/**
 * None is the repository's default branch.
 */
branch?: BranchName, rootDir?: string, };

export type TemplateSpec = {
/**
 * The features a reader must implement to install this template.
 */
requires?: Array<TemplateFeature>, id?: string, version?: number,
/**
 * Which of the template's variants this spec is; none for a template without variants.
 * Its own Services' stamps name the same variant.
 */
variant?: string, appVersion?: string, name: string, description: string, kind?: TemplateKind, category: string, icon: string, inputs?: Array<TemplateInput>, services: Array<TemplateService>, volumes?: Array<TemplateVolume>, configs?: Array<TemplateConfig>, groups?: Array<TemplateGroup>, };

export type TemplateVariant = { id: string, name: string,
/**
 * One line on when to pick it.
 */
description: string,
/**
 * The variant spec's `requires`; the entry's own `requires` are the default's.
 */
requires?: Array<TemplateFeature>, };

export type TemplateVolume = { key: string, sizeGb?: number, sharedWrites?: boolean, mounts: Array<TemplateMount>, };

export type TrashQuery = Record<symbol, never>;

export type TrashView = { entries: Array<Trashed>, };

export type Trashed = { project: ProjectName,
/**
 * None when the whole Project is in Trash.
 */
environment: EnvironmentName | null,
/**
 * When it was deleted, in Unix seconds.
 */
deleted_at: number,
/**
 * When Trash deletes it for good, in Unix seconds.
 */
deletes_at: number,
/**
 * Whether its removal is still taking it off the Servers.
 */
removing: boolean, };

export type TunnelAnswer = "cluster" | "elsewhere" | "unanswered";

export type TunnelEvidence = {
/**
 * What a hostname outside the Cluster Domain's zone points its CNAME at to reach the
 * tunnel: `<tunnel id>.cfargotunnel.com`.
 */
target: Hostname,
/**
 * The hostnames Cloud fetched through DNS and Cloudflare just now, and whether a
 * Server of this Cluster answered. A hostname missing here was not looked at.
 */
reached?: Array<TunnelReach>, };

export type TunnelReach = { hostname: Hostname, answer: TunnelAnswer, };

export type TypedAddresses = {
/**
 * The variable, as SERVICE.env.KEY.
 */
path: SettingPath,
/**
 * The Services whose private addresses it types.
 */
services: Array<ServiceName>, instead: Instead, };

export type Unsigned = { service: ServiceName, needs: Needs, };

export type UploadBase = { commit: CommitSha,
/**
 * Whether the directory held changes the commit doesn't.
 */
changed: boolean, };

export type UploadDigest = string;

export type UploadedSource = { digest: UploadDigest,
/**
 * The commit the directory was checked out at, if it was a Git checkout.
 * Provenance only: it never identifies the build.
 */
base: UploadBase | null,
/**
 * Who uploaded it, as Cloud authenticated them; admission overwrites whatever a
 * caller sends. Provenance only.
 */
uploader?: Principal | null, };

export type UploadsQuery = { deployments: Array<DeploymentId>, };

export type UploadsView = { uploads: Array<HeldUpload>, };

export type VersionsQuery = { namespace: Namespace, service: ServiceName, digest: PayloadDigest,
/**
 * The image the spec runs, when it names its content: a rule's build of it may
 * stand in for a signed version.
 */
image?: string, };

export type VersionsView = { versions: Array<Signed>, rule?: RuleProof, registry_login?: SealedLogin, built?: SourceBuilt, };

export type VolumeId = string;

export type VolumeListing = {
/**
 * The Services mounting it in Working State.
 */
mounts: Array<Mount>,
/**
 * Whether a Deploy applied it, so the Servers may hold its data.
 */
deployed: boolean,
/**
 * An admitted attempt fixes the storage choice, even if it fails.
 */
storage_locked: boolean,
/**
 * An approval recorded where its data began, so only a Server that checks where a
 * copy's data began may hold one. Written only when set.
 */
born?: boolean, origin?: string,
/**
 * The size its Servers hold, for a deployed Managed Volume: what a resize moves
 * and a Deploy accepts at most. Absent for a Docker Volume or before the first
 * Deploy; `storage` is Working State's, which a staged restore may set lower.
 */
recorded_storage?: ProvisionedVolumeMaximumBytes,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * The point its data comes from, when a restore or a move made it. Written only
 * when set.
 */
restore?: RestoreListing, id: VolumeId,
/**
 * Its name, which mount paths address it by.
 */
name: VolumeName,
/**
 * Its chosen storage, including the maximum for a Provisioned Volume.
 */
storage: VolumeKind,
/**
 * Whether more than one container may write it.
 */
shared_writes: boolean, };

export type VolumeObservation = {
/**
 * The Docker Volumes asked about.
 */
sought: Array<DockerVolumeName>,
/**
 * Each one found, on the Server holding it.
 */
held: Array<DockerVolumeId>,
/**
 * Servers that did not answer, or were not asked: what they hold is unknown.
 */
unanswered: Array<MachineId>,
/**
 * Why the observer couldn't check the Servers at all: then nothing was checked.
 */
failure?: ObservationFailure, };

export type VolumeQuery = { environment: EnvironmentRef, volume: VolumeName, };

export type VolumeStaged = { volume: VolumeSummary,
/**
 * The Environment, at its revision after the change.
 */
environment: EnvironmentSummary,
/**
 * What waits for a Deploy: the Volume as `volumes.NAME`, and each mount it
 * gained or lost as `SERVICE.mounts.NAME`.
 */
staged: Array<SettingPath>, };

export type VolumeSummary = { id: VolumeId,
/**
 * Its name, which mount paths address it by.
 */
name: VolumeName,
/**
 * Its chosen storage, including the maximum for a Provisioned Volume.
 */
storage: VolumeKind,
/**
 * Whether more than one container may write it.
 */
shared_writes: boolean, };

export type VolumeView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * The lineage its Environment copies share.
 */
lineage: VolumeId,
/**
 * The Services mounting it in Working State.
 */
mounts: Array<Mount>,
/**
 * Whether a Deploy applied it, so the Servers may hold its data.
 */
deployed: boolean,
/**
 * An admitted attempt fixes the storage choice, even if it fails.
 */
storage_locked: boolean,
/**
 * An approval recorded where its data began, so only a Server that checks where a
 * copy's data began may hold one. Written only when set.
 */
born?: boolean, origin?: string,
/**
 * The size its Servers hold, for a deployed Managed Volume: what a resize moves
 * and a Deploy accepts at most. Absent for a Docker Volume or before the first
 * Deploy; `storage` is Working State's, which a staged restore may set lower.
 */
recorded_storage?: ProvisionedVolumeMaximumBytes,
/**
 * What the next Deploy does to it; none when it is deployed as it is.
 */
change: ReviewLifecycleKind | null,
/**
 * The point its data comes from, when a restore or a move made it. Written only
 * when set.
 */
restore?: RestoreListing, id: VolumeId,
/**
 * Its name, which mount paths address it by.
 */
name: VolumeName,
/**
 * Its chosen storage, including the maximum for a Provisioned Volume.
 */
storage: VolumeKind,
/**
 * Whether more than one container may write it.
 */
shared_writes: boolean, };

export type VolumesQuery = { environment: EnvironmentRef, };

export type VolumesView = {
/**
 * The Environment, at the revision read.
 */
environment: EnvironmentSummary,
/**
 * Its Volumes, by name.
 */
volumes: Array<VolumeListing>, ever_born: Array<BornVolume>, };

export type Waiting = {
/**
 * The Server's name, or its Machine ID when no Deployment here named it.
 */
server: string,
/**
 * None from a Store older than this field, whose `server` is the Machine ID.
 */
server_id?: MachineId | null, why: string, fix: Fix, };

export type WaitingService = {
/**
 * Its current name.
 */
service: ServiceName,
/**
 * What it waits on, in the planner's words; users read it.
 */
reason: string,
/**
 * The replicas the Deploy did not bring to its version, by region, when the
 * Service started in its other regions. Empty when none of it started.
 */
regions?: { [key in Region]: RegionWait }, };

export type WayBack = {
/**
 * The path to discard. `None` when another node in the draft has its type and
 * name, so its path names that node too: only a discard to Saved brings it back.
 */
path: SettingPath | null,
/**
 * True when it also drops the draft's other unsaved changes.
 */
drops_unsaved: boolean, };

export const TEMPLATE_FEATURES = ["repository", "domains", "limits", "login", "domain_login", "uuid", "healthcheck_port", "long_healthcheck"] as const satisfies readonly TemplateFeature[];
