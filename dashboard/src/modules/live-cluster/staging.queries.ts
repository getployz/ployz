/** @data-source remote: an Environment's staged changes in Cloud's draft_patch inbox, the ones `ployz diff` reads; streamed by the canvas loader, stale after 5 seconds and polled every 10 because the CLI and agents stage there too, and replaced by each edit's saved answer */
import { queryOptions } from "@tanstack/react-query";
import { environmentStagingServerFn } from "./live-cluster.functions";

export function stagingQueryOptions(organizationSlug: string, namespace: string) {
  return queryOptions({
    queryKey: ["staging", organizationSlug, namespace] as const,
    queryFn: () => environmentStagingServerFn({ data: { organizationSlug, namespace } }),
    staleTime: 5_000,
    refetchInterval: 10_000,
  });
}
