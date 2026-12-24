/** @data-source remote: an Environment's staged changes in Cloud's draft_patch inbox, the ones `ployz diff` reads; streamed by the canvas loader, stale after 5 seconds and polled every 10 because the CLI and agents stage there too, and replaced by each edit's saved answer */
import type { Patch } from "@ployz/sdk";
import { queryOptions } from "@tanstack/react-query";
import { dropRanStagingServerFn, environmentStagingServerFn } from "./live-cluster.functions";

export function stagingQueryOptions(organizationSlug: string, namespace: string) {
  return queryOptions({
    queryKey: ["staging", organizationSlug, namespace] as const,
    queryFn: () => environmentStagingServerFn({ data: { organizationSlug, namespace } }),
    staleTime: 5_000,
    refetchInterval: 10_000,
  });
}

/** Cloud takes `ran` out of staging `revision`, asked again while a deploy still runs, which may yet undo it. */
export function ranStagingQueryOptions(organizationSlug: string, namespace: string, revision: number, ran: Patch | null) {
  return queryOptions({
    queryKey: ["staging-ran", organizationSlug, namespace, revision, ran] as const,
    queryFn: () => dropRanStagingServerFn({ data: { organizationSlug, namespace } }),
    enabled: ran !== null,
    staleTime: 0,
    retry: false,
    refetchInterval: 10_000,
  });
}
