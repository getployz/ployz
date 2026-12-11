import "@tanstack/react-start/server-only";
import { createPublicKey, verify } from "node:crypto";
import { and, eq, gt, isNull } from "drizzle-orm";
import { Clock, Effect } from "effect";
import type { MachineId } from "@ployz/sdk";
import { checkedNow } from "#/db/tables";
import { decryptPairingSecret, managementIdentity } from "#/modules/runtime/connections.server";
import { machineEnrollmentToken, organizationMachine } from "#/modules/machines/tables";
import { afterDatabaseCommit, Database } from "#/server/database.server";
import { Unauthorized, Unavailable } from "#/server/public-error";

const SIGNER_TTL_MS = 30_000;

type Signer = { readonly database: object; readonly organizationId: string; readonly identity: string; readonly until: number };

const signers = new Map<MachineId, Signer>();
const forgets = { count: 0 };

export const forgetMachineSigners = (removed: { readonly organizationId: string; readonly machineId?: MachineId }) =>
  afterDatabaseCommit(Effect.sync(() => {
    forgets.count += 1;
    for (const [machineId, signer] of signers) {
      if (signer.organizationId === removed.organizationId && (removed.machineId === undefined || removed.machineId === machineId)) {
        signers.delete(machineId);
      }
    }
  }));

export function verifyManagementSignature(identity: string, message: Uint8Array, signature: Uint8Array) {
  try {
    const x = Buffer.from(identity, "hex").toString("base64url");
    return verify(null, message, createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x }, format: "jwk" }), signature);
  } catch {
    return false;
  }
}

/**
 * The one Organization whose enrolled Machine holds a management key that `signedBy` accepts. A row enrolled before
 * Cloud kept management keys gets its key from its capability on first use. A Machine with no row, or whose key
 * verifies in more than one Organization, is refused. A Machine still enrolling under a live token it claimed has no
 * row until it is published, so it is told to retry: its Collector keeps what it sent until Cloud can verify it.
 */
export const organizationOfSigningMachine = Effect.fn("ObserveIngest.signingOrganization")(function* (
  machineId: MachineId,
  signedBy: (identity: string) => boolean,
) {
  const { drizzle } = yield* Database;
  const now = yield* Clock.currentTimeMillis;
  const cached = signers.get(machineId);
  if (cached?.database === drizzle && cached.until > now && signedBy(cached.identity)) return cached.organizationId;
  signers.delete(machineId);
  const forgetsBefore = forgets.count;
  const rows = yield* drizzle.select({
    organizationId: organizationMachine.organizationId,
    managementIdentity: organizationMachine.managementIdentity,
    encryptedCapability: organizationMachine.encryptedCapability,
  }).from(organizationMachine).where(eq(organizationMachine.machineId, machineId));
  const verified: Array<{ readonly organizationId: string; readonly identity: string }> = [];
  for (const row of rows) {
    const identity = row.managementIdentity ?? managementIdentity(yield* decryptPairingSecret(row.encryptedCapability));
    if (identity === null) continue;
    if (row.managementIdentity === null) {
      yield* drizzle.update(organizationMachine).set({ managementIdentity: identity }).where(and(
        eq(organizationMachine.organizationId, row.organizationId),
        eq(organizationMachine.machineId, machineId),
        isNull(organizationMachine.managementIdentity),
      ));
    }
    if (signedBy(identity)) verified.push({ organizationId: row.organizationId, identity });
  }
  const [signer, ...others] = verified;
  if (rows.length === 0) {
    const [enrolling] = yield* drizzle.select({ machineId: machineEnrollmentToken.claimedMachineId }).from(machineEnrollmentToken).where(and(
      eq(machineEnrollmentToken.claimedMachineId, machineId),
      isNull(machineEnrollmentToken.joinedMachineId),
      gt(machineEnrollmentToken.expiresAt, checkedNow()),
    )).limit(1);
    if (enrolling !== undefined) {
      return yield* new Unavailable({ message: "This Machine is still enrolling; Cloud takes its pushes once it is published.", userFacing: true });
    }
  }
  if (signer === undefined) return yield* new Unauthorized();
  if (others.length > 0) {
    // A Machine that left one Organization's Cluster without Cloud seeing it keeps its key, and its row, there.
    yield* Effect.logWarning("A Machine verified for more than one Organization; refused.", { machineId, organizations: verified.length });
    return yield* new Unauthorized();
  }
  if (forgets.count === forgetsBefore) signers.set(machineId, { ...signer, database: drizzle, until: now + SIGNER_TTL_MS });
  return signer.organizationId;
});
