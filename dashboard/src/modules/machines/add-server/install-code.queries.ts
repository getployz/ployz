/** @data-source remote: the Servers that traded an Install Code for their token and how far each got, polled every 2s while the card that minted the code shows it */
import { queryOptions } from "@tanstack/react-query";
import { installCodeProgressServerFn } from "#/modules/machines/add-server/install-code.functions";

const PROGRESS_POLL_MS = 2_000;

export function installCodeProgressQueryOptions(organizationSlug: string, id: string) {
  return queryOptions({
    queryKey: ["install-code-progress", organizationSlug, id] as const,
    queryFn: () => installCodeProgressServerFn({ data: { organizationSlug, id } }),
    staleTime: PROGRESS_POLL_MS,
    refetchInterval: PROGRESS_POLL_MS,
  });
}
