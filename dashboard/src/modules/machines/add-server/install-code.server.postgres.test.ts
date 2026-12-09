import { createHash } from "node:crypto";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";
import { user } from "#/modules/identity/tables";
import { keyFingerprint, serveInstallKey, tradeInstallCode } from "#/modules/machines/add-server/install-code.server";
import { machineEnrollmentToken, machineInstallCode } from "#/modules/machines/tables";
import { organization } from "#/modules/organization/tables";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { NotFound, RateLimited, Unauthorized } from "#/server/public-error";
import { rateLimitEvent } from "#/server/rate-limit.tables";

const ACME = "00000000-0000-4000-8000-00000000c001";
const KEY = "pk1_eyJraW5kIjoiZGV2aWNlIn0";
const FINGERPRINT = keyFingerprint(KEY);
const CODE = `abcd-efgh-${FINGERPRINT.match(/.{4}/gu)?.join("-")}`;

let harness: PostgresTestHarness;
let owner: string;

const issue = (servers: number, revoked = false) => harness.db.insert(machineInstallCode).values({
  organizationId: ACME,
  createdByUserId: owner,
  codeHash: createHash("sha256").update(`abcdefgh${FINGERPRINT}`).digest("hex"),
  keyFingerprint: FINGERPRINT,
  lineKey: KEY,
  servers,
  revokedAt: revoked ? new Date() : null,
  expiresAt: new Date(Date.now() + 60 * 60_000),
});

const trade = (code: string) => harness.runEffect(tradeInstallCode(code));
const refusal = (code: string) => harness.runEffect(Effect.flip(tradeInstallCode(code)));

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [row] = await harness.db.insert(user).values({ email: "owner@example.test", name: "Owner" }).returning({ id: user.id });
  owner = row?.id ?? "";
  await harness.db.insert(organization).values({ id: ACME, name: "Acme", slug: "acme" });
}, 60_000);

beforeEach(async () => {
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
