import { Effect, Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { DEVICE_KEY } from "#/modules/devices/device-code";
import { readDeviceRequest, refuseDeviceRequest, requestDevice } from "#/modules/devices/device-request.server";
import { bindUserDevice } from "#/modules/key-removal/key-removal.server";
import { decodeBody, missingRefusal, personOnly, shellPersonOnly, type CliRoutes } from "#/modules/commands/cli-call.server";
import { cliRefusalResponse } from "#/server/public-error";

const Member = Schema.Struct({ id: rustMachineIdSchema, public_key: Schema.mutable(Schema.Array(Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 255 }))).check(Schema.isMinLength(32), Schema.isMaxLength(32))) });
/** The Cluster key and the Servers that don't trust the Device yet, as `ployz login` read them, which a passkey approves it on. */
const NewDeviceRequest = Schema.Struct({
  key: Schema.String.check(Schema.isPattern(DEVICE_KEY)),
  cluster: Schema.optional(Schema.String.check(Schema.isMaxLength(64))),
  members: Schema.optional(Schema.Array(Member).check(Schema.isMaxLength(1000))),
});

const DeviceRefusal = Schema.Struct({
  key: Schema.String.check(Schema.isPattern(DEVICE_KEY)),
  approval: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/)),
  servers: Schema.Array(Schema.String.check(Schema.isMaxLength(128))).check(Schema.isMinLength(1), Schema.isMaxLength(1000)),
  devices: Schema.Array(Schema.String.check(Schema.isPattern(/^[a-z2-7]{10}$/))).check(Schema.isMaxLength(1000)),
});

/** A filed request as the CLI reads it, with the passkey-answered Key step once the sign-in page gave one. */
type DeviceRequestRead = { code: string; key: string; expires_at: string; key_step?: string };

/** A Device asking to join: the code it shows, and the key it holds. */
export const deviceRequestCliRoutes = {
  "POST device-requests": ({ caller, request }) =>
    Effect.gen(function* () {
      const refused = personOnly(caller, "Only a signed-in person can request a Device. No changes made.");
      if (refused !== null) return refused;
      const { key, cluster, members } = yield* decodeBody(NewDeviceRequest, request, "A Device request takes the Device's key as 64 lowercase hex digits.");
      const requested = yield* requestDevice(caller.organization.id, caller.userId, key, cluster === undefined ? null : { cluster, members: members ?? [] });
      if (requested === null) {
        return cliRefusalResponse({ code: "device_request_conflict", message: "Another Device's request holds this code. No changes made.", details: null });
      }
      yield* bindUserDevice(caller.userId, requested.code);
      return { code: requested.code, expires_at: requested.expiresAt.toISOString() };
    }),
  "GET device-requests/:id": ({ caller, id }) =>
    Effect.gen(function* () {
      const refused = shellPersonOnly(caller, "Only a signed-in person can read a Device request.");
      if (refused !== null) return refused;
      const pending = yield* readDeviceRequest(caller.organization.id, decodeURIComponent(id ?? "").trim().toLowerCase());
      if (pending === null) return missingRefusal("No such Device request.");
      const read: DeviceRequestRead = {
        code: pending.code, key: pending.key, expires_at: pending.expiresAt.toISOString(),
      };
      if (pending.approval !== null) read.key_step = pending.approval;
      return read;
    }),
  "POST device-requests/:id/refusal": ({ caller, request, id }) =>
    Effect.gen(function* () {
      const refused = shellPersonOnly(caller, "Only a signed-in person can report a refused Device approval.");
      if (refused !== null) return refused;
      const body = yield* decodeBody(DeviceRefusal, request, "A refusal takes the Device's key, the approval's SHA-256, the Servers that refused, and the Devices they trust.");
      const code = decodeURIComponent(id ?? "").trim().toLowerCase();
      const kept = yield* refuseDeviceRequest({ organizationId: caller.organization.id, userId: caller.userId }, code, body);
      if (kept === null) return missingRefusal("No approval is waiting on a Device request of yours with that code.");
      return {
        passkey: kept.passkey === null ? null : { check_code: kept.passkey.checkCode, install_line: kept.passkey.installLine },
        approve_from: kept.approveFrom,
      };
    }),
} satisfies CliRoutes;
