import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";

/**
 * The public Sealing Key a new installation names to abandon, or null when Cloud records none. It reads, and changes
 * nothing.
 */
export const readStartFresh = Effect.fn("StartFresh.read")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:remove");
  return { sealingKey: (yield* readOrganizationSealingKey(organization.id))?.publicKey ?? null };
});
