import type { EnvironmentRef } from "@ployz/sdk";
import { environmentsQuery, useCachedStoreView } from "#/modules/config-store/store-view.queries";
import { matchesEnvironmentRef } from "#/modules/config-store/environment-ref";
import { useProtectedAsk as useAsksIn } from "#/modules/policy/protection.queries";

/**
 * Whether a write into `environment` only asks: it is Protected and you can't protect it, so an owner or admin
 * approves it first. False until the listing, the Protected Environments and your role load; Cloud refuses either way.
 */
export function useProtectedAsk(organizationSlug: string, environment: EnvironmentRef) {
  const listing = useCachedStoreView(organizationSlug, environmentsQuery(environment.project ?? ""));
  const current = listing?.ok
    ? listing.value.environments.find((row) => matchesEnvironmentRef(row, environment))
    : undefined;
  return useAsksIn(organizationSlug, current?.id);
}
