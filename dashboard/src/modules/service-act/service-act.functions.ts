import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import { findService } from "#/modules/config-store/store-lookup.server";
import { bodyDigest } from "#/modules/operations/keyed.server";
import { actService } from "#/modules/operations/operations.server";
import { requireAccess } from "#/modules/organization/access.server";
import { ActServiceInput, EnvironmentActSubject } from "#/modules/service-act/service-act";
import { latestEnvironmentServiceActs } from "#/modules/service-act/service-act.server";
import { Conflict, NotFound } from "#/server/public-error";
import { authenticated, callerMiddleware, runActor, strictValidator } from "#/server/tanstack";

export const latestEnvironmentServiceActsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(EnvironmentActSubject))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "project:read");
    return yield* latestEnvironmentServiceActs(organization.id, data.environmentId);
  })));

export const actServiceServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(ActServiceInput)])
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { caller } = context;
    const found = yield* findService(caller.organization.id, data.environmentId, data.service);
    if (found === null) return yield* new NotFound({ message: "The service was not found." });
    const tool = `service_${data.verb}` as const;
    const body = { environmentId: data.environmentId, service: data.service, only: null };
    const admission = yield* actService(
      caller,
      { ...body, ...found, verb: data.verb, digest: bodyDigest(tool, body) },
      { key: data.requestId, approved: null },
    );
    if (!admission.ok) return yield* new Conflict({ message: admission.refusal.message, userFacing: true });
    return { id: admission.id };
  })));
