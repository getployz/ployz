import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import { requireAccess } from "#/modules/organization/access.server";
import { readPrivateAddresses } from "#/modules/private-addresses/private-addresses.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const readPrivateAddressesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "servers:read");
    return yield* readPrivateAddresses(organization.id);
  })));
