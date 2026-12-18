import type { ServerStatus } from "#/modules/machines/server-status";

const PARTS = [
  { key: "online", label: "online", dot: "bg-success" },
  { key: "building", label: "building", dot: "bg-info" },
  { key: "degraded", label: "degraded", dot: "bg-warning" },
  { key: "offline", label: "offline", dot: "bg-destructive" },
  { key: "unknown", label: "unknown", dot: "bg-muted-foreground" },
] as const;

type FleetServer = { readonly machine: { readonly id: string }; readonly status: ServerStatus };

/** Servers per status. */
export function fleetHealth(servers: readonly FleetServer[]) {
  const counts = { online: 0, building: 0, degraded: 0, offline: 0, unknown: 0 };
  for (const server of servers) counts[server.status] += 1;
  return counts;
}

export function FleetHealth({ servers }: { servers: readonly FleetServer[] }) {
  const counts = fleetHealth(servers);
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
      <h2 className="text-sm font-semibold">
        Fleet <span className="font-normal text-muted-foreground tabular-nums">{servers.length}</span>
      </h2>
      <ul aria-label="Fleet health" className="flex flex-wrap items-center gap-3 text-xs text-muted-foreground tabular-nums">
        {PARTS.filter((part) => counts[part.key] > 0).map((part) => (
          <li key={part.key} className="flex items-center gap-1.5">
            <span aria-hidden="true" className={`size-1.5 rounded-full ${part.dot}`} />
            {counts[part.key]} {part.label}
          </li>
        ))}
      </ul>
    </div>
  );
}
