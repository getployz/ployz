import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { readSealedValues } from "#/modules/sealing/sealed-values.server";
import { readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";

/**
 * What starting over loses: the Sealed values a locked Organization would set again, and the public Sealing Key a new
 * installation names to abandon, or null when Cloud records none. It reads, and changes nothing.
 */
export const readStartFresh = Effect.fn("StartFresh.read")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:remove");
  return {
    values: yield* readSealedValues(organization.id),
    sealingKey: (yield* readOrganizationSealingKey(organization.id))?.publicKey ?? null,
  };
});
