/** @data-source runtime: read by this browser straight from each Server over the relay once the visit connects, never from Cloud; an open canvas reads its Namespace again every 5 seconds and the Projects page every 15, a Service's kept versions and deploy history are read when its inspector or the History page opens, and what a silent Server last held when a Deploy's review opens */
import { queryOptions, skipToken } from "@tanstack/react-query";
import type { ResolvedServiceSpec, RuntimeChange, Signed } from "@ployz/sdk";
import type { LastKnown } from "./deploy-summary";
import { ANSWER_MS, ask, type Fleet, readNamespace, readNamespaces, type ServerLink, within } from "./live-cluster";

const READ_EVERY_MS = 5_000;

export const liveNamespaceQuery = (fleet: Fleet | null, namespace: string) => queryOptions({
  queryKey: ["live-namespace", namespace, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readNamespace(fleet, namespace),
  staleTime: READ_EVERY_MS,
  refetchInterval: READ_EVERY_MS,
  structuralSharing: false,
});

export const liveNamespacesQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-namespaces", fleet] as const,
  queryFn: fleet === null ? skipToken : () => readNamespaces(fleet),
  staleTime: READ_EVERY_MS * 3,
  refetchInterval: READ_EVERY_MS * 3,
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

/** Each copy the Servers told `server` of, a silent one's too, as it last reported them; and every Server they list. */
async function readRecord(server: Fleet["reached"][number]) {
  const [servers, copies] = [new Set<string>(), new Array<{ server: string; service: string }>()];
  const done = new AbortController();
  const read = async () => {
    // SAFETY: the daemon answers `runtime_changes` with this frame, as its catalog entry names.
    for await (const frame of server.machine.stream("runtime_changes", {}, { signal: done.signal }) as AsyncIterable<RuntimeChange>) {
      if (frame.t === "ready") return { servers, copies };
      if (frame.t !== "rows") continue;
      for (const op of frame.ops) {
        if (op.op === "incomplete" && op.kind === "container") return null;
        if (op.op !== "put") continue;
        if (op.kind === "machine") servers.add(op.row.machine.id);
        if (op.kind === "container") copies.push({ server: op.row.machine_id, service: op.row.resolved_spec.service_id });
      }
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

/** What each of `silent` last held, by the record any Server that answers has of it. */
async function readLastKnown(fleet: Fleet, silent: ReadonlyArray<ServerLink>) {
  const records = (await Promise.all(fleet.reached.filter((server) => !silent.includes(server)).map(readRecord))).filter((record) => record !== null);
  return silent.map(({ id, name }): { name: string; held: LastKnown } => {
    const held = new Set(records.flatMap(({ copies }) => copies.flatMap((copy) => copy.server === id ? [copy.service] : [])));
    return { name, held: held.size > 0 || records.some(({ servers }) => servers.has(id)) ? held : null };
  });
}

export const lastKnownQuery = (fleet: Fleet | null, silent: ReadonlyArray<string>) => queryOptions({
  queryKey: ["live-last-known", silent, fleet] as const,
  queryFn: fleet === null || silent.length === 0 ? skipToken
    : () => readLastKnown(fleet, fleet.servers.filter(({ name }) => silent.includes(name))),
  staleTime: READ_EVERY_MS,
});
