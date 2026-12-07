import type { ConfigListing, DiffView, JsonValue, ServiceListing, VolumeListing } from "@ployz/sdk";
import type { MountedConfig } from "#/modules/config-store/store-configs";
import type { Edge, Node } from "@xyflow/react";
import type { RoutedData } from "#/modules/canvas/routed-edges";
import type { CanvasGroup, CanvasGroupColor } from "#/modules/canvas/canvas-groups";

export type CanvasResourceType = "service" | "volume" | "config";
export type CanvasPositionResourceType = CanvasResourceType | "group";

export type CanvasRect = { x: number; y: number; width: number; height: number };

export type CanvasGroupChildPreview =
  | { kind: "service"; id: string; name: string; source: ServiceListing["source"] }
  | { kind: "volume"; id: string; name: string }
  | { kind: "config"; id: string; name: string }
  | { kind: "group"; id: string; name: string; color: CanvasGroupColor };

export type CanvasGroupNodeData = {
  group: CanvasGroup;
  resourceType: "group";
  resourceId: string;
  environmentId: string;
  isFrame: boolean;
  bounds: CanvasRect;
  directChildren: CanvasGroupChildPreview[];
  serviceCount: number;
  resourceCount: number;
  stagedCount: number;
  isDropTarget: boolean;
  isEditingName: boolean;
};

export type CanvasGroupFlowNode = Node<CanvasGroupNodeData, "canvasGroup">;

export type StoreCanvasService = {
  service: ServiceListing;
  /** How many of its Settings the next Deploy changes. */
  changeCount: number;
  /** How runtime evidence names it, `NAMESPACE/PRIVATE_DNS`; null when the Environment has no Namespace. */
  runtimeIdentity: string | null;
  /** How many replicas its deployed Settings ask for across its regions, when they say. */
  desiredReplicas: number | null;
  /** Its `replicas` as the next Deploy has it: a count, or one per region. */
  replicas: JsonValue;
  /** The Volumes it mounts, as trays under its card. */
  trays: MountedVolume[];
  /** The Configs it mounts, as trays under its card, above its Volumes. */
  configTrays: MountedConfig[];
  /** Its secrets without a value, none staged: deploys skip them until they are set. */
  notSet: string[];
};

export type MountedVolume = { volume: VolumeListing; sharedWith: string[]; mountChanged: boolean; writers: number };

export type CanvasStoreServiceNode = Node<StoreCanvasService & {
  resourceType: "service";
  resourceId: string;
  environmentId: string;
}, "storeService">;

export type CanvasStoreVolumeNode = Node<{
  volume: VolumeListing;
  resourceType: "volume";
  resourceId: string;
  environmentId: string;
}, "storeVolume">;

/** A Config no Service here mounts, on the canvas. */
export type CanvasStoreConfigNode = Node<{
  config: ConfigListing;
  resourceType: "config";
  resourceId: string;
  environmentId: string;
}, "storeConfig">;

/** What the canvas draws from the Config Store while it backs this Environment. */
export type StoreCanvas = {
  services: StoreCanvasService[];
  volumes: VolumeListing[];
  configs: ConfigListing[];
  /** The Volumes no Service here mounts, which are nodes of their own. */
  unmountedVolumes: VolumeListing[];
  /** The Configs no Service here mounts, which are nodes of their own. */
  unmountedConfigs: ConfigListing[];
  /** What the next Deploy changes: the bottom bar's count and its Details. */
  diff: DiffView;
  /** The Environment's region in Working State. */
  region: string;
  /** The Services, Volumes and Configs this tab is adding, until the Store's answer draws them. */
  arriving: ArrivingNode[];
};

export type ArrivingNode = { node: CanvasResourceType; id: string; name: string };

/** A Service, Volume or Config this tab is adding, until the Store's answer draws it. */
export type PendingNode = Node<{ name: string }, "pending">;

export type CanvasResourceNode =
  | CanvasStoreServiceNode
  | CanvasStoreVolumeNode
  | CanvasStoreConfigNode
  | CanvasGroupFlowNode
  | PendingNode;

/** `reader` reads `keys` of `read`, by their names; `shown` while it is hovered or picked. */
export type ServiceEdgeData = RoutedData & { reader: string; read: string; keys: string[]; shown?: boolean };

/** A link from a Service to one it reads. */
export type ServiceEdge = Edge<ServiceEdgeData, "service">;

export type FlowPosition = { x: number; y: number };
