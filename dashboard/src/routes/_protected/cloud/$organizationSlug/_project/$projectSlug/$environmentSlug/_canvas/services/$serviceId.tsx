import { createFileRoute, useLoaderData } from "@tanstack/react-router";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { useEnvironmentServices } from "#/modules/live-cluster/ui/live-environment";
import { ServiceInspector } from "#/modules/live-cluster/ui/service-inspector";
import { CanvasInspectorError, CanvasInspectorPending } from "../../-components/CanvasInspectorRouteStates";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId",
)({
  pendingComponent: CanvasInspectorPending,
  errorComponent: () => <CanvasInspectorError noun="Service" />,
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const services = useEnvironmentServices(namespace);
  if (services === null) return <CanvasInspectorPending />;
  const service = services.find((candidate) => candidate.key === params.serviceId);
  if (service === undefined) return <CanvasInspectorError noun="Service" />;
  // Each Service keeps its own fields, so a staged edit on one never shows on another.
  const takenHosts = new Set(services.filter((other) => other.key !== service.key)
    .flatMap((other) => other.spec.ports.flatMap((port) => "hostname" in port ? [port.hostname] : [])));
  return <ServiceInspector key={`${service.key}:${JSON.stringify(service.edits)}`} params={params} namespace={namespace} service={service} takenHosts={takenHosts} />;
}
