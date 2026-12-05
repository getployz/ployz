/** @data-source remote: whether an agent's Server removal asks first, prefetched by Organization Settings, fresh for 30s and refetched after this tab changes it; a change made elsewhere shows on the next refetch */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import type { AskOrAllow } from "@ployz/sdk";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { serverRemovalsServerFn, setServerRemovalsServerFn } from "#/modules/policy/asks.functions";

const serverRemovalsKey = (organizationSlug: string) => ["organization-server-removals", organizationSlug] as const;

export function serverRemovalsQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: serverRemovalsKey(organizationSlug),
    queryFn: () => serverRemovalsServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export function useSetServerRemovals(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (serverRemovals: AskOrAllow) => setServerRemovalsServerFn({ data: { organizationSlug, serverRemovals } }),
    onError: (cause) => toast.error(toErrorMessage(cause, "Couldn't change it.")),
    onSettled: () => queryClient.invalidateQueries({ queryKey: serverRemovalsKey(organizationSlug) }),
  });
}
