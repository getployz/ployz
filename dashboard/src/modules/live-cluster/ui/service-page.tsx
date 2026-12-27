import { CanvasInspectorError, CanvasInspectorPending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorRouteStates";
import type { CanvasService } from "../environment-model";
import { useEnvironmentServices } from "./live-environment";
import { ServiceInspector } from "./service-inspector";

/** The Service a page is open at: a new one's page stays at its name once it runs under its own ID. */
const serviceAt = (services: ReadonlyArray<CanvasService>, serviceId: string) =>
  services.find(({ key }) => key === serviceId) ?? services.find(({ name }) => `new:${name}` === serviceId);

/** The Service an open canvas's URL names, in its inspector. Each keeps its own fields, so a staged edit on one never shows on another. */
export function ServicePage({ params, namespace }: {
  params: { organizationSlug: string; projectSlug: string; environmentSlug: string; serviceId: string };
  namespace: string;
}) {
  const services = useEnvironmentServices(namespace);
  if (services === null) return <CanvasInspectorPending />;
  const service = serviceAt(services, params.serviceId);
  if (service === undefined) return <CanvasInspectorError noun="Service" />;
  const takenHosts = new Set(services.filter((other) => other.key !== service.key)
    .flatMap((other) => other.spec.ports.flatMap((port) => "hostname" in port ? [port.hostname] : [])));
  return <ServiceInspector key={`${service.key}:${JSON.stringify(service.edits)}`} params={params} namespace={namespace} service={service} takenHosts={takenHosts} />;
}
