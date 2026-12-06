import { useParams } from "@tanstack/react-router";

/** The Cluster a Servers page shows. Today an Organization has one, so its slug names it. */
export type ClusterScope = { readonly organizationSlug: string };

/** The Cluster a loader under Servers reads, from its route params. */
export const clusterScopeOf = (params: { readonly organizationSlug: string }): ClusterScope => ({ organizationSlug: params.organizationSlug });

export function useClusterScope(): ClusterScope {
  return clusterScopeOf(useParams({ from: "/_protected/cloud/$organizationSlug" }));
}
