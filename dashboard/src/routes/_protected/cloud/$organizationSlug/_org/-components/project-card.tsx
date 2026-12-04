import { useId } from "react";
import { Background, BackgroundVariant, ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import type { ServiceListing } from "@ployz/sdk";
import type { RuntimeLensStatus, RuntimeServiceRecord } from "#/modules/runtime/runtime.collection";
import { serviceIcon } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/canvas/service-icon";
import { cn } from "#/lib/utils";
import { servicesOnline } from "#/modules/runtime/services-online";

// Two rows of tiles fit the canvas's minimum height; the narrowest card holds four per row.
const MAX_TILES = 8;

export function ProjectCard({
  name,
  environment,
  runtimeServices,
  runtimeStatus,
  unconfirmed,
}: {
  name: string;
  /** Its Services by name; `slug` is how runtime evidence names each in the Namespace. */
  environment: { name: string; namespace: string; services: { id: string; name: string; slug: string; config: { source: { type: ServiceListing["source"] } } }[] } | null;
  runtimeServices: readonly RuntimeServiceRecord[];
  runtimeStatus: RuntimeLensStatus;
  /** The Servers that read Offline or Unknown; what they last reported doesn't count as online. */
  unconfirmed: ReadonlySet<string>;
}) {
  const backgroundId = useId();
  const services = environment?.services ?? [];
  const overflow = services.length > MAX_TILES ? services.length - (MAX_TILES - 1) : 0;
  const shown = overflow ? services.slice(0, MAX_TILES - 1) : services;
  const { online, label } = environment ? servicesOnline(environment, runtimeServices, runtimeStatus, unconfirmed) : { online: null, label: "No services" };

  return (
    <Card className="h-full transition-colors group-hover/project:ring-foreground/30">
      <CardHeader>
        <CardTitle className="truncate" title={name}>{name}</CardTitle>
      </CardHeader>
      <CardContent>
        <div className="react-flow relative isolate flex min-h-56 flex-col overflow-hidden rounded-lg border">
          <ReactFlowProvider>
            <Background id={backgroundId} variant={BackgroundVariant.Dots} gap={16} size={1} />
          </ReactFlowProvider>
          <div className="relative flex flex-1 flex-wrap content-center items-center justify-center gap-3 p-4" aria-label="Services">
            {shown.map(service => (
              <span key={service.id} title={service.name} className="flex size-12 shrink-0 items-center justify-center rounded-lg border bg-card [&_svg]:size-6">
                {serviceIcon(service.config.source.type)}
                <span className="sr-only">{service.name}</span>
              </span>
            ))}
            {overflow > 0 && (
              <span title={services.slice(MAX_TILES - 1).map(service => service.name).join(", ")}
                className="flex size-12 shrink-0 items-center justify-center rounded-lg border bg-card text-sm font-medium text-muted-foreground">
                +{overflow}
                <span className="sr-only"> more services</span>
              </span>
            )}
          </div>
          <div className="relative flex flex-wrap items-center gap-x-2 gap-y-1 p-3 text-xs text-muted-foreground">
            {environment && <>
              <span aria-hidden="true" className={cn("size-2 shrink-0 rounded-full", online !== null && online > 0 ? "bg-success" : "bg-muted-foreground")} />
              <span className="min-w-0 truncate" title={environment.name}>{environment.name.toLowerCase()}</span>
              <span aria-hidden="true">·</span>
            </>}
            <span>{label}</span>
          </div>
        </div>
      </CardContent>
    </Card>
  );
}
