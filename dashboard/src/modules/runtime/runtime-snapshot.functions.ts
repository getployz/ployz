import { createServerFn } from "@tanstack/react-start";
import { readRuntimeSnapshot } from "#/modules/runtime/runtime-snapshot.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const readRuntimeSnapshotServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readRuntimeSnapshot(context.actor, data.organizationSlug)));
