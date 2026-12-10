import { memo, use } from "react";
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
import { useIsCanvasNodeSelected } from "../useCanvasInspectorSelection";
import { usePendingNode } from "./usePendingNode";
import { CanvasNodeStoreContext, useCanvasNodePending, type CanvasNodeStore } from "./canvas-node-store";

type StoreConfigCardProps = { config: ConfigListing; selected: boolean; className: string };

export function StoreConfigCard(props: StoreConfigCardProps) {
  const nodeStore = use(CanvasNodeStoreContext);
  return nodeStore !== null
    ? <StoreConfigCardFromStore {...props} nodeStore={nodeStore} />
    : <StoreConfigCardStandalone {...props} />;
}

function StoreConfigCardFromStore({ nodeStore, ...props }: StoreConfigCardProps & { nodeStore: CanvasNodeStore }) {
  const { name, leaving } = useCanvasNodePending(nodeStore, "config", props.config.name);
  return <StoreConfigCardView {...props} name={name} leaving={leaving} />;
}

function StoreConfigCardStandalone(props: StoreConfigCardProps) {
  const { name, leaving } = usePendingNode("config", props.config.name);
  return <StoreConfigCardView {...props} name={name} leaving={leaving} />;
}

function StoreConfigCardView({ config, selected, className, name, leaving }: StoreConfigCardProps & { name: string; leaving: boolean }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const surface = stagedSurface(config.change);
  const chip = config.change === null ? null : stagedChip(config.change, 0);
  return (
    <Link
      to={ENVIRONMENT_RESOURCE_ROUTE_TO}
      params={{ ...params, resourceId: config.id }}
      search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
      data-canvas-node={config.id}
      aria-label={nodeLabel(name, chipWord(chip), NO_MOUNTS_CONFIGURED.word)}
      aria-current={selected ? "page" : undefined}
      draggable={false}
      className={cn("select-none rounded-xl", className)}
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
        <CardContent><StatusLine status={NO_MOUNTS_CONFIGURED} /></CardContent>
      </Card>
    </Link>
  );
}

export const StoreConfigNode = memo(function StoreConfigNode({ data }: { data: { config: ConfigListing } }) {
  const selected = useIsCanvasNodeSelected(data.config.id);
  return (
    <>
      <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
      <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
      <StoreConfigCard config={data.config} selected={selected} className="block h-36 w-72" />
    </>
  );
});
