import { describe, expect, it } from "vitest";
import type { CanvasGroup } from "#/modules/canvas/canvas-groups";
import type { CanvasPosition } from "#/modules/canvas/canvas-positions";
import { rowId } from "#/test/ids";
import {
  GROUP_COLLAPSED_HEIGHT,
  GROUP_EMPTY_HEIGHT,
  GROUP_EMPTY_WIDTH,
  GROUP_PAD_BOTTOM,
  GROUP_PAD_TOP,
  GROUP_PAD_X,
  SERVICE_NODE_HEIGHT,
  SERVICE_NODE_WIDTH,
} from "./constants";
import {
  buildScopedServiceEdges,
  CANVAS_EDGE_Z_INDEX,
  computeGroupBounds,
  descendantNodeIds,
  findDropTargetGroup,
  groupAncestorChain,
  groupDepth,
  isDescendantGroup,
  isGroupVisibleInScope,
  isNodeVisibleInScope,
  nextDefaultGroupName,
  planGroupRemovalReleases,
  resolveGroupSlotPosition,
  resolveReleasedPositions,
  type GroupMemberNodeRect,
  type GroupRemovalLeafNode,
} from "./group-layout";
import { type ServiceListing } from "#/modules/config-store/store-view-types";

function makeGroup(overrides: Partial<CanvasGroup> & Pick<CanvasGroup, "id" | "name">): CanvasGroup {
  return {
    organizationId: "org-1",
    environmentId: "env-1",
    parentGroupId: null,
    color: "neutral",
    collapsed: false,
    createdAt: new Date("2026-12-07T00:00:00.000Z"),
    updatedAt: new Date("2026-12-07T00:00:00.000Z"),
    ...overrides,
  };
}

function makePosition(
  resourceType: CanvasPosition["resourceType"],
  resourceId: string,
  groupId: string | null,
): Pick<CanvasPosition, "resourceType" | "resourceId" | "groupId"> {
  return { resourceType, resourceId, groupId };
}

function makeService(
  id: string,
  name: string,
  references: { service: string; keys: string[] }[] = [],
) {
  const service: ServiceListing = {
    id,
    row: rowId(`${id}:node`),
    name,
    private_dns: name,
    source: "image",
    change: null,
    applied: true,
    rollout: null,
    template: null,
    references,
  };
  return { service };
}

describe("group tree helpers", () => {
  it("computes ancestor chains, depths, and descendants safely even if data contains a cycle", () => {
    const root = makeGroup({ id: "g-root", name: "Platform" });
    const mid = makeGroup({ id: "g-mid", name: "Data", parentGroupId: "g-root" });
    const leaf = makeGroup({ id: "g-leaf", name: "Cache", parentGroupId: "g-mid" });
    const groups = [root, mid, leaf];

    expect(groupAncestorChain(groups, "g-leaf").map((g) => g.id)).toEqual(["g-root", "g-mid", "g-leaf"]);
    expect(groupAncestorChain(groups, null)).toEqual([]);
    expect(groupDepth(groups, "g-root")).toBe(0);
    expect(groupDepth(groups, "g-mid")).toBe(1);
    expect(groupDepth(groups, "g-leaf")).toBe(2);

    expect(isDescendantGroup(groups, "g-leaf", "g-root")).toBe(true);
    expect(isDescendantGroup(groups, "g-leaf", "g-mid")).toBe(true);
    expect(isDescendantGroup(groups, "g-root", "g-leaf")).toBe(false);
    expect(isDescendantGroup(groups, "g-root", "g-root")).toBe(false);

    // Cycle safety: corrupted A <-> B must terminate without throwing.
    const cycleA = makeGroup({ id: "g-a", name: "A", parentGroupId: "g-b" });
    const cycleB = makeGroup({ id: "g-b", name: "B", parentGroupId: "g-a" });
    expect(groupAncestorChain([cycleA, cycleB], "g-a").map((g) => g.id)).toEqual(["g-b", "g-a"]);
    expect(isDescendantGroup([cycleA, cycleB], "g-a", "g-missing")).toBe(false);
  });

  it("controls visibility across collapsed ancestors and drill-in scopes", () => {
    const outer = makeGroup({ id: "g-outer", name: "Outer", collapsed: true });
    const inner = makeGroup({ id: "g-inner", name: "Inner", parentGroupId: "g-outer", collapsed: false });
    const deep = makeGroup({ id: "g-deep", name: "Deep", parentGroupId: "g-inner", collapsed: true });
    const groups = [outer, inner, deep];

    // At root: collapsed outer card is visible, its children are hidden.
    expect(isGroupVisibleInScope(groups, outer, null)).toBe(true);
    expect(isGroupVisibleInScope(groups, inner, null)).toBe(false);
    expect(isNodeVisibleInScope(groups, "g-outer", null)).toBe(false);
    expect(isNodeVisibleInScope(groups, null, null)).toBe(true);

    // Drilled into collapsed outer: outer itself is the viewport root, its direct nodes & inner group are visible.
    expect(isGroupVisibleInScope(groups, outer, "g-outer")).toBe(false);
    expect(isGroupVisibleInScope(groups, inner, "g-outer")).toBe(true);
    expect(isGroupVisibleInScope(groups, deep, "g-outer")).toBe(true);
    expect(isNodeVisibleInScope(groups, "g-outer", "g-outer")).toBe(true);
    expect(isNodeVisibleInScope(groups, "g-inner", "g-outer")).toBe(true);
    expect(isNodeVisibleInScope(groups, "g-deep", "g-outer")).toBe(false);
    expect(isNodeVisibleInScope(groups, null, "g-outer")).toBe(false);
  });

  it("collects all descendant member node ids across nested groups", () => {
    const parent = makeGroup({ id: "g-parent", name: "Parent" });
    const child = makeGroup({ id: "g-child", name: "Child", parentGroupId: "g-parent" });
    const other = makeGroup({ id: "g-other", name: "Other" });
    const memberships = [
      makePosition("service", "s1", "g-parent"),
      makePosition("volume", "v1", "g-child"),
      makePosition("config", "c1", "g-other"),
      makePosition("service", "s2", null),
    ];

    expect(descendantNodeIds([parent, child, other], memberships, "g-parent")).toEqual(["s1", "v1"]);
    expect(descendantNodeIds([parent, child, other], memberships, "g-child")).toEqual(["v1"]);
  });

  it("picks the lowest unused sequential default name", () => {
    expect(nextDefaultGroupName([])).toBe("Group 1");
    expect(nextDefaultGroupName([{ name: "Group 1" }, { name: "Group 3" }])).toBe("Group 2");
    expect(nextDefaultGroupName([{ name: "group 1" }, { name: "Group 2" }])).toBe("Group 3");
  });
});

describe("computeGroupBounds", () => {
  it("computes nested expanded bounds bottom-up, collapsed cards at saved or member positions, and empty expanded frames", () => {
    const outer = makeGroup({ id: "g-outer", name: "Outer" });
    const inner = makeGroup({ id: "g-inner", name: "Inner", parentGroupId: "g-outer" });
    const collapsedSaved = makeGroup({ id: "g-col-saved", name: "Collapsed Saved", collapsed: true });
    const collapsedFallback = makeGroup({ id: "g-col-fb", name: "Collapsed Fallback", collapsed: true });
    const emptyExpanded = makeGroup({ id: "g-empty", name: "Empty" });

    const nodeRects = new Map<string, GroupMemberNodeRect>([
      ["s-inner", { x: 200, y: 200, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT, groupId: "g-inner" }],
      ["s-outer", { x: 600, y: 220, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT, groupId: "g-outer" }],
      ["s-col-fb", { x: 900, y: 120, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT, groupId: "g-col-fb" }],
    ]);
    const groupPositions = new Map([
      ["g-col-saved", { x: 48, y: 48 }],
      ["g-empty", { x: 1200, y: 240 }],
    ]);

    const bounds = computeGroupBounds(
      [outer, inner, collapsedSaved, collapsedFallback, emptyExpanded],
      nodeRects,
      groupPositions,
    );

    const innerRect = bounds.get("g-inner");
    expect(innerRect).toEqual({
      x: 200 - GROUP_PAD_X,
      y: 200 - GROUP_PAD_TOP,
      width: SERVICE_NODE_WIDTH + GROUP_PAD_X * 2,
      height: SERVICE_NODE_HEIGHT + GROUP_PAD_TOP + GROUP_PAD_BOTTOM,
    });

    const outerRect = bounds.get("g-outer");
    expect(outerRect).toEqual({
      x: (200 - GROUP_PAD_X) - GROUP_PAD_X,
      y: (200 - GROUP_PAD_TOP) - GROUP_PAD_TOP,
      width: (600 + SERVICE_NODE_WIDTH - (200 - GROUP_PAD_X)) + GROUP_PAD_X * 2,
      height: Math.max(200 + SERVICE_NODE_HEIGHT + GROUP_PAD_BOTTOM, 220 + SERVICE_NODE_HEIGHT)
        - (200 - GROUP_PAD_TOP)
        + GROUP_PAD_TOP
        + GROUP_PAD_BOTTOM,
    });

    expect(bounds.get("g-col-saved")).toEqual({
      x: 48,
      y: 48,
      width: SERVICE_NODE_WIDTH,
      height: GROUP_COLLAPSED_HEIGHT,
    });

    expect(bounds.get("g-col-fb")).toEqual({
      x: 900,
      y: 120,
      width: SERVICE_NODE_WIDTH,
      height: GROUP_COLLAPSED_HEIGHT,
    });

    expect(bounds.get("g-empty")).toEqual({
      x: 1200,
      y: 240,
      width: GROUP_EMPTY_WIDTH,
      height: GROUP_EMPTY_HEIGHT,
    });
  });
});

describe("findDropTargetGroup", () => {
  it("picks the deepest visible group and excludes the dragged group and its descendants", () => {
    const outer = makeGroup({ id: "g-outer", name: "Outer" });
    const inner = makeGroup({ id: "g-inner", name: "Inner", parentGroupId: "g-outer" });
    const deepest = makeGroup({ id: "g-deep", name: "Deep", parentGroupId: "g-inner" });
    const groups = [outer, inner, deepest];
    const bounds = new Map([
      ["g-outer", { x: 0, y: 0, width: 600, height: 500 }],
      ["g-inner", { x: 50, y: 80, width: 450, height: 350 }],
      ["g-deep", { x: 100, y: 140, width: 300, height: 220 }],
    ]);

    // Deepest wins when dropping inside all three.
    expect(findDropTargetGroup(groups, bounds, { x: 200, y: 200 }, null)?.id).toBe("g-deep");
    // Dropping in outer margin outside inner hits outer.
    expect(findDropTargetGroup(groups, bounds, { x: 20, y: 20 }, null)?.id).toBe("g-outer");
    // Dragging inner cannot drop into inner or its descendant deep, so outer is returned.
    expect(findDropTargetGroup(groups, bounds, { x: 200, y: 200 }, null, "g-inner")?.id).toBe("g-outer");
    // Dragging outer cannot drop into outer, inner, or deep.
    expect(findDropTargetGroup(groups, bounds, { x: 200, y: 200 }, null, "g-outer")).toBeNull();
    // When drilled into outer, outer itself is not a drop target.
    expect(findDropTargetGroup(groups, bounds, { x: 20, y: 20 }, "g-outer")).toBeNull();
    expect(findDropTargetGroup(groups, bounds, { x: 200, y: 200 }, "g-outer")?.id).toBe("g-deep");
  });
});

describe("resolveReleasedPositions", () => {
  it("keeps clear nodes snapped to the grid and moves colliding nodes without overlapping obstacles or each other", () => {
    const obstacles = [
      { x: 0, y: 0, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT },
    ];
    const released = resolveReleasedPositions(
      [
        // Collides with obstacle at (0, 0).
        { resourceType: "service", resourceId: "s1", x: 12, y: 12, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT },
        // Also collides with the same obstacle — must not overlap obstacle OR s1.
        { resourceType: "service", resourceId: "s2", x: 12, y: 12, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT },
        // Already clear — stays at snapped position.
        { resourceType: "volume", resourceId: "v1", x: 965, y: 478, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT },
      ],
      obstacles,
    );

    expect(released[2]).toEqual({ resourceType: "volume", resourceId: "v1", x: 960, y: 480 });

    const rects = [
      ...obstacles,
      ...released.map((pos) => ({ x: pos.x, y: pos.y, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT })),
    ];
    for (const pos of released) {
      expect(Math.abs(pos.x % 24)).toBe(0);
      expect(Math.abs(pos.y % 24)).toBe(0);
    }
    for (let i = 0; i < rects.length; i++) {
      for (let j = i + 1; j < rects.length; j++) {
        const a = rects[i];
        const b = rects[j];
        const separated = !a || !b
          || a.x + a.width <= b.x
          || b.x + b.width <= a.x
          || a.y + a.height <= b.y
          || b.y + b.height <= a.y;
        expect(separated).toBe(true);
      }
    }
  });
});

describe("resolveGroupSlotPosition", () => {
  it("places a menu-assigned node adjacent to existing group members without colliding with obstacles", () => {
    const webRect = { x: 960, y: 0, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT };
    const groupBounds = {
      x: webRect.x - GROUP_PAD_X,
      y: webRect.y - GROUP_PAD_TOP,
      width: webRect.width + GROUP_PAD_X * 2,
      height: webRect.height + GROUP_PAD_TOP + GROUP_PAD_BOTTOM,
    };
    const slot = resolveGroupSlotPosition(
      groupBounds,
      [webRect],
      { width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT },
      [webRect],
    );
    expect(slot).toEqual({ x: 1272, y: 0 });
    expect(Math.abs((slot?.x ?? 1) % 24)).toBe(0);
    expect(Math.abs((slot?.y ?? 1) % 24)).toBe(0);
  });
});

describe("buildScopedServiceEdges", () => {
  const services = [
    makeService("web", "web", [{ service: "api", keys: ["API_URL"] }, { service: "worker", keys: ["QUEUE_URL"] }]),
    makeService("api", "api", [{ service: "pg", keys: ["DATABASE_URL"] }]),
    makeService("worker", "worker", [{ service: "pg", keys: ["DATABASE_URL"] }]),
    makeService("pg", "postgres", []),
  ];

  it("rolls endpoints up to collapsed groups, drops internal self-loops, dedupes pairs, and sets zIndex 10", () => {
    const backend = makeGroup({ id: "g-backend", name: "Backend", collapsed: true });
    const data = makeGroup({ id: "g-data", name: "Data", parentGroupId: "g-backend", collapsed: false });
    const positions = [
      makePosition("service", "web", null),
      makePosition("service", "api", "g-backend"),
      makePosition("service", "worker", "g-backend"),
      makePosition("service", "pg", "g-data"),
    ];

    // At root: api, worker, and pg all collapse to g-backend.
    // web -> api and web -> worker dedupe into one edge web -> g-backend with both keys.
    // api -> pg and worker -> pg collapse to g-backend -> g-backend and are dropped.
    const rootEdges = buildScopedServiceEdges(services, [backend, data], positions, null);
    expect(rootEdges).toHaveLength(1);
    expect(rootEdges[0]).toMatchObject({
      source: "web",
      target: "g-backend",
      zIndex: CANVAS_EDGE_Z_INDEX,
      data: {
        reader: "web",
        read: "Backend",
        keys: ["API_URL", "QUEUE_URL"],
      },
    });
  });

  it("scopes edges to the drilled-in group and reveals internal edges inside a collapsed active group", () => {
    const backend = makeGroup({ id: "g-backend", name: "Backend", collapsed: true });
    const data = makeGroup({ id: "g-data", name: "Data", parentGroupId: "g-backend", collapsed: true });
    const positions = [
      makePosition("service", "web", null),
      makePosition("service", "api", "g-backend"),
      makePosition("service", "worker", "g-backend"),
      makePosition("service", "pg", "g-data"),
    ];

    // Inside g-backend: web is outside scope (excluded); api -> pg and worker -> pg roll pg up to collapsed g-data.
    const scopedEdges = buildScopedServiceEdges(services, [backend, data], positions, "g-backend");
    expect(scopedEdges.map((edge) => `${edge.source}->${edge.target}`)).toEqual(["api->g-data", "worker->g-data"]);
    for (const edge of scopedEdges) expect(edge.zIndex).toBe(CANVAS_EDGE_Z_INDEX);
  });
});

describe("planGroupRemovalReleases", () => {
  it("excludes an expanded child group's own descendants from obstacles and translates them when the child shifts", () => {
    const outer = makeGroup({ id: "g-outer", name: "Outer" });
    const inner = makeGroup({ id: "g-inner", name: "Inner", parentGroupId: "g-outer" });
    const nestedCollapsed = makeGroup({ id: "g-sub", name: "Sub", parentGroupId: "g-inner", collapsed: true });
    const groups = [outer, inner, nestedCollapsed];

    const leafNodes: GroupRemovalLeafNode[] = [
      { resourceType: "service", resourceId: "s-inner", x: 120, y: 144, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT, groupId: "g-inner" },
      // External obstacle overlapping g-inner's frame.
      { resourceType: "service", resourceId: "s-blocker", x: 120, y: 144, width: SERVICE_NODE_WIDTH, height: SERVICE_NODE_HEIGHT, groupId: null },
    ];
    const groupPositions = new Map([["g-sub", { x: 480, y: 144 }]]);
    const nodeRects = new Map(leafNodes.map((leaf) => [leaf.resourceId, leaf]));
    const bounds = computeGroupBounds(groups, nodeRects, groupPositions);
    const innerBefore = bounds.get("g-inner");
    if (!innerBefore) throw new Error("Expected g-inner bounds");

    // Without the blocker, g-inner must NOT collide with its own descendant s-inner or g-sub.
    const clearReleases = planGroupRemovalReleases(
      "g-outer",
      groups,
      bounds,
      leafNodes.filter((leaf) => leaf.resourceId !== "s-blocker"),
      groupPositions,
    );
    expect(clearReleases).toEqual([
      { resourceType: "group", resourceId: "g-inner", x: innerBefore.x, y: innerBefore.y },
    ]);

    // With the external blocker, g-inner shifts by (dx, dy) and translates s-inner and g-sub by the exact same delta.
    const shiftedReleases = planGroupRemovalReleases("g-outer", groups, bounds, leafNodes, groupPositions);
    const byKey = new Map(shiftedReleases.map((item) => [`${item.resourceType}:${item.resourceId}`, item]));
    const innerAfter = byKey.get("group:g-inner");
    const svcAfter = byKey.get("service:s-inner");
    const subAfter = byKey.get("group:g-sub");
    expect(innerAfter).toBeDefined();
    expect(svcAfter).toBeDefined();
    expect(subAfter).toBeDefined();
    const dx = (innerAfter?.x ?? 0) - innerBefore.x;
    const dy = (innerAfter?.y ?? 0) - innerBefore.y;
    expect(dx !== 0 || dy !== 0).toBe(true);
    expect(svcAfter).toEqual({ resourceType: "service", resourceId: "s-inner", x: 120 + dx, y: 144 + dy });
    expect(subAfter).toEqual({ resourceType: "group", resourceId: "g-sub", x: 480 + dx, y: 144 + dy });
  });
});
