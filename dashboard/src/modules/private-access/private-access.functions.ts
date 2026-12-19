import type { PrivateAccessOn } from "@ployz/sdk";
import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import { requireAccess } from "#/modules/organization/access.server";
import { SetPrivateAccessInput } from "#/modules/private-access/private-access";
import { observePrivateAccess, setPrivateAccess } from "#/modules/private-access/private-access.server";
import { Forbidden, Validation } from "#/server/public-error";
import type { Actor } from "#/modules/identity/actor";
import { refusalFor } from "#/modules/organization/permissions";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";


// SAFETY: the schema bounds each field's shape; Servers parse and verify the rest.
const relayed = (on: NonNullable<typeof SetPrivateAccessInput.Type["on"]>) => on as PrivateAccessOn;

/** A member who may operate Servers. Support reads Private Access but never switches it or holds its key. */
const requireOperator = Effect.fn("PrivateAccess.requireOperator")(function* (actor: Actor, organizationSlug: string) {
  const access = yield* requireAccess(actor, organizationSlug, "servers:operate");
  if (access.kind === "support") return yield* new Forbidden({ userFacing: true, message: refusalFor("servers:operate") });
  return access;
});

export const observePrivateAccessServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "servers:read");
    return yield* observePrivateAccess(organization.id);
  })));

export const setPrivateAccessServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(SetPrivateAccessInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireOperator(context.actor, data.organizationSlug);
    if (data.to === "off") return yield* setPrivateAccess(organization.id, null);
    if (data.on === undefined) return yield* new Validation({ userFacing: true, message: "Paste a Tailscale auth key." });
    return yield* setPrivateAccess(organization.id, relayed(data.on));
  })));
