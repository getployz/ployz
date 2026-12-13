/** @data-source remote: installation permissions cached a minute: an owner approves them in GitHub, not here */
import { queryOptions } from "@tanstack/react-query";
import { listMissingStorePrGrantsServerFn } from "./store-pr-grants.functions";

/** The installations a Project's PR plans deploy through that haven't accepted what they need. */
export function missingStorePrGrantsQueryOptions(organizationSlug: string, projectSlug: string) {
  return queryOptions({
    queryKey: ["pr-environments", "missing-store-grants", organizationSlug, projectSlug] as const,
    queryFn: () => listMissingStorePrGrantsServerFn({ data: { organizationSlug, projectSlug } }),
    // Permissions change in GitHub, when an owner approves them there.
    staleTime: 60_000,
  });
}
