import type { MachineRuntime } from "@ployz/sdk";
import type { RuntimeLensStatus, RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";

export type ServerStatus = "online" | "building" | "degraded" | "offline" | "unknown";

/** Storage support as observed, separate from whether the Server is online. */
export function volumeSupportText(storage: RuntimeMachineRecord["storage"]) {
  return storage === null ? "Volume support unknown"
    : storage === "stateless" ? "Docker only" : "Managed volumes available";
}

export const isBuilding = (runtime: Pick<MachineRuntime, "building" | "running_builds">): boolean =>
  runtime.building ?? (runtime.running_builds ?? 0) > 0;

/** The subsystem a Server reports stuck, from its own health reading. An absent or later reading claims nothing. */
export function degradedSubsystem(runtime: Pick<MachineRuntime, "health">): RuntimeMachineRecord["degraded"] {
  const storage = runtime.health?.storage;
  return storage?.state === "wedged" || storage?.state === "stuck_in_kernel"
    ? { subsystem: "storage", since: storage.since_unix_seconds * 1000 }
    : null;
}

/** Callers that only ask whether a Server is reachable leave `degraded` out: a Degraded Server still runs its containers. */
type StatusEvidence = Pick<RuntimeMachineRecord, "membership" | "building" | "unanswered"> & {
  readonly degraded?: RuntimeMachineRecord["degraded"];
};

/**
 * The one word a Server's status shows. A `suspect` Server still reads online: SWIM settles suspicion to up or
 * down within seconds (at most ~30s on a small cluster), so a network blip never shows and an outage reads Offline.
 * A Server whose daemon stopped answering the Runtime Watch's probes reads Offline too, though gossip still reads it up.
 */
export function serverStatus(machine: StatusEvidence): ServerStatus {
  if (machine.unanswered) return "offline";
  switch (machine.membership) {
    case "up":
    case "suspect":
      return machine.degraded ? "degraded" : machine.building ? "building" : "online";
    case "down":
      return "offline";
    default:
      return "unknown";
  }
}

/** The Servers that read Offline. What they last reported of their containers is not what runs now. */
export const offlineServers = (machines: readonly (StatusEvidence & Pick<RuntimeMachineRecord, "id">)[]): ReadonlySet<string> =>
  new Set(machines.filter((machine) => serverStatus(machine) === "offline").map((machine) => machine.id));

const RANK = { offline: 0, unknown: 1, degraded: 2, building: 3, online: 3 } satisfies Record<ServerStatus, number>;

/** Offline and Unknown need someone; a Server that is building or degraded is still reachable. */
export const needsAttention = (status: ServerStatus) => status === "offline" || status === "unknown";

export const unconfirmedServers = (machines: readonly (StatusEvidence & Pick<RuntimeMachineRecord, "id">)[]): ReadonlySet<string> =>
  new Set(machines.filter((machine) => needsAttention(serverStatus(machine))).map((machine) => machine.id));

/** Servers that need someone come first, then by name. */
export function sortServers<T extends { name: string; status: ServerStatus }>(servers: readonly T[]): T[] {
  return [...servers].sort((left, right) =>
    RANK[left.status] - RANK[right.status] || left.name.localeCompare(right.name, undefined, { numeric: true }));
}

/**
 * What the Servers pages can show for a Runtime Watch status. `unavailable` keeps the last observation, if any; an
 * incomplete observation is just as uncertain (incomplete IDs are never deletions), as the Projects page reads it too.
 */
export type ServerListState = "loading" | "unreachable" | "stale" | "live";

export function serverListState(status: RuntimeLensStatus, serverCount: number, incomplete: boolean): ServerListState {
  const uncertain = serverCount > 0 ? "stale" : "unreachable";
  switch (status) {
    case "connecting":
      return "loading";
    case "unreachable":
    case "needs_upgrade":
      return "unreachable";
    case "unavailable":
      return uncertain;
    case "observed":
      return incomplete ? uncertain : "live";
    case "no_connection":
      return "live";
    default: {
      const _exhaustive: never = status;
      return _exhaustive;
    }
  }
}
