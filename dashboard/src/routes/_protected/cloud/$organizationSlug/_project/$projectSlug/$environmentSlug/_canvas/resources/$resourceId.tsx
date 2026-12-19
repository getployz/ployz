import { createFileRoute, useLoaderData } from "@tanstack/react-router";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { VolumeInspector } from "#/modules/live-cluster/ui/volume-inspector";
import { useLiveNamespace } from "#/modules/live-cluster/live-cluster-provider";
import { CanvasInspectorError, CanvasInspectorPending } from "../../-components/CanvasInspectorRouteStates";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId",
)({
  pendingComponent: CanvasInspectorPending,
  errorComponent: () => <CanvasInspectorError noun="Volume" />,
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const live = useLiveNamespace(namespace);
  if (live.data === undefined) return <CanvasInspectorPending />;
  const volume = live.data.volumes.find((candidate) => `${candidate.id.machine_id}:${candidate.id.name}` === params.resourceId);
  if (volume === undefined) return <CanvasInspectorError noun="Volume" />;
  return <VolumeInspector params={params} volume={volume} services={live.data.services} />;
}
