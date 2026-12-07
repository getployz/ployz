/** @data-source remote: which Servers reported to Cloud lately, read while Cloud can't reach the Cluster and polled every 30s, since reports land without a Store write */
import { queryOptions } from "@tanstack/react-query";
import { runningServersServerFn } from "./forget-servers.functions";

export function runningServersQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["running-servers", organizationSlug] as const,
    queryFn: () => runningServersServerFn({ data: { organizationSlug } }),
    staleTime: 0,
    refetchInterval: 30_000,
  });
}
