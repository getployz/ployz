/**
 * What the canvas draws: each Service the Servers run in the Environment, read by this browser, with what is staged
 * on it in Cloud's inbox, and each Service staged to start.
 */
import type { ContainerObservation, DockerVolume, Patch, PatchEdit, RequestedServiceSpec, ResolvedServiceSpec } from "@ployz/sdk";
import { sourceOf, type StagedSource, type StagedSources } from "#/modules/drafts/staged-source";
import { shortSha } from "#/lib/short-sha";
import type { LiveNamespace } from "./live-cluster";

export type Copy = {
  readonly machine: string;
  readonly state: string;
  readonly health: string | null;
  /** Its Server stopped it on request, so having exited is no crash. */
  readonly stopped: boolean;
  /** It runs, but gets no requests. */
  readonly unrouted: boolean;
};

/** How the first build of a Service staged from GitHub goes, as Cloud last recorded it. */
export type FirstBuild = {
  readonly state: "waiting" | "building" | "failed" | "unknown";
  readonly commit: string | null;
  readonly reason: string | null;
};
export type FirstBuilds = Readonly<Record<string, FirstBuild>>;

/** How long a build that went live still counts as building: the canvas hears of the running copy a few seconds later. */
const SEEN_RUNNING_MS = 60_000;

/** The first build of a Service still staged, from its branch's last ship, or null when that ship is an earlier Service's. */
export function firstBuildFrom(ship: { readonly state: FirstBuild["state"] | "live" | "unchanged"; readonly commit: string | null; readonly reason: string | null; readonly at: Date | null }, now: number): FirstBuild | null {
  const { state, commit, reason, at } = ship;
  if (state !== "live" && state !== "unchanged") return { state, commit, reason };
  return at !== null && now - at.getTime() < SEEN_RUNNING_MS ? { state: "building", commit, reason: null } : null;
}

const buildOf = (builds: FirstBuilds, name: string) => Object.hasOwn(builds, name) ? builds[name] ?? null : null;

/** Whether a person signed the Service and its first build hasn't ended, so there is nothing to deploy of it. */
export const isBuilding = (build: FirstBuild | null) => build?.state === "waiting" || build?.state === "building";

/** `patch` less each new Service whose first build runs. */
export function lessBuilding(patch: Patch, builds: FirstBuilds): Patch {
  const { new: drafts = [], ...rest } = patch;
  const left = drafts.filter(({ name }) => !isBuilding(buildOf(builds, name)));
  if (left.length === drafts.length) return patch;
  return left.length === 0 ? rest : { ...rest, new: left };
}

/** Why the first build of `service` didn't put it live, or null when it runs, waits or did. */
export function buildProblem(service: string, build: FirstBuild | null): string | null {
  if (build?.state !== "failed" && build?.state !== "unknown") return null;
  return `${service} ${build.state === "failed" ? "didn't go live." : "may not be live."} ${build.reason ?? ""}`.trimEnd();
}

/** What to say of the first builds of what `patch` still stages. */
export const buildProblems = (patch: Patch, builds: FirstBuilds) =>
  (patch.new ?? []).flatMap(({ name }) => buildProblem(name, buildOf(builds, name)) ?? []);

function buildState(build: FirstBuild | null): CopiesState {
  switch (build?.state) {
    case "waiting": return { words: "Waiting to build", tone: "info" };
    case "building": return { words: build.commit === null ? "Building" : `Building ${shortSha(build.commit)}`, tone: "info" };
    case "failed": return { words: "Didn't go live", tone: "destructive" };
    case "unknown": return { words: "May not be live", tone: "warning" };
    default: return { words: "Not deployed", tone: "muted" };
  }
}

/** How a Service's copies are doing, in words and one state colour. */
export type CopiesState = { readonly words: string; readonly tone: "success" | "warning" | "destructive" | "info" | "muted" };

export function copiesState({ isNew, build = null, copies }: { readonly isNew: boolean; readonly build?: FirstBuild | null; readonly copies: ReadonlyArray<Pick<Copy, "state" | "health" | "stopped" | "unrouted">> }): CopiesState {
  if (isNew) return buildState(build);
  const running = copies.filter((copy) => copy.state === "running");
  const unhealthy = running.filter((copy) => copy.health === "unhealthy" || copy.health === "failing");
  if (copies.length > 0 && copies.every((copy) => copy.stopped)) return { words: "Stopped", tone: "muted" };
  if (running.length === 0) return { words: "Not running", tone: "destructive" };
  const unrouted = running.filter((copy) => copy.unrouted).length;
  if (unrouted === running.length) return { words: "Running, gets no requests", tone: "destructive" };
  if (unhealthy.length > 0) return { words: `${unhealthy.length} unhealthy`, tone: "warning" };
  if (unrouted > 0) return { words: `${running.length - unrouted} of ${copies.length} get requests`, tone: "warning" };
  if (running.length < copies.length) return { words: `${running.length} of ${copies.length} running`, tone: "warning" };
  return { words: running.length === 1 ? "Running" : `${running.length} running`, tone: "success" };
}

export type CanvasService = {
  /** The Service ID, or `new:NAME` for a Service staged to start. */
  readonly key: string;
  readonly id: string | null;
  readonly name: string;
  /** Its spec as one copy runs it, or as staged for a new Service. */
  readonly spec: ResolvedServiceSpec | RequestedServiceSpec;
  readonly copies: ReadonlyArray<Copy>;
  /** The GitHub branch a new Service builds from; null when it runs an image. */
  readonly source: StagedSource | null;
  /** How that first build goes, or null when nobody deployed it yet. */
  readonly build: FirstBuild | null;
  /** Its staged edits, as the inbox holds them. */
  readonly edits: ReadonlyArray<PatchEdit>;
  readonly removing: boolean;
  readonly isNew: boolean;
  /** Whether its copies run different specs, so no one spec is the Service's to edit. */
  readonly mixed: boolean;
};

const healthOf = (copy: ContainerObservation) => copy.runtime.state === "running" ? copy.runtime.health : null;

/** `spec` with the replica count `newest` says, which the copies a scale kept may not. */
const recounted = (spec: ResolvedServiceSpec, newest: ResolvedServiceSpec) =>
  spec.mode.mode === "replicated" && newest.mode.mode === "replicated"
    ? { ...spec, mode: newest.mode, regions: newest.regions, rows: newest.rows } : spec;

export function canvasServices(live: LiveNamespace, patch: Patch, serverName: (id: string) => string, sources: StagedSources = {}, builds: FirstBuilds = {}): CanvasService[] {
  const running = live.services.flatMap((service): CanvasService[] => {
    const change = Object.entries(patch.services ?? {}).find(([id]) => id === service.id)?.[1];
    const installed = live.installed.filter((spec) => spec.service_id === service.id);
    const [current] = installed;
    if (current === undefined) return [];
    const specs = new Set(installed.map((spec) => JSON.stringify(recounted(spec, current))));
    return [{
      key: service.id,
      id: service.id,
      name: service.name,
      spec: current,
      copies: service.copies.map((copy) => ({ machine: serverName(copy.machine_id), state: copy.runtime.state, health: healthOf(copy), stopped: copy.runtime.state === "exited" && copy.stopped === true, unrouted: copy.runtime.state === "running" && copy.rotation != null && copy.rotation !== "in" })),
      source: null,
      build: null,
      edits: change !== undefined && "edit" in change ? change.edit.edits : [],
      removing: change !== undefined && "remove" in change,
      isNew: false,
      mixed: specs.size > 1,
    }];
  });
  const staged = (patch.new ?? []).map((spec): CanvasService => ({
    key: `new:${spec.name}`, id: null, name: spec.name, spec, copies: [], source: sourceOf(sources, spec.name), build: buildOf(builds, spec.name), edits: [], removing: false, isNew: true, mixed: false,
  }));
  return [...running, ...staged];
}

/** How many changes the next Deploy makes: each staged edit, removal and new Service. */
export function stagedCount(patch: Patch) {
  return Object.values(patch.services ?? {}).reduce((sum, change) => sum + ("edit" in change ? change.edit.edits.length : 1), 0)
    + (patch.new ?? []).length;
}

/** `draft` with `edits` landed on it, the way the Servers land a running Service's staged edits. */
export function landEdits(draft: RequestedServiceSpec, edits: ReadonlyArray<PatchEdit>): RequestedServiceSpec {
  let container = { ...draft.container };
  let { mode, ports, configs, placement, regions, rows, pre_deploy, update } = draft;
  for (const change of edits) {
    if ("image" in change) container = { ...container, image: change.image.to };
    if ("command" in change) container = { ...container, command: change.command.to };
    if ("sealed_identity" in change) container = { ...container, sealed_identity: change.sealed_identity.to ?? undefined };
    if ("replicas" in change) ({ mode, regions, rows } = change.replicas.to);
    if ("healthcheck" in change) container = { ...container, healthcheck: change.healthcheck.to };
    if ("resources" in change) container = { ...container, resources: change.resources.to };
    if ("restart" in change) container = { ...container, restart: change.restart.to };
    if ("stop_timeout" in change) container = { ...container, stop_timeout_secs: change.stop_timeout.to };
    if ("stop_signal" in change) container = { ...container, stop_signal: change.stop_signal.to ?? undefined };
    if ("placement" in change) placement = change.placement.to;
    if ("pre_deploy" in change) pre_deploy = change.pre_deploy.to;
    if ("update" in change) update = change.update.to;
    if ("var" in change) {
      const environment = { ...container.environment };
      if (change.var.to === null) delete environment[change.var.key];
      else environment[change.var.key] = change.var.to;
      container = { ...container, environment };
    }
    if ("ports" in change) ports = change.ports.to;
    if ("config_mounts" in change) container = { ...container, config_mounts: change.config_mounts.to };
    if ("config" in change) {
      const { name, to } = change.config;
      const others = configs.filter((config) => config.name !== name);
      configs = to === null ? others : [...others, { name, content: to }];
    }
  }
  return { ...draft, mode, ports, configs, placement, regions, rows, pre_deploy, update, container };
}

/** The value `edits` stages for a field, when one of them changes it. */
export function stagedValue<K extends keyof PatchEditMap>(edits: ReadonlyArray<PatchEdit>, field: K): PatchEditMap[K] | undefined {
  for (const edit of edits) {
    if (!(field in edit)) continue;
    // SAFETY: a PatchEdit holds exactly one field, so one that holds `field` holds that field's change.
    return (edit as Record<K, PatchEditMap[K]>)[field];
  }
  return undefined;
}

type PatchEditMap = { [Edit in PatchEdit as keyof Edit & string]: Edit[keyof Edit] };

/** Each staged variable edit, by key. */
export const stagedVars = (edits: ReadonlyArray<PatchEdit>) =>
  new Map(edits.flatMap((edit) => "var" in edit ? [[edit.var.key, edit.var] as const] : []));

/** A Volume copy by its name on its Server, less the Namespace every Volume of the Environment starts with. */
export const volumeName = (volume: DockerVolume) => {
  const namespace = volume.labels["ployz.namespace"];
  return namespace !== undefined && volume.id.name.startsWith(`${namespace}_`) ? volume.id.name.slice(namespace.length + 1) : volume.id.name;
};
