import type { ReactNode } from "react";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { cn } from "#/lib/utils";
import type { ServerStatus } from "#/modules/machines/server-status";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";

const LABELS = {
  online: { word: "Online", dot: "bg-success", tone: null },
  building: { word: "Building", dot: "bg-info", tone: null },
  degraded: { word: "Degraded", dot: "bg-warning", tone: "text-warning" },
  offline: { word: "Offline", dot: "bg-destructive", tone: "text-destructive" },
  unknown: { word: "Unknown", dot: "bg-muted-foreground", tone: null },
} satisfies Record<ServerStatus, { word: string; dot: string; tone: string | null }>;

const SUBSYSTEMS = { storage: "Storage" } as const;
const clock = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const moment = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });

export function degradedLine({ subsystem, since }: NonNullable<RuntimeMachineRecord["degraded"]>, now = new Date()) {
  const at = new Date(since).toDateString() === now.toDateString() ? clock.format(since) : moment.format(since);
  return `${SUBSYSTEMS[subsystem]} not answering since ${at}`;
}

/** Shows which subsystem of a Degraded Server stopped answering, and since when, on hover. */
export function DegradedTooltip({ degraded, children }: { degraded: RuntimeMachineRecord["degraded"]; children: ReactNode }) {
  if (degraded === null) return children;
  return (
    <Tooltip>
      <TooltipTrigger render={<span />}>{children}</TooltipTrigger>
      <TooltipContent>{degradedLine(degraded)}</TooltipContent>
    </Tooltip>
  );
}

/** A Server's status: a dot and one word. A stale observation keeps the word and greys the dot. */
export function ServerStatusLabel({ status, degraded = null, stale = false, children }: {
  status: ServerStatus;
  degraded?: RuntimeMachineRecord["degraded"];
  stale?: boolean;
  children?: ReactNode;
}) {
  const { word, dot, tone } = LABELS[status];
  return (
    <DegradedTooltip degraded={status === "degraded" ? degraded : null}>
      <span className={cn("inline-flex items-center gap-2 text-muted-foreground", !stale && tone)}>
        <span aria-hidden="true" className={cn("size-2 shrink-0 rounded-full", stale ? "bg-muted-foreground" : dot)} />
        {children ?? word}
      </span>
    </DegradedTooltip>
  );
}
