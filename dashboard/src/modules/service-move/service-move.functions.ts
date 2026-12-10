import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { findService } from "#/modules/config-store/store-lookup.server";
import { moveService } from "#/modules/operations/operations.server";
import { requireAccess } from "#/modules/organization/access.server";
import { EnvironmentMoveSubject, MoveServiceInput } from "#/modules/service-move/service-move";
import { latestEnvironmentServiceMoves, latestServiceMove, moveChoices } from "#/modules/service-move/service-move.server";
import { Conflict, NotFound } from "#/server/public-error";
import { authenticated, callerMiddleware, runActor, strictValidator } from "#/server/tanstack";

const ServiceSubject = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  environmentId: Schema.NonEmptyString,
  service: Schema.NonEmptyString,
});

export const latestServiceMoveServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ServiceSubject))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "project:read");
    return yield* latestServiceMove(organization.id, { environment: data.environmentId, service: data.service });
  })));

export const latestEnvironmentServiceMovesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(EnvironmentMoveSubject))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "project:read");
    return yield* latestEnvironmentServiceMoves(organization.id, data.environmentId);
  })));

export const moveChoicesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ServiceSubject))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "project:read");
    const found = yield* findService(organization.id, data.environmentId, data.service);
    if (found === null) return yield* new NotFound({ message: "The service was not found." });
    return yield* moveChoices(organization.id, `${found.namespace}/${found.runtime}`);
  })));

export const moveServiceServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(MoveServiceInput)])
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { caller } = context;
    const found = yield* findService(caller.organization.id, data.environmentId, data.service);
    if (found === null) return yield* new NotFound({ message: "The service was not found." });
    const admission = yield* moveService(
      caller,
      { environmentId: data.environmentId, service: data.service, qualified: `${found.namespace}/${found.runtime}`, runtime: found.runtime, from: data.from, to: data.to },
      { key: data.requestId, approved: null },
    );
    if (!admission.ok) return yield* new Conflict({ message: admission.refusal.message, userFacing: true });
    return { id: admission.id };
  })));
