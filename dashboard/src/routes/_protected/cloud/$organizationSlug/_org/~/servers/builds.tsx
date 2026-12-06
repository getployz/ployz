import { createFileRoute } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { buildOrderQuery } from "#/modules/config-store/store-view.queries";
import { prefetchRemoteWithStoreViews } from "#/modules/config-store/store.route-data";
import { githubWebQueryOptions } from "#/modules/github/github.queries";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { BuildsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/builds-settings";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/builds")({
  staticData: { section: "servers" },
  loader: ({ params, context }) => {
    const { organizationSlug } = clusterScopeOf(params);
    return prefetchRemoteWithStoreViews(context, organizationSlug, [buildOrderQuery()],
      githubWebQueryOptions(), organizationMembersQueryOptions(organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = useClusterScope();
  return (
    <DashboardPage width="content" title="Builds">
      <BuildsSettings organizationSlug={organizationSlug} />
    </DashboardPage>
  );
}
