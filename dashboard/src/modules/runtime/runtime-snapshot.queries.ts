/** @data-source runtime: initial runtime hub snapshot for SSR hydration; live updates arrive over SSE */
import { queryOptions, type QueryClient } from "@tanstack/react-query";
import { readRuntimeSnapshotServerFn } from "#/modules/runtime/runtime-snapshot.functions";
import type { RuntimeSnapshot } from "#/modules/runtime/runtime.collection";

const runtimeSnapshotKey = (organizationSlug: string) => ["runtime-snapshot", organizationSlug] as const;

export function runtimeSnapshotQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: runtimeSnapshotKey(organizationSlug),
    queryFn: () => readRuntimeSnapshotServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export function getCachedRuntimeSnapshot(queryClient: QueryClient, organizationSlug: string): RuntimeSnapshot | null | undefined {
  return queryClient.getQueryData<RuntimeSnapshot | null>(runtimeSnapshotKey(organizationSlug));
}
