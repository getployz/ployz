import { useEffect, useState, type ReactNode } from "react";
import { useParams } from "@tanstack/react-router";
import type { DeploymentView, NodeOutcome } from "@ployz/sdk";
import { ArrowLeftIcon, ChevronRightIcon, GlobeIcon, Maximize2Icon, Minimize2Icon, ServerIcon, TriangleAlertIcon, XIcon } from "lucide-react";
import { DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { useMemberGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { useKeptApproval, volumeProblem } from "#/modules/volumes/approval";
import { useRetireOldCopy } from "#/modules/volumes/volumes.queries";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { cn } from "#/lib/utils";
import { rowLabel, rowLight, type RunGraph, type RunNode } from "#/modules/config-store/deployments/run-graph";
import {
  formatTook, makeRunTimeline, runTicks, spanNames, stepNames, waits, type RunTimeline as Timeline, type Step,
} from "#/modules/config-store/deployments/run-steps";
import { makeRunWaterfall, runGroups, type OldCopy, type RunGroup, type RunRow } from "#/modules/config-store/deployments/run-waterfall";
import { RunNodeBody, ServiceLogs, runNodeIcons, runNodeKinds, runNodeStatus } from "./RunPanel";

const groupNames = { problems: "Problems", running: "Running", queued: "Queued", done: "Done", other: "Didn't run" } satisfies Record<RunGroup, string>;
const ROW = "grid grid-cols-[minmax(0,8rem)_minmax(0,1fr)_3.5rem] items-center gap-x-3 px-3 @5xl:grid-cols-[minmax(0,12rem)_minmax(0,1fr)_5rem]";
const FOLD = 8;
const at = (seconds: number, span: number) => `${(Math.max(0, Math.min(seconds, span)) / span) * 100}%`;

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
 * A Deployment's Run: its steps on one time axis, then everything it ran, what needs a look first. A row opens in
 * Architecture's panel: beside the run on a wide screen, over it on a phone.
 */
export function RunTimeline({ deployment, graph, header, selected, onSelect }: {
  deployment: DeploymentView; graph: RunGraph; header: ReactNode; selected: string | undefined; onSelect: (id: string | undefined) => void;
}) {
  const now = useNow(deployment.in_flight || deployment.cleanup === "pending");
  const timeline = makeRunTimeline(deployment, graph, now);
  const rows = makeRunWaterfall(deployment, graph, now).rows;
  const [full, setFull] = useState(false);
  const open = rows.find((row) => row.id === selected);
  const close = () => { onSelect(undefined); setFull(false); };
  return (
    <div className="environment-canvas-scene">
      <div className="min-h-0 overflow-y-auto pb-6" style={{ gridArea: "1 / 1 / 3 / 2" }}>
        <div className="p-3">{header}</div>
        {timeline.steps.length ? <Steps timeline={timeline} /> : null}
        <Rows rows={rows} timeline={timeline} selected={selected} onSelect={(id) => { onSelect(id); setFull(false); }} />
      </div>
      {open ? (
        <>
          <button type="button" className="canvas-inspector-shade" tabIndex={-1} aria-label="Close" onClick={close} />
          <section aria-label={open.name} data-takeover={full} className="canvas-inspector-pane canvas-inspector-enter"
            onKeyDown={(event) => { if (event.key === "Escape" && !event.defaultPrevented) close(); }}>
            <Panel deployment={deployment} row={open} timeline={timeline} full={full} onFull={() => setFull(!full)} onClose={close} />
          </section>
        </>
      ) : null}
    </div>
  );
}

function Head({ children, timeline }: { children: ReactNode; timeline?: Timeline }) {
  return (
    <h2 className={cn(ROW, "border-y bg-muted py-1 text-xs font-medium text-muted-foreground")}>
      <span className="truncate">{children}</span>
      <span aria-hidden className="relative h-4">
        {timeline ? runTicks(timeline.span).map((tick) => (
          <span key={tick} className="absolute -translate-x-1/2 font-normal tabular-nums" style={{ left: at(tick, timeline.span) }}>{formatTook(tick)}</span>
        )) : null}
      </span>
      <span />
    </h2>
  );
}

function Track({ timeline, children }: { timeline: Timeline; children?: ReactNode }) {
  return (
    <div aria-hidden className="relative h-8">
      {runTicks(timeline.span).map((tick) => (
        <span key={tick} className="absolute inset-y-0 w-px bg-border/60" style={{ left: at(tick, timeline.span) }} />
      ))}
      {timeline.live ? <span className="absolute inset-y-0 right-0 w-px bg-info" /> : null}
      {children}
    </div>
  );
}

function Bar({ start, end, open, timeline, strong, failed }: { start: number; end: number; open?: boolean; timeline: Timeline; strong?: boolean; failed?: boolean }) {
  return (
    <span className={cn("absolute top-1/2 h-1.5 -translate-y-1/2 rounded-full",
      failed ? "bg-destructive" : open ? "animate-pulse bg-info" : strong ? "bg-foreground/70" : "bg-muted-foreground/40")}
      style={{ left: at(start, timeline.span), width: `max(${at(end - start, timeline.span)}, 4px)` }} />
  );
}

/** Time spent waiting: a dashed line where work is a bar. */
function Wait({ start, end, timeline }: { start: number; end: number; timeline: Timeline }) {
  return (
    <span className="absolute top-1/2 h-px -translate-y-1/2 border-t border-dashed border-muted-foreground/60"
      style={{ left: at(start, timeline.span), width: at(end - start, timeline.span) }} />
  );
}

function Took({ seconds, open, muted }: { seconds: number; open?: boolean; muted?: boolean }) {
  return <span className={cn("text-right text-sm tabular-nums", (muted || open) && "text-muted-foreground")}>{formatTook(seconds)}</span>;
}

function Steps({ timeline }: { timeline: Timeline }) {
  const [open, setOpen] = useState<Step["name"] | null>(null);
  return (
    <section aria-label="Steps">
      <Head timeline={timeline}>Steps</Head>
      <ul>
        {timeline.steps.map((step) => (
          <StepRow key={step.name} step={step} timeline={timeline} open={open === step.name} onToggle={() => setOpen(open === step.name ? null : step.name)} />
        ))}
      </ul>
    </section>
  );
}

function StepRow({ step, timeline, open, onToggle }: { step: Step; timeline: Timeline; open: boolean; onToggle: () => void }) {
  const [all, setAll] = useState(false);
  const expandable = step.items.length > 1;
  const [label, waiting] = stepNames[step.name];
  const items = all ? step.items : step.items.slice(0, 5);
  return (
    <li className="border-b">
      <button type="button" onClick={onToggle} disabled={!expandable} aria-expanded={expandable ? open : undefined}
        className={cn(ROW, "w-full text-left enabled:hover:bg-muted/50")}>
        <span className="flex min-w-0 items-center gap-1.5 text-sm [&_svg]:size-3.5 [&_svg]:shrink-0">
          <ChevronRightIcon className={cn("text-muted-foreground transition-transform", open && "rotate-90", !expandable && "invisible")} />
          <span className={cn("min-w-0 break-words", waiting && "text-muted-foreground")}>{label}</span>
        </span>
        <Track timeline={timeline}>{waiting ? <Wait start={step.start} end={step.end} timeline={timeline} /> : <Bar start={step.start} end={step.end} open={step.open} timeline={timeline} strong />}</Track>
        {step.stopped ? <span className="text-right text-sm text-destructive">Stopped here</span> : <Took seconds={step.end - step.start} open={step.open} muted={waiting} />}
      </button>
      {open ? (
        <ul aria-label={label} className="pb-1">
          {items.map((item) => (
            <li key={item.name} className={ROW}>
              <span className="truncate pl-5 text-xs text-muted-foreground">{item.name}</span>
              <Track timeline={timeline}>{waiting ? <Wait {...item} timeline={timeline} /> : <Bar {...item} timeline={timeline} />}</Track>
              {item.stopped ? <span className="text-right text-xs text-destructive">Stopped here</span> : <Took seconds={item.end - item.start} open={item.open} muted />}
            </li>
          ))}
          {step.items.length > items.length ? (
            <li className="px-3 pb-1 pl-8">
              <button type="button" onClick={() => setAll(true)} className="text-xs text-muted-foreground hover:text-foreground">{step.items.length - items.length} more</button>
            </li>
          ) : null}
        </ul>
      ) : null}
    </li>
  );
}

const work = (timeline: Timeline, row: RunRow) => timeline.work.get(row.id)?.seconds ?? 0;

function Rows({ rows, timeline, selected, onSelect }: { rows: RunRow[]; timeline: Timeline; selected: string | undefined; onSelect: (id: string) => void }) {
  const [unfolded, setUnfolded] = useState<ReadonlySet<RunGroup>>(new Set());
  return runGroups.map((group) => {
    const inGroup = rows.filter((row) => row.group === group).sort((a, b) => group === "done" ? work(timeline, b) - work(timeline, a) : 0);
    if (!inGroup.length) return null;
    const shown = unfolded.has(group) || inGroup.length <= FOLD + 2 ? inGroup : inGroup.slice(0, FOLD);
    return (
      <section key={group} aria-label={groupNames[group]} className="pt-4">
        <Head>{groupNames[group]} {inGroup.length}</Head>
        <ul>{shown.map((row) => <Row key={row.id} row={row} timeline={timeline} selected={row.id === selected} onSelect={() => onSelect(row.id)} />)}</ul>
        {shown.length < inGroup.length ? (
          <button type="button" onClick={() => setUnfolded((now) => new Set(now).add(group))} className="px-3 py-2 text-sm text-muted-foreground hover:text-foreground">
            {inGroup.length - shown.length} more
          </button>
        ) : null}
      </section>
    );
  });
}

const warningIcons = { server: ServerIcon, ingress: GlobeIcon, deployment: TriangleAlertIcon };

function RowIcon({ row }: { row: RunRow }) {
  if (row.kind === "node") return <DeploymentStatusIcon status={row.node.light} />;
  const Icon = warningIcons[row.kind];
  return <Icon className="text-warning" />;
}

function Row({ row, timeline, selected, onSelect }: { row: RunRow; timeline: Timeline; selected: boolean; onSelect: () => void }) {
  const spans = timeline.work.get(row.id)?.spans ?? [];
  const failed = row.kind === "node" && row.node.light === "failed";
  const old = row.oldCopies[0]?.text;
  const line = failed ? row.label : old ?? row.warnings[0];
  const Kind = row.kind === "node" && row.node.type !== "service" ? runNodeIcons[row.node.type] : null;
  return (
    <li className="border-b">
      <button type="button" onClick={onSelect} className={cn(ROW, "w-full py-0 text-left hover:bg-muted/50", selected && "bg-muted")}>
        <span className="flex min-w-0 items-center gap-1.5 text-sm [&_svg]:size-3.5 [&_svg]:shrink-0">
          <RowIcon row={row} />
          <span className="truncate">{row.name}</span>
          {Kind ? <Kind className="text-muted-foreground" /> : null}
        </span>
        <Track timeline={timeline}>{spans.map((span) => <Bar key={span.start} {...span} timeline={timeline} failed={failed} />)}</Track>
        {row.kind === "node" && spans.length ? <Took seconds={work(timeline, row)} open={spans.some((span) => span.open)} muted /> : <span />}
      </button>
      {line ? <p className={cn("truncate px-3 pb-1.5 pl-8 text-xs", failed || old !== undefined ? "text-destructive" : "text-warning")}>{line}</p> : null}
    </li>
  );
}

/** A row's panel, built like Architecture's: its header, then Steps and Logs for a Service. */
function Panel({ deployment, row, timeline, full, onFull, onClose }: {
  deployment: DeploymentView; row: RunRow; timeline: Timeline; full: boolean; onFull: () => void; onClose: () => void;
}) {
  const node: RunNode | undefined = row.kind === "node" ? row.node : undefined;
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="canvas-inspector-header flex shrink-0 items-center gap-3 border-b px-4">
        <Button variant="ghost" size="icon" className={cn("canvas-inspector-back", full && "inline-flex")} aria-label="Back to the run" onClick={onClose}><ArrowLeftIcon /></Button>
        <div className="flex min-w-0 flex-col">
          <span className="flex min-w-0 items-center gap-2 [&_svg]:size-4 [&_svg]:shrink-0">
            <RowIcon row={row} />
            <h2 className="truncate font-medium">{row.name}</h2>
          </span>
          {node ? <span className="truncate text-xs text-muted-foreground">{runNodeStatus(node)} · {runNodeKinds[node.type]}</span> : null}
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-3">
          <Button variant="ghost" size="icon" data-canvas-inspector-resize onClick={onFull} aria-label={full ? "Restore panel" : "Fill the page"}>
            {full ? <Minimize2Icon /> : <Maximize2Icon />}
          </Button>
          {full ? null : <Button variant="ghost" size="icon" className="canvas-inspector-close" aria-label="Close" onClick={onClose}><XIcon /></Button>}
        </div>
      </div>
      {row.oldCopies.length ? (
        <div className="flex shrink-0 flex-col gap-2 border-b px-4 py-3">
          {row.oldCopies.map((old) => <OldCopyRetire key={`${old.copy.machine_id}:${old.copy.number}`} old={old} />)}
        </div>
      ) : null}
      {row.warnings.length ? (
        <div className="flex shrink-0 flex-col gap-1 border-b px-4 py-3">
          {row.warnings.map((warning) => (
            <p key={warning} role="status" className="flex items-start gap-1.5 text-sm text-warning">
              <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" /><span className="min-w-0 break-words">{warning}.</span>
            </p>
          ))}
        </div>
      ) : null}
      {node?.type === "service" && node.node.type === "service" ? (
        <div className="flex min-h-0 flex-1 flex-col px-4 pb-4">
          <Tabs defaultValue="steps" className="flex min-h-0 flex-1 flex-col">
            <TabsList variant="line" className="-mx-4 max-w-none shrink-0 overflow-x-auto sm:mx-0 sm:max-w-full">
              <TabsTrigger value="steps">Steps</TabsTrigger>
              <TabsTrigger value="logs">Logs</TabsTrigger>
            </TabsList>
            <TabsContent value="steps" className="-mx-4 mt-3 min-h-0 flex-1 overflow-y-auto">
              <ServerSteps id={node.id} outcome={node.node} timeline={timeline} />
            </TabsContent>
            <TabsContent value="logs" className="mt-4 flex min-h-0 flex-1 flex-col">
              <ServiceLogs deployment={deployment} node={node} />
            </TabsContent>
          </Tabs>
        </div>
      ) : node ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-y-auto"><RunNodeBody deployment={deployment} node={node} /></div>
      ) : null}
    </div>
  );
}

function OldCopyRetire({ old }: { old: OldCopy }) {
  const { organizationSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const gate = useMemberGate(organizationSlug, "servers:operate", refusalFor("servers:operate"));
  const retire = useRetireOldCopy(organizationSlug);
  const approval = useKeptApproval<string>();
  const [state, setState] = useState<{ retired: boolean; busy: boolean; problem: Problem | null }>({ retired: false, busy: false, problem: null });
  const { machine_id: machine, birth, number, branch, old_writer } = old.copy;
  async function run() {
    setState({ retired: false, busy: true, problem: null });
    try {
      await approval.run(`${machine}/${number}`, { approve: () => retire.approve({ machine, birth, number, branch, never_started: old_writer != null }), send: retire.send });
      setState({ retired: true, busy: false, problem: null });
    } catch (error) {
      setState({ retired: false, busy: false, problem: volumeProblem(error, "Couldn't retire it. Try again.") });
    }
  }
  return (
    <Alert variant={state.retired ? "default" : "destructive"}>
      <AlertTitle>{state.retired ? `Retired on ${old.copy.on}` : `${old.text}.`}</AlertTitle>
      {state.problem === null || state.problem.cancelled === true ? null : (
        <AlertDescription><ProblemAlert problem={state.problem} organizationSlug={organizationSlug} from="volume" /></AlertDescription>
      )}
      {state.retired ? null : (
        <AlertAction>
          <Button variant="outline" size="sm" disabled={state.busy || !gate.allowed} title={gate.reason} onClick={() => void run()}>
            {state.busy ? <Spinner data-icon="inline-start" /> : null}
            {approval.sending ? "Retiring…" : approval.retrying ? "Try again" : "Retire"}
          </Button>
        </AlertAction>
      )}
    </Alert>
  );
}

/** Each Server's steps for one Service, on the run's own time axis. */
function ServerSteps({ id, outcome, timeline }: { id: string; outcome: Extract<NodeOutcome, { type: "service" }>; timeline: Timeline }) {
  const spansOf = timeline.rows.get(id) ?? [];
  return outcome.rows.map((row) => {
    const spans = spansOf.find((item) => item.machine === row.machine_id)?.spans ?? [];
    const failed = row.state === "failed";
    return (
      <section key={row.machine_id} aria-label={row.server} className="pb-3">
        <h3 className={cn(ROW, "border-y bg-muted py-1 text-xs font-medium text-muted-foreground")}>
          <span className="flex min-w-0 items-center gap-1.5 [&_svg]:size-3.5 [&_svg]:shrink-0"><DeploymentStatusIcon status={rowLight(row)} /><span className="truncate">{row.server}</span></span>
          <span className="truncate font-normal">{rowLabel(row)}</span>
          <span />
        </h3>
        {failed && !row.cancelled && !row.interrupted ? (
          <div className="flex flex-col gap-0.5 px-3 py-2 text-sm text-destructive">
            <p className="break-words">{row.reason}</p>
            {row.cause.map((cause) => <p key={cause} className="break-words text-muted-foreground">{cause}</p>)}
          </div>
        ) : null}
        <ul>
          {spans.filter((span) => span.open || span.end - span.start >= 1).map((span) => (
            <li key={`${span.kind}-${span.start}`} className={cn(ROW, "border-b")}>
              <span className={cn("truncate text-sm", waits(span) && "text-muted-foreground")}>{spanNames[span.kind]}</span>
              <Track timeline={timeline}>{waits(span) ? <Wait {...span} timeline={timeline} /> : <Bar {...span} timeline={timeline} strong />}</Track>
              <Took seconds={span.end - span.start} open={span.open} muted={waits(span)} />
            </li>
          ))}
        </ul>
      </section>
    );
  });
}
