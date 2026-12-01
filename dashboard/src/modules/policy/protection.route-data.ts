import { prefetchRemote, type RouteDataContext } from "#/collections/route-data";
import { requireStoreEnvironment } from "#/modules/config-store/store.route-data";
import { protectedEnvironmentsQueryOptions } from "./protection.queries";

/**
 * The Config Store Environment a route names, read together with the Organization's Protected Environments, which its
 * pages show and guard writes by; not found otherwise.
 */
export async function requireEnvironmentAndProtection(context: RouteDataContext,
  input: { organizationSlug: string; projectSlug: string; environmentSlug: string }) {
  const [environment] = await Promise.all([
    requireStoreEnvironment(context, input),
    prefetchRemote(context, protectedEnvironmentsQueryOptions(input.organizationSlug)),
  ]);
  return environment;
}
