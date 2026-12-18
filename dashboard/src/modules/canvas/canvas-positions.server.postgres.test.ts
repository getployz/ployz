import { Effect } from "effect";
import { afterAll, beforeAll, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { SupportStaff, supportStaffOf } from "#/modules/organization/access.server";
import type { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import type { SecretEncryption } from "#/utils/encrypted-secret.server";
import { createCanvasGroup } from "./canvas-groups.server";
import { placeCanvasNodes, updateCanvasPosition } from "./canvas-positions.server";

const ORGANIZATION = "00000000-0000-4000-8000-00000000ca01";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000ca02";
const OTHER_ENVIRONMENT = "00000000-0000-4000-8000-00000000ca05";
const WEB = "00000000-0000-4000-8000-00000000ca03";
const API = "00000000-0000-4000-8000-00000000ca04";
const SLUG = "canvas-places";

let harness: PostgresTestHarness;
let owner: string;

const run = <A, E>(effect: Effect.Effect<A, E, Database | SecretEncryption>) =>
  harness.runEffect(effect.pipe(Effect.provideService(SupportStaff, supportStaffOf([]))));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [row] = await harness.db.insert(user).values({ email: "owner@canvas.test", name: "Owner" }).returning({ id: user.id });
  owner = row?.id ?? "";
  await harness.db.insert(organization).values({ id: ORGANIZATION, name: "Canvas", slug: SLUG });
  await harness.db.insert(member).values({ userId: owner, organizationId: ORGANIZATION, role: "owner" });
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

it("places a node once and never over a place a person dragged it to", async () => {
  await run(updateCanvasPosition({ userId: owner }, { organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "service", resourceId: WEB, x: 900, y: -300 }));
  const place = (x: number) => run(placeCanvasNodes({ userId: owner }, { organizationSlug: SLUG, environmentId: ENVIRONMENT, nodes: [
    { resourceType: "service", resourceId: WEB, x, y: 0 },
    { resourceType: "service", resourceId: API, x: x + 336, y: 0 },
  ] }));
  const first = await place(0);
  const places = (rows: typeof first.data) => Object.fromEntries(rows.map((row) => [row.resourceId, [row.x, row.y]]));
  expect(places(first.data)).toEqual({ [WEB]: [900, -300], [API]: [336, 0] });
  // A second tab placing the same nodes elsewhere is answered with the places already kept.
  expect(places((await place(48)).data)).toEqual(places(first.data));
});

it("preserves groupId when omitted, clears it on null, and rejects cross-environment or group-on-group assignments", async () => {
  const actor = { userId: owner };
  const group = (await run(createCanvasGroup(actor, { organizationSlug: SLUG, environmentId: ENVIRONMENT, name: "Core" }))).data.group;
  const otherEnvGroup = (await run(createCanvasGroup(actor, { organizationSlug: SLUG, environmentId: OTHER_ENVIRONMENT, name: "Other" }))).data.group;

  const assigned = (await run(updateCanvasPosition(actor, {
    organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "service", resourceId: WEB, x: 100, y: 200, groupId: group.id,
  }))).data;
  expect(assigned.groupId).toBe(group.id);

  // Omitting groupId keeps existing group membership intact.
  const moved = (await run(updateCanvasPosition(actor, {
    organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "service", resourceId: WEB, x: 150, y: 250,
  }))).data;
  expect(moved).toMatchObject({ x: 150, y: 250, groupId: group.id });

  // Explicit null clears group membership.
  const cleared = (await run(updateCanvasPosition(actor, {
    organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "service", resourceId: WEB, x: 160, y: 260, groupId: null,
  }))).data;
  expect(cleared).toMatchObject({ x: 160, y: 260, groupId: null });

  // Cross-environment groupId is refused.
  expect(await run(Effect.flip(updateCanvasPosition(actor, {
    organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "service", resourceId: WEB, x: 160, y: 260, groupId: otherEnvGroup.id,
  })))).toBeInstanceOf(NotFound);

  // Setting groupId on a group's own position row is refused.
  expect(await run(Effect.flip(updateCanvasPosition(actor, {
    organizationSlug: SLUG, environmentId: ENVIRONMENT, resourceType: "group", resourceId: group.id, x: 10, y: 20, groupId: group.id,
  })))).toBeInstanceOf(Validation);
});
