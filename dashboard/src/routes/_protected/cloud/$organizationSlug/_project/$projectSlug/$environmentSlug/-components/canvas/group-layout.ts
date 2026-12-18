import type { CanvasGroup, CanvasGroupColor } from "#/modules/canvas/canvas-groups";
import type { CanvasPosition } from "#/modules/canvas/canvas-positions";
import { placeNewNodes } from "../../-utils/node-placement";
import {
  GROUP_COLLAPSED_HEIGHT,
  GROUP_EMPTY_HEIGHT,
  GROUP_EMPTY_WIDTH,
  GROUP_PAD_BOTTOM,
  GROUP_PAD_TOP,
  GROUP_PAD_X,
  SERVICE_NODE_WIDTH,
  SNAP_GRID,
} from "./constants";
import type {
  CanvasPositionResourceType,
  CanvasRect,
  CanvasResourceType,
  FlowPosition,
  ServiceEdge,
  ServiceEdgeData,
  StoreCanvasService,
} from "./types";

export const SERVICE_EDGE_COLOR = "color-mix(in oklab, var(--muted-foreground) 65%, var(--background))";
export const SERVICE_EDGE_SHOWN_COLOR = "var(--muted-foreground)";
export const SERVICE_EDGE_STYLE = { stroke: SERVICE_EDGE_COLOR, strokeWidth: 1, strokeDasharray: "6 6" };
export const CANVAS_EDGE_Z_INDEX = 10;
export const CANVAS_LEAF_NODE_Z_INDEX = 20;

export const serviceEdgeReason = ({ reader, read, keys }: ServiceEdgeData) =>
  `${reader} references ${keys.map((key) => `${read}.${key}`).join(", ")}`;

export type GroupMemberNodeRect = CanvasRect & { groupId: string | null };
export type GroupNodeMembership = Pick<CanvasPosition, "resourceType" | "resourceId" | "groupId">;
export type ReleasedNodeInput = CanvasRect & {
  resourceType: CanvasPositionResourceType;
  resourceId: string;
  /** Keep the exact origin when clear and shift by grid-aligned deltas (for expanded group frames whose top padding isn't on the 24px grid). */
  preserveOrigin?: boolean;
};
export type ReleasedNodePosition = {
  resourceType: CanvasPositionResourceType;
  resourceId: string;
  x: number;
  y: number;
};
export type GroupRemovalLeafNode = CanvasRect & {
  resourceType: CanvasResourceType;
  resourceId: string;
  groupId: string | null;
};

const groupsByIdCache = new WeakMap<readonly CanvasGroup[], Map<string, CanvasGroup>>();

function indexGroups(groups: readonly CanvasGroup[]): Map<string, CanvasGroup> {
  let byId = groupsByIdCache.get(groups);
  if (!byId) {
    byId = new Map(groups.map((group) => [group.id, group]));
    groupsByIdCache.set(groups, byId);
  }
  return byId;
}

/**
 * Returns the ancestor chain from the topmost group down to `groupId` (inclusive), cycle-safe.
 * Returns an empty array when `groupId` is null or not found in `groups`.
 */
export function groupAncestorChain(groups: readonly CanvasGroup[], groupId: string | null): CanvasGroup[] {
  if (groupId === null) return [];
  const byId = indexGroups(groups);
  const chain: CanvasGroup[] = [];
  const visited = new Set<string>();
  let currentId: string | null = groupId;
  while (currentId !== null && !visited.has(currentId)) {
    const group = byId.get(currentId);
    if (!group) break;
    visited.add(currentId);
    chain.push(group);
    currentId = group.parentGroupId;
  }
  return chain.reverse();
}

/** Returns the nesting depth of `groupId` (0 for top-level groups), cycle-safe. */
export function groupDepth(groups: readonly CanvasGroup[], groupId: string): number {
  const chain = groupAncestorChain(groups, groupId);
  return Math.max(0, chain.length - 1);
}

/** Returns true when `candidateId` is a strict descendant of `ancestorId`, cycle-safe. */
export function isDescendantGroup(
  groups: readonly CanvasGroup[],
  candidateId: string,
  ancestorId: string,
): boolean {
  if (candidateId === ancestorId) return false;
  const byId = indexGroups(groups);
  const visited = new Set<string>([candidateId]);
  let currentId = byId.get(candidateId)?.parentGroupId ?? null;
  while (currentId !== null) {
    if (currentId === ancestorId) return true;
    if (visited.has(currentId)) return false;
    visited.add(currentId);
    currentId = byId.get(currentId)?.parentGroupId ?? null;
  }
  return false;
}

/**
 * Returns true when `group` should render in the current canvas scope (`activeGroupId` or root when null).
 * When drilled into `activeGroupId`, `activeGroupId` itself is the viewport root rather than a drawn frame,
 * and its direct children remain visible even if `activeGroupId` is collapsed on the parent canvas.
 */
export function isGroupVisibleInScope(
  groups: readonly CanvasGroup[],
  group: CanvasGroup,
  activeGroupId: string | null,
): boolean {
  const chain = groupAncestorChain(groups, group.id);
  if (chain.length === 0) return false;
  const strictAncestors = chain.slice(0, -1);
  if (activeGroupId === null) {
    return strictAncestors.every((ancestor) => !ancestor.collapsed);
  }
  const activeIndex = strictAncestors.findIndex((ancestor) => ancestor.id === activeGroupId);
  if (activeIndex < 0) return false;
  const ancestorsBelowActive = strictAncestors.slice(activeIndex + 1);
  return ancestorsBelowActive.every((ancestor) => !ancestor.collapsed);
}

/** Returns true when a leaf node assigned to `groupId` should render in the current canvas scope. */
export function isNodeVisibleInScope(
  groups: readonly CanvasGroup[],
  groupId: string | null,
  activeGroupId: string | null,
): boolean {
  const byId = indexGroups(groups);
  const effectiveGroupId = groupId !== null && byId.has(groupId) ? groupId : null;
  if (activeGroupId === null) {
    if (effectiveGroupId === null) return true;
    return groupAncestorChain(groups, effectiveGroupId).every((group) => !group.collapsed);
  }
  if (effectiveGroupId === null) return false;
  if (effectiveGroupId === activeGroupId) return true;
  const chain = groupAncestorChain(groups, effectiveGroupId);
  const activeIndex = chain.findIndex((group) => group.id === activeGroupId);
  if (activeIndex < 0) return false;
  return chain.slice(activeIndex + 1).every((group) => !group.collapsed);
}

/** Returns all strict descendant group IDs of `groupId` (cycle-safe). */
export function descendantGroupIds(groups: readonly CanvasGroup[], groupId: string): string[] {
  return groups
    .filter((group) => isDescendantGroup(groups, group.id, groupId))
    .map((group) => group.id);
}

function isMemberResourceType(value: string): value is CanvasResourceType {
  return value === "service" || value === "volume" || value === "config";
}

/** Returns all leaf member descriptors (`service`, `volume`, `config`) inside `groupId` or any descendant group. */
export function descendantMembers(
  groups: readonly CanvasGroup[],
  memberships: readonly GroupNodeMembership[],
  groupId: string,
): { resourceType: CanvasResourceType; resourceId: string }[] {
  const subtree = new Set<string>([groupId, ...descendantGroupIds(groups, groupId)]);
  const members: { resourceType: CanvasResourceType; resourceId: string }[] = [];
  for (const membership of memberships) {
    if (membership.groupId === null || !subtree.has(membership.groupId)) continue;
    if (!isMemberResourceType(membership.resourceType)) continue;
    members.push({ resourceType: membership.resourceType, resourceId: membership.resourceId });
  }
  return members;
}

/** Returns all leaf node resource IDs inside `groupId` or any of its descendant groups. */
export function descendantNodeIds(
  groups: readonly CanvasGroup[],
  memberships: readonly GroupNodeMembership[],
  groupId: string,
): string[] {
  return descendantMembers(groups, memberships, groupId).map((member) => member.resourceId);
}

/**
 * Computes world-space bounding boxes for every group bottom-up (deepest first):
 * - Collapsed groups use a compact card size at their persisted `"group"` position, falling back to direct
 *   children's top-left or a free spot from `placeNewNodes`.
 * - Expanded groups with children wrap their direct child nodes and direct child group bounds with frame padding.
 * - Empty expanded groups use the default empty frame size at their persisted `"group"` position or a free spot.
 */
export function computeGroupBounds(
  groups: readonly CanvasGroup[],
  nodeRects: ReadonlyMap<string, GroupMemberNodeRect>,
  groupPositions: ReadonlyMap<string, FlowPosition>,
): Map<string, CanvasRect> {
  const bounds = new Map<string, CanvasRect>();
  const depthById = new Map(groups.map((group) => [group.id, groupDepth(groups, group.id)]));
  const deepestFirst = [...groups].sort((a, b) =>
    (depthById.get(b.id) ?? 0) - (depthById.get(a.id) ?? 0) || a.id.localeCompare(b.id));

  const occupied: CanvasRect[] = [...nodeRects.values()].map(({ x, y, width, height }) => ({ x, y, width, height }));
  const nodeRectsByGroup = new Map<string, CanvasRect[]>();
  for (const rect of nodeRects.values()) {
    if (rect.groupId === null) continue;
    let list = nodeRectsByGroup.get(rect.groupId);
    if (!list) {
      list = [];
      nodeRectsByGroup.set(rect.groupId, list);
    }
    list.push({ x: rect.x, y: rect.y, width: rect.width, height: rect.height });
  }
  const childGroupsByParent = new Map<string, CanvasGroup[]>();
  for (const group of groups) {
    if (group.parentGroupId !== null) {
      let children = childGroupsByParent.get(group.parentGroupId);
      if (!children) {
        children = [];
        childGroupsByParent.set(group.parentGroupId, children);
      }
      children.push(group);
    }
    const saved = groupPositions.get(group.id);
    if (!saved) continue;
    occupied.push({
      x: saved.x,
      y: saved.y,
      width: group.collapsed ? SERVICE_NODE_WIDTH : GROUP_EMPTY_WIDTH,
      height: group.collapsed ? GROUP_COLLAPSED_HEIGHT : GROUP_EMPTY_HEIGHT,
    });
  }

  for (const group of deepestFirst) {
    const childRects: CanvasRect[] = [...(nodeRectsByGroup.get(group.id) ?? [])];
    for (const candidate of childGroupsByParent.get(group.id) ?? []) {
      const childBounds = bounds.get(candidate.id);
      if (childBounds) childRects.push(childBounds);
    }

    if (group.collapsed) {
      const saved = groupPositions.get(group.id);
      let pos: FlowPosition;
      if (saved) {
        pos = saved;
      } else if (childRects.length > 0) {
        pos = {
          x: Math.round(Math.min(...childRects.map((rect) => rect.x))),
          y: Math.round(Math.min(...childRects.map((rect) => rect.y))),
        };
      } else {
        pos = placeNewNodes(occupied, [{ width: SERVICE_NODE_WIDTH, height: GROUP_COLLAPSED_HEIGHT }])[0] ?? { x: 0, y: 0 };
      }
      const rect: CanvasRect = { x: pos.x, y: pos.y, width: SERVICE_NODE_WIDTH, height: GROUP_COLLAPSED_HEIGHT };
      bounds.set(group.id, rect);
      occupied.push(rect);
      continue;
    }

    if (childRects.length > 0) {
      const minX = Math.min(...childRects.map((rect) => rect.x));
      const minY = Math.min(...childRects.map((rect) => rect.y));
      const maxX = Math.max(...childRects.map((rect) => rect.x + rect.width));
      const maxY = Math.max(...childRects.map((rect) => rect.y + rect.height));
      const rect: CanvasRect = {
        x: Math.round(minX - GROUP_PAD_X),
        y: Math.round(minY - GROUP_PAD_TOP),
        width: Math.round(maxX - minX + GROUP_PAD_X * 2),
        height: Math.round(maxY - minY + GROUP_PAD_TOP + GROUP_PAD_BOTTOM),
      };
      bounds.set(group.id, rect);
      continue;
    }

    const saved = groupPositions.get(group.id);
    const pos = saved ?? placeNewNodes(occupied, [{ width: GROUP_EMPTY_WIDTH, height: GROUP_EMPTY_HEIGHT }])[0] ?? { x: 0, y: 0 };
    const rect: CanvasRect = { x: pos.x, y: pos.y, width: GROUP_EMPTY_WIDTH, height: GROUP_EMPTY_HEIGHT };
    bounds.set(group.id, rect);
    occupied.push(rect);
  }

  return bounds;
}

function pointInsideRect(point: FlowPosition, rect: CanvasRect): boolean {
  return (
    point.x >= rect.x &&
    point.x <= rect.x + rect.width &&
    point.y >= rect.y &&
    point.y <= rect.y + rect.height
  );
}

/**
 * Finds the deepest visible group whose bounds contain `point`, excluding `excludeGroupId` and its descendants.
 */
export function findDropTargetGroup(
  groups: readonly CanvasGroup[],
  bounds: ReadonlyMap<string, CanvasRect>,
  point: FlowPosition,
  activeGroupId: string | null,
  excludeGroupId?: string,
): CanvasGroup | null {
  const candidates = groups
    .filter((group) => {
      if (!isGroupVisibleInScope(groups, group, activeGroupId)) return false;
      if (excludeGroupId !== undefined) {
        if (group.id === excludeGroupId || isDescendantGroup(groups, group.id, excludeGroupId)) return false;
      }
      return bounds.has(group.id);
    })
    .sort((a, b) => {
      const depthDiff = groupDepth(groups, b.id) - groupDepth(groups, a.id);
      if (depthDiff !== 0) return depthDiff;
      if (a.collapsed !== b.collapsed) return a.collapsed ? -1 : 1;
      return a.id.localeCompare(b.id);
    });

  for (const group of candidates) {
    const rect = bounds.get(group.id);
    if (rect && pointInsideRect(point, rect)) return group;
  }
  return null;
}

const RELEASE_BUFFER = 20;
const [GRID_X, GRID_Y] = SNAP_GRID;

function snapToGrid(value: number, step: number): number {
  const snapped = Math.round(value / step) * step;
  return snapped === 0 ? 0 : snapped;
}

function rectsOverlapWithBuffer(a: CanvasRect, b: CanvasRect): boolean {
  return !(
    a.x + a.width + RELEASE_BUFFER <= b.x ||
    a.x >= b.x + b.width + RELEASE_BUFFER ||
    a.y + a.height + RELEASE_BUFFER <= b.y ||
    a.y >= b.y + b.height + RELEASE_BUFFER
  );
}

function hasCollision(candidate: CanvasRect, obstacles: readonly CanvasRect[]): boolean {
  return obstacles.some((obstacle) => rectsOverlapWithBuffer(candidate, obstacle));
}

/**
 * Resolves grid-snapped, non-overlapping world positions for nodes released when a group is removed.
 * Nodes whose grid-snapped spot is already free stay in place; colliding nodes shift to the nearest free
 * grid-snapped spot (falling back to `placeNewNodes`).
 */
export function resolveReleasedPositions(
  releasedNodes: readonly ReleasedNodeInput[],
  obstacles: readonly CanvasRect[],
): ReleasedNodePosition[] {
  const occupied: CanvasRect[] = obstacles.map(({ x, y, width, height }) => ({ x, y, width, height }));
  const resolved: ReleasedNodePosition[] = [];

  for (const node of releasedNodes) {
    const originX = node.preserveOrigin ? Math.round(node.x) : snapToGrid(node.x, GRID_X);
    const originY = node.preserveOrigin ? Math.round(node.y) : snapToGrid(node.y, GRID_Y);
    const initial: CanvasRect = { x: originX, y: originY, width: node.width, height: node.height };

    let chosen: FlowPosition | null = hasCollision(initial, occupied) ? null : { x: originX, y: originY };

    if (chosen === null) {
      const stepX = Math.max(GRID_X, Math.ceil((node.width + RELEASE_BUFFER) / GRID_X) * GRID_X);
      const stepY = Math.max(GRID_Y, Math.ceil((node.height + RELEASE_BUFFER) / GRID_Y) * GRID_Y);
      outer: for (let ring = 1; ring <= 8; ring++) {
        for (let dy = -ring; dy <= ring; dy++) {
          for (let dx = -ring; dx <= ring; dx++) {
            if (Math.abs(dx) !== ring && Math.abs(dy) !== ring) continue;
            const candidate: CanvasRect = {
              x: originX + dx * stepX,
              y: originY + dy * stepY,
              width: node.width,
              height: node.height,
            };
            if (!hasCollision(candidate, occupied)) {
              chosen = { x: candidate.x, y: candidate.y };
              break outer;
            }
          }
        }
      }
    }

    if (chosen === null) {
      const fallback = placeNewNodes(occupied, [{ width: node.width, height: node.height }])[0] ?? { x: originX, y: originY };
      chosen = node.preserveOrigin
        ? { x: originX + snapToGrid(fallback.x - originX, GRID_X), y: originY + snapToGrid(fallback.y - originY, GRID_Y) }
        : { x: snapToGrid(fallback.x, GRID_X), y: snapToGrid(fallback.y, GRID_Y) };
    }

    occupied.push({ x: chosen.x, y: chosen.y, width: node.width, height: node.height });
    resolved.push({
      resourceType: node.resourceType,
      resourceId: node.resourceId,
      x: chosen.x,
      y: chosen.y,
    });
  }

  return resolved;
}

/**
 * Computes non-overlapping released positions when removing `groupId`.
 * Promoted child groups are placed using their full bounds (excluding their own descendants from obstacles);
 * whenever a promoted child group shifts by `(dx, dy)`, every descendant leaf node and nested child group
 * translates by the same `(dx, dy)` so expanded child groups move together with their contents.
 */
export function planGroupRemovalReleases(
  groupId: string,
  groups: readonly CanvasGroup[],
  bounds: ReadonlyMap<string, CanvasRect>,
  leafNodes: readonly GroupRemovalLeafNode[],
  groupPositions: ReadonlyMap<string, FlowPosition>,
): ReleasedNodePosition[] {
  const directChildGroups = groups.filter((group) => group.parentGroupId === groupId);
  const excludedGroupIds = new Set<string>([groupId]);
  const promotedChildren: {
    group: CanvasGroup;
    originRect: CanvasRect;
    subtreeIds: Set<string>;
    strictDescendants: string[];
  }[] = [];

  const released: ReleasedNodeInput[] = [];
  const excludedLeafKeys = new Set<string>();

  for (const leaf of leafNodes) {
    if (leaf.groupId !== groupId) continue;
    released.push({
      resourceType: leaf.resourceType,
      resourceId: leaf.resourceId,
      x: leaf.x,
      y: leaf.y,
      width: leaf.width,
      height: leaf.height,
    });
    excludedLeafKeys.add(`${leaf.resourceType}:${leaf.resourceId}`);
  }

  for (const childGroup of directChildGroups) {
    const strictDescendants = descendantGroupIds(groups, childGroup.id);
    const subtreeIds = new Set<string>([childGroup.id, ...strictDescendants]);
    for (const id of subtreeIds) excludedGroupIds.add(id);
    const originRect = bounds.get(childGroup.id);
    if (!originRect) continue;
    released.push({
      resourceType: "group",
      resourceId: childGroup.id,
      ...originRect,
      preserveOrigin: !childGroup.collapsed,
    });
    promotedChildren.push({ group: childGroup, originRect, subtreeIds, strictDescendants });
  }

  for (const leaf of leafNodes) {
    if (leaf.groupId !== null && excludedGroupIds.has(leaf.groupId)) {
      excludedLeafKeys.add(`${leaf.resourceType}:${leaf.resourceId}`);
    }
  }

  const obstacles: CanvasRect[] = [];
  for (const leaf of leafNodes) {
    if (excludedLeafKeys.has(`${leaf.resourceType}:${leaf.resourceId}`)) continue;
    const hiddenByCollapsed = leaf.groupId !== null
      && groupAncestorChain(groups, leaf.groupId).some((ancestor) => ancestor.collapsed);
    if (hiddenByCollapsed) continue;
    obstacles.push({ x: leaf.x, y: leaf.y, width: leaf.width, height: leaf.height });
  }
  for (const otherGroup of groups) {
    if (!otherGroup.collapsed || excludedGroupIds.has(otherGroup.id)) continue;
    const strictAncestors = groupAncestorChain(groups, otherGroup.id).slice(0, -1);
    if (strictAncestors.some((ancestor) => ancestor.collapsed)) continue;
    const rect = bounds.get(otherGroup.id);
    if (rect) obstacles.push(rect);
  }

  const resolved = resolveReleasedPositions(released, obstacles);
  const resolvedGroupById = new Map<string, ReleasedNodePosition>();
  for (const item of resolved) {
    if (item.resourceType === "group") resolvedGroupById.set(item.resourceId, item);
  }

  const finalPositions: ReleasedNodePosition[] = [...resolved];
  for (const promoted of promotedChildren) {
    const target = resolvedGroupById.get(promoted.group.id);
    if (!target) continue;
    const dx = Math.round(target.x - promoted.originRect.x);
    const dy = Math.round(target.y - promoted.originRect.y);
    if (dx === 0 && dy === 0) continue;

    for (const leaf of leafNodes) {
      if (leaf.groupId === null || !promoted.subtreeIds.has(leaf.groupId)) continue;
      finalPositions.push({
        resourceType: leaf.resourceType,
        resourceId: leaf.resourceId,
        x: Math.round(leaf.x + dx),
        y: Math.round(leaf.y + dy),
      });
    }
    for (const subId of promoted.strictDescendants) {
      const subPos = groupPositions.get(subId) ?? bounds.get(subId);
      if (!subPos) continue;
      finalPositions.push({
        resourceType: "group",
        resourceId: subId,
        x: Math.round(subPos.x + dx),
        y: Math.round(subPos.y + dy),
      });
    }
  }

  return finalPositions;
}

const GROUP_SLOT_GAP = 24;

/**
 * Picks a grid-snapped, non-overlapping slot inside `targetGroupBounds` when adding a node via the Group menu,
 * so the group wraps tightly around its members instead of stretching across unrelated nodes.
 */
export function resolveGroupSlotPosition(
  targetGroupBounds: CanvasRect | undefined,
  memberRects: readonly CanvasRect[],
  nodeSize: { width: number; height: number },
  obstacles: readonly CanvasRect[],
): FlowPosition | null {
  if (!targetGroupBounds) return null;

  const candidates: FlowPosition[] = [];
  if (memberRects.length === 0) {
    candidates.push({
      x: snapToGrid(targetGroupBounds.x + GROUP_PAD_X, GRID_X),
      y: snapToGrid(targetGroupBounds.y + GROUP_PAD_TOP, GRID_Y),
    });
  } else {
    const minX = Math.min(...memberRects.map((rect) => rect.x));
    const minY = Math.min(...memberRects.map((rect) => rect.y));
    const maxX = Math.max(...memberRects.map((rect) => rect.x + rect.width));
    const maxY = Math.max(...memberRects.map((rect) => rect.y + rect.height));
    const stepX = Math.max(GRID_X, Math.ceil((nodeSize.width + GROUP_SLOT_GAP) / GRID_X) * GRID_X);
    const stepY = Math.max(GRID_Y, Math.ceil((nodeSize.height + GROUP_SLOT_GAP) / GRID_Y) * GRID_Y);

    candidates.push(
      { x: snapToGrid(maxX + GROUP_SLOT_GAP, GRID_X), y: snapToGrid(minY, GRID_Y) },
      { x: snapToGrid(minX, GRID_X), y: snapToGrid(maxY + GROUP_SLOT_GAP, GRID_Y) },
      { x: snapToGrid(minX - stepX, GRID_X), y: snapToGrid(minY, GRID_Y) },
      { x: snapToGrid(maxX + GROUP_SLOT_GAP, GRID_X), y: snapToGrid(maxY + GROUP_SLOT_GAP, GRID_Y) },
    );
    for (let row = 1; row <= 4; row++) {
      for (let col = 0; col <= 3; col++) {
        candidates.push({
          x: snapToGrid(minX + col * stepX, GRID_X),
          y: snapToGrid(maxY + GROUP_SLOT_GAP + (row - 1) * stepY, GRID_Y),
        });
      }
    }
  }

  for (const pos of candidates) {
    const rect: CanvasRect = { x: pos.x, y: pos.y, width: nodeSize.width, height: nodeSize.height };
    if (!hasCollision(rect, obstacles)) return pos;
  }

  const fallback = placeNewNodes(obstacles, [nodeSize])[0];
  return fallback ? { x: snapToGrid(fallback.x, GRID_X), y: snapToGrid(fallback.y, GRID_Y) } : candidates[0] ?? null;
}

/**
 * Builds Service reference edges scoped to `activeGroupId`:
 * - Filters out endpoints outside `activeGroupId` when drilled in.
 * - Rolls each endpoint up to its highest visible collapsed ancestor within the current scope.
 * - Suppresses self-loops when both endpoints collapse to the same group, and dedupes visual endpoint pairs.
 * - Sets `zIndex: 10` so edges render above expanded group frames and below collapsed groups and leaf cards.
 */
export function buildScopedServiceEdges(
  services: readonly Pick<StoreCanvasService, "service">[],
  groups: readonly CanvasGroup[],
  positions: readonly Pick<CanvasPosition, "resourceType" | "resourceId" | "groupId">[],
  activeGroupId: string | null,
): ServiceEdge[] {
  const byId = indexGroups(groups);
  const serviceNames = new Map(services.map(({ service }) => [service.id, service.name]));
  const serviceGroupById = new Map<string, string | null>();
  for (const position of positions) {
    if (position.resourceType !== "service") continue;
    const validGroupId = position.groupId !== null && byId.has(position.groupId) ? position.groupId : null;
    serviceGroupById.set(position.resourceId, validGroupId);
  }

  const resolvedEndpoints = new Map<string, { id: string; label: string; isGroup: boolean } | null>();
  const resolveEndpoint = (serviceId: string): { id: string; label: string; isGroup: boolean } | null => {
    const cached = resolvedEndpoints.get(serviceId);
    if (cached !== undefined) return cached;
    const serviceName = serviceNames.get(serviceId);
    if (serviceName === undefined) {
      resolvedEndpoints.set(serviceId, null);
      return null;
    }
    const groupId = serviceGroupById.get(serviceId) ?? null;
    const chain = groupAncestorChain(groups, groupId);

    let endpoint: { id: string; label: string; isGroup: boolean } | null;
    if (activeGroupId !== null) {
      const activeIndex = chain.findIndex((group) => group.id === activeGroupId);
      if (activeIndex < 0) {
        endpoint = null;
      } else {
        const belowActive = chain.slice(activeIndex + 1);
        const collapsed = belowActive.find((group) => group.collapsed);
        endpoint = collapsed ? { id: collapsed.id, label: collapsed.name, isGroup: true } : { id: serviceId, label: serviceName, isGroup: false };
      }
    } else {
      const collapsed = chain.find((group) => group.collapsed);
      endpoint = collapsed ? { id: collapsed.id, label: collapsed.name, isGroup: true } : { id: serviceId, label: serviceName, isGroup: false };
    }
    resolvedEndpoints.set(serviceId, endpoint);
    return endpoint;
  };

  const merged = new Map<string, { source: string; target: string; reader: string; read: string; keys: string[] }>();

  for (const { service: reader } of services) {
    for (const reference of reader.references ?? []) {
      if (reference.service === reader.id) continue;
      if (!serviceNames.has(reference.service)) continue;
      const source = resolveEndpoint(reader.id);
      const target = resolveEndpoint(reference.service);
      if (!source || !target) continue;
      if (source.id === target.id) continue;

      const pairKey = `${source.id}:${target.id}`;
      const existing = merged.get(pairKey);
      if (existing) {
        for (const key of reference.keys) {
          if (!existing.keys.includes(key)) existing.keys.push(key);
        }
      } else {
        merged.set(pairKey, {
          source: source.id,
          target: target.id,
          reader: source.label,
          read: target.label,
          keys: [...new Set(reference.keys)],
        });
      }
    }
  }

  return [...merged.values()].map(({ source, target, reader, read, keys }) => {
    const data: ServiceEdgeData = { reader, read, keys };
    return {
      id: `service:${source}:${target}`,
      source,
      target,
      type: "service",
      zIndex: CANVAS_EDGE_Z_INDEX,
      style: SERVICE_EDGE_STYLE,
      ariaLabel: serviceEdgeReason(data),
      data,
    } satisfies ServiceEdge;
  });
}

/** Generates the next unused default group name ("Group 1", "Group 2", ...). */
export function nextDefaultGroupName(groups: readonly Pick<CanvasGroup, "name">[]): string {
  const used = new Set(groups.map((group) => group.name.trim().toLowerCase()));
  for (let index = 1; ; index++) {
    const candidate = `Group ${index}`;
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** Narrows a stored group colour string to a known `CanvasGroupColor`, defaulting unknown values to `"neutral"`. */
export function resolveCanvasGroupColor(value: string): CanvasGroupColor {
  switch (value) {
    case "blue":
    case "green":
    case "amber":
    case "purple":
      return value;
    default:
      return "neutral";
  }
}
