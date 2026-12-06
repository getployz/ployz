import { createHash } from "node:crypto";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { claimsLiveUntil } from "#/modules/machines/add-server/passkey-join.server";
import { machineEnrollmentToken } from "#/modules/machines/tables";
import { member, organization } from "#/modules/organization/tables";
import { organizationPairing } from "#/modules/runtime/tables";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

const ACME = "00000000-0000-4000-8000-00000000b001";
const OTHER = "00000000-0000-4000-8000-00000000b002";
const HOUR = 60 * 60_000;

let harness: PostgresTestHarness;
let owner: string;
let serial = 0;

const until = () => harness.runEffect(claimsLiveUntil({ userId: owner }, { organizationSlug: "acme" }));

const token = (organizationId: string, expiresInMs: number, state: "unclaimed" | "claimed" | "joined") => {
  serial += 1;
  const server = machineId(serial.toString(16).padStart(32, "0"));
  const claimed = state !== "unclaimed";
  const expiresAt = new Date(Date.now() + expiresInMs);
  return harness.db.insert(machineEnrollmentToken).values({
    organizationId,
    tokenHash: createHash("sha256").update(`token-${serial}`).digest("hex"),
    createdByUserId: owner,
    expiresAt,
    claimedMachineId: claimed ? server : null,
    claimedPublicKey: claimed ? `key-${serial}` : null,
    claimedAt: claimed ? new Date() : null,
    joinedMachineId: state === "joined" ? server : null,
  }).then(() => expiresAt);
};

const founded = (founderMachineId: ReturnType<typeof machineId> | null) =>
  harness.db.update(organizationPairing).set({ founderMachineId }).where(eq(organizationPairing.organizationId, ACME));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [row] = await harness.db.insert(user).values({ email: "owner@example.test", name: "Owner" }).returning({ id: user.id });
  owner = row?.id ?? "";
  await harness.db.insert(organization).values([{ id: ACME, name: "Acme", slug: "acme" }, { id: OTHER, name: "Other", slug: "other" }]);
  await harness.db.insert(member).values({ userId: owner, organizationId: ACME, role: "owner" });
  await harness.runEffect(Effect.gen(function* () {
    const encryption = yield* SecretEncryption;
    for (const organizationId of [ACME, OTHER]) {
      yield* Effect.promise(() => harness.db.insert(organizationPairing).values({
        organizationId, encryptedPairingSecret: encryption.encrypt(`ppair_${organizationId}`),
        founderPublicKey: "founder-key", founderClaimMachineId: machineId("f"), founderMachineId: machineId("f"),
      }));
    }
  }));
}, 60_000);

beforeEach(async () => {
  await harness.db.delete(machineEnrollmentToken);
  await founded(machineId("f"));
});

afterAll(async () => {
  await harness?.stop();
});

describe("claims live until", () => {
  it("is null while no token is claimed", async () => {
    await token(ACME, HOUR, "unclaimed");
    expect(await until()).toBeNull();
  });

  it("is a claimed token's expiry until its Server joins", async () => {
    const expiry = await token(ACME, HOUR, "claimed");
    expect(await until()).toEqual(expiry);
    await harness.db.update(machineEnrollmentToken).set({ joinedMachineId: machineId("e") });
    expect(await until()).toBeNull();
  });

  it("ignores joined and expired tokens", async () => {
    await token(ACME, HOUR, "joined");
    await token(ACME, -HOUR, "claimed");
    expect(await until()).toBeNull();
  });

  it("is the later expiry of two claims", async () => {
    await token(ACME, HOUR, "claimed");
    const later = await token(ACME, 2 * HOUR, "claimed");
    expect(await until()).toEqual(later);
  });

  it("never shows another Organization's claim", async () => {
    await token(OTHER, HOUR, "claimed");
    expect(await until()).toBeNull();
  });

  it("is null while the Cluster is still founding", async () => {
    await token(ACME, HOUR, "claimed");
    await founded(null);
    expect(await until()).toBeNull();
  });
});
