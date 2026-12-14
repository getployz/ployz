import type {
  BuildView, ChangeKind, DiscardTarget, DeploymentStatus, DeploymentSummary, DeploymentView, DeploymentWarning, DeployWarning, DiffView, JsonValue, NodeChange, NodeOutcome, NodeStatus, Outcome, RowId,
  ServiceListing, StagedBy,
} from "@ployz/sdk";
import { Option, Schema } from "effect";
import { listNames } from "#/lib/plural";
import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { settingTitle } from "./catalog";
import { healthcheckOf } from "./healthcheck";
import { replicaChange, whereText } from "./replica-rows";
import { branchText, sourceChange } from "./store-branches";
import { volumeStorageText } from "./store-volumes";
import { configSettingOf, envKeyOf, isConfigMountSetting, isConfigSetting, isEnvSetting, isMountSetting, mountVolumeOf, nodePath, REGION_PATH, settingWithin } from "./setting-paths";

/** A Config file in a change. `content` is missing where the reader may not see it: Ployz support, unless the Organization shows it. */
const reviewFile = Schema.Struct({ content: Schema.optional(Schema.String), mode: Schema.String, uid: Schema.Number, gid: Schema.Number });
const decodeFile = Schema.decodeUnknownOption(reviewFile);

export type ChangeRow = {
  changeKey: string;
  label: string;
  /** Its name beside its node's: a variable's key, else `label`. */
  name: string;
  variable: boolean;
  kind: ChangeKind;
  /** Its Store path, which Discard takes. */
  path: string;
  /** The Sync row it falls in: what matches a change across reads. */
  row: RowId | null;
  currentValue: string;
  newValue: string;
  configFile?: { before: typeof reviewFile.Type | null; after: typeof reviewFile.Type | null };
  canDiscard: boolean;
  discardTarget?: DiscardTarget;
  /** A placement change's second line, in words, where a Setting shows its before and after. */
  detail?: string;
  /** What the change loses, which Details shows in red. */
  loss?: string;
  publicDomains?: readonly string[];
  /** A placement change's steps, in the order the Deploy runs them. */
  steps?: readonly string[];
};

/** One changed node in Details, with its changed Settings; the Environment itself for its region. */
export type ChangeGroup = {
  /** Who keeps the change and takes its Discard: the Config Store, or the dashboard's Volume placement. */
  owner: "store" | "placement";
  nodeType: NodeChange["type"] | "environment";
  nodeId: string;
  nodeName: string;
  /** What Discard names to put the whole node back: `SERVICE`, `volumes.VOLUME`, or `@environment.region`. */
  discardPath: string;
  /** The node's own Sync row; none for a placement change, which never syncs. */
  row: RowId | null;
  lifecycle: NodeChange["lifecycle"];
  rows: ChangeRow[];
  changeCount: number;
  restarts: NodeChange["restarts"];
  canDiscard: boolean;
  discardTarget?: DiscardTarget;
  serviceSourceType?: ServiceListing["source"];
  /** A failed Deploy gave its changes back before it got to them. */
  unreached?: boolean;
  /** Created only against the Saved version: the deployed one still holds it, so History brings it back. */
  comesBack?: true;
};

/** A Setting the catalog doesn't title: a variable, a mount, a route, or a Volume's own. */
function untitledLabel(nodeType: NodeChange["type"], setting: string) {
  if (nodeType === "volume") return setting === "node" ? "Volume" : setting === "name" ? "Name" : setting;
  if (nodeType === "config") return setting === "name" ? "Name" : setting.startsWith("files.") ? setting.slice("files.".length) : setting;
  if (isEnvSetting(setting)) return `Environment variable ${envKeyOf(setting)}`;
  if (isMountSetting(setting)) return `Volume mount ${mountVolumeOf(setting)}`;
  if (isConfigSetting(setting)) return `Config mount ${configSettingOf(setting)}`;
  if (setting.startsWith("routes.") || setting.startsWith("domains.")) return "Custom domain";
  if (setting === "managedHostnames") return "Generated domain";
  if (setting === "source") return "Source";
  return setting;
}

/** The Environment's region on each side of a comparison: before it, then after. A bare replica count runs in them. */
export type Homes = readonly [before: string, after: string];

export const homesOf = (change: DiffView["region"], home: string | null): Homes =>
  change ? [regionName(change.before), regionName(change.after)] : [regionName(home), regionName(home)];

/**
 * The Store's changes as the bottom bar's Details groups them: one group per changed node, one row per changed Setting.
 * Rows discard by their Store path (`web.replicas`), a Service by its name, a Volume by `volumes.VOLUME`.
 */
export function changeGroups(diff: Pick<DiffView, "changes">, services: readonly ServiceListing[], homes: Homes = [DEFAULT_REGION, DEFAULT_REGION]): ChangeGroup[] {
  return diff.changes.map((node) => {
    const sourceType = services.find((service) => service.id === node.id)?.source;
    return {
      owner: "store",
      nodeType: node.type,
      nodeId: node.id,
      nodeName: node.name,
      discardPath: nodePath(node),
      row: node.row,
      lifecycle: node.lifecycle,
      changeCount: node.settings.length + (node.lifecycle === "update" ? 0 : 1),
      restarts: node.restarts,
      canDiscard: true,
      serviceSourceType: sourceType,
      rows: node.settings.map((row) => {
        const setting = settingWithin(node, row.path);
        const title = settingTitle(setting);
        const label = row.configName ? `Config mount ${row.configName}`
          : isConfigMountSetting(setting) ? "Config mount"
          : setting === "name" ? "Name" : setting === "source.branch" ? "Branch"
          : setting === "update" ? sourceType === "git" ? "Commit" : "Image"
          : title ?? untitledLabel(node.type, setting);
        const variable = node.type === "service" && isEnvSetting(setting);
        const [before, after] = setting === "source" ? sourceChange(row.before, row.after)
          : setting === "source.branch" ? [branchText(row.before), branchText(row.after)]
          : setting === "update" ? updateChange(row.before, row.after)
          : setting === "memLimit" ? [memorySize(row.before), memorySize(row.after)]
          : setting === "cpuLimit" ? [cpuCount(row.before), cpuCount(row.after)]
          : node.type === "service" && setting === "replicas" ? replicaChange(row.before, row.after, homes)
          : [shownValue(row.before), shownValue(row.after)];
        const file = (value: JsonValue) => value === null ? null : Option.getOrThrowWith(decodeFile(value),
          () => new Error(`Could not read Config file comparison for ${row.path}.`));
        const configFile = node.type === "config" && setting.startsWith("files.") ? { before: file(row.before), after: file(row.after) } : undefined;
        const publicDomains = (node.public_domains ?? []).filter((domain) => rowDomains(row).includes(domain));
        return {
          changeKey: `${node.id}:${row.path}`,
          path: row.path,
          row: row.row,
          kind: setting === "update" && row.after !== null ? "update" : row.kind,
          label,
          name: variable ? envKeyOf(setting) : label,
          variable,
          currentValue: configFile ? configFile.before === null ? "" : "File" : before,
          newValue: configFile ? configFile.after === null ? "" : "File" : after,
          configFile,
          // Whether Discard takes this path alone is the Store's to say.
          canDiscard: row.canRestore,
          publicDomains,
        };
      }),
    };
  });
}

const updateSchema = Schema.Struct({ to: Schema.String, from: Schema.optional(Schema.NullOr(Schema.String)) });

/** A picked version as Details shows it: the short digest or commit it moves from, then the one it runs. */
function updateChange(before: JsonValue, after: JsonValue): [string, string] {
  const read = (value: JsonValue) => Option.getOrNull(Schema.decodeUnknownOption(updateSchema)(value));
  const short = (version: string | null | undefined) => (version ?? "").replace(/^sha256:/, "").slice(0, 7);
  const [was, next] = [read(before), read(after)];
  return [short(next?.from ?? was?.to), short(next?.to)];
}

function rowDomains(row: NodeChange["settings"][number]): string[] {
  const route = Schema.decodeUnknownOption(Schema.Struct({ hostname: Schema.String }))(row.after);
  if (Option.isSome(route)) return [route.value.hostname];
  return Object.values(row.hostnames ?? {});
}

export const regionName = (region: string | null) => region ?? DEFAULT_REGION;

/** The staged region, which no node holds: the Environment's one change, `Region default → fsn`. */
function regionGroups(diff: DiffView): ChangeGroup[] {
  if (!diff.region) return [];
  const { id, name } = diff.environment;
  return [{
    owner: "store", nodeType: "environment", nodeId: id, nodeName: name, discardPath: REGION_PATH, row: null, lifecycle: "update", changeCount: 1,
    restarts: [], canDiscard: true,
    rows: [{
      changeKey: REGION_PATH, path: REGION_PATH, row: null, kind: "update", label: "Region", name: "Region", variable: false,
      currentValue: regionName(diff.region.before), newValue: regionName(diff.region.after), canDiscard: true,
    }],
  }];
}

/**
 * Runtime changes, the staged region and draft reversals in one review, with each row's Discard baseline. `home` is the
 * Environment's region as the next Deploy has it. A runtime row compares with the deployed region, a draft row with the
 * one the latest Save holds.
 */
export function reviewGroups(diff: DiffView, services: readonly ServiceListing[], home: string | null = null): ChangeGroup[] {
  const groups = [...regionGroups(diff), ...changeGroups(diff, services, homesOf(diff.region, home)).map((group) => ({ ...group, rows: [...group.rows] }))];
  const drafts = changeGroups({ changes: diff.draft_changes ?? [] }, services, homesOf(diff.draft_region, home));
  for (const draft of drafts) {
    draft.discardTarget = "saved";
    draft.rows = draft.rows.map((row) => ({ ...row, discardTarget: "saved" }));
    const runtime = groups.find((group) => group.nodeType === draft.nodeType && group.nodeId === draft.nodeId);
    if (!runtime) {
      groups.push(draft.lifecycle === "create" ? { ...draft, comesBack: true } : draft);
      continue;
    }
    if (runtime.lifecycle !== "update") continue;
    runtime.rows.push(...draft.rows.filter((row) => !runtime.rows.some((other) => sameReviewRow(other, row))));
    if (draft.lifecycle !== "update") {
      runtime.lifecycle = draft.lifecycle;
      runtime.discardTarget = "saved";
      if (draft.lifecycle === "create") runtime.comesBack = true;
    }
    runtime.changeCount = runtime.rows.length + (runtime.lifecycle === "update" ? 0 : 1);
  }
  return groups.sort(reviewOrder);
}

const kindRank = { environment: 0, service: 1, volume: 2, config: 3 } satisfies Record<ChangeGroup["nodeType"], number>;
const stepRank = { delete: 0, update: 1, create: 2 } satisfies Record<NodeChange["lifecycle"], number>;
const ascending = (a: number | string, b: number | string) => (a < b ? -1 : a > b ? 1 : 0);

/** The Store's review order: the region, then Services, Volumes and Configs, each by name; a removal before what took its name. */
const reviewOrder = (a: ChangeGroup, b: ChangeGroup) =>
  ascending(kindRank[a.nodeType], kindRank[b.nodeType]) || ascending(a.nodeName, b.nodeName)
  || ascending(stepRank[a.lifecycle], stepRank[b.lifecycle]) || ascending(a.nodeId, b.nodeId);

function sameReviewRow(left: ChangeRow, right: ChangeRow): boolean {
  if (!left.row || !right.row) return left.path === right.path;
  if (left.row !== right.row) return false;
  if (left.variable) {
    const field = (row: ChangeRow) => row.path.endsWith(".exported") ? "exported"
      : row.path.endsWith(".description") ? "description" : "value";
    return field(left) === field(right);
  }
  if (left.row.endsWith(":routes")) return left.path.slice(left.path.indexOf(".")) === right.path.slice(right.path.indexOf("."));
  return true;
}

/** The diff values a cell words: text, a sealed value (the Store never sends its plaintext) or one still unset, a route. */
const decodeShown = Schema.decodeUnknownOption(Schema.Union([
  Schema.String, Schema.Struct({ secret: Schema.Boolean }), Schema.Struct({ hostname: Schema.String, login: Schema.optional(Schema.Unknown) }),
  Schema.Array(Schema.Struct({ prefix: Schema.String, targetPort: Schema.NullOr(Schema.Number), login: Schema.optional(Schema.Unknown) })),
  // A Volume's storage.
  Schema.Struct({ kind: Schema.Literal("provisioned"), maximumBytes: Schema.Number }), Schema.Struct({ kind: Schema.Literal("docker") }),
]));

/** A memory limit in GB as people read it, in the unit it was likely given: `192 MiB`, `1 GiB`, `0.5 GB`. */
function memorySize(value: JsonValue): string {
  if (!Schema.is(Schema.Number)(value)) return shownValue(value);
  const bytes = Math.round(value * 1e9);
  const [amount, unit] = bytes % 2 ** 30 === 0 ? [bytes / 2 ** 30, "GiB"] : bytes % 2 ** 20 === 0 ? [bytes / 2 ** 20, "MiB"] : [bytes / 1e9, "GB"];
  return `${amount} ${unit}`;
}

/** A CPU limit in vCPUs, as the drawer's field takes it: `0.5 vCPUs`, `1 vCPU`. */
function cpuCount(value: JsonValue): string {
  if (!Schema.is(Schema.Number)(value)) return shownValue(value);
  return `${value} ${value === 1 ? "vCPU" : "vCPUs"}`;
}

const withLogin = ({ login }: { login?: unknown }) => login === undefined || login === null ? "" : " · Ployz login";

export function shownValue(value: JsonValue): string {
  if (value === null) return "";
  const check = healthcheckOf(value);
  if (check) return `${check.text} within ${check.timeoutSeconds}s`;
  return Option.match(decodeShown(value), {
    onNone: () => JSON.stringify(value),
    onSome: (shown) => {
      if (Schema.is(Schema.String)(shown)) return shownText(shown);
      if ("hostname" in shown) return `${shown.hostname}${withLogin(shown)}`;
      if ("secret" in shown) return shown.secret ? "Sealed" : "Not set";
      if ("kind" in shown) return volumeStorageText(shown);
      return shown.map((managed) => `${managed.targetPort === null ? managed.prefix : `${managed.prefix} → port ${managed.targetPort}`}${withLogin(managed)}`).join(", ");
    },
  });
}

const invisible = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu;

function shownText(text: string): string {
  if (text.search(invisible) === -1 && text.trim() === text) return text;
  return JSON.stringify(text).replace(invisible, (c) => `\\u{${c.codePointAt(0)?.toString(16)}}`);
}

/** The Deployment as a Cancel the Store hasn't answered shows it: Cancelling, while it still runs or waits. */
export const showCancelling = <D extends Pick<DeploymentSummary, "status" | "in_flight">>(deployment: D, cancelling: boolean): D =>
  cancelling && deployment.in_flight ? { ...deployment, status: "cancelling" } : deployment;

const deploymentStatusLabels = {
  waiting_for_ci: "Waiting for CI", queued: "Queued", running: "Deploying", cancelling: "Cancelling", applied: "Deployed", failed: "Failed",
  unknown: "Unknown", cancelled: "Cancelled", superseded: "Superseded", unrecognized: "Unknown",
} satisfies Record<DeploymentStatus, string>;

/**
 * A Deployment as its icon shows it. `unknown`: its runner vanished mid-run, so nobody knows what applied; it never
 * reads as failed or deployed.
 */
export type DeploymentLight = "queued" | "deploying" | "deployed" | "failed" | "unknown" | "cancelled";

/** A build's node on its Run page, as `?job=` names it; links into a Run use it to open the build. */
export const buildNodeId = (service: string) => `build:${service}`;

/** One node under an open Deployment Page, as its badge, icon and canvas card show it. */
export type NodeLight = "queued" | "deploying" | "deployed" | "failed" | "unknown" | "not_applied";

const deploymentStatusIcons = {
  waiting_for_ci: "queued", queued: "queued", running: "deploying", cancelling: "deploying", applied: "deployed", failed: "failed",
  unknown: "unknown", cancelled: "cancelled", superseded: "cancelled", unrecognized: "unknown",
} satisfies Record<DeploymentStatus, DeploymentLight>;

/** What a Deployment's CI says while it waits for it; a summary the Store wrote before it said so has none. */
type WaitingCi = Partial<Pick<DeploymentSummary, "ci">>;

/**
 * A Deployment as its icon shows it: one waiting for CI that failed reads as failed, and one that left all it had to
 * do waiting deployed nothing, so it never reads as deployed.
 */
export const deploymentLight = ({ status, ci, all_waiting }: Pick<DeploymentSummary, "status" | "all_waiting"> & WaitingCi): DeploymentLight =>
  ci === "failed" ? "failed" : all_waiting ? "queued" : deploymentStatusIcons[status];

/**
 * A node's outcome as users read it: Failed work the Deployment's cancel stopped reads Cancelled. The Store marks it
 * rather than giving it a status of its own, so a reader from before Cancelled reads Failed.
 */
export type ShownNodeStatus = NodeStatus | "cancelled";

export const shownNodeStatus = ({ outcome, cancelled }: Pick<NodeOutcome, "outcome" | "cancelled">): ShownNodeStatus =>
  outcome === "failed" && cancelled ? "cancelled" : outcome;

export const nodeStatusLabels = {
  pending: "Pending", deployed: "Deployed", removed: "Removed", failed: "Failed", cancelled: "Cancelled",
  not_attempted: "Not attempted", unchanged: "Unchanged", unknown: "Unknown", unrecognized: "Unknown",
} satisfies Record<ShownNodeStatus, string>;

/**
 * Whether a build failed only because its Deployment ended, or lost its runner, before the build reported how it ended:
 * nothing says the build itself failed. The Store marks it beside Failed rather than giving it a status of its own, so a
 * reader from before it reads Failed. Read the marker only through this.
 */
export const buildInterrupted = ({ status, interrupted }: Pick<BuildView, "status" | "interrupted">) =>
  status === "failed" && interrupted === true;

/** Whether the Deployment left the node as intended: deployed, removed, or nothing it had to change. */
export const nodeApplied = (outcome: ShownNodeStatus) => outcome === "deployed" || outcome === "removed" || outcome === "unchanged";

/** A node's outcome as the badges and canvas lighting show it; a pending node reads as its Deployment does. */
export function nodeLight(outcome: ShownNodeStatus, deployment: Pick<DeploymentSummary, "status" | "in_flight">): NodeLight {
  if (nodeApplied(outcome)) return "deployed";
  if (outcome === "failed") return "failed";
  if (outcome === "unknown") return "unknown";
  if (outcome === "pending" && deployment.status === "queued") return "queued";
  if (outcome === "pending" && deployment.in_flight) return "deploying";
  return "not_applied";
}

/**
 * A Deployment's status in words. One that takes its Environment off the Servers reads:
 * Coming off the servers, then Off the servers; one that completed with no Server left to take it off (`forgotten`)
 * says what it left. One waiting for CI says so, or that its CI failed. One running without a Deploy Preview yet is
 * Preparing: it unpacks its upload, builds and plans.
 */
export function deploymentStatusLabel(
  { status, remove, outcome, ci, preparing, all_waiting }: Pick<DeploymentSummary, "status" | "remove" | "outcome" | "preparing" | "all_waiting"> & WaitingCi,
) {
  if (ci === "failed") return "CI failed";
  if (outcome?.type === "forgotten") return "Left on old servers";
  if (remove && status === "running") return "Coming off the servers";
  if (remove && status === "applied") return "Off the servers";
  if (preparing && status === "running") return "Preparing";
  const waiting = status === "applied" && outcome?.type === "executed" ? outcome.waiting?.length ?? 0 : 0;
  if (waiting) return `${all_waiting ? "Nothing deployed" : "Deployed"}, ${waiting} waiting`;
  return deploymentStatusLabels[status];
}

/**
 * The Services a Deployment left waiting on something outside their config, each with why. The Store lists them
 * however the Deployment ended, so one that failed beside them still says why they didn't start.
 */
export const waitingServices = ({ outcome }: Pick<DeploymentView, "outcome">) =>
  outcome?.type === "executed" ? outcome.waiting ?? [] : [];

/** The waiting Services the Deployment started nothing of. The others deployed in every region that has a Server. */
export const unstartedServices = (deployment: Pick<DeploymentView, "outcome">) =>
  waitingServices(deployment).filter((entry) => Object.keys(entry.regions ?? {}).length === 0);

/** The replicas a Service's waiting regions hold back, in words: the ones that don't run, and the ones on the old version. */
export function heldBack(regions: Readonly<Record<string, { waiting: number; outdated: number } | undefined>>) {
  const count = (key: "waiting" | "outdated") => Object.values(regions).reduce((sum, region) => sum + (region?.[key] ?? 0), 0);
  const [waiting, outdated] = [count("waiting"), count("outdated")];
  const replicas = (n: number) => `${n} ${n === 1 ? "replica" : "replicas"}`;
  return outdated === 0 ? `${replicas(waiting)} waiting`
    : waiting === 0 ? `${replicas(outdated)} still on the old version`
    : `${replicas(waiting)} waiting and ${outdated} still on the old version`;
}

/**
 * What a Deployment nobody watched has to tell them: it failed, or it applied and left Services waiting. One that ended
 * any other way says nothing, though it may list waiting Services: a cancelled one didn't deploy the rest.
 */
export const deploymentTrouble = ({ status, outcome }: Pick<DeploymentView, "status" | "outcome">) =>
  status === "failed" || status === "unknown" ? "failed" : status === "applied" && waitingServices({ outcome }).length > 0 ? "waiting" : null;

/**
 * How a Deployment is named: "#N" once it queued; while it waits for CI it has no number yet, so the push's short sha
 * stands in, and the ID's first 8 characters when no push is known.
 */
export const deploymentLabel = ({ number, push, id }: Pick<DeploymentSummary, "number" | "id"> & { push?: { head: string } | null }) =>
  number !== null ? `#${number}` : (push?.head.slice(0, 7) ?? id.slice(0, 8));

/** Whether a Deployment ships Service `name`: a full Deploy ships every one, a narrowed one those it names and those they reference. */
export const shippedService = ({ services, ships }: Pick<DeploymentSummary, "services" | "ships">, name: string) =>
  services.length === 0 || services.includes(name) || ships.includes(name);

/**
 * What a Deployment ships, for its row: "Deploys every service", or the Services a targeted Deploy named followed by the
 * others it ships by reference, "Deploys web (+ api, postgres)"; nothing for one that takes its Environment off the Servers.
 */
export function deploysLabel({ services, ships, remove }: Pick<DeploymentSummary, "services" | "ships" | "remove">) {
  if (remove) return null;
  if (services.length === 0) return "Deploys every service";
  const referenced = ships.filter((name) => !services.includes(name)).sort();
  return `Deploys ${services.join(", ")}${referenced.length > 0 ? ` (+ ${referenced.join(", ")})` : ""}`;
}

const time = (seconds: number | null) => seconds === null ? null : new Date(seconds * 1000);

export function stagedByLabel(staged: readonly StagedBy[] | undefined, by: string | null | undefined) {
  const names = [...new Set((staged ?? []).filter((one) => one.agent !== undefined || one.name !== by).map((one) => one.agent?.client ?? one.name))];
  return names.length > 0 ? `staged by ${listNames(names)}` : null;
}

/** Who admitted a Deployment (nobody for the Store's own automation), and when it was admitted, started and ended. */
export function admission(deployment: DeploymentSummary) {
  return {
    by: deployment.admitted_by,
    at: time(deployment.admitted_at),
    started: time(deployment.started_at),
    ended: time(deployment.ended_at),
  };
}

/**
 * Where a Deployment's upload came from: "Uploaded by nick · abc1234 + changes"; it names no uploader who is `starter`.
 * A waiting Deploy that chooses its upload again as it starts says so.
 */
export function uploadLabel(
  { upload, chooses_upload_at_start }: Pick<DeploymentSummary, "upload" | "chooses_upload_at_start">,
  starter?: string | null,
) {
  if (!upload) return null;
  const base = upload.base ? ` · ${upload.base.commit.slice(0, 7)}${upload.base.changed ? " + changes" : ""}` : "";
  const forNow = chooses_upload_at_start ? " for now; chosen again when it starts" : "";
  return `Uploaded${upload.uploader && upload.uploader !== starter ? ` by ${upload.uploader}` : ""}${base}${forNow}`;
}

/**
 * Who started a Deployment and what it ships: the `service`'s pinned commit, else the first pinned one, else its
 * upload. "by nick · 8a7ed6e".
 */
export function deploymentByline(deployment: DeploymentView, service: string | undefined) {
  const commit = deployment.builds.find((build) => build.service === service)?.commit ?? deployment.builds.find((build) => build.commit)?.commit;
  const by = deployment.admitted_by;
  return [
    by ? `by ${by}` : null,
    commit ? commit.slice(0, 7) : uploadLabel(deployment, by),
  ].filter(Boolean).join(" · ");
}

type ShownDeploymentWarning =
  | Exclude<DeploymentWarning, { warning: DeployWarning }>
  | { warning: Exclude<DeployWarning, { type: "unbudgeted_disk_usage" }> };

/**
 * What a Deployment shipped despite, in words: "TOKEN not set", with the variable without a value it reads, a broken
 * reference left out, where a Config file left one empty, a Server left without ingress, ingress it couldn't check, an
 * image exposing a port its domains don't send to, a Server it couldn't check, an old copy it left running, or what a
 * Server's replaced copies may do once it is back, and every other finding the Engine reports. `name` is the shown
 * name of the Service or Server it is about, when the caller knows it.
 */
export function deploymentWarningText(warning: ShownDeploymentWarning, name?: string) {
  if ("warning" in warning) {
    const found = warning.warning;
    switch (found.type) {
      case "image_port_mismatch":
        return `${name ?? found.service}'s image ${found.image} exposes ${found.exposed.join(", ")}; its domains send to ${found.routed.join(", ")}`;
      // As the CLI prints it, but "full": a deploy of only some Services leaves the copy. The short ID `docker ps`
      // shows tells two copies on one Server apart.
      case "left_running":
        return `${name ?? runtimeName(found.service)} copy ${found.container_id.slice(0, 12)} left running on ${found.machine} (${found.reason.replace(/\.$/, "")}). The next full deploy cleans it up`;
      case "observation_failed":
        if (!found.gap) return `Couldn't list the ${found.kind}s on ${found.machine_name ?? found.machine_id}: ${found.message.replace(/\.$/, "")}`;
        if (found.gap.reason === "down" || found.gap.reason === "disk_full") return `${found.gap.machine_name} is down, so this deployment couldn't check it`;
        return `This deployment couldn't check ${found.gap.machine_name}: ${found.message.replace(/\.$/, "")}`;
      case "observation_omitted":
        if (!found.gap) return `${found.machine_id} didn't finish listing its ${found.kind}s`;
        if (found.gap.reason === "down" || found.gap.reason === "disk_full") return `${found.gap.machine_name} is down, so this deployment couldn't check it`;
        return `This deployment couldn't check ${found.gap.machine_name}`;
      // As the CLI prints it, for a Server cleanup couldn't reach or confirm, but "full" as above.
      case "mixed_after_return":
        return `If ${found.machine} restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next full deploy`;
      case "route_read_unanswered":
        return `${found.machine ?? "The Server this deployment connects to"} didn't answer a route check in time, so this deployment checked again`;
      // The planner warns only below 1 GiB.
      case "storage_headroom":
        return `Only ${Math.round(found.remaining_bytes / 2 ** 20)} MiB of disk left on ${name ?? found.machine_id} after Volumes and the OS reserve`;
      case "storage_observation_unknown":
        return `${found.machine_name ?? found.machine_id} didn't report its storage, so this deployment put no Managed volume on it`;
      case "ingress_hostname":
        return found.message.replace(/\.$/, "");
      case "observer_relative_hostname_conflict":
        return "Some Servers weren't fully checked, so domain conflicts weren't either. Deploy again once they answer";
      case "skipped_dependency_health":
        return `${name ?? runtimeName(found.dependent)} started without waiting for ${runtimeName(found.dependency)} to be healthy`;
      case "cleanup_unconfirmed":
        return `Couldn't confirm ${name ?? runtimeName(found.service)} copy ${found.container_id.slice(0, 12)} was removed from ${found.machine} (${found.reason.replace(/\.$/, "")})`;
      // A Server that didn't answer or is down is skipped, and the Service's copies start on the others.
      case "moved_off":
        return `${name ?? runtimeName(found.service)}: ${found.machine} was skipped, so its new copies started on ${found.started_on.join(", ")}. Any copy still on ${found.machine} keeps answering until a deploy reaches it`;
      case "copies_share":
        return `${name ?? found.service}${found.row ? ` → ${whereText(found.row)}` : ""}: ${found.copies} copies share ${found.machine}, ${found.why === "others_avoided" ? "it avoids the other matching Servers" : "no other matching Server can take one"}`;
      // Only a Deploy with no_prune keeps it, so this one did.
      case "not_in_store":
        return `${runtimeName(found.service)} runs here but isn't in this Environment. A full deploy without --no-prune removes it`;
      case "snapshot_missed":
        return `${name ?? found.service} started without a snapshot of ${found.of} first: ${found.reason.replace(/\.$/, "")}`;
      case "moved": {
        const secs = (ms: number) => Math.ceil(ms / 1000);
        const mirror = found.mirror_on ? `${found.mirror_on} is starting a mirror of it` : "add a mirror to protect it";
        return `${name ?? found.service} moved to ${found.to}: down ${secs(found.down_ms)} s, estimated ${secs(found.estimated_ms)} s. Its new volume isn't protected yet: ${mirror}`;
      }
      case "went_back": {
        const kept = `${name ?? found.service} went back to ${found.on}. Its copy on ${found.left_on} never took traffic, and its data stays there as ${found.volume}, not in use`;
        if (found.written_bytes === 0) return kept;
        if (found.written_bytes === undefined) return `${kept}. ${found.left_on} didn't say whether that copy wrote anything after the move`;
        return `${kept}. That copy wrote ${Math.ceil(found.written_bytes / 2 ** 20)} MiB after the move; none of it is on ${found.on}`;
      }
      case "old_copy":
        if (found.old_writer?.retired) return `${name ?? found.service}'s failover to ${found.on} never started, and its copy on ${found.old_writer.on} was retired. Retire the failover on ${found.on}, then start ${name ?? found.service} on ${found.old_writer.on} with ployz volume start-anyway`;
        if (found.old_writer?.running) return `${name ?? found.service} still runs on ${found.old_writer.on}, and its failover to ${found.on} never started. Retire the failover on ${found.on} to keep ${name ?? found.service} on ${found.old_writer.on}`;
        if (found.old_writer) return `${name ?? found.service}'s failover to ${found.on} never started and ${name ?? found.service} isn't running on ${found.old_writer.on}, so this deploy starts ${name ?? found.service} on ${found.on} from its Mirror's point. The copy on ${found.old_writer.on} is kept stopped`;
        if (found.unanswered) return `An old ${name ?? found.service} may still be running on ${found.on}. Retire it there once ${found.on} answers`;
        if (found.held_back) return `An old ${name ?? found.service} on ${found.on} is kept stopped. Retire it there so it never starts again`;
        return `In use by an old ${name ?? found.service} on ${found.on}. Retire it there to stop it for good`;
      // A newer Ployz reported a kind this build doesn't know.
      case "unrecognized":
        return "This deployment has a warning this version of Ployz Cloud can't show";
      default: {
        const unhandled: never = found;
        return unhandled;
      }
    }
  }
  if ("cause" in warning) return `Couldn't check ingress: ${warning.cause.replace(/\.$/, "")}. Deploy again to retry`;
  if ("ingress" in warning) {
    return warning.ingress.type === "port_taken"
      ? `Ingress isn't running on ${warning.server}: something else holds port 80 or 443`
      : warning.ingress.type === "failed"
        ? `Ingress isn't running on ${warning.server}: ${warning.ingress.cause}`
        : `Ingress isn't running on ${warning.server}`;
  }
  if ("service" in warning) {
    if (warning.broken) return `Broken reference: ${warning.variable} in ${warning.service}`;
    const notSet = `${warning.variable} not set in ${warning.service}`;
    if (!warning.reads) return notSet;
    if (!warning.sealed_elsewhere) return `${notSet}: it reads ${warning.reads}, which is not set`;
    const [owner, key] = warning.reads.split(".", 2);
    return `${notSet}: it reads ${warning.reads}, which depends on a sealed value this branch doesn't get from its parent. Set ${warning.variable} here, or make ${owner} separate and set ${key} there, though its volumes start empty`;
  }
  if ("secret" in warning) {
    const at = `${warning.config}/${warning.file}`;
    return warning.broken ? `Broken reference: ${warning.secret} in ${at}` : `${warning.secret} not set in ${at}`;
  }
  return `${warning.variable} may break ${warning.config}/${warning.file}`;
}

/**
 * The Service node a deploy warning names, by `service` or `namespace/service`. The engine names Services by their
 * runtime (Private DNS) name, which outlives a rename, so the match goes through `runtime_names` rather than the node's
 * shown name: a Service renamed since keeps its link, and another one that took its old name is never chosen.
 */
export function warnedService(deployment: Pick<DeploymentView, "nodes" | "runtime_names">, service: string) {
  const runtime = runtimeName(service);
  return deployment.nodes.find((node) => node.type === "service" && (deployment.runtime_names[node.name] ?? node.name) === runtime);
}

/** A Service's runtime name from the Engine's `namespace/name`. */
export const runtimeName = (qualified: string) => qualified.slice(qualified.indexOf("/") + 1);

/** The Namespace in the Engine's `namespace/name`, or "" when it has none. */
export const namespaceOf = (qualified: string) => qualified.slice(0, Math.max(qualified.indexOf("/"), 0));

/** Why a Deployment ended: its reason and deepest cause, or what a forgotten removal left. */
export function outcomeReason(outcome: Outcome | null) {
  if (outcome?.type === "forgotten") return "No server was enrolled any more, so whatever ran on the old ones is still there.";
  if (!outcome || !("reason" in outcome)) return undefined;
  // Work the Deployment's cancel stopped: the reason would only repeat its Cancelled status.
  if (outcome.type === "executed" && outcome.cancelled) return undefined;
  const reason = outcome.reason ?? undefined;
  const cause = outcome.cause?.at(-1);
  if (!reason || !cause) return reason;
  // A reason in whole sentences takes its cause as a closing one. Never split a reason: a dot inside may be an image tag's,
  // and with several Servers tried the cause is the last one's.
  if (!/[.!?]$/.test(reason.trimEnd())) return `${reason}: ${cause}`;
  return `${reason.trimEnd()} Cause: ${cause}${/[.!?]$/.test(cause) ? "" : "."}`;
}

/**
 * Why `node` has no deploy logs in the Deployment: nothing of it ran, its turn never came, or it was removed. Null when it
 * may have some.
 */
export function missingDeployLogs(deployment: DeploymentView, node: NodeOutcome) {
  if (deployment.outcome?.type === "never_ran" || deployment.outcome?.type === "forgotten") return "Nothing ran on a server";
  if (deployment.started_at === null || deployment.outcome?.type === "not_executed") return "Not started";
  return node.outcome === "not_attempted" || node.outcome === "removed" ? nodeStatusLabels[node.outcome] : null;
}

/** The one action a Deployment page shows by itself. */
export type DeploymentAction = "add_server" | "redeploy" | "start" | "cancel";

/**
 * Redeploy an ended Deployment, start a queued one, cancel one before it ends; with no Server, adding one comes first.
 * One waiting for CI only cancels: passing CI queues it. Cancelled while it waited, it froze nothing to redeploy.
 */
function primaryAction(status: DeploymentStatus, held: boolean, noServers: boolean): DeploymentAction | null {
  const redeploy = status === "applied" || status === "failed" || status === "unknown" || (status === "cancelled" && !held);
  if (noServers && (redeploy || status === "queued")) return "add_server";
  if (redeploy) return "redeploy";
  if (status === "queued") return "start";
  return status === "running" || status === "waiting_for_ci" ? "cancel" : null;
}

/**
 * The confirm Redeploy opens when it rolls back Deployments that ran after this one; null when it rolls nothing back
 * and redeploys in one click.
 */
export function rollbackConfirm(deployment: Pick<DeploymentView, "number" | "rolls_back">) {
  const undone = deployment.rolls_back.map((number) => `#${number}`);
  if (undone.length === 0) return null;
  const list = undone.length === 1 ? undone[0] : `${undone.slice(0, -1).join(", ")} and ${undone.at(-1)}`;
  return { title: `Roll back to #${deployment.number}`, body: `Undoes ${list}` };
}

/**
 * What a redeploy rolls back now, from the Store's refusal when it changed after the person confirmed; null for any
 * other refusal.
 */
export function freshRollback(refusal: { code: string; details: unknown }): readonly number[] | null {
  if (refusal.code !== "confirmation_required") return null;
  return Option.getOrNull(decodeRollback(refusal.details))?.rolls_back ?? null;
}

const decodeRollback = Schema.decodeUnknownOption(Schema.Struct({ rolls_back: Schema.Array(Schema.Number) }));

/**
 * The action a Deployment page shows, and whether Cancel waits in its menu beside another one. A removal that applied
 * left nothing to redeploy.
 */
export function deploymentActions(deployment: Pick<DeploymentSummary, "status" | "remove" | "held">, noServers: boolean) {
  const { status } = deployment;
  const primary = deployment.remove && status === "applied" ? null : primaryAction(status, deployment.held, noServers);
  return { primary, cancelInMenu: (status === "queued" || status === "running") && primary !== "cancel" };
}
