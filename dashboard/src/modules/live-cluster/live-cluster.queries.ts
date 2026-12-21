/** @data-source runtime: read by this browser straight from each Server over the relay once the visit connects, never from Cloud; an open canvas reads its Namespace again every 5 seconds and the Projects page every 15, and a Service's kept versions and deploy history are read when its inspector or the History page opens */
import { queryOptions, skipToken } from "@tanstack/react-query";
import type { ResolvedServiceSpec, Signed } from "@ployz/sdk";
import { ask, type Fleet, readNamespace, readNamespaces } from "./live-cluster";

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
