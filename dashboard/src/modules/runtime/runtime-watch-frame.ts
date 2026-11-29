import type { MachineRuntime, RuntimeWatchView, Sealing } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { runtimeContainerStateSchema, runtimeSealingSchema, type RuntimeSnapshot, unreachableReasonSchema } from "#/modules/runtime/runtime.collection";

export const REGION_LABEL = "region";

/** A Server's region: its `region` label, or default with none, as placement reads it. */
export const regionOfLabels = (labels: Readonly<Record<string, string>>): string => labels[REGION_LABEL] ?? DEFAULT_REGION;

/**
 * The browser needs only enough of the Engine's additive SDK payload to retain
 * useful observation evidence. Extra Engine fields are intentionally ignored
 * here instead of being rebuilt as a second Cloud runtime schema.
 */
const runtimeWatchContainerSchema = Schema.Struct({
  container_id: Schema.String,
  display_name: Schema.String,
  machine_id: Schema.String,
  namespace: Schema.String,
  kind: Schema.String,
  runtime: Schema.optionalKey(runtimeContainerStateSchema),
  /** Present only on a Global Service's containers. */
  global: Schema.optionalKey(Schema.Literal(true)),
  /** Docker's log driver for the container; absent from a daemon that doesn't report it. */
  log_driver: Schema.optionalKey(Schema.String),
});

const runtimeWatchMachineSchema = Schema.Struct({
  machine: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    /** The Machine Subnet; the lowest is the Cluster's first Server. Null from a frame that predates it. */
    subnet: Schema.NullOr(Schema.String).pipe(Schema.withDecodingDefaultKey(Effect.succeed(null))),
    public_ip: Schema.NullOr(Schema.String),
    accepts_ingress: Schema.Boolean,
    advertised_endpoints: Schema.Array(Schema.String),
    accepts_builds: Schema.Boolean,
    accepts_services: Schema.Boolean,
    build_concurrency: Schema.NullOr(Schema.Number),
    region: Schema.NullOr(Schema.String).pipe(Schema.withDecodingDefaultKey(Effect.succeed(null))),
    runtime: Schema.Struct({
      daemon_version: Schema.String,
      running_builds: Schema.Number,
      pool_committable_bytes: Schema.NullOr(Schema.Number).pipe(Schema.withDecodingDefaultKey(Effect.succeed(null))),
      capabilities: Schema.Array(Schema.String).pipe(Schema.withDecodingDefaultKey(Effect.succeed([]))),
      sealing: Schema.NullOr(runtimeSealingSchema).pipe(Schema.withDecodingDefaultKey(Effect.succeed(null))),
    }),
  }),
  membership: Schema.String,
  storage: Schema.NullOr(Schema.Struct({ state: Schema.Literals(["stateless", "ready", "pool"]) })),
});

const runtimeWatchIncompleteVolumeIdSchema = Schema.Struct({
  machine_id: Schema.String,
  name: Schema.String,
});

/**
 * A managed Volume's copy on one Machine. An unset Engine role is a writer; a read-only root reports `switching`. A slot
 * carries what its Machine recorded it as, a mirror or an old copy; every other copy carries null. Its bound is null
 * from a transport that predates it.
 */
const runtimeWatchVolumeCopySchema = Schema.Struct({
  machine_id: Schema.String,
  name: Schema.String,
  role: Schema.Literals(["writer", "slot", "switching"]),
  slot_role: Schema.NullOr(Schema.Literals(["mirror", "old_copy"])),
  bound_bytes: Schema.NullOr(Schema.Number).pipe(Schema.withDecodingDefaultKey(Effect.succeed(null))),
});

const runtimeWatchCertificateSchema = Schema.Struct({
  hostname: Schema.String,
  status: Schema.String,
  last_error: Schema.NullOr(Schema.String),
  backoff: Schema.NullOr(
    Schema.Struct({
      failure_kind: Schema.String,
      next_attempt_at: Schema.String,
      failures: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)),
    }),
  ),
  via_proxy: Schema.Boolean,
});

const runtimeWatchServiceSchema = Schema.Struct({
  identity: Schema.String,
  service_id: Schema.String,
  containers: Schema.Array(runtimeWatchContainerSchema),
  hook_containers: Schema.Array(runtimeWatchContainerSchema),
});

/** A structural boundary for the wire form of `RuntimeWatchView`. The SDK
 * frame has more data than Cloud retains, but these names and values remain
 * directly constrained by its published wire contract. */
export const runtimeWatchFrameSchema = Schema.Struct({
  services: Schema.Array(runtimeWatchServiceSchema),
  machines: Schema.Array(runtimeWatchMachineSchema),
  /** Each Machine's build concurrency in effect, by Machine id. */
  effective_build_concurrency: Schema.Record(Schema.String, Schema.Number),
  /** When each Machine's join was approved, in milliseconds, by Machine id; absent for the founder and older records. */
  joined_at: Schema.Record(Schema.String, Schema.Number).pipe(Schema.withDecodingDefaultKey(Effect.succeed({}))),
  containers: Schema.Array(runtimeWatchContainerSchema),
  volumes: Schema.Array(runtimeWatchVolumeCopySchema),
  certificates: Schema.Array(runtimeWatchCertificateSchema),
  /** The hostnames Service containers publish through ingress now. */
  published: Schema.Array(Schema.String),
  incomplete_ids: Schema.Struct({
    machines: Schema.Array(Schema.String),
    containers: Schema.Array(Schema.String),
    volumes: Schema.Array(runtimeWatchIncompleteVolumeIdSchema),
    certificates: Schema.Array(Schema.String),
  }),
  /** Machines whose daemon didn't answer the entry's last probes; their rows are as they last reported them. */
  unanswered: Schema.Array(Schema.String).pipe(Schema.withDecodingDefaultKey(Effect.succeed([]))),
  observed_at: Schema.String,
});

export type RuntimeWatchFrame = typeof runtimeWatchFrameSchema.Type;

/** Connection states carry no Runtime Watch observation. Keeping them separate
 * from `runtime.watch` prevents an empty list from being treated as an
 * authoritative cluster answer. */
export const runtimeConnectionStatusEventSchema = Schema.Union([
  Schema.Struct({ status: Schema.Literal("no_connection") }),
  Schema.Struct({ status: Schema.Literal("unreachable"), reason: unreachableReasonSchema }),
]);

export type RuntimeConnectionStatusEvent = typeof runtimeConnectionStatusEventSchema.Type;

/**
 * Redact an SDK frame before it crosses the server/browser boundary. Runtime
 * container specs can contain plaintext environment values and configuration;
 * this projection retains only the observation fields Cloud is allowed to
 * display. Its snake_case keys deliberately match the SDK wire payload.
 */
export function runtimeWatchFrameForTransport(
  frame: RuntimeWatchView,
): RuntimeWatchFrame {
  const projected = {
    services: frame.services.map((service) => ({
      identity: service.identity,
      service_id: service.service_id,
      containers: service.containers.map(runtimeWatchContainerForTransport),
      hook_containers: service.hook_containers.map(
        runtimeWatchContainerForTransport,
      ),
    })),
    machines: frame.machines.map((machine) => ({
      machine: {
        id: machine.machine.id,
        name: machine.machine.name,
        subnet: machine.machine.subnet,
        public_ip: machine.machine.public_ip,
        accepts_ingress: machine.machine.accepts_ingress,
        advertised_endpoints: [...machine.machine.advertised_endpoints],
        accepts_builds: machine.machine.accepts_builds,
        accepts_services: machine.machine.accepts_services,
        build_concurrency: machine.machine.build_concurrency,
        region: regionOfLabels(machine.machine.labels),
        runtime: {
          daemon_version: machine.machine.runtime.daemon_version,
          running_builds: machine.machine.runtime.running_builds,
          pool_committable_bytes: machine.machine.runtime.pool_committable_bytes ?? null,
          capabilities: [...(machine.machine.runtime.capabilities ?? [])],
          sealing: runtimeSealing(machine.machine.runtime),
        },
      },
      membership: machine.membership,
      storage: machine.storage ? { state: machine.storage.state } : null,
    })),
    effective_build_concurrency: { ...frame.effective_build_concurrency },
    joined_at: { ...frame.joined_at },
    containers: frame.containers.map(runtimeWatchContainerForTransport),
    // Only managed Volumes have copies; their labels, options and paths stay on the Server.
    volumes: frame.volumes.flatMap((volume) => volume.storage.kind === "provisioned"
      ? [{
        machine_id: volume.id.machine_id,
        name: volume.id.name,
        role: volume.storage.role ?? "writer",
        slot_role: volume.storage.role === "slot" ? volume.storage.slot_role ?? "mirror" : null,
        bound_bytes: volume.storage.bound_bytes,
      }]
      : []),
    certificates: frame.certificates.map((certificate) => ({
      hostname: certificate.hostname,
      status: certificate.status,
      last_error: certificate.last_error,
      backoff: certificate.backoff
        ? {
            failure_kind: certificate.backoff.failure_kind,
            next_attempt_at: certificate.backoff.next_attempt_at,
            failures: certificate.backoff.failures,
          }
        : null,
      via_proxy: certificate.via_proxy,
    })),
    // As in the runtime's `hostname_owners`, a pre-deploy hook keeps its spec's ports but serves nothing.
    published: [...new Set(frame.containers.flatMap((container) => container.kind === "service_container"
      ? container.resolved_spec.ports.flatMap((port) => port.mode === "ingress" ? [port.hostname] : [])
      : []))],
    incomplete_ids: {
      machines: [...frame.incomplete_ids.machines],
      containers: [...frame.incomplete_ids.containers],
      volumes: frame.incomplete_ids.volumes.map((volume) => ({
        machine_id: volume.machine_id,
        name: volume.name,
      })),
      certificates: [...frame.incomplete_ids.certificates],
    },
    unanswered: [...frame.unanswered],
    observed_at: frame.observed_at,
  };

  return Schema.decodeUnknownSync(runtimeWatchFrameSchema)(projected, {
    onExcessProperty: "error",
  });
}

function runtimeSealing(runtime: MachineRuntime & { sealing?: Sealing | null }) {
  return runtime.sealing ?? null;
}

/**
 * Map only field spelling and collection keys. The input may be the SDK's
 * typed Runtime Watch frame or the structural browser decode above; neither
 * path invents a deployment, gateway, DNS, revision, or health conclusion.
 */
export function runtimeSnapshotFromWatchFrame(
  frame: RuntimeWatchFrame,
): RuntimeSnapshot {
  const observedAt = frame.observed_at;
  const unanswered = new Set(frame.unanswered);
  const containerCounts = new Map<string, number>();
  for (const container of frame.containers) {
    containerCounts.set(
      container.machine_id,
      (containerCounts.get(container.machine_id) ?? 0) + 1,
    );
  }

  return {
    connection: { status: "observed", observedAt },
    machines: frame.machines.map((machine) => ({
      id: machine.machine.id,
      name: machine.machine.name,
      subnet: machine.machine.subnet,
      joinedAt: frame.joined_at[machine.machine.id] ?? null,
      publicIp: machine.machine.public_ip,
      acceptsIngress: machine.machine.accepts_ingress,
      endpoints: [...machine.machine.advertised_endpoints],
      acceptsBuilds: machine.machine.accepts_builds,
      acceptsServices: machine.machine.accepts_services,
      storage: machine.storage?.state ?? null,
      buildConcurrency: machine.machine.build_concurrency,
      region: machine.machine.region,
      effectiveBuildConcurrency: frame.effective_build_concurrency[machine.machine.id] ?? 1,
      runningBuilds: machine.machine.runtime.running_builds,
      daemonVersion: machine.machine.runtime.daemon_version,
      capabilities: machine.machine.runtime.capabilities,
      poolCommittableBytes: machine.machine.runtime.pool_committable_bytes,
      sealing: machine.machine.runtime.sealing,
      membership: machine.membership,
      unanswered: unanswered.has(machine.machine.id),
      observedContainerCount: containerCounts.get(machine.machine.id) ?? 0,
      observedAt,
    })),
    services: frame.services.map((service) => ({
      id: service.identity,
      identity: service.identity,
      serviceId: service.service_id,
      containers: service.containers.map(runtimeContainerRecordFromWatch),
      hookContainers: service.hook_containers.map(runtimeContainerRecordFromWatch),
      observedAt,
    })),
    volumeCopies: frame.volumes.map((copy) => ({
      machineId: copy.machine_id, name: copy.name, role: copy.role, slotRole: copy.slot_role, boundBytes: copy.bound_bytes,
    })),
    certificates: frame.certificates.map((certificate) => ({
      hostname: certificate.hostname,
      status: certificate.status,
      lastError: certificate.last_error,
      backoff: certificate.backoff
        ? {
            failureKind: certificate.backoff.failure_kind,
            nextAttemptAt: certificate.backoff.next_attempt_at,
            failures: certificate.backoff.failures,
          }
        : null,
      viaProxy: certificate.via_proxy,
    })),
    published: [...frame.published],
    incompleteIds: {
      machines: [...frame.incomplete_ids.machines],
      containers: [...frame.incomplete_ids.containers],
      volumes: frame.incomplete_ids.volumes.map((volume) => ({
        machineId: volume.machine_id,
        name: volume.name,
      })),
      certificates: [...frame.incomplete_ids.certificates],
    },
  };
}

function runtimeContainerRecordFromWatch(
  container: RuntimeWatchFrame["containers"][number],
) {
  const record = {
    id: container.container_id,
    displayName: container.display_name,
    machineId: container.machine_id,
    namespace: container.namespace,
    kind: container.kind,
  };
  const observed = container.runtime ? { ...record, runtime: container.runtime } : record;
  const driven = container.log_driver === undefined ? observed : { ...observed, logDriver: container.log_driver };
  return container.global ? { ...driven, global: container.global } : driven;
}

function runtimeWatchContainerForTransport(container: RuntimeWatchView["containers"][number]) {
  const transport = {
    container_id: container.container_id,
    display_name: container.display_name,
    machine_id: container.machine_id,
    namespace: container.namespace,
    kind: container.kind,
    runtime: container.runtime.state === "running"
      ? { state: container.runtime.state, health: container.runtime.health }
      : container.runtime.state === "exited" && container.stopped === true
      ? { state: container.runtime.state, code: container.runtime.code, stopped: true as const }
      : container.runtime.state === "exited"
      ? { state: container.runtime.state, code: container.runtime.code }
      : { state: container.runtime.state },
  };
  const driven = container.log_driver == null ? transport : { ...transport, log_driver: container.log_driver };
  return container.resolved_spec.mode.mode === "global" ? { ...driven, global: true as const } : driven;
}
