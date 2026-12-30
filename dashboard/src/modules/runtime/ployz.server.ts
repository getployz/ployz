import "@tanstack/react-start/server-only";
import type {
  BackupBucketSet,
  BackupNowDone,
  BackupsChanged,
  ChangeBackupsRequest,
  ClusterBackups,
  ListBucketBackupsRequest,
  SetBackupBucketRequest,
  RecoverWithCopyRequest,
  SealingKeyRecovered,
  WrapRecoveryCopyRequest,
  WrapRecoveryCopyResponse,
  AccessChanged,
  MachineId,
  MachinesView,
  KeyTrustAnswer,
  MirrorAdded,
  MirrorRemoved,
  Places,
  PlacesQuery,
  VolumeSnapshots,
  VolumeSnapshotTaken,
  PrivateAccessOn,
  BackfillSealingKeyReport,
  BackfillSealingKeyRequest,
  Client,
  CloudQuery,
  LogOptions, LogEvent,
  EnrollmentAssignment,
  EnrollmentSnapshot,
  ConnectOptions,
  Connection,
  ContainerObservation,
  Drive,
  DriveReport,
  CopyObservation,
  DataLossConfirmation,
  DeployOutcome,
  DoorsChanged,
  DrainReport,
  DrainScope,
  ExecutionError,
  IngressCheck,
  MachineDetails,
  MachineTarget,
  MachineUpdate,
  MachineUpgradeAttempt,
  MachineUpgradeAttemptId,
  ObservedDataLoss,
  Patch,
  PendingJoins,
  PublishCertificateMaterialRequest,
  PushRule,
  MachineList,
  RowOp,
  RuntimeChange,
  RuntimeView,
  Signed,
  TrashEmptied,
  TrashList,
  TrashRestoredInto,
  TrashRestores,
  RemoveVolumesRequest,
  VolumeRemoval,
  VolumeSwitchReply,
  VolumeSwitchRequest,
  WatchOptions,
} from "@ployz/sdk";
import { connect as connectSdk, machineUpgradeAttemptId, pinImages, ployzVersion, RuntimeRows, SealedNames } from "@ployz/sdk";
import { Context, Data, Effect, Fiber, Layer, Option, Redacted, Schema, type Scope } from "effect";
import type { JsonValue } from "#/db/tables";
import { describeFailureCause } from "#/lib/error-message";
import { projectJsonValue } from "#/lib/json";
import { rustMachineIdSchema } from "#/lib/schema";
import { requirementFor, requirements, ServerLacks } from "#/modules/runtime/daemon-compat";
import { MissingDataLossIdentities } from "#/modules/runtime/data-loss-confirm";
import { dataLossIdentitySchema } from "#/modules/runtime/data-loss-identity";
import { RuntimeConnectionFailure } from "#/modules/runtime/runtime-connection-errors";

/** The release this SDK speaks; it needs no Machine. */
export { ployzVersion };

export { machineUpgradeAttemptId, SealedNames };

/** The error an SDK call rejects with when a Machine or the Store refuses it. */
export { RpcError } from "@ployz/sdk";

/** The digest each of `tags` runs as now, read from its registry. */
export const pinImageDigests = (tags: readonly string[]) =>
  Effect.tryPromise({
    try: () => pinImages([...tags]),
    catch: (cause) => new PloyzProviderError({ operation: "pin images", cause }),
  });

export class PloyzProviderError extends Data.TaggedError(
  "PloyzProviderError",
)<{
  readonly operation: string;
  readonly cause: unknown;
}> {}

export type PloyzSdkError =
  | PloyzProviderError
  | MissingDataLossIdentities
  | ServerLacks;

export interface PloyzSession {
  readonly logs: (options: LogOptions) => Effect.Effect<AsyncIterable<LogEvent>, PloyzSdkError>;
  readonly inspect: () => Effect.Effect<MachineDetails, PloyzSdkError>;
  readonly inspectMachine: (machine: string) => Effect.Effect<MachineDetails, PloyzSdkError>;
  readonly machineSupports: (machine: MachineTarget, capability: string) => Effect.Effect<boolean, PloyzSdkError>;
  readonly entryMachine: () => MachineId | null;
  /** What the connect confirmed about the entry's Cluster: null when it expected none. */
  readonly cluster: () => SessionCluster;
  /** Resolves to the secret `ployz1:` Management Capability for `label`. */
  readonly setManagementClient: (label: string) => Effect.Effect<string, PloyzSdkError>;
  readonly clearManagementClient: (label: string) => Effect.Effect<void, PloyzSdkError>;
  /** Where the Machine pushes its observe streams; null stops its pushes. */
  readonly setPushTarget: (url: string | null) => Effect.Effect<void, PloyzSdkError>;
  /** Name the Cluster through the entry; resolves to the name the entry now holds. */
  readonly setClusterName: (name: string) => Effect.Effect<string | null, PloyzSdkError>;
  /** The joins waiting on the entry for a person to approve them. */
  readonly pendingJoins: () => Effect.Effect<PendingJoins, PloyzSdkError>;
  /** Hand the entry a signed approval of a join waiting there. */
  readonly approveJoin: (approval: Signed) => Effect.Effect<void, PloyzSdkError>;
  readonly observeEnrollment: () => Effect.Effect<EnrollmentSnapshot, PloyzProviderError>;
  readonly register: (assignment: EnrollmentAssignment) => Effect.Effect<JsonValue, PloyzProviderError>;
  /** Take a Server out of the Cluster: its row goes and every Member refuses its key. Nothing reaches the Server. */
  readonly removeMachineMembership: (machine: MachineTarget, approval: Signed | null) => Effect.Effect<void, PloyzSdkError>;
  readonly dataLossIfMachineRemoved: (
    machine: MachineTarget,
  ) => Effect.Effect<ObservedDataLoss, PloyzSdkError>;
  readonly updateMachine: (
    machine: MachineTarget,
    update: Partial<MachineUpdate>,
  ) => Effect.Effect<void, PloyzSdkError>;
  /**
   * Drain a Server: turn its services role off, stop the selected Globals there, and move what runs there to other
   * Servers one at a time. Resolves to the report even when partial; fails only when nothing moved.
   */
  readonly drainMachine: (
    machine: MachineTarget,
    scope: DrainScope,
  ) => Effect.Effect<DrainReport, PloyzSdkError>;
  /**
   * Start the web server on a Server whose web traffic is on: waits for the Cluster to see the role, then creates or
   * starts the proxy on every Server that holds it. Resolves to what it did on each, and why one didn't start.
   */
  readonly startIngress: (machine: MachineTarget) => Effect.Effect<IngressCheck, PloyzSdkError>;
  /** Stop and remove the web server on a Server. */
  readonly stopIngress: (machine: MachineTarget) => Effect.Effect<void, PloyzSdkError>;
  /** Open `doors` (`public`, `tunnel`, or both) on every Server that takes web traffic. A `token` is sealed to the Cluster here and kept by it, not by Cloud. */
  readonly setIngressDoors: (doors: readonly string[], token?: Redacted.Redacted<string>) => Effect.Effect<DoorsChanged, PloyzSdkError>;
  /** Turn Private Access on with `authKey`, sealed to the Cluster here and kept by it, not by Cloud, or off with null. */
  readonly setPrivateAccess: (on: PrivateAccessOn | null) => Effect.Effect<AccessChanged, PloyzSdkError>;
  readonly volumePlaces: (volumes: readonly PlacesQuery[]) => Effect.Effect<Places[], PloyzSdkError>;
  readonly addMirror: (volume: PlacesQuery, to: MachineTarget) => Effect.Effect<MirrorAdded, PloyzSdkError>;
  readonly removeMirror: (volume: PlacesQuery, server: MachineTarget, approval: Signed) => Effect.Effect<MirrorRemoved, PloyzSdkError>;
  readonly trustKey: (step: Signed) => Effect.Effect<KeyTrustAnswer[], PloyzSdkError>;
  readonly removeKey: (step: Signed, machine: MachineId) => Effect.Effect<KeyTrustAnswer, PloyzSdkError>;
  readonly snapshotVolume: (machine: MachineTarget, dockerVolume: string, request: string) => Effect.Effect<VolumeSnapshotTaken, PloyzSdkError>;
  readonly listSnapshots: (machine: MachineTarget, dockerVolume: string) => Effect.Effect<VolumeSnapshots, PloyzSdkError>;
  readonly listBucketBackups: (machine: MachineTarget, request: ListBucketBackupsRequest) => Effect.Effect<ClusterBackups, PloyzSdkError>;
  readonly changeBackups: (machine: MachineTarget, request: ChangeBackupsRequest) => Effect.Effect<BackupsChanged, PloyzSdkError>;
  readonly backupNow: (machine: MachineTarget, volume: string) => Effect.Effect<BackupNowDone, PloyzSdkError>;
  readonly setBackupBucket: (machine: MachineTarget, request: SetBackupBucketRequest) => Effect.Effect<BackupBucketSet, PloyzSdkError>;
  /** One Server's Trash as it lists it now. */
  readonly listTrash: (machine: MachineTarget) => Effect.Effect<TrashList, PloyzSdkError>;
  /** Restore each entry a person's passkey approved on `machine`; each refused entry is one of the result's failures. */
  readonly restoreTrash: (machine: MachineTarget, approval: Signed) => Effect.Effect<TrashRestores, PloyzSdkError>;
  /** Restore one Trash entry on `machine` into a new Volume approved by a person's passkey. */
  readonly restoreTrashInto: (machine: MachineTarget, bound: number, approval: Signed) => Effect.Effect<TrashRestoredInto, PloyzSdkError>;
  /** Empty exactly the entries a person's passkey approved on `machine`. */
  readonly emptyTrash: (machine: MachineTarget, approval: Signed) => Effect.Effect<TrashEmptied, PloyzSdkError>;
  /** Remove Docker Volumes on target Machines (moves plugin-managed roots into Trash when not in use). */
  readonly removeVolumes: (request: RemoveVolumesRequest) => Effect.Effect<VolumeRemoval[], PloyzSdkError>;
  /** Carry the Cluster’s existing Sealing Key to Members that lack it. */
  readonly backfillSealingKey: (request: BackfillSealingKeyRequest) => Effect.Effect<BackfillSealingKeyReport, PloyzSdkError>;
  readonly wrapRecoveryCopy: (
    machine: MachineTarget,
    request: WrapRecoveryCopyRequest,
  ) => Effect.Effect<WrapRecoveryCopyResponse, PloyzSdkError>;
  readonly recoverWithCopy: (
    machine: MachineTarget,
    request: RecoverWithCopyRequest,
  ) => Effect.Effect<SealingKeyRecovered, PloyzSdkError>;
  /**
   * Ask one Server to Upgrade; resending it with the same attempt ID is the poll.
   */
  readonly requestMachineUpgrade: (
    machine: MachineTarget,
    attemptId: MachineUpgradeAttemptId,
    release: string,
  ) => Effect.Effect<MachineUpgradeAttempt, PloyzSdkError>;
  readonly volumeSwitch: <R extends VolumeSwitchRequest>(
    machine: MachineTarget,
    request: R,
  ) => Effect.Effect<VolumeSwitchReply<R["command"]>, PloyzSdkError>;
  readonly inspectContainer: (
    machine: MachineTarget,
    container: string,
  ) => Effect.Effect<{ readonly container: ContainerObservation }, PloyzSdkError>;
  /**
   * Describes only the Services in `readable` Namespaces, or every Service when null. A logs ask scrubs Container
   * values under the `sealed` names, or every value when null.
   */
  readonly agentAsk: (query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) => Effect.Effect<unknown, PloyzSdkError>;
  readonly observeService: (namespace: string, service: string) => Effect.Effect<ServiceCopies, PloyzSdkError>;
  /** The Containers of `namespace` that each Server lists itself, and the Servers that didn't answer. */
  readonly observeNamespace: (namespace: string) => Effect.Effect<NamespaceContainers, PloyzSdkError>;
  /** The specs `namespace`'s copies run, Sealed values as ciphertext, and whether every Server answered. */
  readonly installedSpecs: (namespace: string) => Effect.Effect<InstalledSpecs, PloyzSdkError>;
  /** The hosts of the registries the Cluster keeps a login for. */
  readonly registryLogins: () => Effect.Effect<readonly string[], PloyzSdkError>;
  readonly removeRegistryLogin: (host: string) => Effect.Effect<void, PloyzSdkError>;
  /** The digest a private tag names now, read by the entry with the login the Cluster keeps. */
  readonly resolveImage: (tag: string) => Effect.Effect<Awaited<ReturnType<Client["resolveImage"]>>, PloyzSdkError>;
  /** The part of `staged` the Servers already run, whoever deployed it: none while a Deploy runs there or a Server is silent. */
  readonly alreadyRuns: (staged: Patch) => Effect.Effect<Patch, PloyzSdkError>;
  /** Every copy of every Volume the Cluster's Servers hold, read over this session. */
  readonly observeCopies: () => Effect.Effect<CopyObservation, PloyzSdkError>;
  readonly stopContainer: (machine: string, container: string) => Effect.Effect<void, PloyzSdkError>;
  /** How a started Container ended up: past its healthcheck and serving, unconfirmed, or failing its healthcheck. */
  readonly startContainer: (machine: string, container: string) => Effect.Effect<"serving" | "unconfirmed" | "unhealthy", PloyzSdkError>;
  /** Stops and starts one Container, then waits until every web server sends it requests again. */
  readonly restartContainer: (machine: string, container: string) => Effect.Effect<"serving" | "unconfirmed" | "unhealthy", PloyzSdkError>;
  readonly removeContainer: (machine: string, container: string) => Effect.Effect<void, PloyzSdkError>;
  readonly copyContainerImage: (
    source: MachineTarget,
    container: string,
    dest: MachineTarget,
  ) => Effect.Effect<void, PloyzSdkError>;
  /** What removing Namespace `namespace`, its Volumes included, deletes. */
  readonly dataLossIfNamespaceDestroyed: (namespace: string) => Effect.Effect<ObservedDataLoss, PloyzSdkError>;
  /** Remove Namespace `namespace` from every Server, its Volumes included, accepting exactly `confirmDataLoss`. */
  readonly destroyNamespace: (
    namespace: string,
    confirmDataLoss: DataLossConfirmation,
  ) => Effect.Effect<DeployOutcome<ExecutionError>, PloyzSdkError>;
  readonly publishCertificateMaterial: (
    request: PublishCertificateMaterialRequest,
  ) => Effect.Effect<void, PloyzSdkError>;
  /** Every Machine the entry lists, from `ListMachines`, which an entry without runtime rows serves too. */
  readonly listMachines: () => Effect.Effect<MachineList, PloyzSdkError>;
  /** Run one ask of the deploy driver to its end. */
  readonly drive: (drive: Drive) => Effect.Effect<DriveReport, PloyzSdkError>;
  /** The rules the Servers hold that deploy each push to a branch, with the names of the Services each ships. */
  readonly pushRules: () => Effect.Effect<readonly PushRule[], PloyzSdkError>;
  /** `ployz.runtime.changes.v1` as it comes: a snapshot, the rows, ready, then row ops. */
  readonly changes: (
    options?: WatchOptions,
  ) => Effect.Effect<AsyncIterable<RuntimeChange>, RuntimeConnectionFailure>;
  /**
   * The Cluster's runtime rows, folded to ready, or with `settle`, on until `settle` holds (see `foldRuntimeRows`).
   * `observe` sees the ops of each message that changed the rows, and can read the Machine rows they left.
   */
  readonly runtimeRows: (
    timeoutMs: number,
    settle?: Settle,
    observe?: ObserveRows,
  ) => Effect.Effect<RuntimeView, RuntimeConnectionFailure>;
}

/** Which rows a read waits for: the first `settled` holds for, for up to `patienceMs` in all. */
export type Settle = { readonly settled: (view: RuntimeView) => boolean; readonly patienceMs: number };

/** The fold of one stream of runtime changes, as the SDK's `RuntimeRows` folds it. */
export type RuntimeRowsFold = Pick<RuntimeRows, "apply" | "ready" | "view" | "machines">;

/**
 * `machines` reads the fold's Machine rows after `ops`. `live`, from a fold that stays open, says whether they are still
 * the Cluster's now.
 */
export type ObserveRows = (ops: readonly RowOp[], machines: () => MachinesView, live?: () => boolean) => void;

export type ServiceCopies = Awaited<ReturnType<Client["observeService"]>>;
export type NamespaceContainers = Awaited<ReturnType<Client["observeNamespace"]>>;
export type InstalledSpecs = Awaited<ReturnType<Client["installedSpecs"]>>;
/** What a connect that expected a Cluster confirmed about it: null when it expected none. */
export type SessionCluster = ReturnType<Client["cluster"]>;

type SharedConnectOptions = Omit<
  Extract<ConnectOptions, { readonly connections: readonly Connection[] }>,
  "signal"
>;

type PloyzBindings = {
  readonly connect: (options: ConnectOptions) => Promise<Client>;
  /** A fresh fold of runtime changes; the SDK's by default. */
  readonly rows?: () => RuntimeRowsFold;
};

/** Why a bound cut a close, such as `ClusterOutOfTime`, or a plain error a bound failed with. */
export type CloseCut = { readonly _tag: string } | Error;

/**
 * How a session closes when its scope does. `closeWithin` bounds the close for a short-lived caller (pass `clusterRead`
 * to spend Cluster time on it): a close it cuts aborts the connection and goes on in the background. Without it, the
 * scope waits for the close.
 */
export type PloyzSessionClose = {
  readonly closeWithin?: (close: Effect.Effect<void>) => Effect.Effect<void, CloseCut>;
};

export interface PloyzService {
  readonly connect: (
    options: SharedConnectOptions,
    close?: PloyzSessionClose,
  ) => Effect.Effect<PloyzSession, PloyzProviderError, Scope.Scope>;
  /** A fresh fold of runtime changes, for a reader that folds a session's `changes` itself. */
  readonly rows: () => RuntimeRowsFold;
}

export class Ployz extends Context.Service<Ployz, PloyzService>()(
  "ployz/Ployz",
) {}

const UnconfirmedDataLossDetails = Schema.Struct({
  missing: Schema.Array(dataLossIdentitySchema),
});
const UnconfirmedDataLossError = Schema.Struct({
  code: Schema.Literal("invalid_argument"),
  message: Schema.String,
  details: UnconfirmedDataLossDetails,
});

function missingDataLossFromSdkError(cause: unknown) {
  const decoded = Schema.decodeUnknownOption(UnconfirmedDataLossError)(cause);
  if (
    Option.isNone(decoded) ||
    decoded.value.details.missing.length === 0
  ) return null;
  return new MissingDataLossIdentities(decoded.value.details.missing);
}

/** A refusal naming a capability: the daemon behind `target` does not serve it. Cloud addresses Machines by id. */
const LackedCapabilityError = Schema.Struct({
  code: Schema.Literal("unsupported"),
  details: Schema.Struct({ capability: Schema.String, target: Schema.String }),
});

function serverLacksFromSdkError(cause: unknown) {
  const decoded = Schema.decodeUnknownOption(LackedCapabilityError)(cause);
  return Option.isSome(decoded) ? new ServerLacks({ machineId: decoded.value.details.target, capability: decoded.value.details.capability }) : null;
}

const decodeMachineId = Schema.decodeUnknownOption(rustMachineIdSchema);

export function entryLackingRuntimeRows(error: Error) {
  const lack = error instanceof RuntimeConnectionFailure ? serverLacksFromSdkError(error.cause) : null;
  return lack?.capability === requirements.runtimeChanges.capability ? Option.getOrNull(decodeMachineId(lack.machineId)) : null;
}

export function asSdkFailure(operation: string, cause: unknown): PloyzSdkError {
  const missingDataLoss = missingDataLossFromSdkError(cause);
  if (missingDataLoss !== null) return missingDataLoss;
  const lack = serverLacksFromSdkError(cause);
  if (lack !== null) return lack;
  if (cause instanceof MissingDataLossIdentities || cause instanceof ServerLacks) return cause;
  if (cause instanceof PloyzProviderError) return cause;
  return new PloyzProviderError({ operation, cause });
}

/** The code of the runtime's RPC error a failure carries, such as "not_found"; undefined for any other failure. */
export function rpcErrorCode(error: PloyzSdkError) {
  return rpcCode("cause" in error ? error.cause : undefined);
}

function rpcCode(cause: unknown) {
  const rpc = Schema.decodeUnknownOption(Schema.Struct({ code: Schema.String }))(cause);
  return Option.isSome(rpc) ? rpc.value.code : undefined;
}

const OlderProtocol = Schema.Union([
  Schema.Struct({ details: Schema.Struct({ management_protocol: Schema.Literal("older") }) }),
  // When several connections fail, the older Server's refusal survives only in the message.
  Schema.Struct({ message: Schema.String.check(Schema.isIncludes("can't reach through the relay")) }),
]);

/** Whether a connect failed on a Server too old to manage through the relay, which only an upgrade over SSH reaches. */
export function speaksOlderProtocol(error: PloyzSdkError) {
  return Schema.is(OlderProtocol)("cause" in error ? error.cause : undefined);
}

// The refusal's text, even when several connections fail: its connect error has no details.
const PredatesSealing = Schema.Struct({ message: Schema.String.check(Schema.isIncludes("which can't show which Cluster it belongs to. Upgrade it")) });

/** Whether a connect failed on a Server too old to show which Cluster it is in, which only its upgrade lets Cloud use. */
export function predatesSealing(error: PloyzSdkError) {
  return Schema.is(PredatesSealing)("cause" in error ? error.cause : undefined);
}

const LacksClusterKey = Schema.Struct({ message: Schema.String.check(Schema.isIncludes("can't show which Cluster it belongs to")) });

/** Whether a connect failed on a Server that answers but holds no Sealing Key yet, so can't show which Cluster it is in. */
export function lacksClusterKey(error: PloyzSdkError) {
  return Schema.is(LacksClusterKey)("cause" in error ? error.cause : undefined);
}

const ManagementClientCleared = Schema.Struct({
  code: Schema.Literal("unauthenticated"),
  details: Schema.Struct({ management_client: Schema.Literal("cleared") }),
});

/** Whether a connect failed on a Server that confirmed the Management Client it was given was cleared. */
export function managementClientCleared(error: PloyzSdkError) {
  return error._tag === "PloyzProviderError" && error.operation === "connect" && Schema.is(ManagementClientCleared)(error.cause);
}

/** The message of the runtime's RPC error a failure carries; undefined for any other failure. */
export function rpcErrorMessage(error: PloyzSdkError) {
  const rpc = Schema.decodeUnknownOption(Schema.Struct({ message: Schema.String }))("cause" in error ? error.cause : undefined);
  return Option.isSome(rpc) ? rpc.value.message : undefined;
}

const Conflict = Schema.Struct({ code: Schema.Literal("conflict") });

export function refusedByClusterState(error: PloyzSdkError) {
  return Schema.is(Conflict)("cause" in error ? error.cause : undefined);
}

/** What the Engine said when it refused. */
export function refusalWords(error: PloyzSdkError) {
  const message = (rpcErrorMessage(error) ?? error.message).trim();
  return message.length > 0 ? message : "Your servers didn't answer.";
}

/** A failure as one sentence; a Server the call reached is named from `servers` when its daemon lacks the step. */
export function sdkFailureMessage(error: PloyzSdkError, servers: readonly { readonly id: string; readonly name: string }[] = []) {
  if (error instanceof ServerLacks) {
    const requirement = requirementFor(error.capability);
    const server = servers.find((candidate) => candidate.id === error.machineId)?.name ?? "one of your Servers";
    return requirement === null ? `This step needs a newer Ployz on ${server}.` : `${requirement.feature} ${requirement.plural ? "need" : "needs"} a newer Ployz on ${server}.`;
  }
  const cause = "cause" in error ? error.cause : error;
  const rpc = Schema.decodeUnknownOption(Schema.Struct({ code: Schema.String, message: Schema.String }))(cause);
  return Option.isSome(rpc) ? `${rpc.value.code}: ${rpc.value.message}` : describeFailureCause(cause);
}

function sdkPromise<A>(operation: string, run: (signal: AbortSignal) => Promise<A>) {
  return Effect.tryPromise({
    try: run,
    catch: (cause) => asSdkFailure(operation, cause),
  });
}

function wrapClient(client: Client, rows: () => RuntimeRowsFold): PloyzSession {
  return {
    logs: (options) => Effect.try({ try: () => client.runtime.logs(options), catch: (cause) => asSdkFailure("logs", cause) }),
    inspect: () => sdkPromise("inspect", () => client.inspect()),
    inspectMachine: (machine) => sdkPromise("inspect machine", () => client.inspectMachine(machine)),
    machineSupports: (machine, capability) => sdkPromise("describe machine", () => client.machineSupports(machine, capability)),
    entryMachine: () => client.entryMachine(),
    cluster: () => client.cluster(),
    setManagementClient: (label) => sdkPromise("set Management Client", () => client.setManagementClient(label)),
    clearManagementClient: (label) => sdkPromise("clear Management Client", () => client.clearManagementClient(label)),
    setPushTarget: (url) => sdkPromise("set push target", () => client.setPushTarget(url)),
    setClusterName: (name) => sdkPromise("set cluster name", () => client.setClusterName(name)),
    pendingJoins: () => sdkPromise("read pending joins", () => client.pendingJoins()),
    approveJoin: (approval) => sdkPromise("approve join", () => client.approveJoin(approval)),
    observeEnrollment: () => Effect.tryPromise({
      try: () => client.observeEnrollment(),
      catch: (cause) => new PloyzProviderError({ operation: "observe enrollment", cause }),
    }),
    register: (assignment) => Effect.tryPromise({
      try: async () => {
        const json = projectJsonValue(await client.register(assignment));
        if (json === undefined) throw new Error("Invalid registration response");
        return json;
      },
      catch: (cause) => new PloyzProviderError({ operation: "register", cause }),
    }),
    removeMachineMembership: (machine, approval) =>
      sdkPromise("remove machine membership", () => client.removeMachineMembership(machine, approval)),
    dataLossIfMachineRemoved: (machine) =>
      sdkPromise("load machine data loss", () =>
        client.dataLossIfMachineRemoved(machine),
      ),
    dataLossIfNamespaceDestroyed: (namespace) =>
      sdkPromise("load namespace data loss", () => client.dataLossIfNamespaceDestroyed(namespace, true)),
    destroyNamespace: (namespace, confirmDataLoss) =>
      sdkPromise("remove namespace", () => client.destroyNamespace(namespace, confirmDataLoss, true)),
    updateMachine: (machine, update) =>
      sdkPromise("update machine", () =>
        client.updateMachine(machine, update).then(() => undefined),
      ),
    drainMachine: (machine, scope) =>
      sdkPromise("drain machine", () => client.drainMachine(machine, scope)),
    startIngress: (machine) => sdkPromise("start ingress", () => client.startIngress(machine)),
    stopIngress: (machine) => sdkPromise("stop ingress", () => client.stopIngress(machine)),
    setIngressDoors: (doors, token) =>
      sdkPromise("set ingress doors", () => client.setIngressDoors([...doors], token === undefined ? undefined : Redacted.value(token))),
    setPrivateAccess: (on) => sdkPromise("set private access", () => client.setPrivateAccess(on)),
    volumePlaces: (volumes) => sdkPromise("volume places", () => client.volumePlaces(volumes)),
    addMirror: (volume, to) => sdkPromise("add mirror", () => client.addMirror(volume, to)),
    removeMirror: (volume, server, approval) => sdkPromise("remove mirror", () => client.removeMirror(volume, server, approval)),
    trustKey: (step) => sdkPromise("trust key", () => client.trustKey(step)),
    removeKey: (step, machine) => sdkPromise("remove key", () => client.removeKey(step, machine)),
    snapshotVolume: (machine, name, request) =>
      sdkPromise("snapshot volume", () => client.snapshotVolume(machine, { name, ask: { kind: "manual", request } })),
    listSnapshots: (machine, dockerVolume) => sdkPromise("list snapshots", () => client.listSnapshots(machine, dockerVolume)),
    listBucketBackups: (machine, request) => sdkPromise("list bucket backups", () => client.listBucketBackups(machine, request)),
    changeBackups: (machine, request) => sdkPromise("change backups", () => client.changeBackups(machine, request)),
    backupNow: (machine, volume) => sdkPromise("back up now", () => client.backupNow(machine, { volume })),
    setBackupBucket: (machine, request) => sdkPromise("set backup bucket", () => client.setBackupBucket(machine, request)),
    listTrash: (machine) => sdkPromise("list trash", () => client.listTrash(machine)),
    restoreTrash: (machine, approval) => sdkPromise("restore trash", () => client.restoreTrash(machine, approval)),
    restoreTrashInto: (machine, bound, approval) => sdkPromise("restore trash into", () => client.restoreTrashInto(machine, bound, approval)),
    emptyTrash: (machine, approval) => sdkPromise("empty trash", () => client.emptyTrash(machine, approval)),
    removeVolumes: (request) => sdkPromise("remove volumes", () => client.removeVolumes(request)),
    volumeSwitch: (machine, request) =>
      sdkPromise("volume switch", () => client.volumeSwitch(machine, request)),
    inspectContainer: (machine, container) =>
      sdkPromise("inspect container", () => client.inspectContainer(machine, container)),
    agentAsk: (query, readable, sealed) => sdkPromise("agent ask", () => client.agentAsk(query, readable, sealed)),
    observeService: (namespace, service) => sdkPromise("observe service", () => client.observeService(namespace, service)),
    observeNamespace: (namespace) => sdkPromise("observe namespace", () => client.observeNamespace(namespace)),
    installedSpecs: (namespace) => sdkPromise("read installed specs", () => client.installedSpecs(namespace)),
    alreadyRuns: (staged) => sdkPromise("read what already runs", () => client.alreadyRuns(staged)),
    registryLogins: () => sdkPromise("list registry logins", () => client.registryLogins()),
    removeRegistryLogin: (host) => sdkPromise("remove registry login", () => client.removeRegistryLogin(host)),
    resolveImage: (tag) => sdkPromise("resolve image", () => client.resolveImage(tag)),
    observeCopies: () => sdkPromise("observe copies", () => client.observeCopies()),
    stopContainer: (machine, container) => sdkPromise("stop container", () => client.stopContainer(machine, container)),
    startContainer: (machine, container) => sdkPromise("start container", () => client.startContainer(machine, container)),
    restartContainer: (machine, container) => sdkPromise("restart container", () => client.restartContainer(machine, container)),
    removeContainer: (machine, container) => sdkPromise("remove container", () => client.removeContainer(machine, container)),
    copyContainerImage: (source, container, dest) =>
      sdkPromise("copy container image", () => client.copyContainerImage(source, container, dest)),
    backfillSealingKey: (request) => sdkPromise("backfill sealing key", () => client.backfillSealingKey(request)),
    wrapRecoveryCopy: (machine, request) =>
      sdkPromise("wrap recovery copy", () => client.wrapRecoveryCopy(machine, request)),
    recoverWithCopy: (machine, request) =>
      sdkPromise("recover with copy", () => client.recoverWithCopy(machine, request)),
    requestMachineUpgrade: (machine, attemptId, release) =>
      sdkPromise("request machine upgrade", () => client.requestMachineUpgrade(machine, { attempt_id: attemptId, release })),
    publishCertificateMaterial: (request) =>
      sdkPromise("publish certificate material", () => client.publishCertificateMaterial(request).then(() => undefined)),
    listMachines: () => sdkPromise("list machines", () => client.listMachines()),
    drive: (drive) => sdkPromise("drive", () => client.drive(drive)),
    pushRules: () => sdkPromise("push rules", () => client.pushRules()),
    changes: (options) => Effect.try({
      try: () => client.runtime.changes(options),
      catch: (cause) => new RuntimeConnectionFailure({ cause }),
    }),
    runtimeRows: (timeoutMs, settle, observe) =>
      foldRuntimeRows((options) => client.runtime.changes(options), rows(), timeoutMs, settle, observe),
  };
}

/** Hand each change of `changes` to `apply` until the stream ends; fails with what the stream failed with. */
export const followChanges = (changes: AsyncIterable<RuntimeChange>, apply: (change: RuntimeChange) => void) =>
  Effect.tryPromise({
    try: async () => {
      for await (const change of changes) apply(change);
    },
    catch: (cause) => cause,
  });

/**
 * The rows of one changes stream, folded with `rows` until ready, failing when they aren't within `timeoutMs`. Only
 * that timeout and an unavailable transport are waitable; an error the Cluster answered with, such as an entry without
 * the capability, a stream that broke its order, or one it ended before ready, is not. With `settle`, it folds on to the
 * first rows `settle.settled` holds for, and once `settle.patienceMs` passed, or the stream ended, answers the latest
 * rows instead: the caller weighs rows that never settled.
 */
export function foldRuntimeRows(
  changes: (options: { readonly signal: AbortSignal }) => AsyncIterable<RuntimeChange>,
  rows: RuntimeRowsFold,
  timeoutMs: number,
  settle?: Settle,
  observe?: ObserveRows,
) {
  const settled = settle?.settled ?? (() => true);
  let latest: RuntimeView | undefined;
  const timedOut = new RuntimeConnectionFailure({ cause: new Error("Runtime rows timed out"), waitable: true });
  return Effect.tryPromise({
    try: async (signal) => {
      for await (const change of changes({ signal })) {
        const ops = rows.apply(change);
        if (ops.length > 0) observe?.(ops, () => rows.machines());
        if (!rows.ready()) continue;
        // The view is read only when the rows changed, so a stream of no-op changes costs no copy.
        if (latest !== undefined && ops.length === 0) continue;
        latest = rows.view();
        if (settled(latest)) return latest;
      }
      if (latest !== undefined) return latest;
      throw new Error("Runtime changes ended before the rows were ready");
    },
    catch: (cause) => new RuntimeConnectionFailure({ cause, waitable: rpcCode(cause) === "unavailable" }),
  }).pipe(
    Effect.timeoutOrElse({
      duration: Math.max(timeoutMs, settle?.patienceMs ?? 0),
      orElse: () => latest === undefined ? Effect.fail(timedOut) : Effect.succeed(latest),
    }),
  );
}

function closeSession(session: Client) {
  return Effect.tryPromise({
    try: () => session.close(),
    catch: (cause) => new PloyzProviderError({ operation: "close", cause }),
  }).pipe(
    Effect.tapError((error) =>
      Effect.logError("The Ployz session finalizer failed.", error),
    ),
    Effect.ignore,
  );
}

/** The warning for a close its bound cut: only running out of Cluster time is "in time". */
export function closeCutWarning(cut: CloseCut) {
  if ("_tag" in cut && cut._tag === "ClusterOutOfTime") return "The Ployz session didn't close in time, so its connection was aborted.";
  const failure = "_tag" in cut ? cut._tag : cut.message || cut.name;
  return `The Ployz session's close failed with ${failure}, so its connection was aborted.`;
}

function closeSessionWithin(
  session: Client,
  controller: AbortController,
  closeWithin: NonNullable<PloyzSessionClose["closeWithin"]>,
) {
  return Effect.forkDetach(closeSession(session)).pipe(
    Effect.flatMap((closing) => closeWithin(Fiber.join(closing))),
    Effect.catch((error) => Effect.sync(() => controller.abort()).pipe(
      Effect.andThen(Effect.logWarning(closeCutWarning(error))),
    )),
  );
}

export function makePloyzLayer(bindings: PloyzBindings) {
  const rows = bindings.rows ?? (() => new RuntimeRows());
  return Layer.succeed(Ployz, {
    rows,
    connect: (options, { closeWithin } = {}) =>
      Effect.gen(function* () {
        const controller = yield* Effect.acquireRelease(
          Effect.sync(() => new AbortController()),
          (controller) => Effect.sync(() => controller.abort()),
        );
        return yield* Effect.acquireRelease(
          Effect.tryPromise({
            try: (signal) => bindings.connect({
              ...options,
              signal: AbortSignal.any([signal, controller.signal]),
            }),
            catch: (cause) =>
              new PloyzProviderError({ operation: "connect", cause }),
          }),
          (session) => closeWithin === undefined ? closeSession(session) : closeSessionWithin(session, controller, closeWithin),
          { interruptible: true },
        ).pipe(Effect.map((client) => wrapClient(client, rows)));
      }),
  });
}

export const PloyzLive = makePloyzLayer({
  connect: connectSdk,
});
