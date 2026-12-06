/** @data-source remote: whether a recovery backup holds the Organization's Sealing Key, cached a minute for the Servers page's banner */
import { queryOptions } from "@tanstack/react-query";
import { readRecoveryBackupFn } from "./start-fresh.functions";

export function recoveryBackupQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "recovery-backup"] as const,
    queryFn: () => readRecoveryBackupFn({ data: { organizationSlug } }),
    staleTime: 60_000,
  });
}
