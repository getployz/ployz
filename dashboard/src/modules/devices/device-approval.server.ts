import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { type Actor, callerCan } from "#/modules/identity/actor";
import { approveDeviceRequest, readDeviceRequest } from "#/modules/devices/device-request.server";
import { requireAccess } from "#/modules/organization/access.server";
import { NotFound } from "#/server/public-error";

/**
 * The Device request at `code` as the sign-in page shows it: the key, and what `ployz login` read from the Servers.
 * Null until the CLI files it.
 */
export const deviceApproval = Effect.fn("Devices.approval")(function* (actor: Actor, input: { readonly organizationSlug: string; readonly code: string }) {
  const access = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  if (access.kind !== "member" || !callerCan({ role: access.role }, "servers:shell")) return { kind: "no_access" as const };
  const pending = yield* readDeviceRequest(access.organization.id, input.code);
  if (pending === null) return null;
  return {
    kind: "request" as const,
    key: pending.key,
    terms: pending.cluster === null ? null : { cluster: pending.cluster, members: pending.members ?? [] },
    approved: pending.approval !== null,
  };
});

/** Keep a passkey's approval of the Device `key` for the CLI waiting on it. Each Server checks it; Cloud only carries it. */
export const approveDevice = Effect.fn("Devices.approve")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly code: string; readonly key: string; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:shell");
  if (!(yield* approveDeviceRequest(organization.id, input.code, input.key, input.approval))) {
    return yield* new NotFound({ message: "This request expired. Run ployz login again." });
  }
});
