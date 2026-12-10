import { useMutationState, type Mutation, type MutationFilters, type QueryClient } from "@tanstack/react-query";
import type { BatchCommand, Change, ConfigCommand, ConfigView, DiscardTarget, EnvironmentRef, EnvironmentView } from "@ployz/sdk";
import { Schema } from "effect";
import { storedHostname } from "./store-hostname";
import { commandEnvironments } from "./store.contract";
import { sameEnvironmentRef } from "./environment-ref";
import { attachCompactDefaults, compactSettingDefault, copyCompactDefaults } from "./store-services";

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
      { mark: "leaving", environment: command.environment, scope: { path: command.path, target: command.target ?? "head" } },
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
 * they haven't read.
 */
export function reviewMoving(queryClient: QueryClient, organizationSlug: string, environment: EnvironmentRef, since: number): boolean {
  return queryClient.getMutationCache().findAll({ mutationKey: ["store-write", organizationSlug] }).some((mutation) => {
    const command = commandOf(mutation);
    return command !== undefined && movesReview(command, environment) && (mutation.state.status === "pending" || mutation.mutationId > since);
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

/**
 * `view` with the literal edits of `marks` echoed: a set value on its own row and an unset row at its default.
 * Nothing derived: a rename, the review, counts, pink, references and dependents wait for the Store's rows in the
 * write's answer.
 */
export function showPending<V extends ConfigView>(view: V, marks: readonly Mark[]): V {
  if (view.view === "environment") return { ...view, ...withPendingChanges(view, marks.flatMap(changeOf)) };
  if (view.view === "canvas") {
    const changes = marks.flatMap(changeOf);
    if (changes.length === 0) return view;
    attachCompactDefaults(view.settings, view.service_defaults, view.services.services);
    return { ...view, settings: withPendingChanges(view.settings, changes) };
  }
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
