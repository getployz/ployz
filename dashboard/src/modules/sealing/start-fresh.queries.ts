/** @data-source remote: whether the Organization's Servers wait for a replaced Sealing Key, cached a minute for the Servers page's locked alert */
import { queryOptions } from "@tanstack/react-query";
import { readRecoveryAwaitedFn } from "./start-fresh.functions";

export function recoveryAwaitedQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "recovery-awaited"] as const,
    queryFn: () => readRecoveryAwaitedFn({ data: { organizationSlug } }),
    staleTime: 60_000,
  });
}
