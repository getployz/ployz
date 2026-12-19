import { expect, it } from "vitest";
import { DEFAULT_RANGE } from "#/lib/time-range";
import { environmentCrashesQueryOptions, serviceMetricsQueryOptions } from "#/modules/metrics/metrics.queries";
import { environmentUptimeQueryOptions, serviceUptimeQueryOptions } from "#/modules/uptime/uptime.queries";
import { analyticsViewQueryOptions, apiViewQueryOptions, errorsViewQueryOptions } from "#/modules/web-analytics/ui/analytics.queries";

const keys = (organizationSlug: string) => {
  const scope = { organizationSlug, namespace: "shop--production" };
  const range = { from: "-24h", to: "now" };
  return {
    uptime: environmentUptimeQueryOptions(scope).queryKey,
    serviceUptime: serviceUptimeQueryOptions(scope, "web", range).queryKey,
    analytics: analyticsViewQueryOptions(scope, "7d", undefined).queryKey,
    api: apiViewQueryOptions(scope, { window: "24h", service: undefined }).queryKey,
    errors: errorsViewQueryOptions(scope, { window: "24h", service: undefined }).queryKey,
    crashes: environmentCrashesQueryOptions(scope).queryKey,
    metrics: serviceMetricsQueryOptions({ ...scope, service: "web", ...range }).queryKey,
  };
};

it("an Organization slugged like a read's name never shares another read's key", () => {
  const service = serviceMetricsQueryOptions({ organizationSlug: "crashes", namespace: "beta", service: "shop--production", ...DEFAULT_RANGE }).queryKey;
  const crashes = environmentCrashesQueryOptions({ organizationSlug: "beta", namespace: "shop--production" }).queryKey;
  expect(service).not.toEqual(crashes);
});

it("two Organizations with the same Namespace never share a cached read", () => {
  const [acme, beta] = [keys("acme"), keys("beta")];
  for (const [read, key] of Object.entries(acme)) expect(key, read).not.toEqual(beta[read as keyof typeof beta]);
});
