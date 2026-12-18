import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MetricMeter } from "./metric-meter";
import { serverMetrics } from "#/modules/metrics/metrics-model";
import { organizationServerMetersQueryOptions } from "#/modules/metrics/metrics.queries";
import type { ServerListItem } from "#/modules/machines/use-servers";
import { NOW_RANGE, serverNow, usageFraction, type ServerNow } from "./server-now";

type Meters = Extract<ServerNow, { type: "meters" }>;

const METERS: readonly { readonly label: string; readonly fraction: (now: Meters) => number | null }[] = [
  { label: "CPU", fraction: (now) => now.cpu },
  { label: "Memory", fraction: (now) => now.memory && usageFraction(now.memory) },
];

/**
 * A Server's CPU and memory now, in a cell the list's container query shows only on a wide row. Reads from the
 * Organization's single batched meters query (prefetched by the Servers loader), and stays empty until there is a reading.
 */
export function ServerMeters({ organizationSlug, server }: { organizationSlug: string; server: ServerListItem }) {
  const [shown, setShown] = useState(false);
  const offline = server.status === "offline";
  const read = useQuery({
    ...organizationServerMetersQueryOptions(organizationSlug, NOW_RANGE),
    enabled: shown && !offline,
  });
  const observe = (cell: HTMLElement) => {
    const observer = new ResizeObserver(([entry]) => setShown((entry?.contentRect.width ?? 0) > 0));
    observer.observe(cell);
    return () => observer.disconnect();
  };
  const machineRead = read.isSuccess && read.data.type === "servers"
    ? read.data.servers[server.machine.id]
    : undefined;
  return (
    <span ref={observe} className="hidden min-h-5 items-center @4xl:flex">
      {offline || machineRead === undefined ? null : (
        <Readings now={serverNow(serverMetrics(machineRead), Date.now() - read.dataUpdatedAt)} />
      )}
    </span>
  );
}

function Readings({ now }: { now: ServerNow }) {
  // Disk shows only on the Server's page, so a row with a fresh disk reading alone stays empty too.
  if (now.type !== "meters" || (now.cpu === null && now.memory === null)) return null;
  return (
    <div className="flex gap-4 text-xs text-muted-foreground">
      {METERS.map(({ label, fraction }) => {
        const value = fraction(now);
        return (
          <div key={label} className="flex items-center gap-2">
            <span>{label}</span>
            {value === null ? <span title="Not measured">–</span> : <MetricMeter label={label} fraction={value} className="text-foreground" />}
          </div>
        );
      })}
    </div>
  );
}
