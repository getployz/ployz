import { useId } from "react";
import { Background, BackgroundVariant, ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { Card, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import type { RuntimeLensStatus, RuntimeServiceRecord } from "#/modules/runtime/runtime.collection";
import { serviceIcon } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/canvas/service-icon";
import { cn } from "#/lib/utils";
import { servicesOnline } from "#/modules/runtime/services-online";
import { type ServiceListing } from "#/modules/config-store/store-view-types";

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
      <CardFooter className="react-flow relative isolate min-h-56 flex-1 flex-col items-stretch overflow-hidden">
        <ReactFlowProvider>
          <Background id={backgroundId} variant={BackgroundVariant.Dots} gap={16} size={1} color="color-mix(in srgb, var(--canvas-dot) 35%, transparent)" />
        </ReactFlowProvider>
        <div className="relative flex flex-1 flex-wrap content-center items-center justify-center gap-2.5" aria-label="Services">
          {shown.map(service => (
            <span key={service.id} title={service.name} className="flex size-9 shrink-0 items-center justify-center rounded-md bg-card shadow-xs ring-1 ring-foreground/10 [&_svg]:size-4">
              {serviceIcon(service.config.source.type)}
              <span className="sr-only">{service.name}</span>
            </span>
          ))}
          {overflow > 0 && (
            <span title={services.slice(MAX_TILES - 1).map(service => service.name).join(", ")}
              className="flex size-9 shrink-0 items-center justify-center rounded-md bg-card text-xs font-medium text-muted-foreground shadow-xs ring-1 ring-foreground/10">
              +{overflow}
              <span className="sr-only"> more services</span>
            </span>
          )}
        </div>
        <div className="relative flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
          {environment && <>
            <span aria-hidden="true" className={cn("size-2 shrink-0 rounded-full", online !== null && online > 0 ? "bg-success" : "bg-muted-foreground")} />
            <span className="min-w-0 truncate" title={environment.name}>{environment.name.toLowerCase()}</span>
            <span aria-hidden="true">·</span>
          </>}
          <span>{label}</span>
        </div>
      </CardFooter>
    </Card>
  );
}
