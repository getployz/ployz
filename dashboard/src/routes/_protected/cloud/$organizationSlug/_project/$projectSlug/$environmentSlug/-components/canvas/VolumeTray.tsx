import { createContext, use, useMemo, useState, type ReactNode } from "react";
import { Link, useLoaderData, useParams } from "@tanstack/react-router";
import { FolderIcon, HardDriveIcon, LinkIcon } from "lucide-react";
import { listNames } from "#/lib/plural";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_RESOURCE_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { stagedSurface } from "./node-status";
import { STAGED_CLASSES, StagedBadge } from "./node-status-view";
import { usePendingNode } from "./usePendingNode";
import type { MountedVolume } from "./types";
import { usePlacementStaged } from "#/modules/volume-placement/volume-placement.hooks";
import { useVolumePlaces } from "#/modules/volumes/volumes.queries";
import type { Places } from "@ployz/sdk";
import { DOT_CLASSES, placeLook, unprotected } from "#/modules/volumes/places";
import { Spinner } from "#/components/ui/spinner";
import type { MountedConfig } from "#/modules/config-store/store-configs";
import { SHARED_VOLUME_WHY } from "#/modules/volume-placement/volume-placement";

/** The Volume whose trays are lit: hovering a shared Volume's tray lights it under every Service that mounts it. */
const LitVolume = createContext<[string | null, (id: string | null) => void]>([null, () => {}]);

export function LitVolumeProvider({ children }: { children: ReactNode }) {
  const [litVolumeId, setLitVolumeId] = useState<string | null>(null);
  const value = useMemo<[string | null, (id: string | null) => void]>(() => [litVolumeId, setLitVolumeId], [litVolumeId]);
  return <LitVolume value={value}>{children}</LitVolume>;
}

export function VolumeTray({ tray: { volume, sharedWith, mountChanged, writers }, selected }: { tray: MountedVolume; selected: boolean }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const [litVolumeId, setLitVolumeId] = use(LitVolume);
  const environment = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).store;
  const placed = usePlacementStaged(params.organizationSlug, environment, volume);
  const places = useVolumePlaces(params.organizationSlug, environment, volume.id);
  const change = volume.change ?? (mountChanged || placed ? "update" : null);
  const surface = stagedSurface(change);
  const { name, leaving } = usePendingNode("volume", volume.name);
  const alsoMounted = sharedWith.length > 0 ? `Also mounted by ${listNames(sharedWith)}` : undefined;
  // Several writers on one directory must be said: it's how data gets corrupted.
  const shared = writers > 1;
  const className = cn(
    "relative -mt-3 mx-1.5 flex h-13 items-end gap-2 rounded-b-xl border border-t-0 bg-muted px-4 pb-2.5 text-xs text-muted-foreground",
    surface && STAGED_CLASSES[surface].surface,
    leaving && "opacity-40",
    alsoMounted && litVolumeId === volume.id && "border-foreground text-foreground",
    selected && "ring-2 ring-foreground",
  );
  const content = <>
    <HardDriveIcon className="size-3.5 shrink-0" />
    <span className={cn("min-w-0 flex-1 truncate", surface && STAGED_CLASSES[surface].name)}>{name}</span>
    {surface === "changed" && change !== null ? <StagedBadge change={change} /> : null}
    {surface === "destructive" ? <span>Removing</span>
      : shared ? <span className="shrink-0 text-warning">shared · {writers} writers</span>
      : places.status === "read" && places.places !== null ? <PlaceDots places={places.places} />
      : alsoMounted ? <LinkIcon className="size-3.5 shrink-0" aria-label={alsoMounted} /> : null}
  </>;
  const hover = { onMouseEnter: () => setLitVolumeId(volume.id), onMouseLeave: () => setLitVolumeId(null) };

  return (
    <Link to={ENVIRONMENT_RESOURCE_ROUTE_TO} params={{ ...params, resourceId: volume.id }}
      search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
      data-canvas-node={volume.id} data-changed={surface === "changed" || undefined} aria-current={selected ? "page" : undefined} draggable={false} className={className} {...hover}
      title={shared ? SHARED_VOLUME_WHY : alsoMounted}>
      {content}
    </Link>
  );
}

function PlaceDots({ places }: { places: Places }) {
  if (places.server === null) return null;
  const label = [places.server, ...places.mirrors.map((mirror) => `${mirror.server}: ${mirror.state}`)].join(" · ");
  return <span className="flex shrink-0 items-center gap-1" role="img" aria-label={label} title={label}>
    <span className={cn("size-1.5 rounded-full", unprotected(places) ? "border border-muted-foreground" : "bg-muted-foreground")} />
    {places.mirrors.map((mirror) => {
      const look = placeLook(mirror);
      return look.busy ? <Spinner key={mirror.slot} className="size-2.5" aria-hidden />
        : <span key={mirror.slot} className={cn("size-1.5 rounded-full", DOT_CLASSES[look.dot])} />;
    })}
  </span>;
}

export function ConfigTray({ tray: { config, dir, mountChanged }, selected }: { tray: MountedConfig; selected: boolean }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const change = config.change ?? (mountChanged ? "update" : null);
  const surface = stagedSurface(change);
  const { name, leaving } = usePendingNode("config", config.name);
  return (
    <Link to={ENVIRONMENT_RESOURCE_ROUTE_TO} params={{ ...params, resourceId: config.id }}
      search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
      data-canvas-node={config.id} data-changed={surface === "changed" || undefined} aria-current={selected ? "page" : undefined} draggable={false}
      className={cn(
        "relative -mt-3 mx-1.5 flex h-13 items-end gap-2 rounded-b-xl border border-t-0 bg-muted px-4 pb-2.5 text-xs text-muted-foreground",
        surface && STAGED_CLASSES[surface].surface,
        leaving && "opacity-40",
        selected && "ring-2 ring-foreground",
      )}>
      <FolderIcon className="size-3.5 shrink-0" />
      <span className={cn("shrink-0", surface && STAGED_CLASSES[surface].name)}>{name}</span>
      {surface === "changed" && change !== null ? <StagedBadge change={change} /> : null}
      <span className="min-w-0 flex-1 truncate text-right font-mono">{surface === "destructive" ? "Removing" : dir}</span>
    </Link>
  );
}

export function ServiceTrays({ trays, configTrays, selectedNodeId }:
  { trays: MountedVolume[]; configTrays: MountedConfig[]; selectedNodeId: string | null }) {
  return <>
    {configTrays.map((tray) => <ConfigTray key={tray.config.id} tray={tray} selected={tray.config.id === selectedNodeId} />)}
    {trays.map((tray) => <VolumeTray key={tray.volume.id} tray={tray} selected={tray.volume.id === selectedNodeId} />)}
  </>;
}
