/** @data-source remote: every deployed Service's private name, read from the Config Store when Private networking opens and kept 30s, so a Deploy shows on the next visit or focus */
import { queryOptions, useSuspenseQuery } from "@tanstack/react-query";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { readPrivateAddressesServerFn } from "./private-addresses.functions";

export function privateAddressesQueryOptions({ organizationSlug }: ClusterScope) {
  return queryOptions({
    queryKey: ["private-addresses", organizationSlug] as const,
    queryFn: () => readPrivateAddressesServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export const usePrivateAddresses = (scope: ClusterScope) => useSuspenseQuery(privateAddressesQueryOptions(scope)).data;
