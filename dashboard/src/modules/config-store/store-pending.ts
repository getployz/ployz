import { useMutationState, type Mutation, type MutationFilters, type QueryClient } from "@tanstack/react-query";
import type {
  BatchCommand, CanvasView, Change, ChangeKind, ConfigCommand, ConfigView, DiffView, DiscardTarget,
  EnvironmentRef, EnvironmentView, JsonValue, NodeChange, ServiceListing, ServiceSettingChange, ServicesView,
} from "@ployz/sdk";
import { Schema } from "effect";
import { storedHostname } from "./store-hostname";
import { commandEnvironments } from "./store.contract";
import { environmentKey, sameEnvironmentRef } from "./environment-ref";
import { SOURCE_FIELDS } from "./store-branches";
import { attachCompactDefaults, compactSettingDefault, copyCompactDefaults, settingRowsByService } from "./store-services";

/** The mutation key of an Environment's pending writes; `store-write.ts` files each with its command. */
export const storeWriteKey = (organizationSlug: string, key: string) => ["store-write", organizationSlug, key] as const;

export type NodeKind = "service" | "volume" | "config" | "domain";
type Scope = { path: string | null; target: DiscardTarget } | { node: NodeKind; name: string };
export type Busy = "saving" | "restoring" | "syncing" | "discarding" | "deploying";

/** What a pending command says outright about the views it moves: a closed vocabulary, never a Store row. */
export type Mark =
  | { mark: "value"; environment: EnvironmentRef; path: string; value: Extract<Change, { op: "set" }>["value"] }
  | { mark: "unset"; environment: EnvironmentRef; path: string }
  | { mark: "leaving"; environment: EnvironmentRef; scope: Scope }
  | { mark: "arriving"; environment: EnvironmentRef; node: NodeKind; id: string; name: string }
  | { mark: "renamed"; environment: EnvironmentRef; node: NodeKind | "variable"; from: string; to: string }
  | { mark: "project_renamed"; from: string; to: string }
  | { mark: "busy"; environment: EnvironmentRef; why: Busy }
  | { mark: "domain"; environment: EnvironmentRef; service: string; name: string | null }
  | { mark: "cancel"; deployment: string };

const changeMarks = (environment: EnvironmentRef, changes: readonly Change[]): Mark[] => changes.flatMap((change): Mark[] => {
  switch (change.op) {
    case "set": return [{ mark: "value", environment, path: change.path, value: change.value }];
    case "rename": return [{ mark: "renamed", environment, node: "variable", from: change.path, to: change.to }];
    case "unset": return [{ mark: "unset", environment, path: change.path }];
    case "patch": return [];
  }
});

/** The marks of one command: exhaustive, so a new command kind must say what it shows. */
export function marksOf(command: ConfigCommand | BatchCommand): Mark[] {
  switch (command.command) {
    case "edit": return changeMarks(command.environment, command.changes);
    case "discard": return [
      ...(command.paths?.length ? command.paths : [command.path]).map((path): Mark =>
        ({ mark: "leaving", environment: command.environment, scope: { path, target: command.target ?? "head" } })),
      { mark: "busy", environment: command.environment, why: "discarding" },
    ];
    case "remove_service": return [{ mark: "leaving", environment: command.environment, scope: { node: "service", name: command.service } }];
    case "remove_volume": return [{ mark: "leaving", environment: command.environment, scope: { node: "volume", name: command.volume } }];
    case "delete_config": return [{ mark: "leaving", environment: command.environment, scope: { node: "config", name: command.config } }];
    case "remove_domain": return [{ mark: "leaving", environment: command.environment, scope: { node: "domain", name: command.domain } }];
    case "create_service":
    case "create_git_service": return [{ mark: "arriving", environment: command.environment, node: "service", id: command.id, name: command.name }];
    case "create_volume": return [{ mark: "arriving", environment: command.environment, node: "volume", id: command.id, name: command.name }];
    case "create_config": return [{ mark: "arriving", environment: command.environment, node: "config", id: command.id, name: command.name }];
    case "rename_service": return [{ mark: "renamed", environment: command.environment, node: "service", from: command.service, to: command.name }];
    case "rename_volume": return [{ mark: "renamed", environment: command.environment, node: "volume", from: command.volume, to: command.name }];
    case "rename_config": return [{ mark: "renamed", environment: command.environment, node: "config", from: command.config, to: command.name }];
    case "rename_project": return [{ mark: "project_renamed", from: command.project, to: command.name }];
    case "publish": return [{ mark: "busy", environment: command.environment, why: "saving" }];
    case "stage_history": return [{ mark: "busy", environment: command.environment, why: "restoring" }];
    case "sync": return commandEnvironments(command).map((environment): Mark => ({ mark: "busy", environment, why: "syncing" }));
    case "batch": return command.commands.flatMap(marksOf);
    case "add_domain": {
      const name = command.hostname ? storedHostname(command.hostname) : command.prefix ?? null;
      return [{ mark: "domain", environment: command.environment, service: command.service, name }];
    }
    case "set_generated_domain": return [{ mark: "domain", environment: command.environment, service: command.service, name: command.domain ?? command.prefix }];
    case "cancel": return [{ mark: "cancel", deployment: command.deployment }];
    case "admit": return command.admit === "deploy" ? [{ mark: "busy", environment: command.environment, why: "deploying" }] : [];
    // A mount or a Config file carries no id the Store gave it; its row arrives with the answer.
    case "set_pr_plan":
    case "attach_config":
    case "detach_config":
    case "put_config_file":
    case "remove_config_file":
    case "create_project":
    case "create_environment":
    case "set_volume_storage":
    case "set_volume_shared_writes":
    case "stage_move":
    case "restore_volume":
    case "restore_backup":
    case "record_restore":
    case "restore_trash":
    case "record_trash_restore":
    case "record_failover":
    case "record_start_anyway":
    case "start":
    case "set_build_order":
    case "name_region":
    case "set_default_environment":
    case "set_environment_asks":
    case "remove":
    case "cancel_removal":
    case "delete_now":
    case "deploy_preview":
    case "close_preview":
    case "approve_rule":
    case "record_applied": return [];
    default: return absurd(command);
  }
}

function absurd(command: never): never {
  throw new Error(`No marks for ${JSON.stringify(command)}`);
}

const pendingWrites = (organizationSlug: string): MutationFilters => ({ mutationKey: ["store-write", organizationSlug], status: "pending" });

// SAFETY: every mutation under this key is `store-write.ts`'s, whose variables are `{ command }`.
const commandOf = (mutation: Mutation<unknown, Error, unknown>) => (mutation.state.variables as { command: ConfigCommand } | undefined)?.command;

/** The marks of this tab's pending writes, in submission order. */
export function usePendingMarks(organizationSlug: string): Mark[] {
  return useMutationState({ filters: pendingWrites(organizationSlug), select: commandOf }).flatMap((command) => command ? marksOf(command) : []);
}

/** The same marks, read outside React: the writer checks a command against them before queueing it. */
export function pendingMarks(queryClient: QueryClient, organizationSlug: string): Mark[] {
  return queryClient.getMutationCache().findAll(pendingWrites(organizationSlug)).flatMap((mutation) => {
    const command = commandOf(mutation);
    return command ? marksOf(command) : [];
  });
}

const sameEnvironment = (mark: Mark, environment: EnvironmentRef) => "environment" in mark && sameEnvironmentRef(mark.environment, environment);

/** Commands that leave an Environment's review where it is: the review's own Deploy and Save, a Deployment's start and cancel. */
const KEEPS_REVIEW = {
  create_project: false,
  rename_project: false,
  create_environment: false,
  create_service: false,
  create_git_service: false,
  rename_service: false,
  remove_service: false,
  create_volume: false,
  stage_move: false,
  restore_volume: false,
  restore_backup: false,
  record_restore: false,
  restore_trash: false,
  record_trash_restore: false,
  record_failover: false,
  record_start_anyway: false,
  set_volume_storage: false,
  set_volume_shared_writes: false,
  remove_volume: false,
  rename_volume: false,
  create_config: false,
  put_config_file: false,
  remove_config_file: false,
  rename_config: false,
  delete_config: false,
  attach_config: false,
  detach_config: false,
  edit: false,
  publish: true,
  stage_history: false,
  discard: false,
  admit: true,
  start: true,
  cancel: true,
  add_domain: false,
  set_generated_domain: false,
  remove_domain: false,
  sync: false,
  set_build_order: false,
  name_region: false,
  set_default_environment: false,
  set_environment_asks: false,
  remove: false,
  cancel_removal: false,
  delete_now: false,
  set_pr_plan: false,
  approve_rule: false,
  deploy_preview: false,
  close_preview: false,
  record_applied: true,
  batch: false,
} satisfies Record<ConfigCommand["command"], boolean>;

/** Whether `command` can move the Environment's review: any other write that names it, a field's edit or a Volume's storage. */
const movesReview = (command: ConfigCommand, environment: EnvironmentRef) =>
  !KEEPS_REVIEW[command.command] && commandEnvironments(command).some((named) => sameEnvironmentRef(named, environment));

/** The newest write this tab has made, any kind: a press marks it as its gesture starts, for `reviewMoving`. */
export function writeMark(queryClient: QueryClient): number {
  return Math.max(0, ...queryClient.getMutationCache().getAll().map((mutation) => mutation.mutationId));
}

/**
 * Whether a write that moves the Environment's review is still saving, or was made after `since` (a `writeMark`), read
 * outside React: the review the user read doesn't include it, so a Deploy or Save pressed now would ship a version
 * they haven't read. Pass `{ includeEdits: false }` to ignore scalar `edit` writes that Deploy awaits instead.
 */
export function reviewMoving(
  queryClient: QueryClient,
  organizationSlug: string,
  environment: EnvironmentRef,
  since: number,
  { includeEdits = true }: { includeEdits?: boolean } = {},
): boolean {
  return queryClient.getMutationCache().findAll({ mutationKey: ["store-write", organizationSlug] }).some((mutation) => {
    const command = commandOf(mutation);
    if (command === undefined) return false;
    if (!includeEdits && command.command === "edit") return false;
    return movesReview(command, environment) && (mutation.state.status === "pending" || mutation.mutationId > since);
  });
}

/** Whether any `edit` write in `environment` started after `since` already failed or was refused. */
export function editFailedSince(
  queryClient: QueryClient,
  organizationSlug: string,
  environment: EnvironmentRef,
  since: number,
): boolean {
  return queryClient.getMutationCache().findAll({ mutationKey: storeWriteKey(organizationSlug, environmentKey(environment)) }).some((mutation) => {
    const command = commandOf(mutation);
    return command?.command === "edit" && mutation.mutationId > since && mutation.state.status === "error";
  });
}

/**
 * Waits for currently pending `edit` mutations in `environment` to settle.
 * Resolves `true` when all tracked edits succeed (or none were pending), `false` if any fail/refuse or time out.
 */
export function waitForPendingEdits(
  queryClient: QueryClient,
  organizationSlug: string,
  environment: EnvironmentRef,
  timeoutMs = 5_000,
): Promise<boolean> {
  const tracked = queryClient.getMutationCache()
    .findAll({ mutationKey: storeWriteKey(organizationSlug, environmentKey(environment)), status: "pending" })
    .filter((mutation) => commandOf(mutation)?.command === "edit");
  if (tracked.length === 0) return Promise.resolve(true);

  return new Promise((resolve) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const finish = (ok: boolean) => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) clearTimeout(timer);
      unsubscribe();
      resolve(ok);
    };
    const check = () => {
      if (tracked.some((mutation) => mutation.state.status === "error")) {
        finish(false);
        return;
      }
      if (tracked.every((mutation) => mutation.state.status === "success")) {
        finish(true);
      }
    };
    const unsubscribe = queryClient.getMutationCache().subscribe(check);
    timer = setTimeout(() => finish(false), timeoutMs);
    check();
  });
}

/** Whether `project` names the one a Project rename moves; none means the Organization's only Project, which may be it. */
const sameProject = (from: string, project: string | null | undefined) => project == null || project === from;

/** Every reason the Environment is mid-command: a newer write shows its own even while an older one holds. */
export function busyIn(marks: readonly Mark[], environment: EnvironmentRef): ReadonlySet<Busy> {
  return new Set(marks.flatMap((mark) => mark.mark === "busy" && sameEnvironment(mark, environment) ? [mark.why] : []));
}

/** Why the Environment is mid-command, if it is: the bottom bar and review say so. */
export function useStoreBusy(organizationSlug: string, environment: EnvironmentRef): ReadonlySet<Busy> {
  return busyIn(usePendingMarks(organizationSlug), environment);
}

/** The paths of the Environment's pending Discards: the review dims each clicked line until the answer. */
export function useStoreDiscarding(organizationSlug: string, environment: EnvironmentRef): ReadonlySet<string> {
  return new Set(usePendingMarks(organizationSlug).flatMap((mark) =>
    mark.mark === "leaving" && sameEnvironment(mark, environment) && "path" in mark.scope && mark.scope.path !== null ? [mark.scope.path] : []));
}

/** A node the Store hasn't answered for yet: the canvas draws it as a ghost. */
export type Arriving = { pending: "arriving"; node: NodeKind; id: string; name: string };

/** Nodes arriving (ghosts) and leaving (dimmed, by kind and name) in the Environment until their writes answer. */
export function useStorePendingNodes(organizationSlug: string, environment: EnvironmentRef) {
  const marks = usePendingMarks(organizationSlug).filter((mark) => sameEnvironment(mark, environment));
  const arriving = marks.flatMap((mark): Arriving[] => mark.mark === "arriving" ? [{ pending: "arriving", node: mark.node, id: mark.id, name: mark.name }] : []);
  const leavingOf = (node: NodeKind): ReadonlySet<string> =>
    new Set(marks.flatMap((mark) => mark.mark === "leaving" && "node" in mark.scope && mark.scope.node === node ? [mark.scope.name] : []));
  const leaving = { service: leavingOf("service"), volume: leavingOf("volume"), config: leavingOf("config"), domain: leavingOf("domain") } satisfies Record<NodeKind, ReadonlySet<string>>;
  return { arriving, leaving };
}

/**
 * A node's name as shown on its title and name field: a pending rename's new name until the Store answers.
 * Only the label moves; the node's rows and dependents keep the name the Store gave them until its answer lands.
 */
export function useStorePendingName(organizationSlug: string, environment: EnvironmentRef, node: NodeKind, name: string): string {
  const renamed = usePendingMarks(organizationSlug).filter((mark) => mark.mark === "renamed" && mark.node === node && sameEnvironment(mark, environment));
  return renamed.reduce((shown, mark) => mark.mark === "renamed" && mark.from === shown ? mark.to : shown, name);
}

type VersionedCommand = { [K in ConfigCommand["command"]]: "version" extends keyof Extract<ConfigCommand, { command: K }> ? K : never }[ConfigCommand["command"]];

/** Commands that carry a version the Store checks: it refuses one a rename moved under it, so none waits on a rename. */
const VERSIONED = { publish: true, stage_history: true, discard: true, remove: true } satisfies Record<VersionedCommand, true>;

const renamesIn = (marks: readonly Mark[], environment: EnvironmentRef) => marks.some((mark) =>
  mark.mark === "renamed" ? sameEnvironment(mark, environment) : mark.mark === "project_renamed" && sameProject(mark.from, environment.project));

/**
 * Whether a pending rename moves something `command` may name: any node, variable or Project of an Environment it
 * writes, by a path, a mount, a reference or its Environment, or the Project it names outright. It waits for the
 * Store's answer, which names the new name.
 */
export function renameBlocks(marks: readonly Mark[], command: ConfigCommand): boolean {
  if (Object.hasOwn(VERSIONED, command.command)) return false;
  const project = "project" in command ? command.project : undefined;
  return commandEnvironments(command).some((environment) => renamesIn(marks, environment))
    || project !== undefined && marks.some((mark) => mark.mark === "project_renamed" && sameProject(mark.from, project));
}

/** Whether a rename in the Environment is pending: its canvas, panels and settings lock until the Store answers. */
export function useStoreRenamePending(organizationSlug: string, environment: EnvironmentRef): boolean {
  return renamesIn(usePendingMarks(organizationSlug), environment);
}

/** The names pending domain writes give `service`, none for a domain the Store names: each shows Saving until the answer. */
export function useStorePendingDomains(organizationSlug: string, environment: EnvironmentRef, service: string): (string | null)[] {
  return usePendingMarks(organizationSlug).flatMap((mark) =>
    mark.mark === "domain" && mark.service === service && sameEnvironment(mark, environment) ? [mark.name] : []);
}

/** Whether a Cancel of the Deployment is pending: it reads Cancelling until the Store answers. */
export function useStoreCancelling(organizationSlug: string, deployment: string): boolean {
  return usePendingMarks(organizationSlug).some((mark) => mark.mark === "cancel" && mark.deployment === deployment);
}

/** The edit a mark echoes on an Environment view's rows, if any. */
const changeOf = (mark: Mark): Change[] => {
  switch (mark.mark) {
    case "value": return [{ op: "set", path: mark.path, value: mark.value }];
    case "unset": return [{ op: "unset", path: mark.path }];
    default: return [];
  }
};

const SOURCE_SETTING_NAMES = new Set<string>(SOURCE_FIELDS.map(([name]) => name));
const jsonEqual = (left: JsonValue, right: JsonValue) => left === right || JSON.stringify(left) === JSON.stringify(right);
const nodeChangeCount = (node: NodeChange) => node.settings.length + (node.lifecycle === "update" ? 0 : 1);
const isExportedPath = (path: string) => /\.env\.[^.]+\.exported$/.test(path);

/**
 * Projects pending staged setting edits onto `canvas.diff` and `canvas.services` so pink field indicators,
 * BottomBar change counts, and service card badges update immediately on Enter/blur and revert cleanly if refused.
 */
function projectPendingCanvasDiff(
  canvas: CanvasView,
  nextSettings: EnvironmentView,
  changes: readonly Change[],
) {
  const touchedPaths: string[] = [];
  const seenPaths = new Set<string>();
  for (const change of changes) {
    if (change.op === "patch" || change.op === "rename") continue;
    if (seenPaths.has(change.path)) continue;
    seenPaths.add(change.path);
    touchedPaths.push(change.path);
  }
  if (touchedPaths.length === 0) return { diff: canvas.diff, services: canvas.services };

  const serviceByName = new Map<string, ServiceListing>();
  for (const service of canvas.services.services) {
    if (service.change !== "delete" && !serviceByName.has(service.name)) {
      serviceByName.set(service.name, service);
    }
  }
  const committedByService = settingRowsByService(canvas.settings);
  const pendingByService = settingRowsByService(nextSettings);

  let nextDiffNodes: NodeChange[] | null = null;
  const cloneDiffNodes = () => canvas.diff.changes.map((node) => ({ ...node, settings: [...node.settings] }));
  const updatedServices = new Map<string, ServiceListing["change"]>();
  let draftAdded = 0;
  let draftRemoved = 0;

  for (const path of touchedPaths) {
    const dot = path.indexOf(".");
    if (dot < 0) continue;
    const serviceName = path.slice(0, dot);
    const setting = path.slice(dot + 1);
    const service = serviceByName.get(serviceName);
    if (!service) continue;

    const committedRow = committedByService.get(serviceName)?.get(setting);
    const pendingRow = pendingByService.get(serviceName)?.get(setting);
    const compact = !committedRow || !pendingRow ? compactSettingDefault(canvas.settings, path) : null;
    const apply = pendingRow?.apply ?? committedRow?.apply ?? compact?.apply ?? "staged";
    if (apply !== "staged") continue;

    const currentNodes: readonly NodeChange[] = nextDiffNodes ?? canvas.diff.changes;
    const nodeIndex = currentNodes.findIndex((candidate) => candidate.type === "service" && candidate.id === service.id);
    const existingNode = nodeIndex >= 0 ? currentNodes[nodeIndex] : undefined;
    if (SOURCE_SETTING_NAMES.has(setting) && existingNode?.settings.some((row) => row.path === `${serviceName}.source`)) {
      continue;
    }

    const existingRowIndex = existingNode ? existingNode.settings.findIndex((row) => row.path === path) : -1;
    const existingRow = existingRowIndex >= 0 ? existingNode?.settings[existingRowIndex] : undefined;

    const defaultVal: JsonValue = pendingRow?.default ?? committedRow?.default ?? compact?.default ?? (isExportedPath(path) ? false : null);
    const committedVal: JsonValue = committedRow ? (committedRow.value ?? committedRow.default) : defaultVal;
    const pendingAfter: JsonValue = pendingRow ? (pendingRow.value ?? pendingRow.default) : defaultVal;
    const deployedBefore: JsonValue = existingRow ? existingRow.before : committedVal;
    const differedFromCommitted = !jsonEqual(pendingAfter, committedVal);

    if (jsonEqual(pendingAfter, deployedBefore)) {
      if (existingRow && existingNode) {
        if (nextDiffNodes === null) nextDiffNodes = cloneDiffNodes();
        const target = nextDiffNodes[nodeIndex];
        if (target) {
          target.settings.splice(existingRowIndex, 1);
          if (target.settings.length === 0 && target.lifecycle === "update") {
            nextDiffNodes.splice(nodeIndex, 1);
            updatedServices.set(service.id, null);
          }
        }
        if (differedFromCommitted) draftRemoved += 1;
      }
      continue;
    }

    const kind: ChangeKind = deployedBefore === null ? "add" : pendingAfter === null ? "remove" : "update";
    const nextRow: ServiceSettingChange = existingRow
      ? { ...existingRow, kind, after: pendingAfter }
      : { path, kind, before: deployedBefore, after: pendingAfter, canRestore: true, row: null };

    if (nextDiffNodes === null) nextDiffNodes = cloneDiffNodes();
    if (existingNode && nodeIndex >= 0) {
      const target = nextDiffNodes[nodeIndex];
      if (target) {
        if (existingRowIndex >= 0) target.settings[existingRowIndex] = nextRow;
        else target.settings.push(nextRow);
      }
    } else {
      nextDiffNodes.push({
        type: "service",
        id: service.id,
        name: service.name,
        row: service.row,
        lifecycle: service.change ?? "update",
        comparison: "head",
        settings: [nextRow],
        data: null,
        restarts: [],
      });
      if (service.change === null) updatedServices.set(service.id, "update");
    }
    if (differedFromCommitted && (existingRow === undefined || canvas.diff.holds_staged)) {
      draftAdded += 1;
    }
  }

  if (nextDiffNodes === null) return { diff: canvas.diff, services: canvas.services };

  const prevCount = canvas.diff.changes.reduce((sum, node) => sum + nodeChangeCount(node), 0);
  const nextCount = nextDiffNodes.reduce((sum, node) => sum + nodeChangeCount(node), 0);
  const total_count = Math.max(0, canvas.diff.total_count + (nextCount - prevCount));
  const prevDraftCount = canvas.diff.draft_count ?? (canvas.diff.holds_staged ? 0 : canvas.diff.total_count);
  const nextDraftCount = Math.max(0, prevDraftCount + draftAdded - draftRemoved);
  const keepDraftCount = canvas.diff.draft_count !== undefined || (canvas.diff.holds_staged && canvas.diff.total_count > 0);

  const diff: DiffView = {
    ...canvas.diff,
    changes: nextDiffNodes,
    total_count,
    holds_staged: nextDraftCount === 0,
  };
  if (keepDraftCount) diff.draft_count = nextDraftCount;

  const services: ServicesView = updatedServices.size === 0
    ? canvas.services
    : {
      ...canvas.services,
      services: canvas.services.services.map((service) =>
        updatedServices.has(service.id) ? { ...service, change: updatedServices.get(service.id) ?? null } : service),
    };

  return { diff, services };
}

function projectPendingServices(view: ServicesView, changes: readonly Change[]): ServicesView {
  const touched = new Set<string>();
  for (const change of changes) {
    if (change.op === "patch" || change.op === "rename") continue;
    const dot = change.path.indexOf(".");
    if (dot > 0) touched.add(change.path.slice(0, dot));
  }
  if (touched.size === 0) return view;
  let changed = false;
  const services = view.services.map((service) => {
    if (service.change === null && touched.has(service.name)) {
      changed = true;
      return { ...service, change: "update" as const };
    }
    return service;
  });
  return changed ? { ...view, services } : view;
}

function projectPendingDiff(view: DiffView, changes: readonly Change[]): DiffView {
  const touched: Extract<Change, { op: "set" | "unset" }>[] = [];
  for (const change of changes) {
    if (change.op === "set" || change.op === "unset") touched.push(change);
  }
  if (touched.length === 0) return view;
  const nodes = view.changes.map((node) => ({ ...node, settings: [...node.settings] }));
  let mutated = false;
  let added = 0;
  for (const change of touched) {
    const dot = change.path.indexOf(".");
    if (dot < 0) continue;
    const serviceName = change.path.slice(0, dot);
    const node = nodes.find((candidate) => candidate.type === "service" && candidate.name === serviceName);
    if (!node) continue;
    const after: JsonValue = change.op === "set"
      ? (isSecret(change.value) ? { secret: true } : change.value)
      : null;
    const rowIndex = node.settings.findIndex((row) => row.path === change.path);
    const existing = rowIndex >= 0 ? node.settings[rowIndex] : undefined;
    if (existing) {
      node.settings[rowIndex] = { ...existing, after, kind: after === null ? "remove" : existing.before === null ? "add" : "update" };
      mutated = true;
    } else {
      node.settings.push({ path: change.path, kind: after === null ? "remove" : "update", before: null, after, canRestore: true, row: null });
      mutated = true;
      added += 1;
    }
  }
  if (!mutated) return view;
  const prevDraft = view.draft_count ?? (view.holds_staged ? 0 : view.total_count);
  const nextDiff: DiffView = {
    ...view,
    changes: nodes,
    total_count: view.total_count + added,
    holds_staged: false,
  };
  if (view.draft_count !== undefined) nextDiff.draft_count = prevDraft + added;
  return nextDiff;
}

/**
 * `view` with the pending edits of `marks` echoed: literal values on `settings`, plus optimistic `diff` and
 * `services` projection on `CanvasView` (and standalone `ServicesView` / `DiffView`) so pink indicators,
 * change counts and service badges update immediately and revert cleanly on refusal.
 */
export function showPending<V extends ConfigView>(view: V, marks: readonly Mark[]): V {
  const changes = marks.flatMap(changeOf);
  if (changes.length === 0) return view;
  if (view.view === "environment") return { ...view, ...withPendingChanges(view, changes) };
  if (view.view === "canvas") {
    attachCompactDefaults(view.settings, view.service_defaults, view.services.services);
    const settings = withPendingChanges(view.settings, changes);
    const { diff, services } = projectPendingCanvasDiff(view, settings, changes);
    return { ...view, settings, diff, services };
  }
  if (view.view === "services") return { ...view, ...projectPendingServices(view, changes) };
  if (view.view === "diff") return { ...view, ...projectPendingDiff(view, changes) };
  return view;
}

const isSecret = Schema.is(Schema.Struct({ secret: Schema.Unknown }));

/**
 * Shows pending edits over an Environment view, in order: a set as its value on its row (a new variable adds its row),
 * an unset as the row's default. A secret shows as reads show it. Renames and patches wait for the Store's answer.
 */
export function withPendingChanges(view: EnvironmentView, changes: readonly Change[]): EnvironmentView {
  if (changes.length === 0) return view;
  const settings = view.settings.map((row) => ({ ...row }));
  for (const change of changes) {
    if (change.op === "patch" || change.op === "rename") continue;
    let row = settings.find((candidate) => candidate.path === change.path);
    if (!row && change.op === "set") {
      const compact = compactSettingDefault(view, change.path);
      settings.push(row = {
        path: change.path,
        value: null,
        default: compact?.default ?? null,
        apply: compact?.apply ?? "staged",
      });
    }
    if (!row) continue;
    const value = change.op === "set" ? change.value : row.default;
    // Keeping a secret (`{"secret": true}`) keeps what it shows, a value or none.
    row.value = !isSecret(value) ? value : value.secret === true && isSecret(row.value) ? row.value : { secret: true };
  }
  return copyCompactDefaults(view, { ...view, settings });
}
