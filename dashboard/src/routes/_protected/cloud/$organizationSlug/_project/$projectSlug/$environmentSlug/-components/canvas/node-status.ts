import type { DomainRow, ReviewLifecycleKind, Rollout, ServiceListing } from "@ployz/sdk";
import { plural } from "#/lib/plural";
import { formatRelativeTime } from "#/utils/relative-time";
import type { Marker } from "#/modules/metrics/metrics-model";
import type { RuntimeServiceRecord } from "#/modules/runtime/runtime.collection";
import type { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { containerServing } from "#/modules/runtime/services-online";
import type { ServicePage } from "../../_canvas/services/$serviceId/-components/service-pages";

/**
 * How a status line reads: its colour; `crashed`, red with the explosion; `idle`, a hollow dot for a Service with
 * nothing to run yet; `quiet`, grey, for evidence that isn't current or a Service still starting; `pending`, a shimmer
 * while the first evidence comes in; `unreachable`, a cloud-off icon.
 */
export type Tone = "ok" | "warn" | "bad" | "crashed" | "quiet" | "idle" | "pending" | "unreachable";

/**
 * What runs now, in one word. `down`: it should serve and doesn't, which turns the card's border red.
 * `since`: when the evidence behind a grey word was current ("Online 2 minutes ago").
 * `checkFailing`: a replica that passed its healthcheck is failing it now, and still serves.
 */
export type RuntimeLine = { word: string; tone: Tone; down: boolean; since: Date | null; checkFailing: boolean };

const line = (word: string, tone: Tone, down = false): RuntimeLine => ({ word, tone, down, since: null, checkFailing: false });

/** No Service is configured to mount the Volume; deployed containers may still use it. */
export const NO_MOUNTS_CONFIGURED = line("No mounts configured", "idle");

const NOT_RUNNING = line("Not running", "bad", true);

/**
 * What current, whole evidence naming no container of a Service reads, by what a Deploy in flight does to it: one
 * queued waits, one running starts or stops it, or decides by its build. With none in flight it's down.
 */
function noContainer(rollout: Rollout | null): RuntimeLine {
  if (rollout === null) return NOT_RUNNING;
  if (rollout.stage === "queued") return line("Waiting to deploy", "quiet");
  switch (rollout.effect) {
    case "starts":
    case "restarts":
      return line("Starting", "quiet");
    case "stops":
      return line("Stopping", "quiet");
    case "deciding":
      return line("Checking", "pending");
  }
}

function evidenceLine(runtime: Pick<RuntimeServiceRecord, "containers"> | null, seenWhole: boolean, { offline, unconfirmed }: Pick<RuntimeLens, "offline" | "unconfirmed">, desiredReplicas: number | null, rolling: boolean, noContainer: RuntimeLine) {
  if ((!runtime || runtime.containers.length === 0) && !seenWhole) return line("Deployed", "quiet");
  if (!runtime || runtime.containers.length === 0) return noContainer;
  const unknown = (container: { machineId: string }) => unconfirmed.has(container.machineId) && !offline.has(container.machineId);
  const whole = seenWhole && !runtime.containers.some(unknown);
  const containers = runtime.containers.filter((container) => !offline.has(container.machineId) && !unknown(container));
  if (containers.length === 0 && runtime.containers.every(unknown)) return line("Deployed", "quiet");
  // A Server missing from partial evidence may still serve it.
  if (containers.length === 0) return whole ? line("Server offline", "bad", true) : line("Server offline", "quiet");
  const running = containers.filter((container) => container.runtime?.state === "running");
  if (running.length === 0 && !whole) return line("Not seen running", "quiet");
  // A run its Server stopped on request is no crash, whatever code the app exited with.
  if (running.length === 0) return containers.every((container) => container.runtime?.state === "exited" && (container.runtime.code === 0 || container.runtime.stopped === true))
    ? line("Stopped", "bad", true) : line("Crashed", "crashed", true);
  const serving = running.filter(containerServing).length;
  if (serving === 0) return line("Starting", "quiet");
  const checkFailing = running.some((container) => container.runtime?.health === "failing");
  // A replica missing from partial evidence may be healthy on the Server that didn't report.
  if (whole && !rolling && desiredReplicas !== null && serving < desiredReplicas) return { ...line("Degraded", "warn"), checkFailing };
  return { ...line("Online", "ok"), checkFailing };
}

/**
 * What the Runtime Watch says of the Servers, as `useRuntimeLens` reads it: its status, whether a Server is missing from
 * its evidence, when that was current, whether there is no Server at all, and which Servers are offline.
 */
export type RuntimeLens = Pick<ReturnType<typeof useRuntimeLens>, "status" | "incomplete" | "observedAt" | "noServers" | "offline" | "unconfirmed">;

/**
 * A Service's status line: what runs now, from runtime evidence. Staged work never replaces it, and it never guesses:
 * before evidence it waits, and evidence that isn't current reads grey with its age.
 * Its `rollout`, what a Deploy in flight does to it, picks what current, whole evidence naming no container of it
 * reads; evidence that isn't current keeps its last word; any container it has still says what it says: a Service
 * already down stays down. Only one Applied State holds, with no Deploy in flight, reads down for having none.
 * `desiredReplicas`: how many it asks for, when known; fewer serving reads Degraded, except while a Deploy rolls them.
 */
export function runtimeLine(
  { applied, rollout, source }: Pick<ServiceListing, "applied" | "rollout" | "source">,
  runtime: Pick<RuntimeServiceRecord, "containers"> | null,
  { lens, desiredReplicas }: { lens: RuntimeLens; desiredReplicas: number | null },
): RuntimeLine {
  const rolling = rollout?.stage === "running" && rollout.effect !== "stops";
  // A Service never deployed runs nothing but what a Deploy starts, so no container says only what that Deploy does;
  // a failed one may still have left containers, which say what they say.
  if (!applied && !runtime?.containers.length) return rollout === null ? line("Not deployed", "idle") : noContainer(rollout);
  if (source === "empty") return line("No source", "idle");
  if (lens.noServers) return line("Needs a server", "idle");
  switch (lens.status) {
    case "no_connection":
      return line("Needs a server", "idle");
    case "unreachable":
      return line("Can't reach servers", "unreachable");
    case "needs_upgrade":
      return line("Server needs upgrade", "unreachable");
    case "connecting":
      return line("Checking", "pending");
    case "unavailable":
      // The connection dropped: retain the last evidence, or explain why none is available.
      return lens.observedAt === null ? line("Status unavailable", "quiet")
        : { ...evidenceLine(runtime, !lens.incomplete, lens, desiredReplicas, rolling, NOT_RUNNING), tone: "quiet", down: false, since: new Date(lens.observedAt), checkFailing: false };
    case "observed":
      return evidenceLine(runtime, !lens.incomplete, lens, desiredReplicas, rolling, noContainer(rollout));
  }
}

/** What a Service's containers went through lately, as its ⚠ says it. An OOM kill outranks a crash loop. */
export type ContainerTrouble = "OOM" | "Restarting";

/** How long a marker counts toward the ⚠ after it happened. */
export const TROUBLE_WINDOW_MS = 60 * 60_000;

/** The longest pause between two crashes of one replica that is still one crash loop, and how long a loop stays Restarting after its latest crash. Docker waits at most a minute between restarts. */
export const LOOP_QUIET_MS = 10 * 60_000;

/**
 * Exit codes (128 + signal) of the signals a stop sends rather than a fault raises: SIGHUP, SIGINT, SIGQUIT, SIGKILL,
 * SIGUSR1, SIGUSR2 and SIGTERM. An OOM kill has its own marker, so these exits don't count as crashes. Faults such as
 * SIGSEGV or SIGABRT stay crashes.
 */
const STOP_SIGNAL_EXITS: ReadonlySet<number> = new Set([129, 130, 131, 137, 138, 140, 143]);

const isCrash = (marker: Pick<Marker, "kind" | "exitCode">) =>
  marker.kind === "exit" && marker.exitCode !== undefined && marker.exitCode !== 0 && !STOP_SIGNAL_EXITS.has(marker.exitCode);

/**
 * What `markers` say at `now` (Unix milliseconds): only those in the hour before it count, however old the read is.
 * A replica is a container id, which Docker keeps across restart-policy restarts, so a replica crashing again and again
 * is a crash loop: two or more crashes (a non-zero exit not from a signal a stop sends), each within `LOOP_QUIET_MS` of
 * the one before. A longer pause starts the count over. The replica is Restarting while its latest crash is within
 * `LOOP_QUIET_MS` of `now`.
 */
export function containerTrouble(markers: readonly Pick<Marker, "kind" | "at" | "server" | "replica" | "exitCode">[], now: number): ContainerTrouble | null {
  const recent = markers.filter((marker) => marker.at > now - TROUBLE_WINDOW_MS).sort((a, b) => a.at - b.at);
  if (recent.some((marker) => marker.kind === "oom")) return "OOM";
  const loops = new Map<string, { crashes: number; last: number }>();
  for (const marker of recent.filter(isCrash)) {
    const replica = `${marker.server.id}/${marker.replica}`;
    const loop = loops.get(replica);
    loops.set(replica, { crashes: loop !== undefined && marker.at - loop.last <= LOOP_QUIET_MS ? loop.crashes + 1 : 1, last: marker.at });
  }
  return [...loops.values()].some((loop) => loop.crashes >= 2 && loop.last > now - LOOP_QUIET_MS) ? "Restarting" : null;
}

/** One thing on a Service the user can fix, and the drawer tab where they fix it. `detail`: the hostname it concerns. */
export type ServiceIssue = {
  kind: "down" | "degraded" | "trouble" | "unreachable" | "check" | "domain";
  tone: "bad" | "warn";
  label: string;
  detail: string | null;
  tab: ServicePage;
};

/**
 * What on a node the user can fix, in the order its ⚠ names them: the Service down or Degraded, an OOM kill in the last
 * hour or a crash loop (`trouble`), the hostname of an open uptime incident (`unreachable`), a failing healthcheck, and
 * domains that need them. Uptime adds nothing when the Service is already down. On a hostname whose domain needs
 * attention it is that domain's issue, red, since the fix is in the domain's settings.
 */
export function nodeIssues(status: RuntimeLine, domains: readonly Pick<DomainRow, "status" | "hostname">[],
  { unreachable = null, trouble = null }: { unreachable?: string | null; trouble?: ContainerTrouble | null } = {}): readonly ServiceIssue[] {
  const attention = domains.filter((domain) => domain.status === "needs_attention");
  const uptime = status.down ? null : unreachable;
  const shared = uptime !== null && attention.some((domain) => domain.hostname === uptime);
  const issues: ServiceIssue[] = [];
  if (status.down) issues.push({ kind: "down", tone: "bad", label: status.word, detail: null, tab: status.tone === "crashed" ? "logs" : "deployments" });
  else if (status.tone === "warn") issues.push({ kind: "degraded", tone: "warn", label: status.word, detail: null, tab: "logs" });
  if (trouble) issues.push({ kind: "trouble", tone: "warn", label: trouble, detail: null, tab: "monitoring" });
  if (uptime !== null) issues.push({ kind: shared ? "domain" : "unreachable", tone: "bad", label: "Unreachable", detail: uptime, tab: shared ? "settings" : "monitoring" });
  if (status.checkFailing) issues.push({ kind: "check", tone: "warn", label: "Check failing", detail: null, tab: "monitoring" });
  for (const domain of attention) {
    if (!shared || domain.hostname !== uptime) issues.push({ kind: "domain", tone: "warn", label: "Domain", detail: domain.hostname, tab: "settings" });
  }
  return issues;
}

/** The first issue the status word doesn't already say, which the ⚠ names ahead of the count. */
export const leadIssue = (issues: readonly ServiceIssue[]) => issues.find((issue) => issue.kind !== "down" && issue.kind !== "degraded");

/** The ⚠ is red when any issue is. */
export const issuesTone = (issues: readonly ServiceIssue[]) => issues.some((issue) => issue.tone === "bad") ? "bad" : "warn";

/** The public domain a Service's card shows, of its domains: the first custom one, else the generated one; `live` once it's set up. */
export function publicDomain(domains: readonly DomainRow[]) {
  const shown = domains.find((domain) => domain.kind === "custom") ?? domains.find((domain) => domain.kind === "generated" && domain.hostname !== null);
  return shown?.hostname ? { hostname: shown.hostname, live: shown.status !== "setting_up" } : null;
}

export type StagedColour = "changed" | "destructive";

const stagedColour = (change: ReviewLifecycleKind): StagedColour =>
  change === "delete" ? "destructive" : "changed";

/**
 * A node's chip: a Deploy in flight that changes it, running since `since` (Unix seconds, when known) or queued, else
 * what the next Deploy does to it.
 */
export type DeployChipState =
  | { kind: "deploying"; since: number | null }
  | { kind: "queued" }
  | { kind: "staged"; label: string; variant: StagedColour };

/** What the next Deploy does to a node, in one word. Every staged surface says it, so colour never speaks alone. */
export const stagedWord = (change: ReviewLifecycleKind) =>
  change === "create" ? "New" : change === "delete" ? "Removing" : "Changed";

export function stagedChip(change: ReviewLifecycleKind, changeCount: number): DeployChipState {
  const label = change === "update" && changeCount > 0 ? plural(changeCount, "change") : stagedWord(change);
  return { kind: "staged", label, variant: stagedColour(change) };
}

/** A Service's chip: anything about Deploys. A Deploy in flight that changes it, running or queued, else what the next Deploy does to it. */
export function deployChip({ change, rollout }: Pick<ServiceListing, "change" | "rollout">, changeCount: number): DeployChipState | null {
  if (rollout?.stage === "running") return { kind: "deploying", since: rollout.started_at };
  if (rollout?.stage === "queued") return { kind: "queued" };
  return change === null ? null : stagedChip(change, changeCount);
}

/** A node's staged surface, in the colour of what the next Deploy does to it. */
export function stagedSurface(change: ReviewLifecycleKind | null): StagedColour | undefined {
  return change === null ? undefined : stagedColour(change);
}

/** A chip in one word, as a screen reader hears it. */
export function chipWord(chip: DeployChipState | null) {
  return chip === null ? null : chip.kind === "deploying" ? "Deploying" : chip.kind === "queued" ? "Queued" : chip.label;
}

/** The ⚠ as a screen reader hears it: "OOM, 1 issue". */
export function issuesLabel(issues: readonly ServiceIssue[]) {
  const lead = leadIssue(issues);
  return lead ? `${lead.label}, ${plural(issues.length, "issue")}` : plural(issues.length, "issue");
}

/**
 * A node's accessible name: its name, then what its card says in words, so a screen reader hears
 * "api, Queued, Can't reach servers" and not the card's text run together.
 */
export const nodeLabel = (name: string, ...said: (string | null | undefined)[]) => [name, ...said.filter(Boolean)].join(", ");

/** A status line in words, with its age when it isn't current ("Online 2 minutes ago"); the shimmer reads Checking. */
export function statusWord(status: Pick<RuntimeLine, "word" | "tone" | "since">, now = new Date()) {
  if (status.tone === "pending") return "Checking";
  return status.since ? `${status.word} ${formatRelativeTime(status.since, now)}` : status.word;
}

/** How many of a Service's secrets have no value, which its Deploys leave out. None when every secret has one. */
export function notSetLabel(notSet: readonly string[]): string | undefined {
  return notSet.length ? `${notSet.length} not set` : undefined;
}
