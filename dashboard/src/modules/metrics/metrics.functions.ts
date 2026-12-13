import { createServerFn } from "@tanstack/react-start";
import { ReadEnvironmentCrashesInput, ReadOrganizationServerMetersInput, ReadServerMetricsInput, ReadServerServiceUsageInput, ReadServiceMetricsInput } from "#/modules/metrics/metrics";
import { readEnvironmentCrashes, readOrganizationServerMeters, readServerMetrics, readServerServiceUsage, readServiceMetrics } from "#/modules/metrics/metrics.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const readServiceMetricsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ReadServiceMetricsInput))
  .handler(({ context, data }) => runActor(context, readServiceMetrics(context.actor, data)));

export const readServerMetricsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ReadServerMetricsInput))
  .handler(({ context, data }) => runActor(context, readServerMetrics(context.actor, data)));

export const readOrganizationServerMetersServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ReadOrganizationServerMetersInput))
  .handler(({ context, data }) => runActor(context, readOrganizationServerMeters(context.actor, data)));

export const readServerServiceUsageServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ReadServerServiceUsageInput))
  .handler(({ context, data }) => runActor(context, readServerServiceUsage(context.actor, data)));

export const readEnvironmentCrashesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ReadEnvironmentCrashesInput))
  .handler(({ context, data }) => runActor(context, readEnvironmentCrashes(context.actor, data)));
