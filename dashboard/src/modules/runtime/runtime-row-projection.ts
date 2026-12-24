import type { CertificateObservation, ContainerObservation, DockerVolume, MachineRow, MachineRuntime, RowOp, RuntimeView, Sealing } from "@ployz/sdk";
import { Schema } from "effect";
import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { degradedSubsystem, isBuilding } from "#/modules/machines/server-status";
import { machineStorage } from "#/modules/runtime/runtime-view";
import {
  runtimeCertificateRecordSchema,
  runtimeContainerRowSchema,
  runtimeMachineRowSchema,
  runtimeVolumeCopySchema,
  type RuntimeRow,
  type RuntimeRowOp,
} from "#/modules/runtime/runtime.collection";

export const REGION_LABEL = "region";
export const POOL_LABEL = "pool";

/** A Server's region: its `region` label, or default with none, as placement reads it. */
export const regionOfLabels = (labels: Readonly<Record<string, string>>): string => labels[REGION_LABEL] ?? DEFAULT_REGION;

// Each projection is decoded strictly, so a field the Engine adds never crosses to the browser unread.
const strict = { onExcessProperty: "error" } as const;

/** What a Machine row's browser projection reads from the whole view: values the Engine derives from its record. */
type MachineDerived = Pick<RuntimeView, "effective_build_concurrency" | "joined_at">;

function machineForBrowser({ machine, membership, heard }: MachineRow, derived: MachineDerived) {
  return Schema.decodeUnknownSync(runtimeMachineRowSchema)({
    id: machine.id,
    name: machine.name,
    subnet: machine.subnet ?? null,
    joinedAt: derived.joined_at[machine.id] ?? null,
    publicIp: machine.public_ip,
    acceptsIngress: machine.accepts_ingress,
    endpoints: [...machine.advertised_endpoints],
    acceptsBuilds: machine.accepts_builds,
    acceptsServices: machine.accepts_services,
    buildConcurrency: machine.build_concurrency,
    region: regionOfLabels(machine.labels),
    labels: { ...machine.labels },
    effectiveBuildConcurrency: derived.effective_build_concurrency[machine.id] ?? 1,
    building: isBuilding(machine.runtime),
    daemonVersion: machine.runtime.daemon_version,
    capabilities: [...(machine.runtime.capabilities ?? [])],
    sealing: runtimeSealing(machine.runtime),
    storage: machineStorage({ machine }),
    degraded: degradedSubsystem(machine.runtime),
    hostPosture: hostPosture(machine.runtime),
    membership,
    heard: heard ?? null,
  }, strict);
}

function hostPosture({ host_posture: posture, memory_total_bytes }: MachineRuntime) {
  if (!posture) return null;
  return {
    memoryTotalBytes: memory_total_bytes ?? null,
    swapTotalBytes: posture.swap_total_bytes ?? null,
    swapFreeBytes: posture.swap_free_bytes ?? null,
    rebootRequired: posture.reboot_required ?? null,
    automaticUpdates: posture.automatic_updates ?? null,
    sshPasswordAuth: posture.ssh_password_auth ?? null,
    publicListeners: posture.public_listeners?.map(({ protocol, port }) => ({ protocol, port })) ?? null,
  };
}

function runtimeSealing(runtime: MachineRuntime & { sealing?: Sealing | null }) {
  return runtime.sealing ?? null;
}

/**
 * A Container's browser projection. Runtime container specs can contain plaintext environment values and
 * configuration; only the observation fields Cloud may display cross, with the hostnames it publishes through ingress
 * (as in the runtime's `hostname_owners`, a pre-deploy hook keeps its spec's ports but serves nothing).
 */
function containerForBrowser(container: ContainerObservation) {
  const everRouted = container.kind === "service_container" && container.namespace !== "ployz-system";
  const unrouted = everRouted && container.rotation != null && container.rotation !== "in";
  const runtime = container.runtime.state === "running"
    ? unrouted
      ? { state: container.runtime.state, health: container.runtime.health, unrouted: true as const }
      : { state: container.runtime.state, health: container.runtime.health }
    : container.runtime.state === "exited" && container.stopped === true
    ? { state: container.runtime.state, code: container.runtime.code, stopped: true as const }
    : container.runtime.state === "exited"
    ? { state: container.runtime.state, code: container.runtime.code }
    : { state: container.runtime.state };
  const observed = {
    id: container.container_id,
    displayName: container.display_name,
    machineId: container.machine_id,
    namespace: container.namespace,
    kind: container.kind,
    runtime,
    identity: `${container.namespace}/${container.resolved_spec.name}`,
    serviceId: container.resolved_spec.service_id,
    createdAt: container.created_at_unix_nanos,
    published: container.kind === "service_container"
      ? [...new Set(container.resolved_spec.ports.flatMap((port) => port.mode === "ingress" ? [port.hostname] : []))]
      : [],
  };
  const logged = container.log_driver == null ? observed : { ...observed, logDriver: container.log_driver };
  const row = container.resolved_spec.mode.mode === "global" ? { ...logged, global: true } : logged;
  return Schema.decodeUnknownSync(runtimeContainerRowSchema)(row, strict);
}

/** A managed Volume's copy; only managed Volumes have copies, and their labels, options and paths stay on the Server. */
function volumeForBrowser(volume: DockerVolume) {
  if (volume.storage.kind !== "provisioned") return null;
  return Schema.decodeUnknownSync(runtimeVolumeCopySchema)({
    machineId: volume.id.machine_id,
    name: volume.id.name,
    role: volume.storage.role ?? "writer",
    slotRole: volume.storage.role === "slot" ? volume.storage.slot_role ?? "mirror" : null,
    boundBytes: volume.storage.bound_bytes,
  }, strict);
}

function certificateForBrowser(certificate: CertificateObservation) {
  return Schema.decodeUnknownSync(runtimeCertificateRecordSchema)({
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
  }, strict);
}

/** Whether `ops` change a Machine row, the only kind whose projection reads the whole view. */
export const touchesMachines = (ops: readonly RowOp[]) => ops.some((op) => op.kind === "machine");

/**
 * The browser's form of the entry's row ops: each put in its row's projection, the rest as they are. A put whose row
 * the browser doesn't show, such as an unmanaged Docker Volume, is a delete there. `derived` is read only when a
 * Machine row changes.
 */
export function rowOpsForBrowser(ops: readonly RowOp[], derived: () => MachineDerived): RuntimeRowOp[] {
  let machineDerived: MachineDerived | undefined;
  return ops.map((op): RuntimeRowOp => {
    if (op.op !== "put") return { op: op.op, kind: op.kind, key: op.key };
    switch (op.kind) {
      case "machine":
        machineDerived ??= derived();
        return { op: "put", kind: "machine", key: op.row.machine.id, row: machineForBrowser(op.row, machineDerived) };
      case "container":
        return { op: "put", kind: "container", key: op.row.container_id, row: containerForBrowser(op.row) };
      case "volume": {
        const key = `${op.row.id.machine_id}/${op.row.id.name}`;
        const row = volumeForBrowser(op.row);
        return row === null ? { op: "del", kind: "volume", key } : { op: "put", kind: "volume", key, row };
      }
      case "certificate":
        return { op: "put", kind: "certificate", key: op.row.hostname, row: certificateForBrowser(op.row) };
    }
  });
}

/**
 * The browser's rows after `ops`, applied to `rows`: what a tab that attaches now is sent as its snapshot. A put or a
 * delete replaces the key's row; an incomplete mark keeps the last good one.
 */
export function applyBrowserOps(rows: Map<string, RuntimeRow>, ops: readonly RuntimeRowOp[]) {
  for (const op of ops) {
    const key = `${op.kind}:${op.key}`;
    if (op.op === "put") {
      // SAFETY: a put's kind tags its row, as the op schema pairs them.
      rows.set(key, { kind: op.kind, key: op.key, incomplete: false, row: op.row } as RuntimeRow);
    } else if (op.op === "del") {
      rows.delete(key);
    } else {
      const held = rows.get(key);
      rows.set(key, held === undefined ? { kind: op.kind, key: op.key, incomplete: true, row: null } : { ...held, incomplete: true });
    }
  }
}
