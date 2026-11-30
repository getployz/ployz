import type { DeploymentView, DeployWarning, ServerRow } from "@ployz/sdk";
import {
  deploymentWarningText, heldBack, nodeApplied, nodeStatusLabels, outcomeReason, shownNodeStatus, waitingServices, warnedService,
} from "#/modules/config-store/store-deployments";
import { rowLabel, rowTiming, type RunGraph, type RunNode } from "./run-graph";

/** Where a row sorts: what needs a look first, then what runs, waits, finished, and what never ran. */
export type RunGroup = "problems" | "running" | "queued" | "done" | "other";
export const runGroups: readonly RunGroup[] = ["problems", "running", "queued", "done", "other"];

/** A span on the run's time axis, in seconds from its start; `open` while it still runs. `gap` draws a Server it skipped. */
export type RunBar = { start: number; end: number; open: boolean; light: RunNode["light"] | "gap" };

/** One Server's work on a node. */
export type RunSubRow = { key: string; server: string; label: string; light: RunNode["light"]; bar?: RunBar; failure?: string[] };

/**
 * A waterfall row: a node of the Deployment, or a Server or the Cluster's ingress that a warning is about. Each warning
 * sits on the row it is about, and nowhere else.
 */
export type RunRow = {
  id: string; name: string; group: RunGroup; label: string; bar?: RunBar; warnings: string[]; subs: RunSubRow[];
} & ({ kind: "node"; node: RunNode } | { kind: "server" | "ingress" });

/** The rows by group, the axis span in seconds and whether it still runs. */
export type RunWaterfall = { rows: RunRow[]; span: number; elapsed: number; live: boolean };

/** Whether a node is doing work now: building, or running on a Server. A pending one may still wait its turn. */
export const working = (node: RunNode) => node.type === "build" ? node.build.status === "building"
  : node.type === "untargeted" ? node.rows.some((row) => row.state === "running")
  : node.node.rows.some((row) => row.state === "running");

const groupOf = (node: RunNode, live: boolean): RunGroup => {
  if (node.light === "failed") return "problems";
  if (node.light === "deployed") return "done";
  if (!live) return "other";
  return working(node) ? "running" : "queued";
};

export function formatRunSpan(seconds: number) {
  const whole = Math.max(0, Math.round(seconds));
  if (whole < 60) return `${whole}s`;
  return whole % 60 ? `${Math.floor(whole / 60)}m ${whole % 60}s` : `${whole / 60}m`;
}

function nodeRows(node: RunNode): ServerRow[] {
  if (node.type === "build") return [];
  return node.type === "untargeted" ? node.rows : node.node.rows;
}

/** A Server the run couldn't check, in the words its own row uses: the row already names the Server. */
function gapText(warning: Extract<DeployWarning, { type: "observation_failed" | "observation_omitted" }>, planned: boolean) {
  if (warning.gap?.reason === "down") return planned ? "Down, so this deployment couldn't check it or put anything new on it" : "Down, so this deployment couldn't check it";
  const why = warning.type === "observation_failed" ? `: ${warning.message.replace(/\.$/, "")}` : "";
  return planned ? `Didn't answer, so this deployment put nothing new on it${why}` : `Stopped answering while this deployment ran${why}`;
}

/**
 * The Deployment as a waterfall over `graph`: every node with its Servers, plus a row for each Server or the Cluster's
 * ingress a warning is about. `now` (Unix seconds) closes the bars of a Deployment still running.
 */
export function makeRunWaterfall(deployment: DeploymentView, graph: RunGraph, now: number): RunWaterfall {
  const live = deployment.in_flight;
  const t0 = deployment.started_at ?? deployment.admitted_at;
  const end = live ? now : deployment.ended_at ?? now;
  const at = (seconds: number) => seconds - t0;
  const elapsed = Math.max(at(end), 0);
  const warningsOf = new Map<string, string[]>();
  const warn = (id: string, text: string) => {
    const list = warningsOf.get(id) ?? [];
    if (!list.includes(text)) list.push(text);
    warningsOf.set(id, list);
  };
  const services = graph.nodes.filter((node) => node.type === "service");
  const serviceNamed = (runtime: string) =>
    services.find((node) => (deployment.runtime_names[node.name] ?? node.name) === runtime);
  const servers = new Map<string, { planned: boolean }>();
  const silentServer = (name: string, planned: boolean) =>
    servers.set(name, { planned: (servers.get(name)?.planned ?? false) || planned });

  const deployWarning = (warning: DeployWarning, planned: boolean) => {
    if ((warning.type === "observation_failed" || warning.type === "observation_omitted") && warning.gap) {
      silentServer(warning.gap.machine_name, planned);
      warn(`server:${warning.gap.machine_name}`, gapText(warning, planned));
    } else if (warning.type === "mixed_after_return") {
      silentServer(warning.machine, planned);
      warn(`server:${warning.machine}`, deploymentWarningText({ warning }));
    } else if (warning.type === "left_running" || warning.type === "image_port_mismatch") {
      const node = warnedService(deployment, { warning });
      if (node) warn(node.id, deploymentWarningText({ warning }, node.name) + (warning.type === "image_port_mismatch" ? ". Set the domain port or PORT" : ""));
    }
  };
  for (const warning of deployment.preview?.warnings ?? []) deployWarning(warning, true);
  for (const warning of deployment.warnings ?? []) {
    if ("warning" in warning) deployWarning(warning.warning, false);
    else if ("cause" in warning) warn("ingress", deploymentWarningText(warning));
    else if ("ingress" in warning) {
      silentServer(warning.server, false);
      warn(`server:${warning.server}`, warning.ingress.type === "port_taken"
        ? "Ingress isn't running: something else holds port 80 or 443" : `Ingress isn't running: ${warning.ingress.cause}`);
    } else if ("service" in warning) {
      const node = services.find((candidate) => candidate.name === warning.service);
      if (node) warn(node.id, deploymentWarningText(warning));
    } else {
      const node = graph.nodes.find((candidate) => candidate.type === "config" && candidate.name === warning.config);
      if (node) warn(node.id, deploymentWarningText(warning));
    }
  }
  for (const entry of deployment.preview?.waiting ?? []) {
    const node = serviceNamed(entry.service);
    if (node) warn(node.id, `${heldBack(entry.regions)}: ${entry.error.message.replace(/\.$/, "")}`);
  }
  for (const entry of waitingServices(deployment)) {
    const node = services.find((candidate) => candidate.name === entry.service);
    if (!node) continue;
    warn(node.id, Object.keys(entry.regions ?? {}).length ? `${heldBack(entry.regions ?? {})}: ${entry.reason}` : `Waiting: ${entry.reason}`);
  }

  const planning = deployment.steps.find((step) => step.name === "planning");
  const nodeRowsOut = graph.nodes.map((node): RunRow => {
    const subs = nodeRows(node).map((row): RunSubRow => {
      const timing = rowTiming([row]);
      const light = row.state === "running" && !live ? "unknown" : row.state === "pending" ? "queued" : row.state === "running" ? "deploying"
        : row.state === "completed" ? "deployed" : row.state === "failed" ? (row.cancelled || row.interrupted ? "not_applied" : "failed")
        : row.state === "unknown" ? "unknown" : "not_applied";
      return {
        key: row.machine_id, server: row.server, label: rowLabel(row), light,
        bar: timing ? { start: at(timing.started), end: at(timing.finished ?? end), open: timing.finished === null && live, light } : undefined,
        failure: row.state === "failed" && !row.cancelled && !row.interrupted ? [row.reason, ...row.cause] : undefined,
      };
    });
    const group = warningsOf.has(node.id) ? "problems" : groupOf(node, live);
    const timing = node.timing;
    const status = node.type === "build" ? undefined : node.type === "untargeted" ? node.status : shownNodeStatus(node.node);
    const running = nodeRows(node).find((row) => row.state === "running");
    const label = running && live ? `${rowLabel(running)} on ${running.server}`
      : node.light === "failed" ? (subs.find((sub) => sub.failure)?.failure?.[0] ?? "Failed")
      : status && nodeApplied(status) ? (timing?.finished != null ? `Done in ${formatRunSpan(timing.finished - timing.started)}` : nodeStatusLabels[status])
      : node.type === "build" ? node.build.status === "building" ? "Building" : node.light === "deployed" ? "Built" : "Waiting to build"
      : live ? "Queued" : status === "not_attempted" ? "Not attempted" : status === "cancelled" ? "Cancelled" : "Unknown";
    return {
      kind: "node", node, id: node.id, name: node.name, group, label, subs,
      warnings: warningsOf.get(node.id) ?? [],
      bar: timing ? { start: at(timing.started), end: at(timing.finished ?? end), open: timing.finished === null && live, light: node.light } : undefined,
    };
  });
  const serverRows = [...servers].map(([name, { planned }]): RunRow => ({
    kind: "server", id: `server:${name}`, name, group: "problems", subs: [], warnings: warningsOf.get(`server:${name}`) ?? [],
    label: planned ? "Skipped by this deployment" : "Server",
    // A Server the plan couldn't check is skipped from the end of planning on.
    bar: planned && planning?.ended_at ? { start: at(planning.ended_at / 1000), end: at(end), open: live, light: "gap" } : undefined,
  }));
  const ingressRows = warningsOf.has("ingress")
    ? [{ kind: "ingress", id: "ingress", name: "Ingress", group: "problems", subs: [], warnings: warningsOf.get("ingress") ?? [], label: "Ingress" } satisfies RunRow]
    : [];
  const rows = [...ingressRows, ...serverRows, ...nodeRowsOut.sort((a, b) =>
    (a.bar?.start ?? Infinity) - (b.bar?.start ?? Infinity) || (a.kind === "node" && b.kind === "node" ? a.node.column - b.node.column : 0))];
  return { rows, span: Math.max(elapsed, 10), elapsed, live };
}

/**
 * What a Deployment that ended without doing all it planned tells the user, and what they do next: null while it
 * runs and once it applied. Each next step is what Ployz really does: nothing retries a Deployment that ended.
 */
export function terminalMessage(deployment: DeploymentView, graph: RunGraph): { title: string; next: string | null } | null {
  const { status, outcome } = deployment;
  if (status === "cancelled") return { title: "Cancelled", next: "What it already changed stays until the next deploy." };
  if (status === "unknown") return { title: "Ployz lost track of this deployment before it finished", next: "Redeploy to be sure the Servers run this version." };
  if (status !== "failed") return null;
  const silent = graph.nodes.flatMap((node) => nodeRows(node))
    .find((row) => row.state === "failed" && row.unanswered === true && !row.cancelled && !row.interrupted);
  const next = outcome?.type === "not_executed" && outcome.same_again ? "Deploying again fails the same way until you change it."
    : outcome?.type === "not_executed" && outcome.needs_upload.length ? null
    : silent ? `Nothing retries it. Redeploy once ${silent.server} answers.`
    : "Nothing retries it. Redeploy to try again.";
  return { title: outcomeReason(outcome) ?? "It stopped before it finished", next };
}

/** The Service or build a Deployment failed at, for its one status line. */
export const failedAt = (graph: RunGraph) => graph.nodes.find((node) => node.light === "failed")?.name;
