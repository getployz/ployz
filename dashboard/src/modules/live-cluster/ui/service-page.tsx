import { CanvasInspectorError, CanvasInspectorPending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorRouteStates";
import { useEnvironmentServices } from "./live-environment";
import { ServiceInspector } from "./service-inspector";

/** The Service an open canvas's URL names, in its inspector. Each keeps its own fields, so a staged edit on one never shows on another. */
export function ServicePage({ params, namespace }: {
  params: { organizationSlug: string; projectSlug: string; environmentSlug: string; serviceId: string };
  namespace: string;
}) {
  const services = useEnvironmentServices(namespace);
  if (services === null) return <CanvasInspectorPending />;
  const service = services.find(({ key }) => key === params.serviceId)
    // A new Service gets its own ID once it runs, while the page is still open at its name.
    ?? services.find(({ name }) => `new:${name}` === params.serviceId);
  if (service === undefined) return <CanvasInspectorError noun="Service" />;
  const takenHosts = new Set(services.filter((other) => other.key !== service.key)
    .flatMap((other) => other.spec.ports.flatMap((port) => "hostname" in port ? [port.hostname] : [])));
  return <ServiceInspector key={`${service.key}:${JSON.stringify(service.edits)}`} params={params} namespace={namespace} service={service} takenHosts={takenHosts} />;
}
