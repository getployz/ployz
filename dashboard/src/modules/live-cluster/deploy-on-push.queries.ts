/** @data-source remote: which Services a branch deploys on push, by Cloud's own connection to the Servers, and how Cloud's last drive of each branch ended; read when an Environment opens and polled every 10 seconds while it shows, because a push starts and ends with nobody here */
import { queryOptions, skipToken } from "@tanstack/react-query";
import { pushedServicesServerFn } from "./live-cluster.functions";

/** `offered` is false where deploy on push is still hidden. */
export function pushedServicesQueryOptions(organizationSlug: string, namespace: string, offered: boolean) {
  return queryOptions({
    queryKey: ["pushed-services", organizationSlug, namespace, offered] as const,
    queryFn: offered ? () => pushedServicesServerFn({ data: { organizationSlug, namespace } }) : skipToken,
    staleTime: 10_000,
    refetchInterval: 10_000,
  });
}
