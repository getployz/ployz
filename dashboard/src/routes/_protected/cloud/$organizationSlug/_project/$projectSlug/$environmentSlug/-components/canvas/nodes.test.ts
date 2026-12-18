import { describe, expect, it } from "vitest";
import type { ConfigListing, DiffView, ServiceListing, VolumeListing } from "@ployz/sdk";
import { asTestDouble } from "#/lib/test-double";
import { rowId } from "#/test/ids";
import { configTrays } from "#/modules/config-store/store-configs";
import type { CanvasGroup } from "#/modules/canvas/canvas-groups";
import type { CanvasPosition } from "#/modules/canvas/canvas-positions";
import { buildScopedServiceEdges } from "./group-layout";
import { arrivingNodes, buildStoreNodes, canvasNodeOf, canvasPlacements, storeNodeForSelection, volumeTrays } from "./nodes";

function createCanvasPosition(overrides?: Partial<CanvasPosition>): CanvasPosition {
  return {
    id: "pos-1",
    organizationId: "org-1",
    environmentId: "env-1",
    resourceType: "service",
    resourceId: "service-1",
    x: 400,
    y: 280,
    groupId: null,
    createdAt: new Date("2026-03-26T00:00:00.000Z"),
    updatedAt: new Date("2026-03-26T00:00:00.000Z"),
    ...overrides,
  };
}

describe("Config Store nodes", () => {
  const listing = (id: string, name: string): ServiceListing => ({ id: id, row: rowId(`${id}:node`), name, private_dns: name, source: "image", change: null, applied: true, rollout: null, template: null });
  const volume = (id: string, mounts: { service: string; path: string }[]): VolumeListing =>
    ({ id, name: id, mounts, deployed: false, storage: { kind: "docker" }, storage_locked: false, shared_writes: false, change: "create" });
  const listings = [listing("s1", "postgres"), listing("s2", "web")];
  const volumes = [
    volume("shared", [{ service: "postgres", path: "/data" }, { service: "web", path: "/srv" }]),
    volume("own", [{ service: "postgres", path: "/backup" }]),
    volume("loose", []),
    volume("orphan", [{ service: "gone", path: "/data" }]),
  ];
  // The next Deploy mounts `shared` into web; postgres's mount of it stays.
  const diff = asTestDouble<DiffView>()({ changes: [{ type: "service", id: "s2", name: "web", lifecycle: "update", restarts: [], comparison: "head", data: null,
    settings: [{ path: "web.mounts.shared", kind: "add", before: null, after: "/srv", canRestore: true }] }] });
  const { trays, unmounted } = volumeTrays(listings, volumes, diff);
  const config = (id: string, mounts: { service: string; dir: string }[]): ConfigListing =>
    ({ id, name: id, files: [], mounts, deployed: true, change: null });
  const configs = configTrays(listings, [config("sentry", [{ service: "web", dir: "/etc/sentry" }]), config("spare", [])], diff);
  const store = {
    services: listings.map((service) => ({ service, changeCount: 0, runtimeIdentity: null, desiredReplicas: null, replicas: 1,
      trays: trays.get(service.id) ?? [], configTrays: configs.trays.get(service.id) ?? [], notSet: [] })),
    unmountedVolumes: unmounted,
    unmountedConfigs: configs.unmounted,
  };

  it("puts a mounted Volume in a tray under each Service that mounts it, naming the others", () => {
    expect(trays.get("s1")?.map((tray) => [tray.volume.id, tray.sharedWith])).toEqual([["shared", ["web"]], ["own", []]]);
    expect(trays.get("s2")?.map((tray) => [tray.volume.id, tray.sharedWith])).toEqual([["shared", ["postgres"]]]);
    expect(unmounted.map((listing) => listing.id)).toEqual(["loose", "orphan"]);
  });

  it("marks a tray whose mount the next Deploy stages, under that Service only", () => {
    expect(trays.get("s2")?.map((tray) => [tray.volume.id, tray.mountChanged])).toEqual([["shared", true]]);
    expect(trays.get("s1")?.map((tray) => [tray.volume.id, tray.mountChanged])).toEqual([["shared", false], ["own", false]]);
  });

  it("draws only a Volume or Config nothing here mounts as a node, and grows each Service by its trays", () => {
    const positions = [createCanvasPosition({ resourceId: "s1", x: 480, y: 96 })];
    const nodes = buildStoreNodes(store, positions, "e");
    expect(nodes.map((node) => [node.id, node.type])).toEqual([
      ["s1", "storeService"], ["s2", "storeService"], ["loose", "storeVolume"], ["orphan", "storeVolume"], ["spare", "storeConfig"],
    ]);
    expect(nodes[0]).toMatchObject({ position: { x: 480, y: 96 }, height: 144 + 2 * 40 });
    expect(nodes[1]?.height).toBe(144 + 2 * 40);
    expect(nodes[2]?.data).toMatchObject({ resourceType: "volume", resourceId: "loose", environmentId: "e" });
    expect(nodes[4]?.data).toMatchObject({ resourceType: "config", resourceId: "spare", environmentId: "e" });
  });

  it("gives each node it draws its measured size, which a React Flow drag reads", () => {
    // A position write rebuilds every node as a new object, which React Flow takes its measured size from: the size
    // doesn't change, so nothing measures it again, and a drag of a node without one logs error 015.
    const nodes = buildStoreNodes(store, [], "e");
    for (const node of nodes) expect(node.measured).toEqual({ width: node.width, height: node.height });
    expect(nodes.map((node) => node.height)).toContain(144 + 2 * 40);
  });

  it("places a new node clear of each node's whole height, trays included", () => {
    const tall = createCanvasPosition({ resourceId: "s1", x: 0, y: 0 });
    const nodes = buildStoreNodes(store, [tall], "e");
    const web = nodes.find((node) => node.id === "s2");
    const clear = (web?.position.y ?? 0) >= 144 + 2 * 40 || (web?.position.x ?? 0) >= 288;
    expect(clear).toBe(true);
  });

  it("places a new node clear only of nodes it draws, not of positions left by a refused create or a tray", () => {
    const left = [
      createCanvasPosition({ id: "p1", resourceType: "service", resourceId: "refused", x: 0, y: 0 }),
      createCanvasPosition({ id: "p2", resourceType: "volume", resourceId: "shared", x: 0, y: 0 }),
      createCanvasPosition({ id: "p3", resourceType: "config", resourceId: "sentry", x: 0, y: 0 }),
    ];
    const nodes = buildStoreNodes(store, left, "e");
    expect(nodes.find((node) => node.id === "s1")?.position).toEqual({ x: 0, y: 0 });
    // A node still drawn there keeps its space, so the new node goes elsewhere.
    const arriving = createCanvasPosition({ id: "p4", resourceType: "volume", resourceId: "new-vol", x: 0, y: 0 });
    const beside = buildStoreNodes({ ...store, arriving: [{ node: "volume", id: "new-vol", name: "cache" }] }, [...left, arriving], "e");
    expect(beside.find((node) => node.id === "s1")?.position).not.toEqual({ x: 0, y: 0 });
  });

  it("places only the nodes without a place, and draws each where it placed it", () => {
    const stored = [createCanvasPosition({ resourceId: "s1", x: 480, y: 96 })];
    const placements = canvasPlacements(store, stored);
    expect(placements.map((place) => `${place.resourceType}:${place.resourceId}`)).toEqual(["service:s2", "volume:loose", "volume:orphan", "config:spare"]);
    const nodes = buildStoreNodes(store, stored, "e");
    for (const place of placements) expect(nodes.find((node) => node.id === place.resourceId)?.position).toEqual({ x: place.x, y: place.y });
  });

  it("moves no other node when a person drags one of a canvas the CLI made", () => {
    // Nothing has a place, as after `ployz service add`; the canvas keeps the places it gives them, then one is dragged.
    const kept = canvasPlacements(store, []).map((place, index) => createCanvasPosition({ id: `p${index}`, ...place }));
    const before = buildStoreNodes(store, kept, "e");
    const dragged = kept.map((position) => position.resourceId === "s2" ? { ...position, x: 2000, y: -900 } : position);
    const after = buildStoreNodes(store, dragged, "e");
    expect(canvasPlacements(store, dragged)).toEqual([]);
    expect(after.find((node) => node.id === "s2")?.position).toEqual({ x: 2000, y: -900 });
    for (const node of after.filter((node) => node.id !== "s2")) {
      expect(node.position).toEqual(before.find((other) => other.id === node.id)?.position);
    }
  });

  it("draws an arriving node where its creator saved it, so the Store's answer lands in the same spot", () => {
    const saved = createCanvasPosition({ resourceType: "volume", resourceId: "new-vol", x: 960, y: 640 });
    const nodes = buildStoreNodes({ ...store, arriving: [{ node: "volume", id: "new-vol", name: "cache" }] }, [saved], "e");
    expect(nodes.find((node) => node.id === "new-vol")).toMatchObject({ type: "pending", position: { x: 960, y: 640 }, draggable: false, data: { name: "cache" } });
  });

  it("keeps only arriving Services, Volumes and Configs the Store has not answered", () => {
    expect(arrivingNodes([
      { pending: "arriving", node: "service", id: "s1", name: "postgres" },
      { pending: "arriving", node: "domain", id: "d1", name: "shop.example.com" },
      { pending: "arriving", node: "config", id: "c9", name: "nginx" },
    ], listings)).toEqual([{ node: "config", id: "c9", name: "nginx" }]);
  });

  describe("Service links", () => {
    const reading = (id: string, name: string, references: { service: string; keys: string[] }[]) =>
      ({ service: { ...listing(id, name), references } });
    const links = (services: ReturnType<typeof reading>[]) =>
      buildScopedServiceEdges(services, [], [], null).map(({ source, target, ariaLabel }) => ({ source, target, ariaLabel }));

    it("links a chain from each Service to the one it reads, saying what it reads", () => {
      expect(links([
        reading("pg", "postgres", []),
        reading("api", "api", [{ service: "pg", keys: ["DATABASE_URL"] }]),
        reading("web", "web", [{ service: "api", keys: ["PLOYZ_PRIVATE_DOMAIN", "PORT"] }]),
      ])).toEqual([
        { source: "api", target: "pg", ariaLabel: "api references postgres.DATABASE_URL" },
        { source: "web", target: "api", ariaLabel: "web references api.PLOYZ_PRIVATE_DOMAIN, api.PORT" },
      ]);
    });

    it("links each of several Services that read one to it", () => {
      expect(links([
        reading("pg", "postgres", []),
        reading("api", "api", [{ service: "pg", keys: ["DATABASE_URL"] }]),
        reading("backup", "backup", [{ service: "pg", keys: ["PGPASSWORD"] }]),
      ]).map(({ source, target }) => `${source}->${target}`)).toEqual(["api->pg", "backup->pg"]);
    });

    it("links nothing for a Service not drawn here, or one reading itself", () => {
      expect(buildScopedServiceEdges([
        reading("api", "api", [{ service: "gone", keys: ["URL"] }, { service: "api", keys: ["PORT"] }]),
      ], [], [], null)).toEqual([]);
    });

    it("links both ways when two Services read each other", () => {
      expect(links([
        reading("a", "a", [{ service: "b", keys: ["X"] }]),
        reading("b", "b", [{ service: "a", keys: ["Y"] }]),
      ]).map(({ source, target }) => `${source}->${target}`)).toEqual(["a->b", "b->a"]);
    });
  });

  it("finds the node that shows a selection: a tray's first Service, else the node itself", () => {
    const nodes = buildStoreNodes(store, [], "e");
    expect(canvasNodeOf(nodes, "shared")).toBe("s1");
    expect(canvasNodeOf(nodes, "sentry")).toBe("s2");
    expect(canvasNodeOf(nodes, "s2")).toBe("s2");
    expect(canvasNodeOf(nodes, "loose")).toBe("loose");
    expect(canvasNodeOf(nodes, "unknown")).toBeNull();
  });

  it("finds a mirror by the node that shows its Volume", () => {
    const nodes = buildStoreNodes(store, [], "e");
    expect(canvasNodeOf(nodes, `shared~${"b2".padEnd(32, "0")}`)).toBe("s1");
    expect(canvasNodeOf(nodes, `loose~${"b3".padEnd(32, "0")}`)).toBe("loose");
  });

  it("emits parent groups before nested child groups and leaf nodes with relative positions, no parent extent, and layered zIndex", () => {
    const outer: CanvasGroup = {
      id: "g-outer",
      organizationId: "org-1",
      environmentId: "e",
      parentGroupId: null,
      name: "Platform",
      color: "blue",
      collapsed: false,
      createdAt: new Date(0),
      updatedAt: new Date(0),
    };
    const inner: CanvasGroup = {
      ...outer,
      id: "g-inner",
      parentGroupId: "g-outer",
      name: "Data",
      color: "green",
    };
    const positions = [
      createCanvasPosition({ id: "p1", resourceType: "service", resourceId: "s1", x: 300, y: 240, groupId: "g-inner" }),
      createCanvasPosition({ id: "p2", resourceType: "service", resourceId: "s2", x: 700, y: 240, groupId: "g-outer" }),
    ];
    // Pass inner before outer to verify depth-ascending sorting.
    const nodes = buildStoreNodes(store, positions, "e", { groups: [inner, outer] });
    const ids = nodes.map((node) => node.id);
    expect(ids.indexOf("g-outer")).toBeLessThan(ids.indexOf("g-inner"));
    expect(ids.indexOf("g-inner")).toBeLessThan(ids.indexOf("s1"));
    expect(ids.indexOf("g-outer")).toBeLessThan(ids.indexOf("s2"));

    const outerNode = nodes.find((node) => node.id === "g-outer");
    const innerNode = nodes.find((node) => node.id === "g-inner");
    const s1Node = nodes.find((node) => node.id === "s1");
    expect(outerNode?.zIndex).toBe(0);
    expect(innerNode?.zIndex).toBe(2);
    expect(innerNode?.parentId).toBe("g-outer");
    expect(innerNode?.extent).toBeUndefined();
    expect(s1Node?.zIndex).toBe(20);
    expect(s1Node?.parentId).toBe("g-inner");
    expect(s1Node?.extent).toBeUndefined();
    // Relative child position + parent positions equals world position (300, 240).
    expect((outerNode?.position.x ?? 0) + (innerNode?.position.x ?? 0) + (s1Node?.position.x ?? 0)).toBe(300);
    expect((outerNode?.position.y ?? 0) + (innerNode?.position.y ?? 0) + (s1Node?.position.y ?? 0)).toBe(240);
  });

  it("translates nested child groups and services by the same delta when dragging an expanded parent group", () => {
    const outer: CanvasGroup = {
      id: "g-outer",
      organizationId: "org-1",
      environmentId: "e",
      parentGroupId: null,
      name: "Platform",
      color: "blue",
      collapsed: false,
      createdAt: new Date(0),
      updatedAt: new Date(0),
    };
    const inner: CanvasGroup = {
      ...outer,
      id: "g-inner",
      parentGroupId: "g-outer",
      name: "Data",
      color: "green",
    };
    const positions = [
      createCanvasPosition({ id: "p1", resourceType: "service", resourceId: "s1", x: 300, y: 240, groupId: "g-inner" }),
      createCanvasPosition({ id: "p2", resourceType: "service", resourceId: "s2", x: 700, y: 240, groupId: "g-outer" }),
    ];

    const before = buildStoreNodes(store, positions, "e", { groups: [outer, inner] });
    const outerBefore = before.find((node) => node.id === "g-outer");
    const innerBefore = before.find((node) => node.id === "g-inner");
    const s1Before = before.find((node) => node.id === "s1");
    const s2Before = before.find((node) => node.id === "s2");
    if (!outerBefore || outerBefore.type !== "canvasGroup" || !innerBefore || innerBefore.type !== "canvasGroup") {
      throw new Error("Expected group nodes");
    }

    const frozenBounds = new Map([
      ["g-outer", outerBefore.data.bounds],
      ["g-inner", innerBefore.data.bounds],
    ]);
    const dx = 120;
    const dy = -48;
    const dragged = buildStoreNodes(store, positions, "e", {
      groups: [outer, inner],
      frozenBounds,
      dragOverrides: new Map([["g-outer", { x: outerBefore.data.bounds.x + dx, y: outerBefore.data.bounds.y + dy }]]),
    });

    const outerAfter = dragged.find((node) => node.id === "g-outer");
    const innerAfter = dragged.find((node) => node.id === "g-inner");
    const s1After = dragged.find((node) => node.id === "s1");
    const s2After = dragged.find((node) => node.id === "s2");

    // Relative offsets stay locked to the dragged parent frame, so world coordinates all shift by (dx, dy).
    expect(outerAfter?.position).toEqual({ x: outerBefore.position.x + dx, y: outerBefore.position.y + dy });
    expect(innerAfter?.position).toEqual(innerBefore.position);
    expect(s1After?.position).toEqual(s1Before?.position);
    expect(s2After?.position).toEqual(s2Before?.position);

    const s1WorldX = (outerAfter?.position.x ?? 0) + (innerAfter?.position.x ?? 0) + (s1After?.position.x ?? 0);
    const s1WorldY = (outerAfter?.position.y ?? 0) + (innerAfter?.position.y ?? 0) + (s1After?.position.y ?? 0);
    const s2WorldX = (outerAfter?.position.x ?? 0) + (s2After?.position.x ?? 0);
    const s2WorldY = (outerAfter?.position.y ?? 0) + (s2After?.position.y ?? 0);
    expect({ x: s1WorldX, y: s1WorldY }).toEqual({ x: 300 + dx, y: 240 + dy });
    expect({ x: s2WorldX, y: s2WorldY }).toEqual({ x: 700 + dx, y: 240 + dy });
  });

  it("resolves hidden selections against the full store including mounted trays and mirrors", () => {
    expect(storeNodeForSelection(store, "s1")).toEqual({ resourceType: "service", resourceId: "s1" });
    expect(storeNodeForSelection(store, "shared")).toEqual({ resourceType: "service", resourceId: "s1" });
    expect(storeNodeForSelection(store, "sentry")).toEqual({ resourceType: "service", resourceId: "s2" });
    expect(storeNodeForSelection(store, "loose")).toEqual({ resourceType: "volume", resourceId: "loose" });
    expect(storeNodeForSelection(store, "spare")).toEqual({ resourceType: "config", resourceId: "spare" });
    expect(storeNodeForSelection(store, `shared~${"b2".padEnd(32, "0")}`)).toEqual({ resourceType: "service", resourceId: "s1" });
    expect(storeNodeForSelection(store, "unknown")).toBeNull();
  });
});
