import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { ProposalCard } from "#/components/agent-sidebar/proposal-card";
import { DashboardPage } from "#/components/dashboard-page";
import { Card, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Skeleton } from "#/components/ui/skeleton";
import { redirectDeployAsk } from "#/modules/deploy-asks/deploy-asks.route-data";
import { proposalOptions } from "#/modules/proposals/proposals.queries";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/approve/$proposalId")({
  loader: ({ context, params: { organizationSlug, proposalId } }) => redirectDeployAsk(context, organizationSlug, proposalId),
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug, proposalId } = Route.useParams();
  const { data: proposal, isPending } = useQuery(proposalOptions(organizationSlug, proposalId));
  return (
    <DashboardPage width="content" title="Approve">
      {isPending ? <Skeleton className="h-40 w-full" />
        : proposal === null || proposal === undefined ? (
          <Card>
            <CardHeader>
              <CardTitle>Nothing to approve here</CardTitle>
              <CardDescription>This link doesn't name anything waiting in this organization.</CardDescription>
            </CardHeader>
          </Card>
        ) : <ProposalCard organizationSlug={organizationSlug} id={proposalId} seed={proposal} />}
    </DashboardPage>
  );
}
