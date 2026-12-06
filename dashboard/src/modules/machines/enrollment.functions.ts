import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { StrictOrganizationSlug } from "#/lib/schema";
import { ResetPendingEnrollmentInput } from "#/modules/machines/enrollment";
import {
  readClusterFounded,
  resetPendingOrganizationEnrollment,
} from "#/modules/machines/enrollment.server";
import {
  authenticated,
  runActor,
  strictValidator,
} from "#/server/tanstack";

export const resetPendingOrganizationEnrollmentServerFn = createServerFn({
  method: "POST",
})
  .middleware(authenticated)
  .validator(strictValidator(ResetPendingEnrollmentInput))
  .handler(({ context, data }) =>
    runActor(context, resetPendingOrganizationEnrollment(context.actor, data)),
  );

export const clusterFoundedServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: StrictOrganizationSlug })))
  .handler(({ context, data }) => runActor(context, readClusterFounded(context.actor, data)));
