/** @data-source runtime: read by this browser straight from each Server over the relay once the visit connects, never from Cloud; an open canvas reads its Namespace again every 5 seconds and the Projects page every 15, a Service's kept versions and deploy history are read when its inspector or the History page opens, and what a silent Server last held when a Deploy's review opens */
import { queryOptions, skipToken } from "@tanstack/react-query";
import type { ResolvedServiceSpec, RowOp, RuntimeChange, Signed } from "@ployz/sdk";
import { ANSWER_MS, ask, type Fleet, readNamespace, readNamespaces, within } from "./live-cluster";

const READ_EVERY_MS = 5_000;

/**
 * What `read` says, with the Fleet it asked. One visit's reads share a key, so the page keeps what it shows while a
 * Server joins, and a read of an earlier Fleet is read again at once.
 */
const asking = async <Read extends object>(fleet: Fleet, read: Promise<Read>) => ({ ...await read, fleet });
const readAgain = (fleet: Fleet | null, every: number) => (query: { readonly state: { readonly data: { readonly fleet: Fleet } | undefined } }) =>
  query.state.data !== undefined && query.state.data.fleet !== fleet ? 100 : every;

export const liveNamespaceQuery = (fleet: Fleet | null, namespace: string) => queryOptions({
  queryKey: ["live-namespace", namespace, fleet?.visit] as const,
  queryFn: fleet === null ? skipToken : () => asking(fleet, readNamespace(fleet, namespace)),
  staleTime: READ_EVERY_MS,
  refetchInterval: readAgain(fleet, READ_EVERY_MS),
  structuralSharing: false,
});

export const liveNamespacesQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-namespaces", fleet?.visit] as const,
  queryFn: fleet === null ? skipToken : () => asking(fleet, readNamespaces(fleet)),
  staleTime: READ_EVERY_MS * 3,
  refetchInterval: readAgain(fleet, READ_EVERY_MS * 3),
  structuralSharing: false,
});

export type KeptVersion = { digest: string; spec: ResolvedServiceSpec; signed: Signed[] };
type KeptVersions = { versions: KeptVersion[] };

/** The signed versions the first Server that keeps any keeps of `serviceId`, newest first. */
async function readVersions(fleet: Fleet, serviceId: string) {
  for (const server of fleet.reached) {
    try {
      const kept = await ask<KeptVersions>(server.machine, "list_service_versions", { service_id: serviceId });
      if (kept.versions.length > 0) return kept.versions;
    } catch {
      continue;
    }
  }
  return [];
}

export const serviceVersionsQuery = (fleet: Fleet | null, serviceId: string) => queryOptions({
  queryKey: ["live-versions", serviceId, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readVersions(fleet, serviceId),
  staleTime: 30_000,
});

/** One creation of a Service's copy a Server admitted, and how it ended, by the Server's name. */
export type DeployRecord = {
  readonly server: string;
  readonly at: number;
  readonly digest?: string;
  readonly outcome: { outcome: "started" | "unhealthy"; container_id: string } | { outcome: "refused"; reason: unknown } | { outcome: "failed"; message: string };
};

/** Every Server's record of the copies of `serviceId` it made, newest first. */
async function readHistory(fleet: Fleet, serviceId: string): Promise<DeployRecord[]> {
  const answers = await Promise.allSettled(fleet.reached.map(async (server) => {
    const { deploys } = await ask<{ deploys: Array<Omit<DeployRecord, "server">> }>(server.machine, "list_deploy_history", { service_id: serviceId });
    return deploys.map((deploy) => ({ ...deploy, server: server.name }));
  }));
  return answers.flatMap((answer) => answer.status === "fulfilled" ? answer.value : []).sort((left, right) => right.at - left.at);
}

export const deployHistoryQuery = (fleet: Fleet | null, serviceId: string) => queryOptions({
  queryKey: ["live-history", serviceId, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readHistory(fleet, serviceId),
  staleTime: 10_000,
});

/** The Cluster's name as the first Server that answers says it, or null while it has none. */
async function readClusterName(fleet: Fleet): Promise<string | null> {
  for (const server of fleet.reached) {
    try {
      return (await ask<{ name?: string | null }>(server.machine, "read_cluster_name", {})).name ?? null;
    } catch {
      continue;
    }
  }
  return null;
}

export const clusterNameQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-cluster-name", fleet] as const,
  queryFn: fleet === null ? skipToken : () => readClusterName(fleet),
  staleTime: READ_EVERY_MS * 3,
});

/** The rows `server` keeps of every Server, a silent one's as it last reported them, or null when it can't say. */
async function readRows(server: Fleet["reached"][number]) {
  const done = new AbortController();
  const read = async () => {
    const rows: RowOp[] = [];
    // SAFETY: the daemon answers `runtime_changes` with this frame, as its catalog entry names.
    for await (const frame of server.machine.stream("runtime_changes", {}, { signal: done.signal }) as AsyncIterable<RuntimeChange>) {
      if (frame.t === "ready") return rows;
      if (frame.t === "rows") rows.push(...frame.ops);
    }
    return null;
  };
  try {
    return await within(read(), ANSWER_MS);
  } catch {
    return null;
  } finally {
    done.abort();
  }
}

export const lastKnownQuery = (fleet: Fleet | null, silent: ReadonlyArray<string>) => queryOptions({
  queryKey: ["live-last-known", silent, fleet] as const,
  queryFn: fleet === null || silent.length === 0 ? skipToken : async () => {
    const [{ lastKnown }, records] = await Promise.all([import("./deploy-summary"), Promise.all(fleet.reached.map(readRows))]);
    return lastKnown(records.filter((rows) => rows !== null), fleet.servers.filter(({ name }) => silent.includes(name)));
  },
  staleTime: READ_EVERY_MS,
});
