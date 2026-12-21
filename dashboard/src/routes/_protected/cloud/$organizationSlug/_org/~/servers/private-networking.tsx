import { createFileRoute } from "@tanstack/react-router";
import { ExternalLinkIcon } from "lucide-react";
import { DashboardPage } from "#/components/dashboard-page";
import { Button } from "#/components/ui/button";
import { streamRemote } from "#/collections/route-data";
import { docsUrl } from "#/lib/docs";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { useMemberGate } from "#/modules/organization/members.queries";
import { PrivateAddresses } from "#/modules/live-cluster/ui/private-addresses";
import { privateAccessQueryOptions } from "#/modules/private-access/private-access.queries";
import { TailscaleSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/integrations";
import { PrivateNetworkingOverview } from "./-components/private-networking-overview";

const PRIVATE_NETWORKING_DOCS = docsUrl("/docs/services/private-networking");

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/private-networking")({
  staticData: { section: "servers" },
  loader: ({ context, params }) => {
    const scope = clusterScopeOf(params);
    streamRemote(context, privateAccessQueryOptions(scope.organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const scope = useClusterScope();
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  return (
    <DashboardPage width="content" title="Private networking" actions={(
      <Button variant="ghost" size="sm" nativeButton={false} render={<a href={PRIVATE_NETWORKING_DOCS} target="_blank" rel="noreferrer" />}>
        How it works
        <ExternalLinkIcon data-icon="inline-end" aria-hidden />
      </Button>
    )}>
      <PrivateNetworkingOverview scope={scope} />
      <PrivateAddresses organizationSlug={scope.organizationSlug} />
      <TailscaleSection organizationSlug={scope.organizationSlug} editable={editable} />
    </DashboardPage>
  );
}
