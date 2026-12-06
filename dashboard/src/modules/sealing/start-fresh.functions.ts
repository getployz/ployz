import { setResponseHeader } from "@tanstack/react-start/server";
import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { readRecoveryBackupState, readStartFresh, startFresh } from "./start-fresh.server";

const StartFreshInput = Schema.Struct({ organizationSlug: Schema.NonEmptyString, confirmation: Schema.String });

export const readRecoveryBackupFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readRecoveryBackupState(context.actor, data.organizationSlug));
  });

export const readStartFreshFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readStartFresh(context.actor, data.organizationSlug)));

export const startFreshFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(StartFreshInput))
  .handler(({ context, data }) => runActor(context, startFresh(context.actor, data)));
