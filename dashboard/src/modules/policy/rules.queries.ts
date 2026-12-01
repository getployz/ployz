/** @data-source remote: the Organization's permission rules, prefetched by Organization Settings, fresh for 30s and refetched after this tab sets or removes one; a rule set elsewhere shows on the next refetch */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { listRulesServerFn, removeRuleServerFn } from "#/modules/policy/rules.functions";

const rulesKey = (organizationSlug: string) => ["organization-rules", organizationSlug] as const;

export function organizationRulesQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: rulesKey(organizationSlug),
    queryFn: () => listRulesServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

/** Refetches the rules once this tab has set one. */
export function useRefreshOrganizationRules(organizationSlug: string) {
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: rulesKey(organizationSlug) });
}

export function useRemoveOrganizationRule(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => removeRuleServerFn({ data: { organizationSlug, id } }),
    onError: (cause) => toast.error(toErrorMessage(cause, "Couldn't remove the rule.")),
    onSettled: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: rulesKey(organizationSlug) }),
      queryClient.invalidateQueries({ queryKey: ["protected-environments", organizationSlug] }),
    ]),
  });
}
