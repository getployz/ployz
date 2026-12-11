import { useEffect } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { organizationKeys } from "#/modules/organization/organization-state.queries";
import { finishSetupServerFn } from "#/modules/organization-setup/organization-setup.functions";
import { useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";
import { useServers } from "#/modules/machines/use-servers";

/** Ends onboarding: the Organization's gate opens and every page shows its usual chrome again. */
export function useFinishOnboarding(organizationSlug: string) {
  const queryClient = useQueryClient();
  const router = useRouter();
  return useMutation({
    mutationFn: async () => {
      await finishSetupServerFn({ data: { organizationSlug } });
      await queryClient.invalidateQueries({ queryKey: organizationKeys.all, refetchType: "all" });
      await router.invalidate();
    },
    onError: (error) => toast.error(toErrorMessage(error, "Couldn't finish. Try again.")),
  });
}

/**
 * Visitors reach a new Organization's apps on public ports at their generated ployz address until someone picks
 * otherwise under the install line's Options. Saved before the first line is minted, which founds the Cluster with it.
 */
export function useDefaultTraffic(organizationSlug: string) {
  const traffic = useTrafficPlan(organizationSlug);
  const { servers } = useServers(organizationSlug);
  const unset = traffic.plan === null && servers.length === 0;
  useEffect(() => {
    if (unset) void traffic.choose({ kind: "public" }).catch(() => undefined);
  }, [unset, traffic]);
  return traffic;
}
