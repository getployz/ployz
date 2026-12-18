import { memo, use } from "react";
import { Handle, Position } from "@xyflow/react";
import { useNavigate, useParams } from "@tanstack/react-router";
import { FolderIcon } from "lucide-react";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_ROUTE_FROM, type EnvironmentRouteParams } from "#/lib/environment-routes";
import { chipWord, NO_MOUNTS_CONFIGURED, nodeLabel, stagedChip, stagedSurface } from "./node-status";
import { DeployChip, STAGED_CLASSES, StatusLine } from "./node-status-view";
import { useIsCanvasNodeSelected } from "../useCanvasInspectorSelection";
import { usePendingNode } from "./usePendingNode";
import { CanvasNodeLink, CanvasNodeStoreContext, useCanvasNodePending, type CanvasNodeStore } from "./canvas-node-store";
import { type ConfigListing } from "#/modules/config-store/store-view-types";

type StoreConfigCardProps = { config: ConfigListing; selected: boolean; className: string };

export function StoreConfigCard(props: StoreConfigCardProps) {
  const nodeStore = use(CanvasNodeStoreContext);
  return nodeStore !== null
    ? <StoreConfigCardFromStore {...props} nodeStore={nodeStore} />
    : <StoreConfigCardStandalone {...props} />;
}

function StoreConfigCardFromStore({ nodeStore, ...props }: StoreConfigCardProps & { nodeStore: CanvasNodeStore }) {
  const { name, leaving } = useCanvasNodePending(nodeStore, "config", props.config.name);
  return (
    <StoreConfigCardView
      {...props}
      params={nodeStore.params}
      navigate={nodeStore.navigate}
      preloadNode={nodeStore.preloadNode}
      name={name}
      leaving={leaving}
    />
  );
}

function StoreConfigCardStandalone(props: StoreConfigCardProps) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const { name, leaving } = usePendingNode("config", props.config.name);
  return <StoreConfigCardView {...props} params={params} navigate={navigate} name={name} leaving={leaving} />;
}

function StoreConfigCardView({ config, selected, className, params, navigate, preloadNode, name, leaving }: StoreConfigCardProps & {
  params: EnvironmentRouteParams;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode?: (kind: "service" | "resource", nodeId: string) => void;
  name: string;
  leaving: boolean;
}) {
  const surface = stagedSurface(config.change);
  const chip = config.change === null ? null : stagedChip(config.change, 0);
  return (
    <CanvasNodeLink
      kind="resource"
      nodeId={config.id}
      selected={selected}
      params={params}
      navigate={navigate}
      preloadNode={preloadNode}
      aria-label={nodeLabel(name, chipWord(chip), NO_MOUNTS_CONFIGURED.word)}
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
    </CanvasNodeLink>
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
