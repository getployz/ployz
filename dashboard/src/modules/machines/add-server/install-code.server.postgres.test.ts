import { createHash } from "node:crypto";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { keyFingerprint, readInstallCodeProgress, resumableInstallCode, serveInstallKey, tradeInstallCode } from "#/modules/machines/add-server/install-code.server";
import { machineEnrollmentToken, machineInstallCode } from "#/modules/machines/tables";
import { member, organization } from "#/modules/organization/tables";
import { makeSecretEncryption } from "#/utils/encrypted-secret.server";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { NotFound, RateLimited, Unauthorized } from "#/server/public-error";
import { rateLimitEvent } from "#/server/rate-limit.tables";

const ACME = "00000000-0000-4000-8000-00000000c001";
const KEY = "pk1_eyJraW5kIjoiZGV2aWNlIn0";
const FINGERPRINT = keyFingerprint(KEY);
const CODE = `abcd-efgh-${FINGERPRINT.match(/.{4}/gu)?.join("-")}`;

let harness: PostgresTestHarness;
let owner: string;

const issue = (servers: number, revoked = false, more: Partial<typeof machineInstallCode.$inferInsert> = {}) => harness.db.insert(machineInstallCode).values({
  organizationId: ACME,
  createdByUserId: owner,
  codeHash: createHash("sha256").update(`abcdefgh${FINGERPRINT}`).digest("hex"),
  encryptedCode: makeSecretEncryption("test-encryption-secret").encrypt(CODE),
  keyFingerprint: FINGERPRINT,
  lineKey: KEY,
  servers,
  revokedAt: revoked ? new Date() : null,
  expiresAt: new Date(Date.now() + 60 * 60_000),
  ...more,
}).returning({ id: machineInstallCode.id });

const trade = (code: string) => harness.runEffect(tradeInstallCode(code));
const refusal = (code: string) => harness.runEffect(Effect.flip(tradeInstallCode(code)));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [row] = await harness.db.insert(user).values({ email: "owner@example.test", name: "Owner" }).returning({ id: user.id });
  owner = row?.id ?? "";
  await harness.db.insert(organization).values({ id: ACME, name: "Acme", slug: "acme" });
  await harness.db.insert(member).values({ id: crypto.randomUUID(), organizationId: ACME, userId: owner, role: "owner", createdAt: new Date() });
}, 60_000);

beforeEach(async () => {
  await harness.db.delete(user).where(eq(user.email, "other@example.test"));
  await harness.db.delete(machineInstallCode);
  await harness.db.delete(rateLimitEvent);
});

afterAll(() => harness?.stop());

it("matches the fingerprint the engine checks", () => {
  expect(FINGERPRINT).toBe("6ncnqpn5dng4mtdj");
});

it("trades a code once per server it was made for, each for its own token", async () => {
  await issue(2);
  expect(await harness.runEffect(serveInstallKey(FINGERPRINT))).toEqual({ key: KEY });
  const first = await trade(CODE);
  const second = await trade(CODE.toUpperCase().replaceAll("-", " "));
  expect(first.token).not.toBe(second.token);
  expect(first.organization).toBe("acme");
  expect(await refusal(CODE)).toBeInstanceOf(Unauthorized);
  expect(await harness.runEffect(Effect.flip(serveInstallKey(FINGERPRINT)))).toBeInstanceOf(NotFound);
  const tokens = await harness.db.select().from(machineEnrollmentToken).where(eq(machineEnrollmentToken.organizationId, ACME));
  expect(tokens).toHaveLength(2);
});

it("refuses a revoked code and serves no key for it", async () => {
  await issue(1, true);
  expect(await refusal(CODE)).toBeInstanceOf(Unauthorized);
  expect(await harness.runEffect(Effect.flip(serveInstallKey(FINGERPRINT)))).toBeInstanceOf(NotFound);
});

it("stops taking codes for an Organization after 20 wrong guesses at its fingerprint, the right one included", async () => {
  await issue(1);
  for (let guess = 0; guess < 20; guess += 1) {
    expect(await refusal(`zzzz-zzz${String.fromCharCode(97 + guess)}-${FINGERPRINT}`)).toBeInstanceOf(Unauthorized);
  }
  expect(await refusal(CODE)).toBeInstanceOf(RateLimited);
});

const resumable = (userId = owner, ingressClosed = false) => harness.runEffect(resumableInstallCode(ACME, userId, ingressClosed));

const minuteAgo = () => ({ createdAt: new Date(Date.now() - 60_000) });

it("reopens on a code made seconds ago, so a card that asks twice gets one code", async () => {
  const [issued] = await issue(1);
  expect(await resumable()).toMatchObject({ id: issued?.id, code: CODE });
  await harness.db.update(machineInstallCode).set(minuteAgo());
  expect(await resumable()).toBeNull();
});

it("reopens on the code a server is still running, and leaves it once that server joins", async () => {
  const [issued] = await issue(1, false, minuteAgo());
  expect(await resumable()).toBeNull();
  await trade(CODE);
  expect(await resumable()).toMatchObject({ id: issued?.id, code: CODE, servers: 1 });
  const [other] = await harness.db.insert(user).values({ email: "other@example.test", name: "Other" }).returning({ id: user.id });
  expect(await resumable(other?.id)).toBeNull();
  expect(await resumable(owner, true)).toBeNull();
  await harness.db.update(machineEnrollmentToken).set({ joinedMachineId: "a".repeat(32) as never });
  expect(await resumable()).toBeNull();
});

it("reopens on a copied code that still has room, and never on a revoked one", async () => {
  await issue(2, false, { copiedAt: new Date(), ...minuteAgo() });
  expect(await resumable()).toMatchObject({ code: CODE, servers: 2 });
  await harness.db.update(machineInstallCode).set({ revokedAt: new Date() });
  expect(await resumable()).toBeNull();
});

it("shows each server's latest failure until it joins", async () => {
  const [issued] = await issue(2);
  await trade(CODE);
  await trade(CODE);
  const failure = { at: "2026-12-18T01:00:00.000Z", step: "install" as const, error: "Docker 26.1.5 is too old", blockers: [], fix: "replace_docker" as const };
  const [first, second] = await harness.db.select({ id: machineEnrollmentToken.id }).from(machineEnrollmentToken).orderBy(machineEnrollmentToken.createdAt);
  await harness.db.update(machineEnrollmentToken).set({ setupFailure: failure }).where(eq(machineEnrollmentToken.id, first?.id ?? ""));
  await harness.db.update(machineEnrollmentToken).set({ setupFailure: failure, joinedMachineId: "b".repeat(32) as never }).where(eq(machineEnrollmentToken.id, second?.id ?? ""));
  const progress = await harness.runEffect(readInstallCodeProgress({ userId: owner }, { organizationSlug: "acme", id: issued?.id ?? "" }));
  expect(progress.servers.map((server) => [server.joined, server.failure])).toEqual([[false, failure], [true, null]]);
});
