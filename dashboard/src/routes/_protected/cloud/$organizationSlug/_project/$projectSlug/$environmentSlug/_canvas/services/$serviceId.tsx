import { createFileRoute, lazyRouteComponent, useLoaderData } from "@tanstack/react-router";
import { Suspense } from "react";
import { requireUi } from "#/collections/route-data";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { CanvasInspectorError, CanvasInspectorPending } from "../../-components/CanvasInspectorRouteStates";

/** Apart from the page, which the router loads before it hydrates: the inspector needs the SDK's WASM. */
const ServicePage = lazyRouteComponent(() => import("#/modules/live-cluster/ui/service-page"), "ServicePage");

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId",
)({
  loader: () => requireUi(ServicePage),
  pendingComponent: CanvasInspectorPending,
  errorComponent: () => <CanvasInspectorError noun="Service" />,
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  return <Suspense fallback={<CanvasInspectorPending />}><ServicePage params={params} namespace={namespace} /></Suspense>;
}
