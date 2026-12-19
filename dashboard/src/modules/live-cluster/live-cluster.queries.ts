/** @data-source runtime: read by this browser straight from each Server over the relay once the visit connects, never from Cloud; an open canvas reads its Namespace again every 5 seconds and the Projects page every 15, and a Service's kept versions are read when its inspector opens */
import { queryOptions, skipToken } from "@tanstack/react-query";
import type { Signed } from "@ployz/sdk";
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

type KeptVersions = { versions: Array<{ digest: string; signed: Signed[] }> };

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
