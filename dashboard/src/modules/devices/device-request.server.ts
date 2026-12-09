import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import { and, eq, gt, sql } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { deviceCode } from "@ployz/sdk/authority";
import { type DeviceMember, deviceRequest } from "#/modules/devices/tables";
import { approvingDevice, ownPasskeyOfCredential } from "#/modules/passkeys/passkeys.server";
import { Database } from "#/server/database.server";
import { checkedNow } from "#/db/tables";

/** The approval while the ten-minute window the page signs it for holds, else null. */
const freshApproval = sql<string | null>`case when ${deviceRequest.approvedAt} > ${checkedNow()} - interval '10 minutes' then ${deviceRequest.approval} end`;

/** What `ployz login` read from the Servers for a passkey to approve the Device against: null when it has none. */
export type DeviceTerms = { readonly cluster: string; readonly members: readonly DeviceMember[] };

/**
 * Holds `key`'s request in the Organization for a day, under the code Cloud computes from it, with the `terms` a passkey
 * approves it under. The same key again refreshes it, keeping an approval only while its terms are unchanged, and an
 * expired request at its code gives way; null when another key's request holds the code.
 */
export const requestDevice = Effect.fn("Devices.requestDevice")(function* (organizationId: string, userId: string, key: string, terms: DeviceTerms | null) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(deviceRequest)
    .values({
      organizationId, code: deviceCode(key), key, requestedBy: userId, cluster: terms?.cluster ?? null, members: terms?.members ?? null,
      expiresAt: sql`now() + interval '24 hours'`,
    })
    .onConflictDoUpdate({
      target: [deviceRequest.organizationId, deviceRequest.code],
      set: {
        key: sql`excluded.key`,
        cluster: sql`excluded.cluster`,
        members: sql`excluded.members`,
        // An approval still answers a refile of the same request on the same Servers, as `ployz login --wait` sends.
        approval: sql`case when ${deviceRequest.key} = excluded.key and ${deviceRequest.expiresAt} > ${checkedNow()}
          and ${deviceRequest.cluster} is not distinct from excluded.cluster and ${deviceRequest.members} is not distinct from excluded.members
          then ${freshApproval} end`,
        refusal: sql`case when ${deviceRequest.key} = excluded.key then ${deviceRequest.refusal} end`,
        requestedBy: sql`case when ${deviceRequest.key} = excluded.key and ${deviceRequest.expiresAt} > ${checkedNow()}
          then coalesce(${deviceRequest.requestedBy}, excluded.requested_by) else excluded.requested_by end`,
        expiresAt: sql`excluded.expires_at`,
        createdAt: sql`case when ${deviceRequest.key} = excluded.key then ${deviceRequest.createdAt} else excluded.created_at end`,
      },
      setWhere: sql`${deviceRequest.key} = excluded.key or ${deviceRequest.expiresAt} <= ${checkedNow()}`,
    })
    .returning({ code: deviceRequest.code, expiresAt: deviceRequest.expiresAt });
  return row ?? null;
});

/** The Organization's unexpired request at `code`, or null. Reading leaves it for the next read. */
export const readDeviceRequest = Effect.fn("Devices.readDeviceRequest")(function* (organizationId: string, code: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({
    code: deviceRequest.code, key: deviceRequest.key, cluster: deviceRequest.cluster, members: deviceRequest.members,
    approval: freshApproval, refusal: deviceRequest.refusal, expiresAt: deviceRequest.expiresAt,
  })
    .from(deviceRequest)
    .where(and(eq(deviceRequest.organizationId, organizationId), eq(deviceRequest.code, code), gt(deviceRequest.expiresAt, checkedNow())))
    .limit(1);
  return row ?? null;
});

/**
 * Keep a passkey's `approval` of the unexpired request at `code` for the CLI that waits on it, while the request still
 * holds `key` and the Cluster and Servers the approval names, which `ployz login` may have read again since the page did.
 * Cloud only carries it: each Server checks the passkey and the Device it names. False when no such request.
 */
export const approveDeviceRequest = Effect.fn("Devices.approveDeviceRequest")(function* (
  organizationId: string,
  code: string,
  key: string,
  approval: { readonly text: string; readonly terms: DeviceTerms },
) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.update(deviceRequest)
    .set({ approval: approval.text, approvedAt: checkedNow(), refusal: null })
    .where(and(
      eq(deviceRequest.organizationId, organizationId), eq(deviceRequest.code, code), eq(deviceRequest.key, key),
      gt(deviceRequest.expiresAt, checkedNow()), eq(deviceRequest.cluster, approval.terms.cluster),
      sql`${deviceRequest.members} = ${JSON.stringify(approval.terms.members)}::jsonb`,
    ))
    .returning({ code: deviceRequest.code });
  return rows.length > 0;
});

const Answered = Schema.Struct({
  proposal: Schema.Struct({ assertions: Schema.Array(Schema.Struct({ credential_id: Schema.String })).check(Schema.isMinLength(1)) }),
});

export const refuseDeviceRequest = Effect.fn("Devices.refuseDeviceRequest")(function* (
  caller: { readonly organizationId: string; readonly userId: string },
  code: string,
  refused: { readonly key: string; readonly approval: string; readonly servers: readonly string[]; readonly devices: readonly string[] },
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ approval: deviceRequest.approval }).from(deviceRequest).where(and(
    eq(deviceRequest.organizationId, caller.organizationId), eq(deviceRequest.code, code), eq(deviceRequest.key, refused.key),
    eq(deviceRequest.requestedBy, caller.userId), gt(deviceRequest.expiresAt, checkedNow()),
  ));
  if (row?.approval == null || createHash("sha256").update(row.approval).digest("hex") !== refused.approval) return null;
  const answered = Schema.decodeUnknownOption(Schema.fromJsonString(Answered))(row.approval);
  const passkey = Option.isNone(answered) ? null
    : yield* ownPasskeyOfCredential(caller.userId, answered.value.proposal.assertions[0]?.credential_id ?? "");
  const dropped = yield* drizzle.update(deviceRequest)
    .set({ approval: null, approvedAt: null, refusal: { servers: refused.servers, passkey: passkey?.code ?? null } })
    .where(and(
      eq(deviceRequest.organizationId, caller.organizationId), eq(deviceRequest.code, code), eq(deviceRequest.key, refused.key),
      eq(deviceRequest.approval, row.approval),
    ))
    .returning({ code: deviceRequest.code });
  if (dropped.length === 0) return null;
  const from = passkey === null ? null : yield* approvingDevice(caller.userId, refused.devices);
  return { passkey, approveFrom: from?.device ?? null };
});
