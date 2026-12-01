import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { listCredentials, revokeCredential } from "#/modules/identity/organization-token.server";
import { retireServerAccess } from "#/modules/machines/server-access.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

const Slug = Schema.NonEmptyString;

export const listTokensServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(OrganizationSlugInput)])
  .handler(({ context }) => runActor(context, listCredentials(context.caller).pipe(
    Effect.map(({ tokens }) => tokens),
  )));

export const revokeTokenServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({ organizationSlug: Slug, id: Schema.NonEmptyString }))])
  .handler(({ context, data }) => runActor(context, revokeCredential(context.caller, data.id).pipe(
    Effect.tap(() => retireServerAccess(data.id)),
  )));
