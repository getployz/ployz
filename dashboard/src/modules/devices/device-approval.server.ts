import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { decide } from "#/modules/policy/decide";
import { approveDeviceRequest, readDeviceRequest } from "#/modules/devices/device-request.server";
import { requireAccess } from "#/modules/organization/access.server";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { Conflict, Validation } from "#/server/public-error";

/**
 * The Device request at `code` as the sign-in page shows it: the key, and what `ployz login` read from the Servers.
 * Null until the CLI files it.
 */
export const deviceApproval = Effect.fn("Devices.approval")(function* (actor: Actor, input: { readonly organizationSlug: string; readonly code: string }) {
  const access = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  if (access.kind !== "member" || decide({ role: access.role, support: null }, "servers:shell").effect !== "allow") return { kind: "no_access" as const };
  const pending = yield* readDeviceRequest(access.organization.id, input.code);
  if (pending === null) return null;
  return {
    kind: "request" as const,
    key: pending.key,
    terms: pending.cluster === null ? null : { cluster: pending.cluster, members: pending.members ?? [] },
    approved: pending.approval !== null,
    approvedAt: pending.approvedAt?.toISOString() ?? null,
    refusal: pending.refusal === null ? null : { servers: pending.refusal.servers, passkey: pending.refusal.passkey },
  };
});

/** What the step a passkey answered names: the Cluster and the Servers it trusts the Device on. */
const SignedTerms = Schema.Struct({
  body: Schema.fromJsonString(Schema.Struct({
    cluster: Schema.String,
    change: Schema.Struct({ members: Schema.Array(Schema.Struct({ id: rustMachineIdSchema, public_key: Schema.mutable(Schema.Array(Schema.Number)) })) }),
  })),
});

/**
 * Keep a passkey's approval of the Device `key` for the CLI waiting on it, while the request still names the Servers the
 * approval does. Each Server checks it; Cloud only carries it.
 */
export const approveDevice = Effect.fn("Devices.approve")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly code: string; readonly key: string; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:shell");
  const signed = yield* Schema.decodeUnknownEffect(Schema.fromJsonString(SignedTerms))(input.approval).pipe(
    Effect.mapError(() => new Validation({ message: "That approval didn't read. Try again.", userFacing: true })),
  );
  const terms = { cluster: signed.body.cluster, members: signed.body.change.members };
  if (!(yield* approveDeviceRequest(organization.id, input.code, input.key, { text: input.approval, terms }))) {
    return yield* new Conflict({ message: "Your servers changed since this page opened. Reload and approve again.", userFacing: true });
  }
});
