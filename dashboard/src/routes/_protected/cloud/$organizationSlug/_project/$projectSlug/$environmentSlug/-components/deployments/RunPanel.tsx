import { Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import Anser from "anser";
import { escapeCarriageReturn } from "escape-carriage";
import { useParams } from "@tanstack/react-router";
import type { DeploymentView, ServerRow } from "@ployz/sdk";
import { ContainerLogs } from "../logs/container-logs";
import { DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { LatestButton, LogEmpty } from "../logs/log-scroll";
import { Skeleton } from "#/components/ui/skeleton";
import { cn } from "#/lib/utils";
import { buildInterrupted, missingDeployLogs, nodeStatusLabels, outcomeReason, shownNodeStatus, unstartedServices } from "#/modules/config-store/store-deployments";
import { buildLogQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { buildLabel, rowLabel, rowLight, rowStopped, rowTiming, type OutcomeRunNode, type RunNode, type RunTiming } from "#/modules/config-store/deployments/run-graph";
import { BoxIcon, DatabaseIcon, FolderIcon, HammerIcon, type LucideIcon } from "lucide-react";
import { RunningTime } from "#/components/relative-time";
import { formatDuration } from "#/utils/relative-time";

export const runNodeIcons = {
  build: HammerIcon, service: BoxIcon, volume: DatabaseIcon, config: FolderIcon, untargeted: BoxIcon,
} satisfies Record<RunNode["type"], LucideIcon>;
export const runNodeKinds = {
  build: "Build", service: "Service", volume: "Volume", config: "Config", untargeted: "Not in this environment",
} satisfies Record<RunNode["type"], string>;

/** A node's status in words: a removed Volume reads Deleted. */
export function runNodeStatus(node: RunNode) {
  if (node.type === "build") return buildLabel(node.build);
  if (node.type === "untargeted") return nodeStatusLabels[node.status];
  return node.type === "volume" && node.node.outcome === "removed" ? "Deleted" : nodeStatusLabels[shownNodeStatus(node.node)];
}

/** How long a node ran, counting up while it runs. */
function RunTime({ timing }: { timing: RunTiming | undefined }) {
  if (!timing) return null;
  return (
    <span className="shrink-0 text-muted-foreground tabular-nums">
      {timing.finished === null ? <RunningTime from={new Date(timing.started * 1000)} /> : formatDuration(timing.finished - timing.started)}
    </span>
  );
}

/** What a node shows under its panel's header: a build's output, or each Server's row and, for a Service, its logs. */
export function RunNodeBody({ deployment, node }: { deployment: DeploymentView; node: RunNode }) {
  if (node.type === "build") return <BuildDetail deployment={deployment} build={node.build} />;
  if (node.type === "untargeted") return <Rows rows={node.rows} className="min-h-0" />;
  return (
    <>
      {node.node.rows.length ? <Rows rows={node.node.rows} className={node.type === "service" ? "max-h-48 shrink-0" : "min-h-0"} />
        : node.type === "service" ? null : (
        <div className="p-4"><LogEmpty title={missingDeployLogs(deployment, node.node) ?? "No servers"} /></div>
      )}
      {node.type === "service" ? <div className="flex min-h-0 flex-1 flex-col p-4"><ServiceLogs deployment={deployment} node={node} /></div> : null}
    </>
  );
}

/** A Service's logs from this Deployment's copies, or why there are none. */
export function ServiceLogs({ deployment, node }: { deployment: DeploymentView; node: OutcomeRunNode }) {
  const { organizationSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const missing = missingDeployLogs(deployment, node.node);
  const waiting = unstartedServices(deployment).find((entry) => entry.service === node.name);
  if (waiting) return <LogEmpty title="Waiting">{waiting.reason}</LogEmpty>;
  if (missing) return <LogEmpty title={missing} />;
  return <ContainerLogs selection={{ organizationSlug, deploymentId: deployment.id, serviceId: node.id, serviceIdentity: `${deployment.namespace}/${deployment.runtime_names[node.name] ?? node.name}` }} />;
}

function BuildDetail({ deployment, build }: { deployment: DeploymentView; build: DeploymentView["builds"][number] }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 p-4">
      {/* Said once: the header's reason already carries a failed build's message. An interrupted build's says only that it never reported its end. */}
      {build.message && !outcomeReason(deployment.outcome)?.includes(build.message) ? (
        <p className={cn("break-words", buildInterrupted(build) ? "text-muted-foreground" : "text-destructive")}>{build.message}</p>
      ) : null}
      <Suspense fallback={<Skeleton className="h-24 w-full" />}>
        <StoreBuildLog deploymentId={deployment.id} service={build.service} />
      </Suspense>
    </div>
  );
}

/** A Service's build output in the Deployment, as its Builder reported it; the change stream brings each new chunk. */
function StoreBuildLog({ deploymentId, service }: { deploymentId: string; service: string }) {
  const { organizationSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const result = useStoreView(organizationSlug, buildLogQuery(deploymentId, service));
  const element = useRef<HTMLPreElement>(null);
  const [following, setFollowing] = useState(true);
  const log = result.ok ? result.value.log : "";
  useLayoutEffect(() => {
    if (following && element.current) element.current.scrollTop = element.current.scrollHeight;
  }, [log, following]);
  useEffect(() => {
    const pre = element.current;
    if (!following || !pre) return;
    // The log keeps its end in view when the panel around it shrinks.
    const observer = new ResizeObserver(() => { pre.scrollTop = pre.scrollHeight; });
    observer.observe(pre);
    return () => observer.disconnect();
  }, [following, result.ok]);
  if (!result.ok) return <p className="text-muted-foreground">{result.refusal.message}</p>;
  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <pre ref={element} aria-label={`${service} build output`} tabIndex={0}
        onScroll={({ currentTarget: pre }) => setFollowing(pre.scrollHeight - pre.scrollTop - pre.clientHeight <= 48)}
        className="min-h-0 flex-1 overflow-auto font-mono text-xs leading-5 break-words whitespace-pre-wrap">
        {log ? <TerminalText text={log} /> : "No output yet."}
      </pre>
      {following ? null : <LatestButton onClick={() => setFollowing(true)} />}
    </div>
  );
}

const ansiTones = new Map(Object.entries({
  "ansi-red": "text-destructive", "ansi-bright-red": "text-destructive",
  "ansi-green": "text-success", "ansi-bright-green": "text-success",
  "ansi-yellow": "text-warning", "ansi-bright-yellow": "text-warning",
  "ansi-blue": "text-info", "ansi-bright-blue": "text-info",
  "ansi-magenta": "text-chart-6", "ansi-bright-magenta": "text-chart-6",
  "ansi-cyan": "text-chart-2", "ansi-bright-cyan": "text-chart-2",
  "ansi-black": "text-muted-foreground", "ansi-bright-black": "text-muted-foreground",
}));
const ansiDecorations = {
  bold: "font-semibold", dim: "text-muted-foreground", italic: "italic", underline: "underline", strikethrough: "line-through",
  blink: null, reverse: null, hidden: "invisible",
} satisfies Record<Anser.DecorationName, string | null>;

/** Output as a terminal leaves it: a line rewritten with a carriage return shows its last state, colours in the theme's tones. */
function TerminalText({ text }: { text: string }) {
  const parts = useMemo(() => Anser.ansiToJson(escapeCarriageReturn(text), { use_classes: true, remove_empty: true }), [text]);
  return parts.map((part, index) => (
    <span key={index} className={cn(ansiTones.get(part.fg), part.decorations.map((decoration) => ansiDecorations[decoration]))}>{part.content}</span>
  ));
}

function Rows({ rows, className }: { rows: ServerRow[]; className: string }) {
  return (
    <ul aria-label="Servers" className={cn("flex flex-col divide-y overflow-y-auto border-b", className)}>
      {rows.map((row) => <Row key={row.machine_id} row={row} />)}
    </ul>
  );
}

function Row({ row }: { row: ServerRow }) {
  return (
    <li className="flex flex-col gap-1 px-4 py-2 text-sm">
      <div className="flex min-w-0 items-center gap-2 [&_svg]:size-3.5">
        <DeploymentStatusIcon status={rowLight(row)} />
        <span className="truncate">{row.server}</span>
        <span className="text-muted-foreground">{rowLabel(row)}</span>
        <span className="ml-auto"><RunTime timing={rowTiming([row])} /></span>
      </div>
      {row.state === "failed" && !rowStopped(row) ? (
        <div className="flex flex-col gap-0.5 pl-5.5 text-destructive">
          <p className="break-words">{row.reason}</p>
          {row.cause.map((cause) => <p key={cause} className="break-words text-muted-foreground">{cause}</p>)}
        </div>
      ) : null}
    </li>
  );
}
