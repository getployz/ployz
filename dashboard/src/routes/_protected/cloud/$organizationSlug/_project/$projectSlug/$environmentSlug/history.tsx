import { createFileRoute, lazyRouteComponent, useLoaderData } from "@tanstack/react-router";
import { Suspense } from "react";
import { requireUi } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { ConnectGate } from "#/modules/live-cluster/ui/connect-gate";
import { HistoryPending } from "#/modules/live-cluster/ui/history-pending";

/** Apart from the page, which the router loads before it hydrates: the history needs the SDK's WASM. */
const HistoryPage = lazyRouteComponent(() => import("#/modules/live-cluster/ui/history-page"), "HistoryPage");

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/history")({
  staticData: { section: "history" },
  loader: () => requireUi(HistoryPage),
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  return (
    <DashboardPage width="content" title="History">
      <ConnectGate><Suspense fallback={<HistoryPending />}><HistoryPage namespace={namespace} place={params} /></Suspense></ConnectGate>
    </DashboardPage>
  );
}
