import type { DockerVolume } from "@ployz/sdk";
import { Link, useParams } from "@tanstack/react-router";
import { Background, BackgroundVariant, type Node, type NodeProps, ReactFlow, ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { BoxIcon, DatabaseIcon } from "lucide-react";
import { useMemo } from "react";
import { Badge } from "#/components/ui/badge";
import { ENVIRONMENT_RESOURCE_ROUTE_TO, ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO } from "#/lib/environment-routes";
import { cn } from "#/lib/utils";
import { sourceLine } from "#/modules/drafts/staged-source";
import { type CanvasService, volumeName } from "../environment-model";

type ServiceNode = Node<{ service: CanvasService }, "liveService">;
type VolumeNode = Node<{ volume: DockerVolume; server: string }, "liveVolume">;

const COLUMN = 300;
const ROW = 180;
const PER_ROW = 4;

/** How a Service's copies are doing, in words and one state colour. */
export type CopiesState = { readonly words: string; readonly tone: "success" | "warning" | "destructive" | "info" | "muted" };

export function copiesState(service: CanvasService): CopiesState {
  if (service.isNew) return { words: "Not deployed", tone: "muted" };
  const running = service.copies.filter((copy) => copy.state === "running");
  const unhealthy = running.filter((copy) => copy.health === "unhealthy" || copy.health === "failing");
  if (running.length === 0) return { words: "Not running", tone: "destructive" };
  if (unhealthy.length > 0) return { words: `${unhealthy.length} unhealthy`, tone: "warning" };
  if (running.length < service.copies.length) return { words: `${running.length} of ${service.copies.length} running`, tone: "warning" };
  return { words: running.length === 1 ? "Running" : `${running.length} running`, tone: "success" };
}

const TONES = { success: "bg-success", warning: "bg-warning", destructive: "bg-destructive", info: "bg-info", muted: "bg-muted-foreground" } as const;

function LiveServiceNode({ data: { service } }: NodeProps<ServiceNode>) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const state = copiesState(service);
  const staged = service.edits.length > 0 || service.isNew || service.removing;
  return (
    <Link to={ENVIRONMENT_SERVICE_ROUTE_TO} params={{ ...params, serviceId: service.key }} data-canvas-node={service.key}
      data-changed={staged}
      className="flex w-64 flex-col gap-2 rounded-lg border bg-card p-3 text-left shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-ring data-[changed=true]:border-changed-border">
      <div className="flex items-center gap-2">
        <BoxIcon className="size-4 text-muted-foreground" />
        <span className="truncate text-sm font-medium">{service.name}</span>
        {staged ? <Badge variant="changed" className="ml-auto">{service.removing ? "Removing" : service.isNew ? "New" : "Staged"}</Badge> : null}
      </div>
      <span className="truncate font-mono text-xs text-muted-foreground">{service.source === null ? service.spec.container.image : sourceLine(service.source)}</span>
      <span className="flex items-center gap-1.5 text-xs">
        <span className={cn("size-2 rounded-full", TONES[state.tone])} />
        {state.words}
      </span>
    </Link>
  );
}

function LiveVolumeNode({ data: { volume, server } }: NodeProps<VolumeNode>) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const id = `${volume.id.machine_id}:${volume.id.name}`;
  return (
    <Link to={ENVIRONMENT_RESOURCE_ROUTE_TO} params={{ ...params, resourceId: id }} data-canvas-node={id}
      className="flex w-56 items-center gap-2 rounded-lg border bg-card p-3 shadow-sm outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <DatabaseIcon className="size-4 text-muted-foreground" />
      <span className="flex min-w-0 flex-col">
        <span className="truncate text-sm font-medium">{volumeName(volume)}</span>
        <span className="truncate text-xs text-muted-foreground">{server}</span>
      </span>
    </Link>
  );
}

const nodeTypes = { liveService: LiveServiceNode, liveVolume: LiveVolumeNode };

/** The Environment's Services and Volumes as the Servers run them, each staged change marked. */
export function EnvironmentCanvas({ services, volumes, serverName }: {
  services: ReadonlyArray<CanvasService>;
  volumes: ReadonlyArray<DockerVolume>;
  serverName: (id: string) => string;
}) {
  const nodes = useMemo(() => {
    const placed: Array<ServiceNode | VolumeNode> = services.map((service, index) => ({
      id: service.key, type: "liveService", data: { service },
      position: { x: (index % PER_ROW) * COLUMN, y: Math.floor(index / PER_ROW) * ROW },
    }));
    const below = Math.ceil(services.length / PER_ROW) * ROW;
    volumes.forEach((volume, index) => placed.push({
      id: `${volume.id.machine_id}:${volume.id.name}`, type: "liveVolume", data: { volume, server: serverName(volume.id.machine_id) },
      position: { x: (index % PER_ROW) * COLUMN, y: below + Math.floor(index / PER_ROW) * (ROW / 2) },
    }));
    return placed;
  }, [services, volumes, serverName]);
  return (
    <div className="absolute inset-0">
      <ReactFlowProvider>
        <ReactFlow nodes={nodes} edges={[]} nodeTypes={nodeTypes} fitView proOptions={{ hideAttribution: true }}
          nodesDraggable={false} nodesConnectable={false} minZoom={0.3} maxZoom={1.5}>
          <Background variant={BackgroundVariant.Dots} gap={16} size={1} />
        </ReactFlow>
      </ReactFlowProvider>
    </div>
  );
}
