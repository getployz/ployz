import type * as native from "./generated/native";
import type {
  ConfigQuery,
  ConfigTrusted,
  ConfigView,
  BuildStatus,
  GithubSettled,
  DeployEvent,
  DeployIntent,
  DeployOutcome,
  DeployPreview,
  DialTiming,
  ExecutionError,
  PruneTarget,
  MachineId,
  MachineTarget,
  ObservedDataLoss,
  DataLossConfirmation,
  Namespace,
  RpcError as RpcErrorPayload,
  RpcErrorCode,
  RuntimeWatchView,
  RuntimeChange,
  RowOp,
  RowKind,
  MachineRow,
  MachineObservation,
  ContainerObservation,
  DockerVolume,
  CertificateObservation,
  ServiceObservation,
  BuildConcurrency,
  Timestamp,
  LiveLogRecord,
  InspectVolumeCopyRequest,
  SeedCopyRequest,
  SeedVolumeRequest,
  SetVolumeCopyReply,
  SetVolumeCopyRequest,
  SetVolumeSizeReply,
  SetVolumeSizeRequest,
  VolumeCopyView,
} from "./generated/payloads";
export * from "./generated/payloads";
export type { CapabilityName } from "./generated/capabilities";
export {
  agentCloudCall,
  agentResume,
  agentStart,
  agentTools,
  allocateEnrollment,
  machineUpgradeAttemptId,
  observeCopies,
  observePreviewHomes,
  observeRunning,
  observeSigners,
  observeVolumes,
  pinImages,
  ployzVersion,
  SealedNames,
} from "./generated/native";
export type { NamesRead } from "./generated/native";

/** One request `Client.volumeSwitch` sends: a Volume copy verb and its payload. */
export type VolumeSwitchRequest =
  | { command: "inspect_volume_copy"; payload: InspectVolumeCopyRequest }
  | { command: "seed_volume"; payload: SeedVolumeRequest }
  | { command: "seed_copy"; payload: SeedCopyRequest }
  | { command: "set_volume_copy"; payload: SetVolumeCopyRequest }
  | { command: "set_volume_size"; payload: SetVolumeSizeRequest };

/** The reply payload of one Volume copy verb. */
export type VolumeSwitchReply<C extends VolumeSwitchRequest["command"]> = C extends "set_volume_copy"
  ? SetVolumeCopyReply
  : C extends "set_volume_size"
    ? SetVolumeSizeReply
    : VolumeCopyView;

/** Same serialized descriptors as CLI contexts. Backend only: Management is an admin capability. */
export type Connection = (
  | { readonly management: string }
  | { readonly ssh: string; readonly ssh_key_file?: string }
  | { readonly tcp: string }
  | { readonly unix: string }
) & {
  readonly machine_id?: MachineId;
  /** The Server's name, where Cloud knows it: a failed connection names the Server by it. */
  readonly name?: string;
};
export type ConnectOptions = {
  readonly connections: readonly Connection[];
  /** Cancels connection establishment and closes the resulting session. */
  readonly signal?: AbortSignal;
  /** Total connection/session lifetime budget; close cancels this timer. */
  readonly timeoutMs?: number;
  /** Receives the optional safe stage record even when the caller stops waiting. */
  readonly onDialTiming?: (timing: DialTiming) => void;
  /** Match the caller's sample decision; slow and failed dials still emit. */
  readonly sampleDialTiming?: boolean;
  /** Opaque random value shared by one Cloud dial's timing records. */
  readonly dialCorrelation?: string;
  /**
   * Keep only an entry whose Cluster holds this Sealing public key (base64). An entry in another
   * Cluster is left and the dial tries the next connection. One holding no key is left too, unless
   * `allowUnverified`. Absent or null: any entry, as before.
   */
  readonly expect?: { readonly sealingPublicKey: string; readonly allowUnverified?: boolean } | null;
};

export type WatchOptions = {
  readonly signal?: AbortSignal;
};

export type LogFilter = {
  namespace?: string; serviceId?: string; serviceName?: string; deploymentId?: string;
  machineId?: string; containerId?: string; kind?: "service_container" | "pre_deploy_hook";
};
/** What a line says about itself; a line that says nothing is `info`, stderr included. */
export type LogLevel = "error" | "warn" | "info" | "debug";
/** A line shows as text, or as `hidden` when it couldn't be checked for Sealed values. */
export type LogRecord = LiveLogRecord & { id: string };
/** `capability` names what the Server lacks. */
export type LogSourceError = {
  type: "source_error"; machineId: string; containerId: string; message: string;
  code?: RpcErrorCode; capability?: string;
};
/** A container whose source failed has left the Runtime Watch; nothing more will come from it. */
export type LogSourceGone = { type: "source_gone"; machineId: string; containerId: string };
export type LogEvent = { type: "record"; record: LogRecord } | LogSourceError | LogSourceGone;
/** `sealed` names the values every line is scrubbed of; one per request, fed from the Store. */
export type LogOptions = WatchOptions & { sealed: native.SealedNames; filter?: LogFilter; tail?: number; follow?: boolean };

export type ConfirmOptions = WatchOptions & {
  deploymentId?: string;
  /** "auto" (default) cleans up after the Outcome, before `finished` settles. "manual" leaves it to `pruneImages(pruneTargets)`. */
  imageCleanup?: "auto" | "manual";
};

export type RunOptions = WatchOptions;

/**
 * `unanswered` holds when no Machine sent the failure: the dial failed, or the call went out and no status came back.
 * `targetUnreached` holds when the call's entry Machine could not dial its target, so the target never got it; such a call
 * is not `unanswered`. An entry Machine too old to say so leaves `targetUnreached` false and `unanswered` true.
 */
export declare const RpcError: {
  new (
    error: RpcErrorPayload & { unanswered?: boolean; targetUnreached?: boolean },
    options?: ErrorOptions,
  ): Error & RpcErrorPayload & { readonly unanswered: boolean; readonly targetUnreached: boolean; readonly dialTiming?: DialTiming };
};

/** Private build evidence; never proof that content still exists on a Machine. */
export type BuildReceipt = {
  fingerprint: string;
  /** The variables the build read: every one, or an uploaded Dockerfile's declared `ARG`s. */
  variables: "all" | { declared: string[] };
  image: { reference: string; tags: string[]; platforms: string[]; location: string };
  machine_id: MachineId;
};
export type BuildReceipts = Record<string, BuildReceipt>;

export type PreparedDeploy = DeployPreview & {
  readonly buildReceipts: BuildReceipts;
  readonly noop: boolean;
  /** Image Cleanup scope as plain data, for a later `pruneImages`. */
  readonly pruneTargets: PruneTarget[];
  /** Release unconfirmed retained image resources. */
  close(): void;
  confirm(options?: ConfirmOptions): RunningDeploy;
};

/** Backend-only input. Checkout paths are repository roots, keyed by config.privateDns. */
export type PreparationInput = {
  deployment: {
    namespace: string;
    selected?: import("./generated/payloads").ServiceAttempt[];
    /** Services this targeted Deploy retires, each also in `selected`. */
    removals?: import("./generated/payloads").ServiceName[];
    /** Service ID by lineage, from the frozen variable producers; references through it order the deploy. */
    lineages?: Record<string, string>;
    snapshots: readonly { serviceId?: string; config: import("./generated/payloads").ServiceConfig; replicas?: number; resolvedEnv?: Record<string, import("./generated/payloads").EnvValue>; setupCommands?: readonly string[] }[];
    volumes?: readonly { volumeResourceId: string; storage: import("./generated/payloads").VolumeKind }[];
  };
  sources: Record<string, string>;
  source_commits?: Record<string, string>;
  /** Uploaded Source content digests, keyed by config.privateDns. A `sources` directory must hold exactly that content; without one only a matching, usable receipt serves it. */
  uploads?: Record<string, string>;
  /** Earlier images to try, in order: the Service's own first, then other Environments' of the same build inputs. */
  build_receipts?: Record<string, BuildReceipt[]>;
  /** This build's position among its attempt's builds; builds without a warm Machine spread across Machines by it. */
  build_index?: number;
  /** The Service's Preferred Machine, the Cluster's first choice to build. */
  preferred_machine?: MachineId;
};

/** Why a Machine was chosen to build. `name` is null once the Machine left the Cluster. */
export type BuilderReason =
  | { kind: "preferred" }
  | { kind: "had_cache" }
  | { kind: "spread" }
  | { kind: "cache_holder_unavailable"; holder: MachineId; name: string | null }
  | { kind: "preferred_unavailable"; preferred: MachineId; name: string | null };

/** One BuildKit step; `id` is stable across repeated reports, timestamps are RFC 3339. */
export type BuildStep = { id: string; name: string; started: string | null; completed: string | null; cached: boolean; error: string | null };

export type PreparationEvent =
  | { Platforms: string[] }
  | { Selected: { machine: import("./generated/payloads").Machine; reason: BuilderReason; rejections: string[] } }
  | { Build: { Stage: string } | { Output: number[] } | { Step: BuildStep } | { StepOutput: { step: string; stderr: boolean; text: string } } | { Timing: unknown } | { Target: { name: string; outcome: unknown } } }
  | "Transfer"
  /** One Service's image starts going to these Machines, by name. */
  | { Sending: { service: string; machines: string[] } }
  /** One Machine received a Service's image. */
  | { Delivered: { image: string; service: string; machine_id: MachineId } };

export type RunningPreparation = AsyncIterable<PreparationEvent> & {
  abort(): void;
  /** Completes without consuming progress; failures preserve typed stage and work evidence. */
  readonly finished: Promise<PreparedDeploy>;
};

export type BuildOptions = WatchOptions & {
  /** Withdraw the build when no Build Machine admits it within this many ms. Omit to wait in the queue. */
  readonly startWithinMs?: number;
};

/** `queued`: not admitted within `startWithinMs`, withdrawn; nothing started. */
/** `built`: `reused` when an earlier image of the same build inputs served it and nothing was built. */
export type BuildOutcome = { kind: "queued" } | { kind: "built"; receipt: BuildReceipt; reused: boolean };

export type RunningBuild = AsyncIterable<PreparationEvent> & {
  abort(): void;
  /** Rejects like `RunningPreparation.finished`; cancellation leaves no receipt. */
  readonly finished: Promise<BuildOutcome>;
};

export type RunningDeploy = AsyncIterable<DeployEvent> & {
  abort(): void;
  /** Rejects with RpcError on session closure; an in-flight mutation may have completed. */
  readonly finished: Promise<DeployOutcome<ExecutionError>>;
};

export declare function connect(options: ConnectOptions): Promise<Client>;
/** The `SetVolumeCopyRefused` a `volumeSwitch` rejection carries in its `details`, or null for any other error. */
export declare function setVolumeCopyRefusal(error: unknown): import("./generated/payloads").SetVolumeCopyRefused | null;
/** A call's state between steps. Keep it and hand it back unchanged; only the step machine reads it. */
export type AgentState = { readonly __brand: "AgentState" };
export type AgentTurn = { step: import("./generated/payloads").Step; state: AgentState };
/** The rows a {@link RuntimeRows} fold holds. `services`, `effective_build_concurrency` and `joined_at` derive from them. */
export type RuntimeView = {
  /** The Machine whose view these rows are; null before a snapshot began. */
  entry: MachineId | null;
  /** When the entry applied the newest change these rows hold, RFC 3339. */
  at: string | null;
  machines: MachineRow[];
  containers: ContainerObservation[];
  volumes: DockerVolume[];
  certificates: CertificateObservation[];
  /** The rows whose replicated copy exists but does not decode; a key's last good row stays in its list. */
  incomplete: { kind: RowKind; key: string }[];
  services: ServiceObservation[];
  effective_build_concurrency: Record<MachineId, BuildConcurrency>;
  joined_at: Record<MachineId, Timestamp>;
};

/** Folds `runtime.changes()` across reconnects. Feed every message of every stream to one fold. */
export declare class RuntimeRows {
  constructor();
  /** The ops a reader of `view()` applies to stay equal. Throws when the stream broke its order: reconnect. */
  apply(change: RuntimeChange): RowOp[];
  /** Whether a snapshot has completed since this fold was made. */
  ready(): boolean;
  view(): RuntimeView;
}

/** The Machines an entry lists, as `ListMachines` answers: every 0.3 and later daemon serves it. */
export type MachineList = { machines: MachineObservation[] };

type WrappedClientMethods =
  | "containerLogs" | "watch" | "runtimeChanges"
  | "prepare" | "build" | "preview" | "previewNamespaceRemoval" | "volumeSwitch"
  | "dataLossIfNamespaceDestroyed" | "destroyNamespace";

export interface Client extends Omit<native.Client, WrappedClientMethods> {
  /** Present only for a sampled, slow, or unanswered pending dial. */
  readonly dialTiming?: DialTiming;
  prepare(input: PreparationInput, options?: WatchOptions): RunningPreparation;
  /** One Image Build. `input` holds exactly one Git Service with its checkout and commit; its receipt is a reuse hint. */
  build(input: PreparationInput, options?: BuildOptions): RunningBuild;
  readonly runtime: {
    watch(options?: WatchOptions): AsyncIterable<RuntimeWatchView>;
    /**
     * `ployz.runtime.changes.v1`: a snapshot, the rows, ready, then row ops. An entry without the capability rejects
     * with `RpcError` code `unsupported` and `details.capability`. Ends when `signal` aborts.
     */
    changes(options?: WatchOptions): AsyncIterable<RuntimeChange>;
    logs(options: LogOptions): AsyncIterable<LogEvent>;
    /** Sums a Service across the Machines that answered; names each Machine that did not. */
  };
  /** Every Machine the entry lists, from `ListMachines`. */
  listMachines(): Promise<MachineList>;
  preview(intent: DeployIntent): Promise<PreparedDeploy>;
  previewNamespaceRemoval(namespace: Namespace, destroy_volumes: boolean): Promise<PreparedDeploy>;
  run(intent: DeployIntent, options?: RunOptions): Promise<DeployOutcome<ExecutionError>>;
  /**
   * A `set_volume_copy` refusal rejects with an `RpcError` whose `details` is a `SetVolumeCopyRefused`. A rejection no
   * Machine sent is `unanswered`: the Machine may have taken the request. One whose entry Machine could not dial `machine`
   * is `targetUnreached` and not `unanswered`, since `machine` never got it.
   */
  volumeSwitch<R extends VolumeSwitchRequest>(machine: MachineTarget, request: R): Promise<VolumeSwitchReply<R["command"]>>;
  dataLossIfNamespaceDestroyed(namespace: Namespace, destroy_volumes?: boolean): Promise<ObservedDataLoss>;
  destroyNamespace(namespace: Namespace, confirmDataLoss: DataLossConfirmation, destroy_volumes?: boolean): Promise<DeployOutcome<ExecutionError>>;
}
export declare const Client: { new (inner: native.Client): Client; prototype: Client };

/** One Config Store; every call acts in one Organization and rejects with RpcError. */
export interface ConfigStore extends Omit<native.ConfigStore, "read"> {
  /** The view of the same name as the query. */
  read<Q extends ConfigQuery>(organization: string, query: Q, trusted?: ConfigTrusted): Promise<Extract<ConfigView, { view: Q["query"] }>>;
}
export type GithubStart = { kind: "reused" } | { kind: "dispatch"; runner: string } | { kind: "skipped"; message: string } | { kind: "follow"; workflow: string; workflow_ref: string; commit: string } | { kind: "approved"; workflow: string; workflow_ref: string; branch?: string; commit: string };
export type GithubCheckIn = ({ grant: string } | { machine: string }) & { commit: string; fingerprint: string; ployzVersion: string; deployment: PreparationInput["deployment"] };
export type GithubFinish = "waiting" | { ended: GithubSettled };
/** Calls run off the JavaScript thread, a few at once; a slow or queued call rejects `unavailable`. */
export declare function openConfigStore(url: string, sealingSecret: string): Promise<ConfigStore>;
