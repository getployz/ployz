import { Handle, Position } from "@xyflow/react";
import { Link, useParams } from "@tanstack/react-router";
import { FolderIcon } from "lucide-react";
import type { ConfigListing } from "@ployz/sdk";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_RESOURCE_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { chipWord, NO_MOUNTS_CONFIGURED, nodeLabel, stagedChip, stagedSurface } from "./node-status";
import { DeployChip, STAGED_CLASSES, StatusLine } from "./node-status-view";
import { useCanvasInspectorSelection } from "../useCanvasInspectorSelection";
import { ResourceGroupContextMenu } from "./GroupSubmenu";
import { usePendingNode } from "./usePendingNode";

export function StoreConfigCard({ config, selected, className }: { config: ConfigListing; selected: boolean; className: string }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const surface = stagedSurface(config.change);
  const { name, leaving } = usePendingNode("config", config.name);
  const chip = config.change === null ? null : stagedChip(config.change, 0);
  return (
    <ResourceGroupContextMenu member={{ resourceType: "config", resourceId: config.id }}>
      <Link
        to={ENVIRONMENT_RESOURCE_ROUTE_TO}
        params={{ ...params, resourceId: config.id }}
        search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
        data-canvas-node={config.id}
        aria-label={nodeLabel(name, chipWord(chip), NO_MOUNTS_CONFIGURED.word)}
        aria-current={selected ? "page" : undefined}
        draggable={false}
        className={cn("rounded-xl", className)}
      >
        <Card size="node" state={surface}
          className={cn("h-full justify-between", leaving && "opacity-40")} data-selected={selected} data-leaving={leaving || undefined}>
          <CardHeader>
            <div className="flex items-start gap-3">
              <Avatar><AvatarFallback><FolderIcon /></AvatarFallback></Avatar>
              <CardTitle className={cn("min-w-0 flex-1 truncate", surface && STAGED_CLASSES[surface].name)}>{name}</CardTitle>
              <DeployChip chip={chip} />
            </div>
          </CardHeader>
          <CardContent><StatusLine status={NO_MOUNTS_CONFIGURED} issues={null} /></CardContent>
        </Card>
      </Link>
    </ResourceGroupContextMenu>
  );
}

export function StoreConfigNode({ data }: { data: { config: ConfigListing } }) {
  const { selectedNodeId } = useCanvasInspectorSelection();
  return (
    <>
      <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
      <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
      <StoreConfigCard config={data.config} selected={selectedNodeId === data.config.id} className="block h-36 w-72" />
    </>
  );
}
