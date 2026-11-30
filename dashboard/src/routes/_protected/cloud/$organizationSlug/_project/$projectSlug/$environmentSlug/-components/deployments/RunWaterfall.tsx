import { useEffect, useState, type ReactNode } from "react";
import type { DeploymentView } from "@ployz/sdk";
import { ChevronDownIcon, ChevronRightIcon, ServerIcon, TriangleAlertIcon, GlobeIcon } from "lucide-react";
import { DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetTitle } from "#/components/ui/sheet";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { cn } from "#/lib/utils";
import type { RunGraph, RunNode } from "#/modules/config-store/deployments/run-graph";
import {
  formatRunSpan, makeRunWaterfall, runGroups, type RunBar, type RunGroup, type RunRow, type RunSubRow, type RunWaterfall as Waterfall,
} from "#/modules/config-store/deployments/run-waterfall";
import { RunNodeDetail, RunPanel, runNodeIcons } from "./RunPanel";

const groupNames = { problems: "Problems", running: "Running", queued: "Queued", done: "Done", other: "Didn't run" } satisfies Record<RunGroup, string>;
/** Groups that fold into one row while every group shows, once they hold more than a few. */
const FOLDS: readonly RunGroup[] = ["queued", "done", "other"];
const FOLD_OVER = 8;

/** Unix seconds, ticking while the Deployment runs so its bars grow. */
function useNow(live: boolean) {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    if (!live) return;
    const timer = setInterval(() => setNow(Date.now() / 1000), 1000);
    return () => clearInterval(timer);
  }, [live]);
  return now;
}

/**
 * A Deployment's Run as a waterfall: every node and its Servers on one time axis, what needs a look first. A warning
 * sits on the row it is about. The picked node's logs open beside it when `wide`, and in a bottom sheet otherwise.
 */
export function RunWaterfall({ deployment, graph, header, selected, wide, onSelect }: {
  deployment: DeploymentView; graph: RunGraph; header: ReactNode; selected: RunNode | undefined; wide: boolean;
  onSelect: (node: RunNode | undefined) => void;
}) {
  const now = useNow(deployment.in_flight);
  const model = makeRunWaterfall(deployment, graph, now);
  const [filter, setFilter] = useState<RunGroup | "all">("all");
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [unfolded, setUnfolded] = useState<ReadonlySet<RunGroup>>(new Set());
  const counts = { problems: 0, running: 0, queued: 0, done: 0, other: 0 } satisfies Record<RunGroup, number>;
  for (const row of model.rows) counts[row.group] += 1;
  const toggle = (id: string) => setOpen((now) => {
    const next = new Set(now);
    if (!next.delete(id)) next.add(id);
    return next;
  });
  const warningsOf = (node: RunNode | undefined) => model.rows.find((row) => row.id === node?.id)?.warnings;

  return (
    <div className="flex min-h-0 flex-1 gap-2">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="p-3">{header}</div>
        <div className="sticky top-0 z-10 flex flex-col gap-2 border-b bg-background pt-2">
          <div className="overflow-x-auto px-3">
            <ToggleGroup variant="outline" size="sm" spacing={0} aria-label="Show" value={[filter]}
              onValueChange={(value) => setFilter(runGroups.find((group) => group === value[0]) ?? "all")}>
              <ToggleGroupItem value="all">All</ToggleGroupItem>
              {runGroups.filter((group) => counts[group] > 0).map((group) => (
                <ToggleGroupItem key={group} value={group}>{groupNames[group]} {counts[group]}</ToggleGroupItem>
              ))}
            </ToggleGroup>
          </div>
          <Axis model={model} />
        </div>
        <ul aria-label="Run">
          {runGroups.filter((group) => counts[group] > 0 && (filter === "all" || filter === group)).map((group) => {
            const rows = model.rows.filter((row) => row.group === group);
            const folded = filter === "all" && FOLDS.includes(group) && rows.length > FOLD_OVER && !unfolded.has(group);
            return (
              <li key={group}>
                <h2 className={cn(COLUMNS, "border-b bg-muted py-1 text-xs font-medium", group === "problems" ? "text-warning" : "text-muted-foreground")}>
                  {groupNames[group]} · {rows.length}
                </h2>
                {folded ? <Folded group={group} rows={rows} model={model} onShow={() => setUnfolded((now) => new Set(now).add(group))} /> : (
                  <ul>
                    {rows.map((row) => (
                      <Row key={row.id} row={row} model={model} open={open.has(row.id)} selected={row.id === selected?.id}
                        onToggle={() => toggle(row.id)} onSelect={() => (row.kind === "node" ? onSelect(row.node) : toggle(row.id))} />
                    ))}
                  </ul>
                )}
              </li>
            );
          })}
        </ul>
      </div>
      {wide ? (
        <div className="flex min-h-0 shrink-0 p-2 pl-0"><RunPanel deployment={deployment} node={selected} warnings={warningsOf(selected)} /></div>
      ) : (
        <Sheet open={selected !== undefined} onOpenChange={(next) => { if (!next) onSelect(undefined); }}>
          <SheetContent side="bottom" initialFocus={false} className="h-[85dvh] gap-0 overflow-hidden rounded-t-xl">
            <SheetTitle className="sr-only">{selected?.name}</SheetTitle>
            {/* Room for the sheet's close button beside the node's time. */}
            <div className="flex min-h-0 flex-1 flex-col pt-8">
              {selected ? <RunNodeDetail key={selected.id} deployment={deployment} node={selected} warnings={warningsOf(selected)} /> : null}
            </div>
          </SheetContent>
        </Sheet>
      )}
    </div>
  );
}

const COLUMNS = "grid grid-cols-[9rem_minmax(0,1fr)] gap-x-2 px-3 @5xl:grid-cols-[16rem_minmax(0,1fr)]";

function ticksOf(span: number) {
  const step = [30, 60, 120, 300, 600, 1200, 1800, 3600].find((candidate) => span / candidate <= 4) ?? 7200;
  return Array.from({ length: Math.floor(span / step) + 1 }, (_, index) => index * step);
}

function Axis({ model }: { model: Waterfall }) {
  return (
    <div aria-hidden className={cn(COLUMNS, "pb-1 text-xs text-muted-foreground")}>
      <span className="tabular-nums">{formatRunSpan(model.elapsed)}</span>
      <div className="relative h-4">
        {ticksOf(model.span).filter((tick) => !model.live || tick / model.span < 0.8).map((tick) => (
          <span key={tick} className="absolute -translate-x-1/2 whitespace-nowrap tabular-nums first:translate-x-0" style={{ left: `${(tick / model.span) * 100}%` }}>
            {tick === 0 ? "0" : formatRunSpan(tick)}
          </span>
        ))}
        {model.live ? <span className="absolute right-0 whitespace-nowrap text-info">now</span> : null}
      </div>
    </div>
  );
}

function Track({ model, children }: { model: Waterfall; children?: ReactNode }) {
  return (
    <div className="relative h-6">
      {ticksOf(model.span).map((tick) => (
        <span key={tick} aria-hidden className="absolute inset-y-0 w-px bg-border" style={{ left: `${(tick / model.span) * 100}%` }} />
      ))}
      {model.live ? <span aria-hidden className="absolute inset-y-0 right-0 w-px bg-info" /> : null}
      {children}
    </div>
  );
}

const barColors = {
  deployed: "bg-success", deploying: "bg-info", failed: "bg-destructive", queued: "border border-dashed border-muted-foreground",
  unknown: "bg-warning", not_applied: "bg-muted-foreground", gap: "border border-warning-border bg-warning-soft",
} satisfies Record<RunBar["light"], string>;
const HATCH = "repeating-linear-gradient(135deg, var(--warning-border) 0 3px, transparent 3px 7px)";

function Bar({ bar, span, thin }: { bar: RunBar; span: number; thin?: boolean }) {
  return (
    <span aria-hidden className={cn("absolute top-1/2 -translate-y-1/2 overflow-hidden rounded-full", thin ? "h-1.5" : "h-2.5", barColors[bar.light])}
      style={{ left: `${(bar.start / span) * 100}%`, width: `max(${((bar.end - bar.start) / span) * 100}%, 4px)`, backgroundImage: bar.light === "gap" ? HATCH : undefined }}>
      {bar.open ? <span className="absolute inset-y-0 right-0 w-1.5 animate-pulse rounded-full bg-background" /> : null}
    </span>
  );
}

function RowIcon({ row }: { row: RunRow }) {
  if (row.kind !== "node") {
    const Icon = { server: ServerIcon, ingress: GlobeIcon, deployment: TriangleAlertIcon }[row.kind];
    return <Icon className="text-warning" />;
  }
  return <DeploymentStatusIcon status={row.node.light} />;
}

function Folded({ group, rows, model, onShow }: { group: RunGroup; rows: RunRow[]; model: Waterfall; onShow: () => void }) {
  return (
    <button type="button" onClick={onShow} aria-label={`Show all ${rows.length} ${groupNames[group].toLowerCase()}`}
      className={cn(COLUMNS, "w-full items-center border-b py-1.5 text-left hover:bg-muted")}>
      <span className="flex items-center gap-1 text-sm [&_svg]:size-4">
        <ChevronRightIcon className="text-muted-foreground" />Show all {rows.length}
      </span>
      <Track model={model}>
        {rows.flatMap((row) => row.bar ? [<Bar key={row.id} bar={{ ...row.bar, open: false }} span={model.span} thin />] : [])}
      </Track>
    </button>
  );
}

function Row({ row, model, open, selected, onToggle, onSelect }: {
  row: RunRow; model: Waterfall; open: boolean; selected: boolean; onToggle: () => void; onSelect: () => void;
}) {
  const failed = row.kind === "node" && row.node.light === "failed";
  // Closed, the row says its first warning; open, it lists them all under its status.
  const warned = !open && row.warnings.length > 0;
  const line = warned ? row.warnings[0] : row.label;
  const more = warned && row.warnings.length > 1 ? ` · ${row.warnings.length - 1} more` : "";
  const expandable = row.subs.length > 0 || row.warnings.length > 0;
  const kind = row.kind === "node" && row.node.type !== "service" ? row.node.type : null;
  const Kind = kind ? runNodeIcons[kind] : null;
  return (
    <li className={cn("border-b", selected && "bg-muted")}>
      <div className={cn(COLUMNS, "items-center pt-1")}>
        <div className="flex min-w-0 items-center gap-1">
          {expandable ? (
            <Button variant="ghost" size="icon-xs" aria-expanded={open} aria-label={open ? `Hide ${row.name}'s details` : `Show ${row.name}'s details`} onClick={onToggle}>
              {open ? <ChevronDownIcon /> : <ChevronRightIcon />}
            </Button>
          ) : <span className="size-6 shrink-0" />}
          <button type="button" onClick={onSelect} className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-sm font-medium [&_svg]:size-3.5 [&_svg]:shrink-0">
            <RowIcon row={row} />
            <span className="truncate">{row.name}</span>
            {Kind ? <Kind aria-label={kind ?? undefined} className="text-muted-foreground" /> : null}
          </button>
        </div>
        <button type="button" onClick={onSelect} tabIndex={-1} aria-hidden className="block">
          <Track model={model}>{row.bar ? <Bar bar={row.bar} span={model.span} /> : null}</Track>
        </button>
      </div>
      <p className={cn("truncate px-3 pb-1.5 pl-10 text-xs",
        failed ? "text-destructive" : warned ? "text-warning" : "text-muted-foreground")}>
        {line}{more}
      </p>
      {open ? (
        <div className="flex flex-col gap-1 pb-2">
          {row.warnings.map((warning) => (
            <p key={warning} className="flex items-start gap-1.5 px-3 pl-10 text-sm text-warning">
              <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" /><span className="min-w-0 break-words">{warning}.</span>
            </p>
          ))}
          {row.subs.length ? (
            <ul aria-label={`${row.name}'s Servers`}>
              {row.subs.map((sub) => <Sub key={sub.key} sub={sub} model={model} />)}
            </ul>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

function Sub({ sub, model }: { sub: RunSubRow; model: Waterfall }) {
  return (
    <li className={cn(COLUMNS, "items-center")}>
      <span className="flex min-w-0 flex-col py-0.5 pl-7">
        <span className="flex min-w-0 items-center gap-1.5 text-sm [&_svg]:size-3.5 [&_svg]:shrink-0">
          <DeploymentStatusIcon status={sub.light} />
          <span className="truncate">{sub.server}</span>
        </span>
        <span className={cn("text-xs", sub.failure ? "text-destructive" : "text-muted-foreground")}>{sub.failure?.join(": ") ?? sub.label}</span>
      </span>
      <Track model={model}>{sub.bar ? <Bar bar={sub.bar} span={model.span} thin /> : null}</Track>
    </li>
  );
}
