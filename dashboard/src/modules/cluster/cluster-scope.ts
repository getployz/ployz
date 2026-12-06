import { useParams } from "@tanstack/react-router";

export type ClusterScope = { readonly organizationSlug: string };

export const clusterScopeOf = (params: { readonly organizationSlug: string }): ClusterScope => ({ organizationSlug: params.organizationSlug });

export function useClusterScope(): ClusterScope {
  return clusterScopeOf(useParams({ from: "/_protected/cloud/$organizationSlug" }));
}
