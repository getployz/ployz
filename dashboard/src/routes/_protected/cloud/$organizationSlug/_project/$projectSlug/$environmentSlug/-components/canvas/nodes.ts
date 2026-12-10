import { volumeWriters } from "#/modules/config-store/volume-sharing";
import { Position } from "@xyflow/react";
import type { DiffView, ServiceListing, VolumeListing } from "@ployz/sdk";
import { serviceChanges } from "#/modules/config-store/store-services";
import type { CanvasGroup } from "#/modules/canvas/canvas-groups";
import { canvasPositionKey, type CanvasPlacement, type CanvasPosition } from "#/modules/canvas/canvas-positions";
import { SERVICE_NODE_WIDTH, SERVICE_NODE_HEIGHT, SERVICE_NODE_SIZE, VOLUME_TRAY_HEIGHT } from "./constants";
import { placeNewNodes } from "../../-utils/node-placement";
import { parseMirrorResourceId } from "#/modules/volume-placement/volume-placement";
import {
  CANVAS_LEAF_NODE_Z_INDEX,
  computeGroupBounds,
  descendantGroupIds,
  groupDepth,
  isGroupVisibleInScope,
  isNodeVisibleInScope,
  resolveCanvasGroupColor,
  SERVICE_EDGE_COLOR,
  SERVICE_EDGE_SHOWN_COLOR,
  serviceEdgeReason,
  type GroupMemberNodeRect,
} from "./group-layout";
import type {
  CanvasGroupChildPreview,
  CanvasGroupFlowNode,
  CanvasRect,
  CanvasResourceNode,
  CanvasResourceType,
  CanvasStoreServiceNode,
  CanvasStoreVolumeNode,
  CanvasStoreConfigNode,
  FlowPosition,
  MountedVolume,
  StoreCanvas,
  PendingNode,
  ArrivingNode,
} from "./types";
import type { Arriving } from "#/modules/config-store/store-pending";
import { mountSetting } from "#/modules/config-store/setting-paths";

export { SERVICE_EDGE_COLOR, SERVICE_EDGE_SHOWN_COLOR, serviceEdgeReason };

/** A node's link handles: out of its top, into its bottom, below any trays. */
const handles = (width: number, height: number) => [
  { type: "source", position: Position.Top, x: width / 2, y: 0 },
  { type: "target", position: Position.Bottom, x: width / 2, y: height },
] satisfies NonNullable<CanvasStoreServiceNode["handles"]>;

/**
 * Each Volume as a tray under every Service here that mounts it, in the Store's order, keyed by Service id, marked where
 * `diff` stages that Service's mount of it; `unmounted`, the Volumes no Service here mounts, which stay nodes of their own.
 */
export function volumeTrays(services: readonly Pick<ServiceListing, "id" | "name">[], volumes: readonly VolumeListing[], diff: DiffView,
  replicasOf: (service: string) => number = () => 1) {
  const serviceByName = new Map(services.map((service) => [service.name, service]));
  const trays = new Map<string, MountedVolume[]>(services.map((service) => [service.id, []]));
  const unmounted: VolumeListing[] = [];
  for (const volume of volumes) {
    const by: string[] = [];
    const seen = new Set<string>();
    for (const mount of volume.mounts) {
      if (seen.has(mount.service) || !serviceByName.has(mount.service)) continue;
      seen.add(mount.service);
      by.push(mount.service);
    }
    if (by.length === 0) {
      unmounted.push(volume);
      continue;
    }
    const writers = volumeWriters(volume, replicasOf).total;
    const setting = mountSetting(volume.name);
    for (const serviceName of by) {
      const service = serviceByName.get(serviceName);
      if (!service) continue;
      trays.get(service.id)?.push({
        volume,
        sharedWith: by.length === 1 ? [] : by.filter((name) => name !== serviceName),
        mountChanged: serviceChanges(diff, service.id).has(setting),
        writers,
      });
    }
  }
  return { trays, unmounted };
}

export type CanvasStore = Pick<StoreCanvas, "services" | "unmountedVolumes" | "unmountedConfigs"> & Partial<Pick<StoreCanvas, "arriving">>;

export function nodeSizes(store: CanvasStore) {
  const trayCount = new Map(store.services.map(({ service, trays, configTrays }) => [service.id, trays.length + configTrays.length]));
  return {
    sizeOf: (id: string) => ({ ...SERVICE_NODE_SIZE, height: SERVICE_NODE_HEIGHT + (trayCount.get(id) ?? 0) * VOLUME_TRAY_HEIGHT }),
  };
}

/** Every node the canvas draws, by what its place is kept under, in drawing order. */
function drawnPlaces(store: CanvasStore): Pick<CanvasPlacement, "resourceType" | "resourceId">[] {
  return [
    ...store.services.map(({ service }) => ({ resourceType: "service" as const, resourceId: service.id })),
    ...store.unmountedVolumes.map(({ id }) => ({ resourceType: "volume" as const, resourceId: id })),
    ...store.unmountedConfigs.map(({ id }) => ({ resourceType: "config" as const, resourceId: id })),
    ...(store.arriving ?? []).map(({ node, id }) => ({ resourceType: node, resourceId: id })),
  ];
}

/**
 * A place for each node the canvas draws that has none: one made by the CLI, an agent, a Sync or a restore. New
 * places go below the nodes already placed, which never move; the canvas keeps them, so each node is
 * placed once. Only the nodes drawn here take space: a position outlives what it placed (a refused create, a deleted
 * node, a Volume or Config now in a tray), and nothing deletes it.
 */
export function canvasPlacements(store: CanvasStore, canvasPositions: readonly CanvasPosition[]): CanvasPlacement[] {
  const { sizeOf } = nodeSizes(store);
  const stored = new Map(canvasPositions.map((position) => [canvasPositionKey(position), position]));
  const drawn = drawnPlaces(store);
  const placed = drawn.flatMap((node) => {
    const position = stored.get(canvasPositionKey(node));
    return position ? [{ x: position.x, y: position.y, ...sizeOf(node.resourceId) }] : [];
  });
  const unplaced = drawn.filter((node) => !stored.has(canvasPositionKey(node)));
  const places = placeNewNodes(placed, unplaced.map((node) => sizeOf(node.resourceId)));
  return unplaced.flatMap((node, index) => {
    const place = places[index];
    return place ? [{ ...node, ...place }] : [];
  });
}

export type BuildStoreNodesOptions = {
  groups?: readonly CanvasGroup[];
  activeGroupId?: string | null;
  dropTargetGroupId?: string | null;
  editingGroupId?: string | null;
  frozenBounds?: ReadonlyMap<string, CanvasRect> | null;
  dragOverrides?: ReadonlyMap<string, FlowPosition> | null;
};

/**
 * Config Store Services, Volumes, Configs, and Group frames where the canvas last put them; positions stay Cloud's,
 * keyed by the node's id. Parent groups are always emitted sorted by depth ascending before child groups and leaf
 * nodes, and children never set `extent: "parent"` so they can be dragged freely across group boundaries.
 */
export function buildStoreNodes(
  store: CanvasStore,
  canvasPositions: CanvasPosition[],
  environmentId: string,
  options: BuildStoreNodesOptions = {},
): CanvasResourceNode[] {
  const groups = options.groups ?? [];
  const activeGroupId = options.activeGroupId ?? null;
  const dropTargetGroupId = options.dropTargetGroupId ?? null;
  const editingGroupId = options.editingGroupId ?? null;
  const frozenBounds = options.frozenBounds ?? null;
  const dragOverrides = options.dragOverrides ?? null;

  const { sizeOf } = nodeSizes(store);
  const positions = new Map([...canvasPositions, ...canvasPlacements(store, canvasPositions)]
    .map((position) => [canvasPositionKey(position), { x: position.x, y: position.y }]));
  const validGroupIds = new Set(groups.map((group) => group.id));
  const groupIdByKey = new Map<string, string | null>();
  const groupPositions = new Map<string, FlowPosition>();
  for (const position of canvasPositions) {
    if (position.resourceType === "group") {
      groupPositions.set(position.resourceId, { x: position.x, y: position.y });
      continue;
    }
    const valid = position.groupId !== null && validGroupIds.has(position.groupId) ? position.groupId : null;
    groupIdByKey.set(canvasPositionKey(position), valid);
  }

  const basePlace = (resourceType: CanvasPlacement["resourceType"], resourceId: string): FlowPosition =>
    positions.get(canvasPositionKey({ resourceType, resourceId })) ?? { x: 0, y: 0 };
  const groupOf = (resourceType: "service" | "volume" | "config", resourceId: string): string | null =>
    groupIdByKey.get(canvasPositionKey({ resourceType, resourceId })) ?? null;

  const baseNodeRects = new Map<string, GroupMemberNodeRect>();
  for (const { service } of store.services) {
    const pos = basePlace("service", service.id);
    const { width, height } = sizeOf(service.id);
    baseNodeRects.set(service.id, { ...pos, width, height, groupId: groupOf("service", service.id) });
  }
  for (const volume of store.unmountedVolumes) {
    const pos = basePlace("volume", volume.id);
    const { width, height } = sizeOf(volume.id);
    baseNodeRects.set(volume.id, { ...pos, width, height, groupId: groupOf("volume", volume.id) });
  }
  for (const config of store.unmountedConfigs) {
    const pos = basePlace("config", config.id);
    const { width, height } = sizeOf(config.id);
    baseNodeRects.set(config.id, { ...pos, width, height, groupId: groupOf("config", config.id) });
  }

  const baseBounds = computeGroupBounds(groups, baseNodeRects, groupPositions);
  const anchorBounds = frozenBounds ?? baseBounds;

  // Moving a group translates the group and its entire subtree (nested groups and leaf nodes) by the same delta.
  const groupDeltas = new Map<string, FlowPosition>();
  if (dragOverrides) {
    for (const group of groups) {
      const override = dragOverrides.get(group.id);
      if (!override) continue;
      const origin = anchorBounds.get(group.id) ?? baseBounds.get(group.id);
      if (!origin) continue;
      const dx = override.x - origin.x;
      const dy = override.y - origin.y;
      for (const affectedId of [group.id, ...descendantGroupIds(groups, group.id)]) {
        const previous = groupDeltas.get(affectedId);
        groupDeltas.set(affectedId, previous ? { x: previous.x + dx, y: previous.y + dy } : { x: dx, y: dy });
      }
    }
  }

  const place = (
    resourceType: CanvasPlacement["resourceType"],
    resourceId: string,
    groupId: string | null = null,
  ): FlowPosition => {
    const override = dragOverrides?.get(resourceId);
    if (override) return override;
    const base = basePlace(resourceType, resourceId);
    if (groupId !== null) {
      const delta = groupDeltas.get(groupId);
      if (delta) return { x: base.x + delta.x, y: base.y + delta.y };
    }
    return base;
  };

  let bounds: Map<string, CanvasRect>;
  if (frozenBounds) {
    bounds = new Map<string, CanvasRect>(baseBounds);
    for (const [groupId, rect] of frozenBounds) {
      const delta = groupDeltas.get(groupId);
      bounds.set(groupId, delta ? { ...rect, x: rect.x + delta.x, y: rect.y + delta.y } : rect);
    }
  } else if (dragOverrides && dragOverrides.size > 0) {
    const effectiveNodeRects = new Map<string, GroupMemberNodeRect>();
    for (const { service } of store.services) {
      const gid = groupOf("service", service.id);
      const pos = place("service", service.id, gid);
      const { width, height } = sizeOf(service.id);
      effectiveNodeRects.set(service.id, { ...pos, width, height, groupId: gid });
    }
    for (const volume of store.unmountedVolumes) {
      const gid = groupOf("volume", volume.id);
      const pos = place("volume", volume.id, gid);
      const { width, height } = sizeOf(volume.id);
      effectiveNodeRects.set(volume.id, { ...pos, width, height, groupId: gid });
    }
    for (const config of store.unmountedConfigs) {
      const gid = groupOf("config", config.id);
      const pos = place("config", config.id, gid);
      const { width, height } = sizeOf(config.id);
      effectiveNodeRects.set(config.id, { ...pos, width, height, groupId: gid });
    }
    const effectiveGroupPositions = new Map(groupPositions);
    for (const [groupId, delta] of groupDeltas) {
      const basePos = groupPositions.get(groupId) ?? baseBounds.get(groupId);
      if (basePos) effectiveGroupPositions.set(groupId, { x: basePos.x + delta.x, y: basePos.y + delta.y });
    }
    bounds = computeGroupBounds(groups, effectiveNodeRects, effectiveGroupPositions);
  } else {
    bounds = baseBounds;
  }

  const visibleGroups = groups
    .filter((group) => isGroupVisibleInScope(groups, group, activeGroupId))
    .sort((a, b) => groupDepth(groups, a.id) - groupDepth(groups, b.id) || a.id.localeCompare(b.id));
  const visibleGroupIds = new Set(visibleGroups.map((group) => group.id));

  const relativeTo = (world: FlowPosition, parentGroupId: string | null) => {
    if (parentGroupId !== null && parentGroupId !== activeGroupId && visibleGroupIds.has(parentGroupId)) {
      const parentRect = bounds.get(parentGroupId);
      if (parentRect) {
        return {
          parentId: parentGroupId,
          position: { x: world.x - parentRect.x, y: world.y - parentRect.y },
        };
      }
    }
    return { parentId: undefined, position: world };
  };

  const directChildrenByGroup = new Map<string, CanvasGroupChildPreview[]>();
  const directCountsByGroup = new Map<string, { services: number; resources: number; staged: number }>();
  if (visibleGroups.length > 0) {
    const addChild = (gid: string, child: CanvasGroupChildPreview) => {
      let list = directChildrenByGroup.get(gid);
      if (!list) {
        list = [];
        directChildrenByGroup.set(gid, list);
      }
      list.push(child);
    };
    const countsFor = (gid: string) => {
      let counts = directCountsByGroup.get(gid);
      if (!counts) {
        counts = { services: 0, resources: 0, staged: 0 };
        directCountsByGroup.set(gid, counts);
      }
      return counts;
    };
    for (const item of store.services) {
      const assigned = groupOf("service", item.service.id);
      if (assigned === null) continue;
      addChild(assigned, { kind: "service", id: item.service.id, name: item.service.name, source: item.service.source });
      const counts = countsFor(assigned);
      counts.services += 1;
      if (item.changeCount > 0 || item.service.change !== null) counts.staged += 1;
    }
    for (const volume of store.unmountedVolumes) {
      const assigned = groupOf("volume", volume.id);
      if (assigned === null) continue;
      addChild(assigned, { kind: "volume", id: volume.id, name: volume.name });
      const counts = countsFor(assigned);
      counts.resources += 1;
      if (volume.change !== null) counts.staged += 1;
    }
    for (const config of store.unmountedConfigs) {
      const assigned = groupOf("config", config.id);
      if (assigned === null) continue;
      addChild(assigned, { kind: "config", id: config.id, name: config.name });
      const counts = countsFor(assigned);
      counts.resources += 1;
      if (config.change !== null) counts.staged += 1;
    }
    for (const candidate of groups) {
      if (candidate.parentGroupId === null) continue;
      addChild(candidate.parentGroupId, { kind: "group", id: candidate.id, name: candidate.name, color: resolveCanvasGroupColor(candidate.color) });
    }
  }

  const groupNodes: CanvasGroupFlowNode[] = visibleGroups.flatMap((group) => {
    const rect = bounds.get(group.id);
    if (!rect) return [];
    const depth = groupDepth(groups, group.id);
    const { parentId, position } = relativeTo({ x: rect.x, y: rect.y }, group.parentGroupId);
    const directChildren = directChildrenByGroup.get(group.id) ?? [];

    let serviceCount = 0;
    let resourceCount = 0;
    let stagedCount = 0;
    for (const subtreeId of [group.id, ...descendantGroupIds(groups, group.id)]) {
      const counts = directCountsByGroup.get(subtreeId);
      if (!counts) continue;
      serviceCount += counts.services;
      resourceCount += counts.resources;
      stagedCount += counts.staged;
    }

    const groupNode: CanvasGroupFlowNode = {
      id: group.id,
      type: "canvasGroup",
      position,
      width: rect.width,
      height: rect.height,
      measured: { width: rect.width, height: rect.height },
      style: { width: rect.width, height: rect.height },
      draggable: true,
      zIndex: group.collapsed ? 15 + depth : depth * 2,
      data: {
        group,
        resourceType: "group",
        resourceId: group.id,
        environmentId,
        isFrame: !group.collapsed,
        bounds: rect,
        directChildren,
        serviceCount,
        resourceCount,
        stagedCount,
        isDropTarget: dropTargetGroupId === group.id,
        isEditingName: editingGroupId === group.id,
      },
    };
    if (parentId !== undefined) groupNode.parentId = parentId;
    if (group.collapsed) groupNode.handles = handles(rect.width, rect.height);
    return [groupNode];
  });

  // React Flow draws a node at its width and height, so that is its measured size too. A drag needs it, and a new node
  // object from this rebuild would otherwise drop the size React Flow measured, since an unchanged size isn't measured again.
  const sized = (height: number) => ({
    width: SERVICE_NODE_WIDTH,
    height,
    measured: { width: SERVICE_NODE_WIDTH, height },
    handles: handles(SERVICE_NODE_WIDTH, height),
  });
  const baseLeaf = { ...sized(SERVICE_NODE_HEIGHT), draggable: true, zIndex: CANVAS_LEAF_NODE_Z_INDEX };

  const serviceNodes: CanvasStoreServiceNode[] = store.services.flatMap((service) => {
    const groupId = groupOf("service", service.service.id);
    if (!isNodeVisibleInScope(groups, groupId, activeGroupId)) return [];
    const { height } = sizeOf(service.service.id);
    const { parentId, position } = relativeTo(place("service", service.service.id, groupId), groupId);
    const node: CanvasStoreServiceNode = {
      ...baseLeaf,
      ...sized(height),
      id: service.service.id,
      type: "storeService",
      position,
      data: { ...service, resourceType: "service", resourceId: service.service.id, environmentId },
    };
    if (parentId !== undefined) node.parentId = parentId;
    return [node];
  });

  const volumeNodes: CanvasStoreVolumeNode[] = store.unmountedVolumes.flatMap((volume) => {
    const groupId = groupOf("volume", volume.id);
    if (!isNodeVisibleInScope(groups, groupId, activeGroupId)) return [];
    const { height } = sizeOf(volume.id);
    const { parentId, position } = relativeTo(place("volume", volume.id, groupId), groupId);
    const node: CanvasStoreVolumeNode = {
      ...baseLeaf,
      ...sized(height),
      id: volume.id,
      type: "storeVolume",
      position,
      data: { volume, resourceType: "volume", resourceId: volume.id, environmentId },
    };
    if (parentId !== undefined) node.parentId = parentId;
    return [node];
  });

  const configNodes: CanvasStoreConfigNode[] = store.unmountedConfigs.flatMap((config) => {
    const groupId = groupOf("config", config.id);
    if (!isNodeVisibleInScope(groups, groupId, activeGroupId)) return [];
    const { parentId, position } = relativeTo(place("config", config.id, groupId), groupId);
    const node: CanvasStoreConfigNode = {
      ...baseLeaf,
      id: config.id,
      type: "storeConfig",
      position,
      data: { config, resourceType: "config", resourceId: config.id, environmentId },
    };
    if (parentId !== undefined) node.parentId = parentId;
    return [node];
  });

  // Where its creator put it, which is saved before the Store is asked, so the answer lands in the same spot. It
  // holds still until the Store answers, since a drag before then has no node to save.
  const pendingNodes: PendingNode[] = (store.arriving ?? []).flatMap((arriving) => {
    const groupId = groupOf(arriving.node, arriving.id);
    if (!isNodeVisibleInScope(groups, groupId, activeGroupId)) return [];
    const { parentId, position } = relativeTo(place(arriving.node, arriving.id, groupId), groupId);
    const node: PendingNode = {
      ...SERVICE_NODE_SIZE,
      id: arriving.id,
      type: "pending",
      position,
      draggable: false,
      zIndex: CANVAS_LEAF_NODE_Z_INDEX,
      data: { name: arriving.name },
    };
    if (parentId !== undefined) node.parentId = parentId;
    return [node];
  });

  return [...groupNodes, ...serviceNodes, ...volumeNodes, ...configNodes, ...pendingNodes];
}

/** What this tab is adding that the Store has not answered yet: a Domain arrives on its Service's card, not as a node. */
export function arrivingNodes(arriving: readonly Arriving[], answered: readonly { id: string }[]): ArrivingNode[] {
  const ids = new Set(answered.map((listing) => listing.id));
  return arriving.flatMap(({ node, id, name }) => node !== "domain" && !ids.has(id) ? [{ node, id, name }] : []);
}

/**
 * Resolves a selected resource ID (Service, mounted/unmounted Volume or Config, or Volume mirror)
 * against the full Store to the canvas member node that displays it, even when hidden inside a collapsed group.
 */
export function storeNodeForSelection(
  store: CanvasStore,
  id: string,
): { resourceType: CanvasResourceType; resourceId: string } | null {
  const mirror = parseMirrorResourceId(id);
  const targetId = mirror !== null ? mirror.volumeId : id;
  for (const item of store.services) {
    if (
      item.service.id === targetId
      || item.trays.some((tray) => tray.volume.id === targetId)
      || item.configTrays.some((tray) => tray.config.id === targetId)
    ) {
      return { resourceType: "service", resourceId: item.service.id };
    }
  }
  if (store.unmountedVolumes.some((volume) => volume.id === targetId)) {
    return { resourceType: "volume", resourceId: targetId };
  }
  if (store.unmountedConfigs.some((config) => config.id === targetId)) {
    return { resourceType: "config", resourceId: targetId };
  }
  return null;
}

/** The node that shows `id` on the canvas: the node itself, else the first Service with it as a tray; null when none does. */
export function canvasNodeOf(nodes: readonly CanvasResourceNode[], id: string): string | null {
  // A mirror hangs inside the node that shows its Volume.
  const mirror = parseMirrorResourceId(id);
  if (mirror !== null) return canvasNodeOf(nodes, mirror.volumeId);
  const shown = nodes.find((node) => node.id === id)
    ?? nodes.find((node) => node.type === "storeService"
      && (node.data.trays.some((tray) => tray.volume.id === id) || node.data.configTrays.some((tray) => tray.config.id === id)));
  return shown?.id ?? null;
}
