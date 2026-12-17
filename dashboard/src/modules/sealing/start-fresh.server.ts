import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { readSealedValues } from "#/modules/sealing/sealed-values.server";

/** The Sealed values a locked Organization would set again once its Servers hold a key. It reads, and changes nothing. */
export const readStartFresh = Effect.fn("StartFresh.read")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:remove");
  return { values: yield* readSealedValues(organization.id) };
});
