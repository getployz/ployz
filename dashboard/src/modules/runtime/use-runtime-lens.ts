import { useCollectionScope } from "#/collections/use-collection-scope";
import { eq, useLiveQuery } from "@tanstack/react-db";
import { useHydrated } from "@tanstack/react-router";
import { offlineServers, unconfirmedServers } from "#/modules/machines/server-status";
import {
  getRuntimeRows,
  incompleteIdsOf,
  isIncompleteObservation,
  lensStatusOf,
  machinesOf,
  publishedOf,
  rowsOf,
  servicesOf,
  type RuntimeCollectionRow,
  type RuntimeRow,
  type RuntimeRowKind,
  type RuntimeStatusRow,
} from "#/modules/runtime/runtime.collection";

const CONNECTING: RuntimeStatusRow = { kind: "status", key: "status", status: { status: "connecting" }, at: null };

/** The Organization's rows of one kind, as a live query over its runtime rows. Empty during SSR. */
function useRowsOf(organizationSlug: string, kind: RuntimeRowKind | "status"): RuntimeCollectionRow[] {
  const { collection } = getRuntimeRows(organizationSlug, useCollectionScope());
  const hydrated = useHydrated();
  const { data = [] } = useLiveQuery({
    queryKey: ["runtime-rows", collection.id, kind],
    query: (q) => q.from({ row: collection }).where(({ row }) => eq(row.kind, kind)),
  });
  return hydrated ? data : [];
}

/** The status row: where Cloud's stream stands, and when the rows shown were current. */
export function useRuntimeHubStatus(organizationSlug: string): RuntimeStatusRow {
  const [row] = useRowsOf(organizationSlug, "status");
  return row?.kind === "status" ? row : CONNECTING;
}

/** The Container rows, the source Services, published hostnames and per-Server counts derive from. */
export function useRuntimeContainers(organizationSlug: string) {
  return rowsOf(useRowsOf(organizationSlug, "container"), "container");
}

/** The Services the Container rows make up. */
export function useRuntimeServiceRecords(organizationSlug: string) {
  const containers = useRuntimeContainers(organizationSlug);
  const { at } = useRuntimeHubStatus(organizationSlug);
  return servicesOf(containers, at ?? "");
}

/** The direct runtime fields: they don't imply DNS publication, route binding, certificate use or service health. */
export function useRuntimeEvidence(organizationSlug: string) {
  const status = useRuntimeHubStatus(organizationSlug);
  const machines = useRowsOf(organizationSlug, "machine");
  const containers = useRowsOf(organizationSlug, "container");
  const volumes = useRowsOf(organizationSlug, "volume");
  const certificates = useRowsOf(organizationSlug, "certificate");
  // SAFETY: each list holds only its own row kind.
  const rows = [...machines, ...containers, ...volumes, ...certificates] as RuntimeRow[];
  return {
    status,
    lensStatus: lensStatusOf(status.status),
    certificates: rowsOf(certificates, "certificate"),
    published: publishedOf(rowsOf(containers, "container")),
    incompleteIds: incompleteIdsOf(rows),
    volumeCopies: rowsOf(volumes, "volume"),
    machines: machinesOf(rowsOf(machines, "machine"), rowsOf(containers, "container"), status.at ?? ""),
  };
}

export function useRuntimeLens(organizationSlug: string) {
  const { collection } = getRuntimeRows(organizationSlug, useCollectionScope());
  const hydrated = useHydrated();
  const evidence = useRuntimeEvidence(organizationSlug);
  const { status: statusRow, machines } = evidence;
  const status = evidence.lensStatus;

  return {
    machines,
    /** The Servers that read Offline; their containers are as they last reported them. */
    offline: offlineServers(machines),
    /** The Servers that read Offline or Unknown; what they last reported doesn't show what runs now. */
    unconfirmed: unconfirmedServers(machines),
    /** Cloud knows the Organization has no Server to run anything: none connected, or none observed. */
    noServers: status === "no_connection" || (status === "observed" && machines.length === 0),
    status,
    /** Why Cloud can't watch the Cluster, while it can't. */
    unreachableReason: statusRow.status.status === "unreachable" ? statusRow.status.reason
      : statusRow.status.status === "needs_upgrade" ? "needs_upgrade" as const : null,
    incomplete: isIncompleteObservation(evidence.incompleteIds),
    /** How many Machines the observation named and couldn't read. */
    unreadMachines: evidence.incompleteIds.machines.length,
    /** When the evidence shown was current; kept when the connection drops, null before any. */
    observedAt: statusRow.at,
    /** Each managed Volume copy the Servers reported, with its role. */
    volumeCopies: evidence.volumeCopies,
    isLoading: hydrated && collection.status !== "ready",
  };
}
