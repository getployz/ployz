/** @data-source remote: each region's display name, a Cloud-only label Servers never read; prefetched by the Servers page loader, stale after a minute and replaced by each rename's answer */
import { queryOptions } from "@tanstack/react-query";
import { listRegionNamesServerFn } from "./region-names.functions";

export const regionNamesKey = (organizationSlug: string) => ["region-names", organizationSlug] as const;

export function regionNamesQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: regionNamesKey(organizationSlug),
    queryFn: () => listRegionNamesServerFn({ data: { organizationSlug } }),
    staleTime: 60_000,
  });
}
