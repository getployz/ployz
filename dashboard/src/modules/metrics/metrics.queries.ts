/** @data-source remote: one Service's or one Server's metrics for the shown range, read from Cloud's ClickHouse, which the Servers' pushes fill. Stale after 30s and polled every minute because a push brings no change to invalidate on. The canvas's OOM kills and exits in the last hour are one read for every card, stale after a minute and polled every 5 */
import { queryOptions } from "@tanstack/react-query";
import { DEFAULT_RANGE } from "#/lib/time-range";
import type { ReadOrganizationServerMetersInput, ReadRuntimeServiceMetricsInput, ReadServerMetricsInput, ReadServerServiceUsageInput, ReadServiceMetricsInput } from "./metrics";
import { readEnvironmentCrashesServerFn, readOrganizationServerMetersServerFn, readRuntimeServiceMetricsServerFn, readServerMetricsServerFn, readServerServiceUsageServerFn, readServiceMetricsServerFn } from "./metrics.functions";

/** One Service's metrics over `from`..`to`, summed across its Servers. */
export function serviceMetricsQueryOptions(input: ReadServiceMetricsInput) {
  return queryOptions({
    queryKey: ["metrics", "service", input.organizationSlug, input.namespace, input.service, input.from, input.to] as const,
    queryFn: () => readServiceMetricsServerFn({ data: input }),
    staleTime: 30_000,
    // Readings arrive in the Servers' pushes, which bring no change to invalidate on.
    refetchInterval: 60_000,
  });
}

export function serverMetricsQueryOptions(input: typeof ReadServerMetricsInput.Encoded) {
  return queryOptions({
    queryKey: ["metrics", "server", input.organizationSlug, input.machineId, input.from, input.to] as const,
    queryFn: () => readServerMetricsServerFn({ data: input }),
    staleTime: 30_000,
    // A Server is not reporting after a minute without a reading, so a page shows it within 90 seconds of the last one.
    refetchInterval: 30_000,
  });
}

/** Batched CPU and memory readings for all reporting Servers in an Organization, for the Servers list. */
export function organizationServerMetersQueryOptions(
  organizationSlug: string,
  range: Pick<typeof ReadOrganizationServerMetersInput.Encoded, "from" | "to"> = { from: "5m", to: "now" },
) {
  return queryOptions({
    queryKey: ["metrics", "organization-server-meters", organizationSlug, range.from, range.to] as const,
    queryFn: () => readOrganizationServerMetersServerFn({ data: { organizationSlug, ...range } }),
    staleTime: 30_000,
    refetchInterval: 30_000,
  });
}

export function environmentCrashesQueryOptions(scope: { organizationSlug: string; namespace: string }) {
  const input = { ...scope, ...DEFAULT_RANGE };
  return queryOptions({
    queryKey: ["metrics", "crashes", scope.organizationSlug, scope.namespace, input.from, input.to] as const,
    queryFn: () => readEnvironmentCrashesServerFn({ data: input }),
    staleTime: 60_000,
    refetchInterval: 300_000,
    refetchOnWindowFocus: false,
  });
}

/** A runtime Service's metrics over `from`..`to`, by the namespace and name it runs under. */
export function runtimeServiceMetricsQueryOptions(input: ReadRuntimeServiceMetricsInput) {
  return queryOptions({
    queryKey: ["metrics", "runtime-service", input.organizationSlug, input.namespace, input.name, input.from, input.to] as const,
    queryFn: () => readRuntimeServiceMetricsServerFn({ data: input }),
    staleTime: 30_000,
  });
}

/** Batched CPU and memory usage for all Services running on one Server, for its Running here list. */
export function serverServiceUsageQueryOptions(
  organizationSlug: string,
  machineId: string,
  range: Pick<typeof ReadServerServiceUsageInput.Encoded, "from" | "to"> = { from: "5m", to: "now" },
) {
  return queryOptions({
    queryKey: ["metrics", "server-service-usage", organizationSlug, machineId, range.from, range.to] as const,
    queryFn: () => readServerServiceUsageServerFn({ data: { organizationSlug, machineId, ...range } }),
    staleTime: 30_000,
    refetchInterval: 30_000,
  });
}
