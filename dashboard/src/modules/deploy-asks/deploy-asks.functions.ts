import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { principalFor } from "#/modules/config-store/config-store.server";
import { askView, dismissAsks, waitingAsks, waitingUpload } from "#/modules/deploy-asks/deploy-asks.server";
import { requireAccess } from "#/modules/organization/access.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

const InEnvironment = Schema.Struct({ organizationSlug: Schema.String, environmentId: Schema.String.check(Schema.isMaxLength(64)) });

export const listWaitingAsksServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "org:read");
    return yield* waitingAsks(access.organization.id);
  })));

export const environmentAsksServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(InEnvironment))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "org:read", { environment: data.environmentId });
    const asks = yield* waitingAsks(access.organization.id, data.environmentId);
    const upload = yield* waitingUpload(access.organization.id, data.environmentId);
    return { asks, upload };
  })));

export const dismissAsksServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...InEnvironment.fields, ids: Schema.Array(Schema.String.check(Schema.isMaxLength(64))).check(Schema.isMaxLength(64)) })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "changes:stage", { environment: data.environmentId });
    const by = yield* principalFor(access.userId);
    yield* dismissAsks(access.organization.id, data.environmentId, data.ids, by ?? "Someone");
  })));

export const askDestinationServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String.check(Schema.isMaxLength(64)) })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "org:read");
    const view = yield* askView(access.organization.id, data.id);
    if (view === undefined) return null;
    const [project, environment] = view.place?.split("/") ?? [];
    if (project === undefined || environment === undefined) return { kind: "gone" as const };
    return view.status === "approved" && view.deployment_id !== null
      ? { kind: "deployment" as const, project, environment, deploymentId: view.deployment_id }
      : { kind: "canvas" as const, project, environment, waiting: view.status === "presented" };
  })));
