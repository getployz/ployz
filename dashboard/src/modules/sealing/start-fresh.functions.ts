import { createServerFn } from "@tanstack/react-start";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { readStartFresh } from "./start-fresh.server";

export const readStartFreshFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readStartFresh(context.actor, data.organizationSlug)));
