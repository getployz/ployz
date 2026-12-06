/** @data-source remote: the Organization's settings for agents, prefetched by Organization Settings and read by Environment Settings, fresh for 30s and refetched after this tab changes them; a change made elsewhere shows on the next refetch */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { organizationAsksServerFn, setOrganizationAsksServerFn } from "#/modules/policy/asks.functions";
import type { OrganizationAsks } from "#/modules/policy/decide";

const organizationAsksKey = (organizationSlug: string) => ["organization-asks", organizationSlug] as const;

export function organizationAsksQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: organizationAsksKey(organizationSlug),
    queryFn: () => organizationAsksServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export function useSetOrganizationAsks(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (change: Partial<OrganizationAsks>) => setOrganizationAsksServerFn({ data: { organizationSlug, ...change } }),
    onError: (cause) => toast.error(toErrorMessage(cause, "Couldn't change it.")),
    onSettled: () => queryClient.invalidateQueries({ queryKey: organizationAsksKey(organizationSlug) }),
  });
}
