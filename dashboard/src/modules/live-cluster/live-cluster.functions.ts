import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { pushedServices, turnOffDeployOnPush } from "#/modules/live-cluster/deploy-on-push.server";
import { browserTerms, dropRanStaging, environmentStaging, firstBuilds, handOffDeploy, pinTags, trustBrowserKey } from "#/modules/live-cluster/live-cluster.server";
import { controlService } from "#/modules/live-cluster/service-control.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

const Namespace = Schema.String.check(Schema.isMaxLength(200));
const JsonText = Schema.String.check(Schema.isMaxLength(300_000));

export const browserTermsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, browserTerms(context.actor, data)));

export const trustBrowserKeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, step: JsonText })))
  .handler(({ context, data }) => runActor(context, trustBrowserKey(context.actor, data)));

export const environmentStagingServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, namespace: Namespace })))
  .handler(({ context, data }) => runActor(context, environmentStaging(context.actor, data)));

export const firstBuildsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, namespace: Namespace })))
  .handler(({ context, data }) => runActor(context, firstBuilds(context.actor, data)));

export const dropRanStagingServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, namespace: Namespace })))
  .handler(({ context, data }) => runActor(context, dropRanStaging(context.actor, data)));

export const pinTagsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, tags: Schema.Array(Schema.String.check(Schema.isMaxLength(500))).check(Schema.isMaxLength(100)) })))
  .handler(({ context, data }) => runActor(context, pinTags(context.actor, data)));

export const handOffDeployServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...OrganizationSlugInput.fields,
    key: Schema.String.check(Schema.isMinLength(16), Schema.isMaxLength(64)),
    namespace: Namespace,
    /** `{ specs, versions, rules }` as JSON: each Server reads it in full and checks every signature. */
    plan: JsonText,
    removals: Schema.Array(Schema.String.check(Schema.isMaxLength(63))),
    /** Each new Volume's first copy: its name on the Server, and the Server its signed birth names. */
    firstCopies: Schema.Record(Schema.String.check(Schema.isMaxLength(255)), Schema.String.check(Schema.isMaxLength(64))),
    shipped: JsonText,
    /** The branch each Service added from GitHub first builds from. */
    builds: Schema.Array(Schema.Struct({
      repositoryId: Schema.Int, branch: Schema.String.check(Schema.isMaxLength(255)), services: Schema.Array(Schema.String.check(Schema.isMaxLength(63))),
    })),
  })))
  .handler(({ context, data }) => runActor(context, handOffDeploy(context.actor, data)));

export const controlServiceServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...OrganizationSlugInput.fields,
    namespace: Namespace,
    service: Schema.NonEmptyString.check(Schema.isMaxLength(63)),
    action: Schema.Literals(["restart", "stop", "start"]),
  })))
  .handler(({ context, data }) => runActor(context, controlService(context.actor, data)));

export const pushedServicesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, namespace: Namespace })))
  .handler(({ context, data }) => runActor(context, pushedServices(context.actor, data)));

export const turnOffDeployOnPushServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, install: JsonText })))
  .handler(({ context, data }) => runActor(context, turnOffDeployOnPush(context.actor, data)));
