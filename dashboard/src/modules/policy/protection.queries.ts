/** @data-source remote: the Organization's Protected Environments, prefetched by every Environment page, fresh for 30s and refetched after this tab protects or unprotects one; one changed elsewhere shows on the next refetch */
import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { useYouMay } from "#/modules/organization/members.queries";
import { protectedEnvironmentsServerFn, setProtectedServerFn } from "#/modules/policy/protection.functions";

const protectedKey = (organizationSlug: string) => ["protected-environments", organizationSlug] as const;

export function protectedEnvironmentsQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: protectedKey(organizationSlug),
    queryFn: () => protectedEnvironmentsServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

/** Whether Environment `environmentId` is Protected; undefined until the list loads. */
export function useIsProtected(organizationSlug: string, environmentId: string | undefined): boolean | undefined {
  const { data } = useQuery(protectedEnvironmentsQueryOptions(organizationSlug));
  return data === undefined || environmentId === undefined ? undefined : data.includes(environmentId);
}

/** Whether a write into Environment `environmentId` only asks: it is Protected and you can't protect it. False until both load. */
export function useProtectedAsk(organizationSlug: string, environmentId: string | undefined) {
  const isProtected = useIsProtected(organizationSlug, environmentId);
  const mayProtect = useYouMay(organizationSlug, "environments:protect");
  return isProtected === true && mayProtect === false;
}

/** Protects or unprotects an Environment, then refetches the list and the Organization's rules. */
export function useSetProtected(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { environmentId: string; protected: boolean }) => setProtectedServerFn({ data: { organizationSlug, ...input } }),
    onError: (cause, input) => toast.error(toErrorMessage(cause, input.protected ? "Couldn't protect it." : "Couldn't unprotect it.")),
    onSettled: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: protectedKey(organizationSlug) }),
      queryClient.invalidateQueries({ queryKey: ["organization-rules", organizationSlug] }),
    ]),
  });
}
