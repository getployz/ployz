import { createFileRoute, useLoaderData } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { ConnectGate } from "#/modules/live-cluster/ui/connect-gate";
import { HistoryPage } from "#/modules/live-cluster/ui/history-page";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/history")({
  staticData: { section: "history" },
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  return (
    <DashboardPage width="content" title="History">
      <ConnectGate><HistoryPage namespace={namespace} place={params} /></ConnectGate>
    </DashboardPage>
  );
}
