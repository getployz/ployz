import { Effect } from "effect";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { listAccessibleOrganizations, requireAccess, SupportStaff, supportStaffOf } from "#/modules/organization/access.server";
import { organizationSetup } from "#/modules/organization-setup/tables";
import { setSupportAccess } from "#/modules/support-access/support-access.server";
import type { Database } from "#/server/database.server";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import type { SecretEncryption } from "#/utils/encrypted-secret.server";

const ORGANIZATION = "00000000-0000-4000-8000-00000000a001";
const SLUG = "acme";

let harness: PostgresTestHarness;
let owner: string;
let staff: string;

const run = <A, E>(effect: Effect.Effect<A, E, Database | SecretEncryption>) =>
  harness.runEffect(effect.pipe(Effect.provideService(SupportStaff, supportStaffOf([staff]))));

const staffAccess = () => run(requireAccess({ userId: staff }, SLUG, "org:read").pipe(
  Effect.map((access) => access.kind),
  Effect.catchTag("NotFound", () => Effect.succeed("not_found")),
));

const switchTo = (on: boolean) => run(setSupportAccess({ userId: owner }, { organizationSlug: SLUG, change: { setting: "allowed", on } }));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const users = await harness.db.insert(user).values([
    { email: "owner@example.test", name: "Owner" },
    { email: "staff@example.test", name: "Staff" },
  ]).returning({ id: user.id });
  [owner, staff] = users.map((row) => row.id) as [string, string];
  await harness.db.insert(organization).values({ id: ORGANIZATION, name: "Acme", slug: SLUG });
  await harness.db.insert(member).values({ userId: owner, organizationId: ORGANIZATION, role: "owner" });
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

describe("support access", () => {
  it("is off by default and lets staff in only while the owner allows it", async () => {
    expect(await staffAccess()).toBe("not_found");
    await switchTo(true);
    expect(await staffAccess()).toBe("support");
    await switchTo(false);
    expect(await staffAccess()).toBe("not_found");
  });
});

describe("onboarding", () => {
  const onboarding = (userId: string) => run(listAccessibleOrganizations({ userId })).then((rows) => rows.find((row) => row.slug === SLUG)?.onboarding);

  it("is the founder's until it's finished; someone invited before then never sees it", async () => {
    const [{ id: invited }] = await harness.db.insert(user).values({ email: "invited@example.test", name: "Invited" }).returning({ id: user.id }) as [{ id: string }];
    await harness.db.insert(member).values({ userId: invited, organizationId: ORGANIZATION, role: "owner", createdAt: new Date(Date.now() + 1_000) });
    expect(await onboarding(owner)).toBe(true);
    expect(await onboarding(invited)).toBe(false);
    await harness.db.insert(organizationSetup).values({ organizationId: ORGANIZATION, completedAt: new Date() });
    expect(await onboarding(owner)).toBe(false);
  });
});
