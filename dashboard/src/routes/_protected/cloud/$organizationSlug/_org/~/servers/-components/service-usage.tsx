import { useQuery } from "@tanstack/react-query";
import { ItemDescription } from "#/components/ui/item";
import { cpuText } from "#/modules/metrics/metric-chart-data";
import { bytesText } from "#/lib/size";
import { serverServiceUsageKey, type ServicePoint } from "#/modules/metrics/metrics";
import { serverServiceUsageQueryOptions } from "#/modules/metrics/metrics.queries";
import { freshLast, NOW_RANGE } from "./server-now";

/**
 * A Service's CPU and memory on this Server over the last five minutes. Every row on the Server's page shares one
 * batched read (`serverServiceUsageQueryOptions`) instead of firing one metrics query per Service.
 */
export function ServiceUsage({ organizationSlug, server, namespace, name }: {
  organizationSlug: string;
  server: { id: string; name: string };
  namespace: string;
  name: string;
}) {
  const { data, isError, dataUpdatedAt } = useQuery(serverServiceUsageQueryOptions(organizationSlug, server.id, NOW_RANGE));
  if (data === undefined && !isError) return null;
  const usage = data === undefined || isError || data.type !== "services"
    ? null
    : currentServiceUsage(data.services[serverServiceUsageKey(namespace, name)] ?? [], data, Date.now() - dataUpdatedAt);
  return (
    <ItemDescription className="whitespace-nowrap tabular-nums">
      {usage === null ? "–" : `${cpuText(usage.cpu)} CPU · ${bytesText(usage.memory)}`}
    </ItemDescription>
  );
}

function currentServiceUsage(
  points: readonly ServicePoint[],
  read: { readonly window: { readonly to: number }; readonly stepMs: number },
  age: number,
): { readonly cpu: number; readonly memory: number } | null {
  const cpuPoints = points.flatMap((point) => point.cpu === undefined ? [] : [{ at: point.at, value: point.cpu }]);
  const memoryPoints = points.flatMap((point) => point.memory === undefined ? [] : [{ at: point.at, value: point.memory }]);
  const cpu = freshLast(cpuPoints, read, age);
  const memory = freshLast(memoryPoints, read, age);
  return cpu && memory ? { cpu: cpu.value, memory: memory.value } : null;
}
