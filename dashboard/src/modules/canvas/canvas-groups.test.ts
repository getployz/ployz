import { Schema } from "effect";
import { describe, expect, it } from "vitest";
import {
  assignCanvasNodesToGroupSchema,
  createCanvasGroupSchema,
  findEmptyAffectedCanvasGroups,
  removeCanvasGroupSchema,
  updateCanvasGroupSchema,
  wouldCreateCanvasGroupCycle,
} from "./canvas-groups";
import { updateCanvasPositionSchema } from "./canvas-positions";

const ENV = "00000000-0000-4000-8000-00000000aa01";
const GROUP = "00000000-0000-4000-8000-00000000aa02";
const NODE = "00000000-0000-4000-8000-00000000aa03";

describe("wouldCreateCanvasGroupCycle", () => {
  it("detects self-parenting, direct cycles, multi-hop cycles, and pre-existing loops", () => {
    const tree = new Map<string, string | null>([
      ["a", null],
      ["b", "a"],
      ["c", "b"],
      ["d", null],
    ]);

    expect(wouldCreateCanvasGroupCycle(tree, "a", null)).toBe(false);
    expect(wouldCreateCanvasGroupCycle(tree, "d", "c")).toBe(false);
    expect(wouldCreateCanvasGroupCycle(tree, "a", "a")).toBe(true);
    expect(wouldCreateCanvasGroupCycle(tree, "a", "b")).toBe(true);
    expect(wouldCreateCanvasGroupCycle(tree, "a", "c")).toBe(true);

    const corrupt = new Map<string, string | null>([
      ["x", "y"],
      ["y", "x"],
      ["z", null],
    ]);
    expect(wouldCreateCanvasGroupCycle(corrupt, "z", "x")).toBe(true);
  });
});

describe("canvas group boundary schemas", () => {
  it("refuses invalid colors, out-of-range names, and group-as-member resource types", () => {
    expect(Schema.is(createCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      name: "Backend",
      color: "blue",
    })).toBe(true);

    expect(Schema.is(createCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      name: "Backend",
      color: "magenta",
    })).toBe(false);

    expect(Schema.is(createCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      name: "",
    })).toBe(false);

    expect(Schema.is(createCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      name: "x".repeat(81),
    })).toBe(false);

    expect(Schema.is(createCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      name: "Backend",
      members: [{ resourceType: "group", resourceId: NODE }],
    })).toBe(false);

    expect(Schema.is(assignCanvasNodesToGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      groupId: GROUP,
      nodes: [{ resourceType: "group", resourceId: NODE }],
    })).toBe(false);

    expect(Schema.is(updateCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      groupId: GROUP,
      color: "invalid",
    })).toBe(false);
  });

  it("accepts group resourceType for positions and releasedPositions", () => {
    expect(Schema.is(updateCanvasPositionSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      resourceType: "group",
      resourceId: GROUP,
      x: 120,
      y: 240,
    })).toBe(true);

    expect(Schema.is(removeCanvasGroupSchema)({
      organizationSlug: "acme",
      environmentId: ENV,
      groupId: GROUP,
      releasedPositions: [
        { resourceType: "service", resourceId: NODE, x: 10, y: 20 },
        { resourceType: "group", resourceId: ENV, x: 30, y: 40 },
      ],
    })).toBe(true);
  });
});

describe("findEmptyAffectedCanvasGroups", () => {
  it("prunes emptied template groups bottom-up when both parent and child lost members, while keeping groups with live members and untouched empty groups", () => {
    const parents = new Map<string, string | null>([
      ["outer", null],
      ["inner", "outer"],
      ["partial", null],
      ["manual-empty", null],
    ]);
    const liveMembers = [{ groupId: "partial" }];
    const affected = new Set(["inner", "outer", "partial"]);

    expect(findEmptyAffectedCanvasGroups(parents, liveMembers, affected)).toEqual(["inner", "outer"]);
  });

  it("preserves a pre-existing empty manual parent group when a child template group installed inside it is discarded", () => {
    const parents = new Map<string, string | null>([
      ["manual-parent", null],
      ["template-child", "manual-parent"],
    ]);
    const affected = new Set(["template-child"]);

    expect(findEmptyAffectedCanvasGroups(parents, [], affected)).toEqual(["template-child"]);
  });
});
