import "@tanstack/react-start/server-only";
import type { ConfigCommand, ConfigCommitted, ConfigQuery, ConfigTrusted, ConfigView, ConfigWritten, DeploymentSummary, EnvironmentRef as StoreEnvironmentRef, PullRequestRef, SystemEvent } from "@ployz/sdk";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { gatherDomainEvidence, systemDomainEvidence } from "#/modules/config-store/domain-evidence.server";
import { gatherGitEvidence } from "#/modules/config-store/git-evidence.server";
import { gatherPreviewHomes, gatherSigners, observeHomes } from "#/modules/config-store/preview-evidence.server";
import { gatherRunning } from "#/modules/config-store/running-evidence.server";
import { withGithub } from "#/modules/config-store/store-freshness.server";
import { connectionsLoader, gatherUnanswered, gatherVolumeEvidence, systemVolumeEvidence } from "#/modules/config-store/volume-evidence.server";
import type { Actor } from "#/modules/identity/actor";
import { user } from "#/modules/identity/tables";
import { resolvePreferredBuilders } from "#/modules/config-store/preferred-builder.server";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { cancelDeploymentOwedRuns } from "#/modules/config-store/store-github-builds.server";
import { githubMembers } from "#/modules/config-store/store-sources.server";
import { freshImages } from "#/modules/config-store/store-images.server";
import { commandEnvironments, isResealPending, MAX_SHOWN_VIEWS } from "#/modules/config-store/store.contract";
import { StoreRefused } from "#/lib/refusal";
import {
  serviceDomainResourceId,
  syncServiceDomainNotifications,
} from "#/modules/cluster-domain/domain-attention-notifications.server";
import { resolveByResource, resolveNotificationsByPrefix } from "#/modules/notifications/notifications.server";
import { type Access, requireAccess } from "#/modules/organization/access.server";
import type { Permission } from "#/modules/organization/permissions";
import { answerForSupport } from "#/modules/support-access/support-view";
import { sendInngestEvent } from "#/modules/inngest/client";
import { variablesResealRequested } from "#/modules/sealing/sealing.events";
import { type ConfigDeploymentAdmittedEventData, type DeploymentTrigger, configDeploymentAdmitted, configSweepRequested, createConfigDeploymentStartedEvent, createConfigPrCheckRequestedEvent } from "#/modules/config-store/config-store.events";
import { currentChangeCursor } from "#/collections/change-log/change-log.server";
import { Database } from "#/server/database.server";
import { countOrganizationMachines } from "#/modules/runtime/connections.server";
import { runsPloyz03 } from "#/modules/runtime/daemon-compat";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { readClusterSealing } from "#/modules/sealing/cluster-sealing.server";
import { type EnvironmentResourceIds, pruneDiscardedCanvasGroups } from "#/modules/canvas/canvas-groups.server";
import type { StoreAnswer, StoreWriteResult, StoreCall, StoreRead, StoreResult, ViewAnswer } from "./store.contract";
import { environmentKey } from "./environment-ref";
import { TRASH_SECONDS } from "./store-trash";

/** One view Cloud reads for itself, with no evidence: its own lookups, such as a Deployment's Namespace for its logs. */
export const readStore = <Q extends ConfigQuery>(organizationId: string, query: Q) =>
  Effect.flatMap(cloudStore, (store) => storeTry(() => store.read(organizationId, query))).pipe(
    Effect.withSpan("ConfigStore.read"),
  );

/** The commands that admit Deployments: Cloud's worker runs them, and the Store refuses one nothing could run. */
const ADMITS: ReadonlySet<ConfigCommand["command"]> = new Set(["admit", "start", "remove", "deploy_preview"]);

/**
 * Hand an admitted or started Deployment to Cloud's worker. A replayed admission sends the same event, which Inngest
 * drops, so a retried request starts one run; a start always sends. A failed send is logged: the admission stands,
 * and a minute later Cloud hands it over again (`createRedispatchStoreDeployments`).
 */
const dispatchAdmitted = Effect.fn("ConfigStore.dispatchAdmitted")(function* (
  organizationId: string,
  written: ConfigWritten,
  started: boolean,
) {
  for (const data of admittedEvents(organizationId, written, "user")) {
    const event = started ? createConfigDeploymentStartedEvent(data) : configDeploymentAdmitted.create(data);
    yield* sendInngestEvent(event).pipe(
      Effect.catchTag("InngestEventSendError", (error) =>
        Effect.logWarning("An admitted Deployment waits to be handed over again: Cloud couldn't hand it to its worker.", { data, error })),
    );
  }
});

/** The Deployments a write admitted: one admitted or started, those an automation admitted, or a removal's first ones. */
function admittedBy(written: ConfigWritten): DeploymentSummary[] {
  switch (written.written) {
    case "deployment": return [written];
    case "automated": return written.admitted.map((auto) => auto.deployment);
    case "removal": return written.removal === "removing" ? written.left.flatMap((left) => left.deployment ?? []) : [];
    default: return [];
  }
}

/**
 * The Deployments a write admitted, for Cloud's worker. A removal with nothing on a Server applied at admission: no
 * worker runs it.
 */
export function admittedEvents(organizationId: string, written: ConfigWritten, trigger: DeploymentTrigger): ConfigDeploymentAdmittedEventData[] {
  return admittedBy(written).filter((summary) => summary.status !== "applied")
    .map((summary) => ({ organizationId, environmentId: summary.environment_id, deploymentId: summary.id, trigger }));
}

/**
 * Ask for the check of each of `pulls` to be published again, after a write or a Deployment that may move it: the
 * Store names them. A failed request is logged: the pull request's next event publishes it anyway.
 */
export const requestChecks = Effect.fn("ConfigStore.requestChecks")(function* (organizationId: string, pulls: readonly PullRequestRef[]) {
  if (pulls.length === 0) return;
  yield* sendInngestEvent(pulls.map((pull) => createConfigPrCheckRequestedEvent({ organizationId, repositoryId: pull.repository_id, number: pull.number }))).pipe(
    Effect.catch((error) => Effect.logWarning("The PR checks were not requested.", { organizationId, error })),
  );
});

/** Who a user's write is by, as the Store records it (a Deployment's `admitted_by`): their name, else email. */
export const principalFor = Effect.fn("ConfigStore.principalFor")(function* (userId: string | null) {
  if (userId === null) return null;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ name: user.name, email: user.email }).from(user).where(eq(user.id, userId)).limit(1);
  return row === undefined ? null : row.name || row.email;
});

/**
 * Which events can admit a Deployment, and so need to know which Servers hold the data a Save accepted losing, and
 * who the members are: a trusted pull request's head deploys only while its author is one, unless a bot opened it from
 * the repository itself.
 */
const deploys = {
  branch_head: true, check_suite: true, pull_request: true, sweep: false, cluster_forgotten: false, volume_resized: false, volume_restored: false, tag_observed: false,
} satisfies Record<SystemEvent["event"], boolean>;

/** Which events can open or close a preview: a pull request's, and the sweep that moves one off a Server that left. */
const places = {
  branch_head: false, check_suite: false, pull_request: true, sweep: true, cluster_forgotten: false, volume_resized: false, volume_restored: false, tag_observed: false,
} satisfies Record<SystemEvent["event"], boolean>;

/**
 * Something Cloud observed, told to the Organization's Store with how many Servers could run what it admits, the
 * hostnames other Namespaces publish, and, for an event that can deploy, which Servers hold the data a Save accepted
 * losing and who the members are.
 */
export const storeSystem = Effect.fn("ConfigStore.system")(function* (organizationId: string, event: SystemEvent) {
  const store = yield* cloudStore;
  const servers = yield* countOrganizationMachines(organizationId);
  const domains = yield* systemDomainEvidence(organizationId);
  const volumes = deploys[event.event]
    ? yield* systemVolumeEvidence(yield* connectionsLoader(organizationId), (query) => store.read(organizationId, query))
    : undefined;
  const trusted: Pick<ConfigTrusted, "servers" | "domains" | "volumes" | "members" | "preview_homes"> = { servers, domains };
  if (volumes !== undefined) trusted.volumes = volumes;
  if (deploys[event.event]) trusted.members = yield* githubMembers(organizationId);
  // A preview's homes come with the members, since moving one opens it again for its pull request.
  const homes = places[event.event] ? yield* gatherPreviewHomes(organizationId, (query) => store.read(organizationId, query)) : undefined;
  if (homes !== undefined) Object.assign(trusted, homes);
  return yield* storeTry(() => store.system(organizationId, event, trusted));
});

/**
 * The trusted evidence `call` needs, as Cloud observes it itself: GitHub's for repository Services, what Cloud observes
 * of domains, for a Save or Deploy that removes deployed Volumes what the Servers hold of them, for a full Deploy that prunes
 * which Services they run, for a removal which Servers didn't answer, for an admission or start how many Servers could run it, and for a write the Cluster's Sealing key a
 * generated secret is sealed to. Nothing here comes from the caller. Refused `unavailable` when GitHub or the Cluster Domain
 * can't answer.
 */
const cachedRuntimeRows = (organizationId: string) => Effect.cached(firstRuntimeRows(organizationId));

type GatherShared = {
  readonly connections: Effect.Success<ReturnType<typeof connectionsLoader>>;
  readonly frame: Effect.Success<ReturnType<typeof cachedRuntimeRows>>;
};

export const gatherTrusted = Effect.fn("ConfigStore.gatherTrusted")(function* (
  organizationId: string, call: StoreCall, read: StoreRead, shared?: GatherShared,
) {
  const connections = shared?.connections ?? (yield* connectionsLoader(organizationId));
  const frame = shared?.frame ?? (yield* cachedRuntimeRows(organizationId));
  // An admission or start carries how many Servers the Organization has enrolled, so the Store refuses one nothing could run.
  const admits = call.operation === "write" && ADMITS.has(call.command.command);
  // A preview deploys only a member's pull request, on a Server that can hold one. The previews view names the
  // members too, but asks no Server: it refreshes as the Store changes. A preview rule's draft lists every Server that
  // can hold one, even before the Organization uses previews.
  const deploysPreview = call.operation === "write" && call.command.command === "deploy_preview";
  const listsPreviews = call.operation === "read" && call.query.query === "previews";
  const drafts = call.operation === "read" && call.query.query === "preview_rule";
  // A preview rule is kept, and a commit approval deploys a preview, only once a key the Servers trust signed it.
  const signs = call.operation === "write" && (
    (call.command.command === "set_pr_plan" && call.command.preview_rule != null)
    || (call.command.command === "deploy_preview" && call.command.approval != null));
  const gathered = yield* Effect.all({
    git: Effect.result(gatherGitEvidence(organizationId, call, read).pipe(
      Effect.catchTag("GithubObservationError", () =>
        Effect.fail(new StoreRefused({ code: "unavailable", message: "GitHub didn't answer; retry.", details: null }))),
    )),
    domains: Effect.result(gatherDomainEvidence(organizationId, call, read, { frame }).pipe(
      Effect.catchTag("HostedDnsError", () => Effect.fail(new StoreRefused({
        code: "unavailable", message: "Cloud couldn't reserve the Cluster Domain; try again.", details: null,
      }))),
    )).pipe(Effect.uninterruptible),
    volumes: gatherVolumeEvidence(connections, call, read).pipe(
      Effect.flatMap((volumes) => Effect.map(gatherUnanswered(connections, call, volumes), (unanswered) => ({ volumes, unanswered }))),
    ),
    running: gatherRunning(connections, call),
    servers: admits ? countOrganizationMachines(organizationId) : Effect.undefined,
    members: deploysPreview || listsPreviews ? githubMembers(organizationId) : Effect.undefined,
    homes: deploysPreview ? gatherPreviewHomes(organizationId, read) : drafts ? observeHomes(organizationId) : Effect.undefined,
    signers: signs ? gatherSigners(organizationId) : Effect.undefined,
    sealing: call.operation === "write" ? readClusterSealing(organizationId) : Effect.undefined,
    legacy: admits ? frame.pipe(
      Effect.map((rows) => rows?.machines.some(({ machine }) => runsPloyz03(machine.runtime)) ?? false),
      Effect.orElseSucceed(() => false),
    ) : Effect.succeed(false),
  }, { concurrency: "unbounded" });
  const git = yield* Effect.fromResult(gathered.git);
  const domains = yield* Effect.fromResult(gathered.domains);
  const { volumes: { volumes, unanswered }, running, servers, members, homes, signers, sealing, legacy } = gathered;
  const trusted: ConfigTrusted = { ...git, domains, runs_signed: !legacy };
  // Values the Store seals itself go where the browser's do: to the recipient key once the Cluster activated.
  if (sealing?.state === "ready") trusted.sealing = { publicKey: sealing.publicKey };
  if (sealing?.state === "no_server" && !("awaitsRecovery" in sealing)) trusted.awaits_server = true;
  if (volumes !== undefined) trusted.volumes = volumes;
  if (unanswered !== undefined) trusted.unanswered = unanswered;
  if (running !== undefined) trusted.running = running;
  if (servers !== undefined) trusted.servers = servers;
  if (members !== undefined) trusted.members = members;
  if (homes !== undefined) trusted.preview_homes = homes.preview_homes;
  if (signers !== undefined) trusted.signers = signers;
  return trusted;
});

const readEnvironmentResourceIds = Effect.fn("ConfigStore.readEnvironmentResourceIds")(function* (
  organizationId: string,
  environment: StoreEnvironmentRef,
) {
  const store = yield* cloudStore;
  const [servicesView, volumesView, configsView] = yield* Effect.all([
    storeTry(() => store.read(organizationId, { query: "services", environment })),
    storeTry(() => store.read(organizationId, { query: "volumes", environment })),
    storeTry(() => store.read(organizationId, { query: "configs", environment })),
  ], { concurrency: "unbounded" });
  return {
    services: new Set(servicesView.services.map((service) => service.id)),
    volumes: new Set(volumesView.volumes.map((volume) => volume.id)),
    configs: new Set(configsView.configs.map((config) => config.id)),
  } satisfies EnvironmentResourceIds;
});

/** What a committed write leaves Cloud to do: cancel the GitHub runs a cancelled Deployment owes, run an admitted one, recheck PRs. */
const afterWrite = Effect.fn("ConfigStore.afterWrite")(function* (
  organizationId: string,
  command: ConfigCommand,
  written: ConfigCommitted,
  beforeDiscard: EnvironmentResourceIds | null = null,
) {
  // The cancel ended its GitHub builds in its own write, owing each run Cloud dispatched a cancel.
  if (command.command === "cancel") {
    yield* cancelDeploymentOwedRuns(command.deployment).pipe(
      Effect.catch((error) => Effect.logWarning("Could not stop a cancelled Deployment's GitHub builds.", error)),
    );
  }
  // An admitted (or retried) or started Deployment goes to Cloud's worker, whoever asked, as do a removal's first ones
  // and an approved pull request's.
  if (ADMITS.has(command.command)) {
    yield* dispatchAdmitted(organizationId, written, command.command === "start");
  }
  if (command.command === "remove_domain" && written.written === "domain") {
    if (written.domain.hostname !== null) {
      yield* resolveByResource(organizationId, "domain", serviceDomainResourceId(written.environment.id, written.domain.hostname));
    }
    if (written.domain.kind === "generated") {
      yield* resolveByResource(organizationId, "domain", serviceDomainResourceId(written.environment.id, written.domain.prefix));
    }
  } else if (written.written === "deployment" && written.remove && written.status === "applied") {
    yield* resolveByResource(organizationId, "environment", written.environment_id);
    yield* resolveNotificationsByPrefix(organizationId, `deploy-failed:${written.environment_id}`);
    yield* resolveNotificationsByPrefix(organizationId, `domain-attention:${written.environment_id}`);
  } else if (written.written === "removal" && written.removal === "removing") {
    for (const left of written.left) {
      if (left.deployment?.status === "applied") {
        yield* resolveByResource(organizationId, "environment", left.deployment.environment_id);
        yield* resolveNotificationsByPrefix(organizationId, `deploy-failed:${left.deployment.environment_id}`);
        yield* resolveNotificationsByPrefix(organizationId, `domain-attention:${left.deployment.environment_id}`);
      }
    }
  }
  if (command.command === "discard" && written.written === "discarded" && beforeDiscard !== null) {
    const environment = { project: written.environment.project, environment: written.environment.name };
    const after = yield* readEnvironmentResourceIds(organizationId, environment);
    const discarded: EnvironmentResourceIds = {
      services: new Set([...beforeDiscard.services].filter((id) => !after.services.has(id))),
      volumes: new Set([...beforeDiscard.volumes].filter((id) => !after.volumes.has(id))),
      configs: new Set([...beforeDiscard.configs].filter((id) => !after.configs.has(id))),
    };
    if (discarded.services.size > 0 || discarded.volumes.size > 0 || discarded.configs.size > 0) {
      yield* pruneDiscardedCanvasGroups(organizationId, written.environment.id, discarded);
    }
  }
  const sweepOwed = written.written === "deployment" ? written.remove && written.status === "applied"
    : written.written === "removal" ? written.removal === "removing" && written.left.some((left) => left.deployment?.status === "applied")
    : written.written === "automated" ? written.closing.length > 0
    : command.command === "set_pr_plan" && command.preview_rule != null;
  if (sweepOwed) yield* sendInngestEvent(configSweepRequested.create({ organizationId }));
  yield* requestChecks(organizationId, written.checks);
});

/**
 * One Store read or write by user `userId` (null: Cloud itself) as `organizationId`: the answer, or the Store's refusal verbatim. It first
 * gathers the trusted evidence the call needs (`gatherTrusted`); `gate` is what a human approved and which Deploys ask, which only a CLI
 * or agent write in an Organization that asks before destructive actions carries. Anything else (the Store failing to open, a broken
 * binding) is a defect.
 */
export const callStore = <C extends StoreCall>(
  organizationId: string,
  userId: string | null,
  asked: C,
  gate: Pick<ConfigTrusted, "approval" | "asks" | "permissions" | "environment" | "from_cli"> & Partial<Pick<ConfigTrusted, "domains" | "agent">> = { approval: "not_required" },
  shared?: GatherShared,
) => Effect.gen(function* () {
  const store = yield* cloudStore;
  const read: StoreRead = (query) => store.read(organizationId, query);
  return yield* Effect.gen(function* () {
    // Every surface's edit passes here, so a Server named as a Preferred Builder reaches the Store as its Machine ID.
    const call: StoreCall = asked.operation === "write"
      ? { operation: "write", command: yield* resolvePreferredBuilders(organizationId, asked.command) }
      : asked;
    const trusted: ConfigTrusted = { ...yield* gatherTrusted(organizationId, call, read, shared), ...gate };
    // Who acts by their immutable id: a Deployment is their own by it, never by name, which may repeat.
    if (userId !== null) {
      trusted.user = userId;
      trusted.trash = TRASH_SECONDS;
    }
    if (call.operation === "read") {
      const query = call.query;
      if (query.query !== "sources") {
        const value = yield* storeTry(() => store.read(organizationId, query, trusted));
        if (value.view === "domains" || value.view === "domain") {
          const domains = value.view === "domains" ? value.domains : [value.domain];
          const servicesByName = yield* Effect.cached(
            storeTry(() => read({
              query: "services",
              environment: { project: value.environment.project, environment: value.environment.name },
            })).pipe(
              Effect.map((view) => new Map(view.services.map((service) => [service.name, service.id]))),
              Effect.catch(() => Effect.succeed(new Map<string, string>())),
            ),
          );
          yield* syncServiceDomainNotifications(organizationId, value.environment, domains, {
            resolveServiceId: (serviceName) => Effect.map(servicesByName, (byName) => byName.get(serviceName) ?? null),
          }).pipe(
            Effect.catchCause((cause) => Effect.logWarning("Could not sync domain attention notifications.", cause)),
          );
        }
        return { ok: true, value };
      }
      const readSources = storeTry(() => store.read(organizationId, query, trusted));
      return { ok: true, value: yield* withGithub(organizationId, yield* freshImages(store, organizationId, readSources)) };
    }
    // Cloud sends every user's set, so a write by a user with none named is a defect, never a grant.
    if (userId !== null && gate.permissions === undefined) return yield* Effect.die("A user's Store write names no permissions");
    const principal = yield* principalFor(userId).pipe(Effect.orDie);
    const beforeDiscard = call.command.command === "discard"
      ? yield* readEnvironmentResourceIds(organizationId, call.command.environment).pipe(
          Effect.catchCause(() => Effect.succeed<EnvironmentResourceIds | null>(null)),
        )
      : null;
    const written = yield* storeTry(() => store.write(organizationId, call.command, trusted, principal));
    // The write committed: nothing after it may answer as its refusal. What failed is logged; sweeps redo it.
    yield* afterWrite(organizationId, call.command, written, beforeDiscard).pipe(
      Effect.catchCause((cause) => Effect.logWarning("Cloud's follow-up to a committed Store write failed.", cause)),
    );
    return { ok: true, value: written };
  }).pipe(
    // SAFETY: a read answers its query's view, a write what it wrote.
    Effect.map((result) => result as StoreResult<StoreAnswer<C>>),
    Effect.catchTag("StoreRefused", (error) => Effect.gen(function* () {
      // A Deploy waits for the reseal of a Legacy value: ask for it now rather than at the next worker start.
      if (isResealPending(error.refusal)) {
        yield* sendInngestEvent(variablesResealRequested.create({ organizationId })).pipe(
          Effect.catchCause((cause) => Effect.logWarning("A reseal request for a refused Deploy failed.", cause)),
        );
      }
      return { ok: false, refusal: error.refusal } satisfies StoreResult<never>;
    })),
  );
}).pipe(Effect.withSpan("ConfigStore.call"));

/** A Store call by `by` (null: Cloud itself), with the permissions and Environment its access carries. */
export const callStoreBy = <C extends StoreCall>(organizationId: string, by: Access | null, call: C) => by === null
  ? callStore(organizationId, null, call)
  : callStore(organizationId, by.userId, call, { approval: "not_required", permissions: by.permissions, environment: by.environment });

/**
 * The dashboard's way into the Store: one read or write as `actor`, in the Organization named by `organizationSlug`
 * when the actor is a member of it (the same Organization gate as the Org Store's reads).
 */
export const callStoreAsMember = <C extends StoreCall>(actor: Actor, organizationSlug: string, call: C) => Effect.gen(function* () {
  const access = yield* requireAccess(actor, organizationSlug, "project:read");
  return yield* callStoreWith(access, actor, call);
}).pipe(Effect.withSpan("ConfigStore.callAsMember"));

/** Several Store views in one request, sharing access check, connections loader, and cached runtime frame. */
export const readStoreBatchAsMember = (actor: Actor, organizationSlug: string, queries: readonly ConfigQuery[]) => Effect.gen(function* () {
  const access = yield* requireAccess(actor, organizationSlug, "project:read");
  if (queries.length === 0) return [] satisfies StoreResult<ConfigView>[];
  const organizationId = access.organization.id;
  const connections = yield* connectionsLoader(organizationId);
  const frame = yield* cachedRuntimeRows(organizationId);
  const shared: GatherShared = { connections, frame };
  return yield* Effect.all(
    queries.map((query) => callStoreWith(access, actor, { operation: "read", query }, shared)),
    { concurrency: "unbounded" },
  );
}).pipe(Effect.withSpan("ConfigStore.readBatchAsMember"));

const callStoreWith = <C extends StoreCall>(access: Access, actor: Actor, call: C, shared?: GatherShared) =>
  Effect.map(callStore(access.organization.id, actor.userId, call, { approval: "not_required", permissions: access.permissions, environment: access.environment }, shared), (result) =>
    access.kind === "support" ? answerForSupport(call, result, access.shows) : result);

/**
 * The dashboard's write: `command` as `actor`, answered with the views the tab shows of the Environments it reads or
 * writes (`shows`), each read after the commit exactly as the tab's own read of it, so every view it moved arrives with
 * the write. A query of another Environment, past `MAX_SHOWN_VIEWS`, or whose reread fails, is dropped; the tab refetches those.
 */
export const writeStoreAsMember = (actor: Actor, organizationSlug: string, command: ConfigCommand, shows: readonly ConfigQuery[] = []) => Effect.gen(function* () {
  const access = yield* requireAccess(actor, organizationSlug, writePermission(command), "store");
  const result = yield* callStoreWith(access, actor, { operation: "write", command });
  if (!result.ok) return result satisfies StoreWriteResult;
  // Taken after the write commits and before the rereads start: every transaction strictly below this
  // horizon is already visible to the rereads below, so its later SSE echo can be skipped.
  const changeCursor = yield* currentChangeCursor().pipe(
    Effect.map((horizon) => {
      const covered = Number(horizon) - 1;
      return Number.isSafeInteger(covered) && covered >= 0 ? covered : undefined;
    }),
    Effect.catch(() => Effect.succeed(undefined)),
  );
  const keys = new Set(commandEnvironments(command).map(environmentKey));
  const asked = shows.filter((query) => queryEnvironments(query).some((ref) => keys.has(environmentKey(ref)))).slice(0, MAX_SHOWN_VIEWS);
  // The write committed, so a reread that fails (a database read its evidence needs) only drops that view's answer.
  const answers = yield* Effect.forEach(asked, (query) =>
    callStoreWith(access, actor, { operation: "read", query }).pipe(
      Effect.map((answer): ViewAnswer[] => [{ query, result: answer }]),
      Effect.catchCause((cause) => Effect.logWarning("A view reread after a committed write failed; the tab refetches it.", cause).pipe(
        Effect.as<ViewAnswer[]>([]),
      )),
    ),
  { concurrency: SHOWN_VIEW_READS });
  const written: StoreWriteResult = { ...result, answers: answers.flat() };
  if (changeCursor !== undefined) written.changeCursor = changeCursor;
  return written;
}).pipe(Effect.map((answer): StoreWriteResult => answer), Effect.withSpan("ConfigStore.writeAsMember"));

export const writePermission = (command: ConfigCommand): Permission => {
  if (command.command === "set_environment_asks") return "environments:approvals";
  if (command.command === "set_build_order") return "org:settings";
  if (command.command === "name_region") return "servers:operate";
  if (command.command === "deploy_preview" || command.command === "close_preview") return "changes:deploy";
  if (command.command === "delete_now") return "trash:delete";
  if (command.command !== "remove") return "changes:stage";
  return command.environment == null ? "project:delete" : "environment:delete";
};

const SHOWN_VIEW_READS = 4;

function queryEnvironments(query: ConfigQuery): StoreEnvironmentRef[] {
  if (query.query === "sync") return query.into ? [query.from, query.into] : [query.from];
  return "environment" in query && query.environment ? [query.environment] : [];
}
