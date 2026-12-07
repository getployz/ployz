import { Handle, Position } from "@xyflow/react";
import { Link, useLoaderData, useParams } from "@tanstack/react-router";
import type { Places } from "@ployz/sdk";
import { useRestoreProgress, useVolumePlaces } from "#/modules/volumes/volumes.queries";
import { restoreSource } from "#/modules/volumes/places";
import { HardDriveIcon } from "lucide-react";
import type { VolumeListing } from "@ployz/sdk";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_RESOURCE_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { chipWord, NO_MOUNTS_CONFIGURED, nodeLabel, stagedChip, stagedSurface } from "./node-status";
import { DeployChip, STAGED_CLASSES, StatusLine } from "./node-status-view";
import { useCanvasInspectorSelection } from "../useCanvasInspectorSelection";
import { ResourceGroupContextMenu } from "./GroupSubmenu";
import { usePendingNode } from "./usePendingNode";

const placedLine = (places: Places, deployed: boolean) => {
  const server = places.server ?? places.not_in_use[0]?.server;
  if (server === undefined) {
    const silent = places.silent.map((note) => note.server);
    return silent.length === 0 || !deployed ? null : { word: `${silent.join(", ")} ${silent.length === 1 ? "isn't" : "aren't"} answering`, tone: "unreachable" as const, since: null };
  }
  return {
    word: places.in_use === null ? `Not in use · ${server}` : `In use by ${places.in_use} · ${server}`,
    tone: places.in_use === null ? "idle" as const : "ok" as const,
    since: null,
  };
};

/** A Volume no Service here mounts, on the canvas and in its phone list: the one kind of Volume that is its own node. */
export function StoreVolumeCard({ volume, selected, className }: { volume: VolumeListing; selected: boolean; className: string }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const surface = stagedSurface(volume.change);
  const { name, leaving } = usePendingNode("volume", volume.name);
  const chip = volume.change === null ? null : stagedChip(volume.change, 0);
  const places = useVolumePlaces(params.organizationSlug, useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).store, volume.id);
  const restoring = useRestoreProgress(params.organizationSlug, volume.id).running;
  const pending = volume.restore?.state === "pending" && !volume.restore.moved ? volume.restore : null;
  const status = pending !== null
    ? { word: restoring ? `Restoring from ${restoreSource(pending)}` : `Not restored yet · from ${restoreSource(pending)}`, tone: "idle" as const, since: null }
    : (places.status === "read" && places.places ? placedLine(places.places, volume.deployed) : null) ?? NO_MOUNTS_CONFIGURED;
  return (
    <ResourceGroupContextMenu member={{ resourceType: "volume", resourceId: volume.id }}>
      <Link
        to={ENVIRONMENT_RESOURCE_ROUTE_TO}
        params={{ ...params, resourceId: volume.id }}
        search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
        data-canvas-node={volume.id}
        aria-label={nodeLabel(name, chipWord(chip), status.word)}
        aria-current={selected ? "page" : undefined}
        draggable={false}
        className={cn("rounded-xl", className)}
      >
        <Card size="node" state={surface}
          className={cn("h-full justify-between", leaving && "opacity-40")} data-selected={selected} data-leaving={leaving || undefined}>
          <CardHeader>
            <div className="flex items-start gap-3">
              <Avatar><AvatarFallback><HardDriveIcon /></AvatarFallback></Avatar>
              <CardTitle className={cn("min-w-0 flex-1 truncate", surface && STAGED_CLASSES[surface].name)}>{name}</CardTitle>
              <DeployChip chip={chip} />
            </div>
          </CardHeader>
          <CardContent><StatusLine status={status} issues={null} /></CardContent>
        </Card>
      </Link>
    </ResourceGroupContextMenu>
  );
}

export function StoreVolumeNode({ data }: { data: { volume: VolumeListing } }) {
  const { selectedNodeId } = useCanvasInspectorSelection();
  return (
    <>
      <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
      <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
      <StoreVolumeCard volume={data.volume} selected={selectedNodeId === data.volume.id} className="block h-36 w-72" />
    </>
  );
}
