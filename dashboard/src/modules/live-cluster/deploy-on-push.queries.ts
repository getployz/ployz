/** @data-source remote: which Services a branch deploys on push, by Cloud's own connection to the Servers, and how Cloud's last drive of each branch ended; read when an Environment opens and polled every 10 seconds while it shows, because a push starts and ends with nobody here, unless the Organization has no GitHub account connected and no branch deploys here */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { githubRepoAccessQueryOptions } from "#/modules/github/github.queries";
import { pushedServicesServerFn } from "./live-cluster.functions";

export function pushedServicesQueryOptions(organizationSlug: string, namespace: string) {
  return queryOptions({
    queryKey: ["pushed-services", organizationSlug, namespace] as const,
    queryFn: () => pushedServicesServerFn({ data: { organizationSlug, namespace } }),
    staleTime: 10_000,
    refetchInterval: 10_000,
  });
}

/** Each Service a branch deploys here, as {@link pushedServicesQueryOptions} reads it; none while unread. */
export function usePushedServices(organizationSlug: string, namespace: string) {
  const connected = useQuery(githubRepoAccessQueryOptions(organizationSlug)).data?.hasInstallations !== false;
  const pushed = useQuery({
    ...pushedServicesQueryOptions(organizationSlug, namespace),
    refetchInterval: ({ state }) => connected || state.data?.length !== 0 ? 10_000 : false,
  });
  return pushed.data ?? [];
}
