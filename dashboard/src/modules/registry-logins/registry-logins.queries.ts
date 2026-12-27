/** @data-source remote: the registries the Servers hold a login for, read through Cloud by a page that lists them */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { optimisticListRemove } from "#/lib/optimistic";
import type { Fleet } from "#/modules/live-cluster/live-cluster";
import { readRegistryLoginsServerFn, removeRegistryLoginServerFn } from "./registry-logins.functions";
import { type LoginInput, saveLogin } from "./save-login";

export const registryLoginsQuery = (organizationSlug: string) => queryOptions({
  queryKey: ["registry-logins", organizationSlug] as const,
  queryFn: () => readRegistryLoginsServerFn({ data: { organizationSlug } }),
  staleTime: 30_000,
});

/**
 * Forgets the token as the form closes, where the mutation cache would keep it for five minutes. The new row isn't read
 * back, since Cloud may ask a Server the login hasn't reached yet.
 */
export function useSaveLogin(organizationSlug: string, fleet: Fleet) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: LoginInput) => saveLogin(organizationSlug, fleet, input),
    gcTime: 0,
    onSuccess: (host) => queryClient.setQueryData(registryLoginsQuery(organizationSlug).queryKey,
      (hosts) => [...new Set([...hosts ?? [], host])].sort()),
  });
}

export function useRemoveLogin(organizationSlug: string) {
  const queryClient = useQueryClient();
  const { onMutate, rollback } = optimisticListRemove(queryClient, registryLoginsQuery(organizationSlug).queryKey,
    (host: string, removed: string) => host === removed);
  return useMutation({
    mutationFn: (host: string) => removeRegistryLoginServerFn({ data: { organizationSlug, host } }),
    onMutate,
    onError: (error, _host, context) => {
      rollback(context);
      toast.error(toErrorMessage(error, "Couldn't remove the login."));
    },
  });
}
