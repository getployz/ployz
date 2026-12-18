import { and, eq } from "drizzle-orm";
import { Effect } from "effect";
import { afterAll, beforeAll, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { SupportStaff, supportStaffOf } from "#/modules/organization/access.server";
import { member, organization } from "#/modules/organization/tables";
import type { Database } from "#/server/database.server";
import { Conflict, NotFound, Validation } from "#/server/public-error";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import type { SecretEncryption } from "#/utils/encrypted-secret.server";
import {
  assignCanvasNodesToGroup,
  createCanvasGroup,
  removeCanvasGroup,
  updateCanvasGroup,
} from "./canvas-groups.server";
import { updateCanvasPosition } from "./canvas-positions.server";
import { environmentCanvasGroup, environmentCanvasNodePosition } from "./tables";

const ORG_A = "00000000-0000-4000-8000-00000000cb01";
const ORG_B = "00000000-0000-4000-8000-00000000cb02";
const ENV_A = "00000000-0000-4000-8000-00000000cb03";
const ENV_B = "00000000-0000-4000-8000-00000000cb04";
const SLUG_A = "canvas-groups-a";
const SLUG_B = "canvas-groups-b";

let harness: PostgresTestHarness;
let owner: string;

const run = <A, E>(effect: Effect.Effect<A, E, Database | SecretEncryption>) =>
  harness.runEffect(effect.pipe(Effect.provideService(SupportStaff, supportStaffOf([]))));

const runFailure = <A, E>(effect: Effect.Effect<A, E, Database | SecretEncryption>) =>
  run(Effect.flip(effect));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [row] = await harness.db.insert(user).values({ email: "owner@canvas-groups.test", name: "Owner" }).returning({ id: user.id });
  owner = row?.id ?? "";
  await harness.db.insert(organization).values([
    { id: ORG_A, name: "Canvas A", slug: SLUG_A },
    { id: ORG_B, name: "Canvas B", slug: SLUG_B },
  ]);
  await harness.db.insert(member).values([
    { userId: owner, organizationId: ORG_A, role: "owner" },
    { userId: owner, organizationId: ORG_B, role: "owner" },
  ]);
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

it("creates a group, places it, wraps existing and new members, and reparents child groups in one transaction", async () => {
  const actor = { userId: owner };
  const svcExisting = "00000000-0000-4000-8000-00000000cb11";
  const svcMoved = "00000000-0000-4000-8000-00000000cb12";
  const volNew = "00000000-0000-4000-8000-00000000cb13";
  const optimisticGroupId = "00000000-0000-4000-8000-00000000cb14";

  await run(updateCanvasPosition(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    resourceType: "service",
    resourceId: svcExisting,
    x: 420,
    y: 180,
  }));
  await run(updateCanvasPosition(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    resourceType: "service",
    resourceId: svcMoved,
    x: 100,
    y: 200,
  }));

  const child = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    name: "  Workers  ",
    color: "green",
  }))).data.group;
  expect(child.name).toBe("Workers");
  expect(child.color).toBe("green");
  expect(child.collapsed).toBe(false);

  const created = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    id: optimisticGroupId,
    name: "Backend",
    color: "blue",
    position: { x: 40.4, y: 80.6 },
    members: [
      { resourceType: "service", resourceId: svcExisting },
      { resourceType: "service", resourceId: svcMoved, x: 16.2, y: 32.8 },
      { resourceType: "volume", resourceId: volNew, x: 64, y: 96 },
    ],
    childGroupIds: [child.id],
  }))).data;

  expect(created.group.id).toBe(optimisticGroupId);
  expect(created.position).toMatchObject({ resourceType: "group", resourceId: optimisticGroupId, x: 40, y: 81, groupId: null });
  expect(created.childGroups.map((g) => [g.id, g.parentGroupId])).toEqual([[child.id, optimisticGroupId]]);

  const positions = await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.organizationId, ORG_A),
    eq(environmentCanvasNodePosition.environmentId, ENV_A),
  ));
  const byId = new Map(positions.map((p) => [p.resourceId, p]));
  expect(byId.get(svcExisting)).toMatchObject({ x: 420, y: 180, groupId: optimisticGroupId });
  expect(byId.get(svcMoved)).toMatchObject({ x: 16, y: 33, groupId: optimisticGroupId });
  expect(byId.get(volNew)).toMatchObject({ x: 64, y: 96, groupId: optimisticGroupId });

  const duplicate = await runFailure(createCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    id: optimisticGroupId,
    name: "Duplicate",
  }));
  expect(duplicate).toBeInstanceOf(Conflict);
});

it("refuses cycles on update and create, and refuses cross-environment and cross-organization references", async () => {
  const actor = { userId: owner };
  const a = (await run(createCanvasGroup(actor, { organizationSlug: SLUG_A, environmentId: ENV_A, name: "A" }))).data.group;
  const b = (await run(createCanvasGroup(actor, { organizationSlug: SLUG_A, environmentId: ENV_A, name: "B", parentGroupId: a.id }))).data.group;
  const c = (await run(createCanvasGroup(actor, { organizationSlug: SLUG_A, environmentId: ENV_A, name: "C", parentGroupId: b.id }))).data.group;
  const otherEnvGroup = (await run(createCanvasGroup(actor, { organizationSlug: SLUG_A, environmentId: ENV_B, name: "Other Env" }))).data.group;
  const otherOrgGroup = (await run(createCanvasGroup(actor, { organizationSlug: SLUG_B, environmentId: ENV_A, name: "Other Org" }))).data.group;

  // Self-parent
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, parentGroupId: a.id,
  }))).toBeInstanceOf(Validation);

  // Direct cycle
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, parentGroupId: b.id,
  }))).toBeInstanceOf(Validation);

  // Multi-hop cycle
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, parentGroupId: c.id,
  }))).toBeInstanceOf(Validation);

  // Cycle introduced via createCanvasGroup(parentGroupId: c, childGroupIds: [a])
  const cycleGroupId = "00000000-0000-4000-8000-00000000cb29";
  expect(await runFailure(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, id: cycleGroupId, name: "Cycle", parentGroupId: c.id, childGroupIds: [a.id],
  }))).toBeInstanceOf(Validation);
  const rolledBack = await harness.db.select().from(environmentCanvasGroup).where(eq(environmentCanvasGroup.id, cycleGroupId));
  expect(rolledBack).toEqual([]);

  // Cross-environment and cross-organization parent/child/assign refusals
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, parentGroupId: otherEnvGroup.id,
  }))).toBeInstanceOf(NotFound);
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, parentGroupId: otherOrgGroup.id,
  }))).toBeInstanceOf(NotFound);
  expect(await runFailure(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, name: "Bad Child", childGroupIds: [otherEnvGroup.id],
  }))).toBeInstanceOf(NotFound);
  expect(await runFailure(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: otherOrgGroup.id,
    nodes: [{ resourceType: "service", resourceId: "00000000-0000-4000-8000-00000000cb30" }],
  }))).toBeInstanceOf(NotFound);

  // Whitespace-only name refusal
  expect(await runFailure(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, groupId: a.id, name: "   ",
  }))).toBeInstanceOf(Validation);

  // Valid update (including atomic position updates)
  const svc = "00000000-0000-4000-8000-00000000cb39";
  const updated = (await run(updateCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: c.id,
    name: "  Leaf  ",
    color: "purple",
    collapsed: true,
    parentGroupId: null,
    positions: [{ resourceType: "service", resourceId: svc, x: 480.4, y: 240.6 }],
  }))).data;
  expect(updated.group).toMatchObject({ id: c.id, name: "Leaf", color: "purple", collapsed: true, parentGroupId: null });
  expect(updated.positions).toHaveLength(1);
  expect(updated.positions[0]).toMatchObject({ resourceType: "service", resourceId: svc, x: 480, y: 241 });
});

it("removes a group by promoting child groups and members to its parent, applying released positions, and staying idempotent", async () => {
  const actor = { userId: owner };
  const svc = "00000000-0000-4000-8000-00000000cb41";

  const outer = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, name: "Outer", position: { x: 100, y: 100 },
  }))).data.group;
  const middle = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, name: "Middle", parentGroupId: outer.id, position: { x: 20, y: 30 },
  }))).data.group;
  const inner = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: ENV_A, name: "Inner", parentGroupId: middle.id, position: { x: 10, y: 15 },
  }))).data.group;

  await run(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: middle.id,
    nodes: [{ resourceType: "service", resourceId: svc, x: 5, y: 8 }],
  }));

  const removed = (await run(removeCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: middle.id,
    releasedPositions: [
      { resourceType: "service", resourceId: svc, x: 25, y: 38 },
      { resourceType: "group", resourceId: inner.id, x: 30, y: 45 },
    ],
  }))).data;

  expect(removed.removed).toBe(true);
  expect(removed.childGroups.map((g) => [g.id, g.parentGroupId])).toEqual([[inner.id, outer.id]]);

  // Middle group and its own "group" position row are gone
  expect(await harness.db.select().from(environmentCanvasGroup).where(eq(environmentCanvasGroup.id, middle.id))).toEqual([]);
  expect(await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.resourceType, "group"),
    eq(environmentCanvasNodePosition.resourceId, middle.id),
  ))).toEqual([]);

  // Direct member promoted to outer and moved to released position; inner group moved to released position
  const [svcPos] = await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.environmentId, ENV_A),
    eq(environmentCanvasNodePosition.resourceType, "service"),
    eq(environmentCanvasNodePosition.resourceId, svc),
  ));
  expect(svcPos).toMatchObject({ groupId: outer.id, x: 25, y: 38 });

  const [innerPos] = await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.environmentId, ENV_A),
    eq(environmentCanvasNodePosition.resourceType, "group"),
    eq(environmentCanvasNodePosition.resourceId, inner.id),
  ));
  expect(innerPos).toMatchObject({ groupId: null, x: 30, y: 45 });

  // Second removal is idempotent and does not alter released positions
  const second = (await run(removeCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: middle.id,
    releasedPositions: [{ resourceType: "service", resourceId: svc, x: 999, y: 999 }],
  }))).data;
  expect(second).toEqual({ removed: false, childGroups: [], positions: [] });

  const [svcAfterRetry] = await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.environmentId, ENV_A),
    eq(environmentCanvasNodePosition.resourceType, "service"),
    eq(environmentCanvasNodePosition.resourceId, svc),
  ));
  expect(svcAfterRetry).toMatchObject({ groupId: outer.id, x: 25, y: 38 });

  // Unassign node from outer group
  const unassigned = (await run(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: ENV_A,
    groupId: null,
    nodes: [{ resourceType: "service", resourceId: svc }],
  }))).data;
  expect(unassigned).toHaveLength(1);
  expect(unassigned[0]).toMatchObject({ resourceId: svc, groupId: null, x: 25, y: 38 });
});

it("serializes concurrent create+wrap and reparent so PostgreSQL can never commit a cycle", async () => {
  const actor = { userId: owner };
  const envRace = "00000000-0000-4000-8000-00000000cb90";

  for (let round = 0; round < 10; round++) {
    const a = (await run(createCanvasGroup(actor, {
      organizationSlug: SLUG_A,
      environmentId: envRace,
      name: `RaceA-${round}`,
    }))).data.group;
    const b = (await run(createCanvasGroup(actor, {
      organizationSlug: SLUG_A,
      environmentId: envRace,
      name: `RaceB-${round}`,
    }))).data.group;

    const [createResult, updateResult] = await Promise.all([
      run(Effect.result(createCanvasGroup(actor, {
        organizationSlug: SLUG_A,
        environmentId: envRace,
        name: `RaceC-${round}`,
        parentGroupId: a.id,
        childGroupIds: [b.id],
      }))),
      run(Effect.result(updateCanvasGroup(actor, {
        organizationSlug: SLUG_A,
        environmentId: envRace,
        groupId: a.id,
        parentGroupId: b.id,
      }))),
    ]);

    // Exactly one wins and the other is refused as a cycle.
    expect(createResult._tag === "Success" && updateResult._tag === "Success").toBe(false);
    expect(createResult._tag === "Success" || updateResult._tag === "Success").toBe(true);
    const failed = createResult._tag === "Failure" ? createResult.failure : updateResult._tag === "Failure" ? updateResult.failure : null;
    expect(failed).toBeInstanceOf(Validation);
  }

  // Verify the entire persisted hierarchy for this environment is acyclic.
  const rows = await harness.db.select().from(environmentCanvasGroup).where(and(
    eq(environmentCanvasGroup.organizationId, ORG_A),
    eq(environmentCanvasGroup.environmentId, envRace),
  ));
  const parentById = new Map(rows.map((row) => [row.id, row.parentGroupId]));
  for (const row of rows) {
    const visited = new Set<string>();
    let current: string | null = row.id;
    while (current !== null) {
      expect(visited.has(current)).toBe(false);
      visited.add(current);
      current = parentById.get(current) ?? null;
    }
  }
});

it("does not overwrite positions of nodes that already left a group before removeCanvasGroup runs", async () => {
  const actor = { userId: owner };
  const envRemove = "00000000-0000-4000-8000-00000000cb91";
  const svcStayed = "00000000-0000-4000-8000-00000000cb92";
  const svcMovedAway = "00000000-0000-4000-8000-00000000cb93";
  const svcInsideChild = "00000000-0000-4000-8000-00000000cb94";

  const removedGroup = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: envRemove, name: "ToRemove",
  }))).data.group;
  const otherGroup = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: envRemove, name: "Other",
  }))).data.group;
  const childGroup = (await run(createCanvasGroup(actor, {
    organizationSlug: SLUG_A, environmentId: envRemove, name: "Child", parentGroupId: removedGroup.id,
  }))).data.group;

  await run(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: envRemove,
    groupId: removedGroup.id,
    nodes: [
      { resourceType: "service", resourceId: svcStayed, x: 100, y: 100 },
      { resourceType: "service", resourceId: svcMovedAway, x: 200, y: 100 },
    ],
  }));
  await run(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: envRemove,
    groupId: childGroup.id,
    nodes: [{ resourceType: "service", resourceId: svcInsideChild, x: 300, y: 100 }],
  }));

  // Before removal runs, svcMovedAway moves to otherGroup at a new position.
  await run(assignCanvasNodesToGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: envRemove,
    groupId: otherGroup.id,
    nodes: [{ resourceType: "service", resourceId: svcMovedAway, x: 960, y: 480 }],
  }));

  await run(removeCanvasGroup(actor, {
    organizationSlug: SLUG_A,
    environmentId: envRemove,
    groupId: removedGroup.id,
    releasedPositions: [
      { resourceType: "service", resourceId: svcStayed, x: 120, y: 144 },
      // Stale release entry for a node that already moved to otherGroup.
      { resourceType: "service", resourceId: svcMovedAway, x: 24, y: 24 },
      // Shifted descendant of promoted expanded childGroup.
      { resourceType: "service", resourceId: svcInsideChild, x: 420, y: 220 },
    ],
  }));

  const positions = await harness.db.select().from(environmentCanvasNodePosition).where(and(
    eq(environmentCanvasNodePosition.organizationId, ORG_A),
    eq(environmentCanvasNodePosition.environmentId, envRemove),
  ));
  const byId = new Map(positions.map((p) => [p.resourceId, p]));

  expect(byId.get(svcStayed)).toMatchObject({ groupId: null, x: 120, y: 144 });
  expect(byId.get(svcMovedAway)).toMatchObject({ groupId: otherGroup.id, x: 960, y: 480 });
  expect(byId.get(svcInsideChild)).toMatchObject({ groupId: childGroup.id, x: 420, y: 220 });
});
