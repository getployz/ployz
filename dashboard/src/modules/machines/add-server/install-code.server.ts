import "@tanstack/react-start/server-only";
import crypto from "node:crypto";
import { and, asc, desc, eq, gt, isNotNull, isNull, lt, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { checkedNow } from "#/db/tables";
import { BASE32 } from "#/lib/base32";
import { sha256Hex } from "#/lib/hash.server";
import { PostHog } from "#/modules/analytics/posthog.server";
import type { Actor } from "#/modules/identity/actor";
import type { InstallCode, InstallCodeInput, InstallCodeProgress, MintInstallCodeInput } from "#/modules/machines/add-server/install-code";
import { insertEnrollmentToken, checkInstallVersion } from "#/modules/machines/enrollment.server";
import { ENROLLMENT_TOKEN_TTL_MS } from "#/modules/machines/enrollment";
import { machineEnrollmentToken, machineInstallCode } from "#/modules/machines/tables";
import { requireAccess } from "#/modules/organization/access.server";
import { organization } from "#/modules/organization/tables";
import { readTrafficPlan } from "#/modules/organization-setup/organization-setup.server";
import { type InstallKey, readInstallKey } from "#/modules/passkeys/passkeys.server";
import { ployzVersion } from "#/modules/runtime/ployz.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { NotFound, RateLimited, Unauthorized } from "#/server/public-error";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { rateLimitWait, recordRateEvent } from "#/server/rate-limit.server";

const TOKEN_DIGITS = 8;
const FINGERPRINT_DIGITS = 16;
const CODE_PATTERN = new RegExp(`^[${BASE32}]{${TOKEN_DIGITS + FINGERPRINT_DIGITS}}$`, "u");
const FINGERPRINT_PATTERN = new RegExp(`^[${BASE32}]{${FINGERPRINT_DIGITS}}$`, "u");

const WRONG_CODES_PER_ORGANIZATION = { seconds: 60 * 60, limit: 20 } as const;

/** The first 80 bits of the SHA-256 of `key`, as 16 base32 digits. It matches `ployz_core::InstallCode::names`. */
export function keyFingerprint(key: string): string {
  const bits = BigInt(`0x${crypto.createHash("sha256").update(key, "utf8").digest().subarray(0, 16).toString("hex")}`);
  let digits = "";
  for (let index = 1n; index <= BigInt(FINGERPRINT_DIGITS); index += 1n) {
    digits += BASE32[Number((bits >> (128n - 5n * index)) & 31n)];
  }
  return digits;
}

const randomDigits = (count: number) => Array.from(crypto.randomBytes(count), (byte) => BASE32[byte % 32]).join("");

const grouped = (digits: string) => digits.match(/.{1,4}/gu)?.join("-") ?? digits;

const normalized = (code: string) => code.replace(/[\s-]/gu, "").toLowerCase();

const failureKey = (organizationId: string) => `install-code-failure:${organizationId}`;

const JUST_MINTED_SECONDS = 10;

const live = () => and(isNull(machineInstallCode.revokedAt), gt(machineInstallCode.expiresAt, checkedNow()));

const serverInFlight = () => sql<boolean>`exists (select 1 from ${machineEnrollmentToken}
  where ${machineEnrollmentToken.installCodeId} = ${machineInstallCode.id}
  and ${machineEnrollmentToken.joinedMachineId} is null and ${machineEnrollmentToken.expiresAt} > ${checkedNow()})`;

export const resumableInstallCode = Effect.fn("InstallCode.resumable")(function* (organizationId: string, userId: string, ingressClosed: boolean) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({
    id: machineInstallCode.id,
    encryptedCode: machineInstallCode.encryptedCode,
    servers: machineInstallCode.servers,
    expiresAt: machineInstallCode.expiresAt,
  })
    .from(machineInstallCode)
    .where(and(
      eq(machineInstallCode.organizationId, organizationId),
      eq(machineInstallCode.createdByUserId, userId),
      eq(machineInstallCode.ingressClosed, ingressClosed),
      isNotNull(machineInstallCode.encryptedCode),
      live(),
      or(
        serverInFlight(),
        and(isNotNull(machineInstallCode.copiedAt), lt(machineInstallCode.claimed, machineInstallCode.servers)),
        and(eq(machineInstallCode.claimed, 0), gt(machineInstallCode.createdAt, sql`${checkedNow()} - make_interval(secs => ${JUST_MINTED_SECONDS})`)),
      ),
    ))
    .orderBy(desc(machineInstallCode.createdAt))
    .limit(1);
  if (row?.encryptedCode == null) return null;
  return { ...row, code: (yield* SecretEncryption).decrypt(row.encryptedCode) };
});

/**
 * A code for the card that just opened, carrying the key the dashboard's line would carry. The person's earlier codes
 * that no Server used and no one copied go, so a code left on screen stops working.
 */
export const mintInstallCode = Effect.fn("InstallCode.mint")(function* (actor: Actor, input: MintInstallCodeInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:add");
  yield* checkInstallVersion(organization.id, ployzVersion());
  const key: InstallKey = yield* readInstallKey(actor, input.organizationSlug);
  if (key.kind !== "key") return key;
  const ingressClosed = (yield* readTrafficPlan(organization.id))?.kind === "tunnel";
  const shown = {
    kind: "code",
    account: key.account,
    ingressClosed,
    cloudOrigin: (yield* AppConfig).app.url.origin,
    ployzVersion: ployzVersion(),
  } as const;
  const digits = randomDigits(TOKEN_DIGITS) + keyFingerprint(key.key);
  const database = yield* Database;
  const issued = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`select pg_advisory_xact_lock(hashtext(${`install-code:${organization.id}:${actor.userId}`}))`);
    const resumed = input.resume === true ? yield* resumableInstallCode(organization.id, actor.userId, ingressClosed) : null;
    if (resumed !== null) return { kind: "resumed" as const, ...resumed };
    return { kind: "minted" as const, ...yield* insertInstallCode(organization.id, actor.userId, digits, key.key, input.servers, ingressClosed) };
  }));
  if (issued.kind === "resumed") {
    return { ...shown, id: issued.id, code: issued.code, servers: issued.servers, expiresAt: issued.expiresAt.toISOString() } satisfies InstallCode & { readonly kind: "code" };
  }
  yield* (yield* PostHog).capture({
    userId: actor.userId,
    organizationId: organization.id,
    event: "server_enrollment_started",
    properties: { source: "dashboard", servers: input.servers },
  });
  return {
    ...shown,
    id: issued.id,
    code: grouped(digits),
    servers: input.servers,
    expiresAt: issued.expiresAt.toISOString(),
  } satisfies InstallCode & { readonly kind: "code" };
});

const insertInstallCode = Effect.fn("InstallCode.insert")(function* (
  organizationId: string, userId: string, digits: string, lineKey: string, servers: number, ingressClosed: boolean,
) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(machineInstallCode)
    .set({ revokedAt: sql`now()`, updatedAt: sql`now()` })
    .where(and(
      eq(machineInstallCode.organizationId, organizationId),
      eq(machineInstallCode.createdByUserId, userId),
      eq(machineInstallCode.claimed, 0),
      isNull(machineInstallCode.copiedAt),
      live(),
    ));
  const [minted] = yield* drizzle.insert(machineInstallCode).values({
    organizationId,
    createdByUserId: userId,
    codeHash: sha256Hex(digits),
    encryptedCode: (yield* SecretEncryption).encrypt(grouped(digits)),
    keyFingerprint: keyFingerprint(lineKey),
    lineKey,
    servers,
    ingressClosed,
    expiresAt: sql`now() + make_interval(secs => ${ENROLLMENT_TOKEN_TTL_MS / 1000})`,
  }).returning({ id: machineInstallCode.id, expiresAt: machineInstallCode.expiresAt });
  if (minted === undefined) return yield* Effect.die("Install code insert returned no row");
  return minted;
});

/** The person copied the code, so a script may still run it: a later card keeps it. */
export const keepInstallCode = Effect.fn("InstallCode.keep")(function* (actor: Actor, input: InstallCodeInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:add");
  const { drizzle } = yield* Database;
  yield* drizzle.update(machineInstallCode)
    .set({ copiedAt: sql`coalesce(${machineInstallCode.copiedAt}, now())`, updatedAt: sql`now()` })
    .where(and(eq(machineInstallCode.id, input.id), eq(machineInstallCode.organizationId, organization.id)));
});

/**
 * The key a live code with room names, for a Server to check against the code it holds. It serves only keys a live
 * code carries, and the Server trusts it only if it hashes to its code's fingerprint.
 */
export const serveInstallKey = Effect.fn("InstallCode.serveKey")(function* (fingerprint: string) {
  if (!FINGERPRINT_PATTERN.test(fingerprint)) return yield* new NotFound({ message: "No install code names this key." });
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ key: machineInstallCode.lineKey })
    .from(machineInstallCode)
    .where(and(eq(machineInstallCode.keyFingerprint, fingerprint), lt(machineInstallCode.claimed, machineInstallCode.servers), live()))
    .limit(1);
  if (row === undefined) return yield* new NotFound({ message: "No install code names this key." });
  return { key: row.key };
});

/** One Server's enrollment token for `code`: each trade takes one of the code's Servers. */
export const tradeInstallCode = Effect.fn("InstallCode.trade")(function* (code: string) {
  const digits = normalized(code);
  if (!CODE_PATTERN.test(digits)) return yield* new Unauthorized();
  const { drizzle } = yield* Database;
  const candidates = yield* drizzle.select({
    id: machineInstallCode.id,
    organizationId: machineInstallCode.organizationId,
    codeHash: machineInstallCode.codeHash,
  })
    .from(machineInstallCode)
    .where(and(eq(machineInstallCode.keyFingerprint, digits.slice(TOKEN_DIGITS)), live()));
  const organizations = [...new Set(candidates.map((candidate) => candidate.organizationId))];
  for (const organizationId of organizations) {
    const retryAfterSeconds = yield* rateLimitWait(failureKey(organizationId), [WRONG_CODES_PER_ORGANIZATION]);
    if (retryAfterSeconds > 0) {
      return yield* new RateLimited({
        message: "Too many wrong install codes. Try again in an hour.",
        retryAfterSeconds,
        userFacing: true,
      });
    }
  }
  const hash = sha256Hex(digits);
  const match = candidates.find((candidate) => crypto.timingSafeEqual(Buffer.from(candidate.codeHash), Buffer.from(hash)));
  if (match === undefined) {
    for (const organizationId of organizations) yield* recordRateEvent(failureKey(organizationId));
    return yield* new Unauthorized();
  }
  const [taken] = yield* drizzle.update(machineInstallCode)
    .set({ claimed: sql`${machineInstallCode.claimed} + 1`, updatedAt: sql`now()` })
    .where(and(eq(machineInstallCode.id, match.id), lt(machineInstallCode.claimed, machineInstallCode.servers), live()))
    .returning({
      organizationId: machineInstallCode.organizationId,
      userId: machineInstallCode.createdByUserId,
      ingressClosed: machineInstallCode.ingressClosed,
    });
  if (taken === undefined) return yield* new Unauthorized();
  const issued = yield* insertEnrollmentToken({ ...taken, installCodeId: match.id });
  const [named] = yield* drizzle.select({ slug: organization.slug }).from(organization).where(eq(organization.id, taken.organizationId));
  return { token: issued.token, expiresAt: issued.expiresAt.toISOString(), organization: named?.slug ?? null };
});

/** The Servers that traded `id` for a token, oldest first, by how far each got. */
export const readInstallCodeProgress = Effect.fn("InstallCode.progress")(function* (actor: Actor, input: InstallCodeInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const { drizzle } = yield* Database;
  const [code] = yield* drizzle.select({ claimed: machineInstallCode.claimed })
    .from(machineInstallCode)
    .where(and(eq(machineInstallCode.id, input.id), eq(machineInstallCode.organizationId, organization.id)));
  if (code === undefined) return yield* new NotFound({ message: "Install code not found." });
  const servers = yield* drizzle.select({
    connectedAt: machineEnrollmentToken.createdAt,
    claimedAt: machineEnrollmentToken.claimedAt,
    joinedMachineId: machineEnrollmentToken.joinedMachineId,
    name: machineEnrollmentToken.claimedName,
    machineId: machineEnrollmentToken.claimedMachineId,
    failure: machineEnrollmentToken.setupFailure,
  })
    .from(machineEnrollmentToken)
    .where(eq(machineEnrollmentToken.installCodeId, input.id))
    .orderBy(asc(machineEnrollmentToken.createdAt));
  return {
    claimed: code.claimed,
    servers: servers.map((server) => ({
      connectedAt: server.connectedAt.toISOString(),
      claimedAt: server.claimedAt?.toISOString() ?? null,
      joined: server.joinedMachineId !== null,
      name: server.name,
      machineId: server.machineId,
      failure: server.joinedMachineId === null ? server.failure : null,
    })),
  } satisfies InstallCodeProgress;
});
