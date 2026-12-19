import { useLiveSuspenseQuery } from "@tanstack/react-db";
import { useServerFn } from "@tanstack/react-start";
import { getClusterDomainCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { checkClusterDomainNowServerFn } from "#/modules/cluster-domain/cluster-domain.functions";
import { ClusterDomainSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/ClusterDomainSection";

/** The Cluster Domain its Services get free addresses under. */
export function PublicNetworking({ scope }: { scope: ClusterScope }) {
  const { data: rows } = useLiveSuspenseQuery(getClusterDomainCollection(scope.organizationSlug, useCollectionScope()));
  const checkNow = useServerFn(checkClusterDomainNowServerFn);
  return <ClusterDomainSection organizationSlug={scope.organizationSlug} domain={rows[0] ?? null} onCheck={() => checkNow({ data: { organizationSlug: scope.organizationSlug } })} />;
}
