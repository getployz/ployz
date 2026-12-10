import { createContext, memo, use, useMemo, useState, type ReactNode } from "react";
import { useLoaderData, useNavigate, useParams } from "@tanstack/react-router";
import { FolderIcon, HardDriveIcon, LinkIcon } from "lucide-react";
import { listNames } from "#/lib/plural";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_ROUTE_FROM, type EnvironmentRouteParams } from "#/lib/environment-routes";
import { stagedSurface } from "./node-status";
import { STAGED_CLASSES, StagedBadge } from "./node-status-view";
import { usePendingNode } from "./usePendingNode";
import type { MountedVolume } from "./types";
import { usePlacementStaged } from "#/modules/volume-placement/volume-placement.hooks";
import { useVolumePlaces, type VolumePlaces } from "#/modules/volumes/volumes.queries";
import type { EnvironmentRef, Places } from "@ployz/sdk";
import { DOT_CLASSES, placeLook, unprotected } from "#/modules/volumes/places";
import { Spinner } from "#/components/ui/spinner";
import type { MountedConfig } from "#/modules/config-store/store-configs";
import { SHARED_VOLUME_WHY } from "#/modules/volume-placement/volume-placement";
import { useIsCanvasNodeSelected } from "../useCanvasInspectorSelection";
import {
  CanvasNodeLink,
  CanvasNodeStoreContext,
  useCanvasNodePending,
  useCanvasNodeVolumePlaces,
  useIsLitVolume,
  type CanvasNodeStore,
} from "./canvas-node-store";

/** Fallback context when `VolumeTray` renders outside `CanvasNodeStoreProvider` (standalone tests / mobile list). */
const LitVolume = createContext<[string | null, (id: string | null) => void]>([null, () => {}]);

export function LitVolumeProvider({ children }: { children: ReactNode }) {
  const [litVolumeId, setLitVolumeId] = useState<string | null>(null);
  const value = useMemo<[string | null, (id: string | null) => void]>(() => [litVolumeId, setLitVolumeId], [litVolumeId]);
  return <LitVolume value={value}>{children}</LitVolume>;
}

export const VolumeTray = memo(function VolumeTray({ tray, selected }: { tray: MountedVolume; selected: boolean }) {
  const nodeStore = use(CanvasNodeStoreContext);
  return nodeStore !== null
    ? <VolumeTrayFromStore tray={tray} selected={selected} nodeStore={nodeStore} />
    : <VolumeTrayStandalone tray={tray} selected={selected} />;
});

function VolumeTrayFromStore({ tray, selected, nodeStore }: { tray: MountedVolume; selected: boolean; nodeStore: CanvasNodeStore }) {
  const { name, leaving } = useCanvasNodePending(nodeStore, "volume", tray.volume.name);
  const places = useCanvasNodeVolumePlaces(nodeStore, tray.volume.id);
  const lit = useIsLitVolume(tray.volume.id);
  return (
    <VolumeTrayView
      tray={tray}
      selected={selected}
      params={nodeStore.params}
      environment={nodeStore.environment}
      navigate={nodeStore.navigate}
      preloadNode={nodeStore.preloadNode}
      name={name}
      leaving={leaving}
      places={places}
      lit={lit}
      setLit={nodeStore.setLitVolume}
    />
  );
}

function VolumeTrayStandalone({ tray, selected }: { tray: MountedVolume; selected: boolean }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const [litVolumeId, setLitVolumeId] = use(LitVolume);
  const environment = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).store;
  const places = useVolumePlaces(params.organizationSlug, environment, tray.volume.id);
  const { name, leaving } = usePendingNode("volume", tray.volume.name);
  return (
    <VolumeTrayView
      tray={tray}
      selected={selected}
      params={params}
      environment={environment}
      navigate={navigate}
      name={name}
      leaving={leaving}
      places={places}
      lit={litVolumeId === tray.volume.id}
      setLit={setLitVolumeId}
    />
  );
}

function VolumeTrayView({ tray: { volume, sharedWith, mountChanged, writers }, selected, params, environment, navigate, preloadNode, name, leaving, places, lit, setLit }: {
  tray: MountedVolume;
  selected: boolean;
  params: EnvironmentRouteParams;
  environment: EnvironmentRef;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode?: (kind: "service" | "resource", nodeId: string) => void;
  name: string;
  leaving: boolean;
  places: VolumePlaces;
  lit: boolean;
  setLit: (id: string | null) => void;
}) {
  const placed = usePlacementStaged(params.organizationSlug, environment, volume);
  const change = volume.change ?? (mountChanged || placed ? "update" : null);
  const surface = stagedSurface(change);
  const alsoMounted = sharedWith.length > 0 ? `Also mounted by ${listNames(sharedWith)}` : undefined;
  // Several writers on one directory must be said: it's how data gets corrupted.
  const shared = writers > 1;
  const className = cn(
    "relative -mt-3 mx-1.5 flex h-13 items-end gap-2 rounded-b-xl border border-t-0 bg-muted px-4 pb-2.5 text-xs text-muted-foreground",
    surface && STAGED_CLASSES[surface].surface,
    leaving && "opacity-40",
    alsoMounted && lit && "border-foreground text-foreground",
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
  const hover = { onMouseEnter: () => setLit(volume.id), onMouseLeave: () => setLit(null) };

  return (
    <CanvasNodeLink
      kind="resource"
      nodeId={volume.id}
      selected={selected}
      params={params}
      navigate={navigate}
      preloadNode={preloadNode}
      data-changed={surface === "changed" || undefined}
      className={className}
      {...hover}
      title={shared ? SHARED_VOLUME_WHY : alsoMounted}
    >
      {content}
    </CanvasNodeLink>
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

export const ConfigTray = memo(function ConfigTray({ tray, selected }: { tray: MountedConfig; selected: boolean }) {
  const nodeStore = use(CanvasNodeStoreContext);
  return nodeStore !== null
    ? <ConfigTrayFromStore tray={tray} selected={selected} nodeStore={nodeStore} />
    : <ConfigTrayStandalone tray={tray} selected={selected} />;
});

function ConfigTrayFromStore({ tray, selected, nodeStore }: { tray: MountedConfig; selected: boolean; nodeStore: CanvasNodeStore }) {
  const { name, leaving } = useCanvasNodePending(nodeStore, "config", tray.config.name);
  return (
    <ConfigTrayView
      tray={tray}
      selected={selected}
      params={nodeStore.params}
      navigate={nodeStore.navigate}
      preloadNode={nodeStore.preloadNode}
      name={name}
      leaving={leaving}
    />
  );
}

function ConfigTrayStandalone({ tray, selected }: { tray: MountedConfig; selected: boolean }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const { name, leaving } = usePendingNode("config", tray.config.name);
  return <ConfigTrayView tray={tray} selected={selected} params={params} navigate={navigate} name={name} leaving={leaving} />;
}

function ConfigTrayView({ tray: { config, dir, mountChanged }, selected, params, navigate, preloadNode, name, leaving }: {
  tray: MountedConfig;
  selected: boolean;
  params: EnvironmentRouteParams;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode?: (kind: "service" | "resource", nodeId: string) => void;
  name: string;
  leaving: boolean;
}) {
  const change = config.change ?? (mountChanged ? "update" : null);
  const surface = stagedSurface(change);
  return (
    <CanvasNodeLink
      kind="resource"
      nodeId={config.id}
      selected={selected}
      params={params}
      navigate={navigate}
      preloadNode={preloadNode}
      data-changed={surface === "changed" || undefined}
      className={cn(
        "relative -mt-3 mx-1.5 flex h-13 items-end gap-2 rounded-b-xl border border-t-0 bg-muted px-4 pb-2.5 text-xs text-muted-foreground",
        surface && STAGED_CLASSES[surface].surface,
        leaving && "opacity-40",
        selected && "ring-2 ring-foreground",
      )}
    >
      <FolderIcon className="size-3.5 shrink-0" />
      <span className={cn("shrink-0", surface && STAGED_CLASSES[surface].name)}>{name}</span>
      {surface === "changed" && change !== null ? <StagedBadge change={change} /> : null}
      <span className="min-w-0 flex-1 truncate text-right font-mono">{surface === "destructive" ? "Removing" : dir}</span>
    </CanvasNodeLink>
  );
}

const SelectableVolumeTray = memo(function SelectableVolumeTray({ tray }: { tray: MountedVolume }) {
  const selected = useIsCanvasNodeSelected(tray.volume.id);
  return <VolumeTray tray={tray} selected={selected} />;
});

const SelectableConfigTray = memo(function SelectableConfigTray({ tray }: { tray: MountedConfig }) {
  const selected = useIsCanvasNodeSelected(tray.config.id);
  return <ConfigTray tray={tray} selected={selected} />;
});

/** Canvas trays that subscribe per-tray to selection so selecting a Volume never wakes its Service card. */
export const CanvasServiceTrays = memo(function CanvasServiceTrays({ trays, configTrays }: { trays: MountedVolume[]; configTrays: MountedConfig[] }) {
  return <>
    {configTrays.map((tray) => <SelectableConfigTray key={tray.config.id} tray={tray} />)}
    {trays.map((tray) => <SelectableVolumeTray key={tray.volume.id} tray={tray} />)}
  </>;
});

export function ServiceTrays({ trays, configTrays, selectedNodeId }:
  { trays: MountedVolume[]; configTrays: MountedConfig[]; selectedNodeId: string | null }) {
  return <>
    {configTrays.map((tray) => <ConfigTray key={tray.config.id} tray={tray} selected={tray.config.id === selectedNodeId} />)}
    {trays.map((tray) => <VolumeTray key={tray.volume.id} tray={tray} selected={tray.volume.id === selectedNodeId} />)}
  </>;
}
