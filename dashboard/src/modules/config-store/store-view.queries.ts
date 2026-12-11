/** @data-source remote: one bounded Config Store view per query (an Environment's Settings, its diff or plan, a Deployments page, one Deployment), prefetched by loaders; the change stream refetches the views each Store table family backs; a domains view polls every 30s while a domain is setting up or needs DNS (certificates and DNS change without a Store write); an in-flight Deployment polls every 5s in case the stream missed its progress; the sources view polls every 60s, since a push no Deploy follows changes no Store table; this tab's pending edits show over it until they commit */
import { hashKey, infiniteQueryOptions, queryOptions, replaceEqualDeep, useQueries, useSuspenseInfiniteQuery, useSuspenseQueries, type Query, type QueryClient } from "@tanstack/react-query";
import type {
  AppliedQuery, BuildLogQuery, CanvasQuery, ConfigCommand, ConfigItemQuery, ConfigQuery, ConfigsQuery, ConfigView, HistoryAction, DeploymentQuery, DeploymentsQuery,
  DiffQuery, DomainsQuery, EnvironmentQuery, EnvironmentRef, EnvironmentsQuery, NamespaceQuery,
  ProjectsQuery, RemovalsQuery, RuleQuery, ServicesQuery, SyncQuery, TemplatePlanQuery, TrashQuery, VolumesQuery,
} from "@ployz/sdk";
import { Schema } from "effect";
import type { CollectionScope } from "#/collections/scope";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { storeViewRefreshedBy, type StoreViewName } from "./store.change-sources";
import { readStoreViewServerFn, readStoreViewsBatchServerFn } from "./store.functions";
import { MAX_BATCH_READ_VIEWS, MAX_SHOWN_VIEWS, StoreQuery, type StoreResult, type StoreViewOf, type ViewAnswer, viewOf } from "./store.contract";
import { usePendingMarks, showPending } from "./store-pending";
import { environmentKey } from "./environment-ref";
import { attachCompactDefaults } from "./store-services";

/** How often a domains view rereads while a domain is still setting up or waits on the user's DNS. */
const DOMAIN_POLL_MS = 30_000;

/** How often a Deployment view rereads while it may still run or clean up, in case the change stream missed its progress. */
const DEPLOYMENT_POLL_MS = 5_000;

const SOURCES_POLL_MS = 60_000;

/** A domains view with a domain that time, Ployz or the user's DNS will move on: certificates, DNS, the Cluster Domain. */
function settling(result: StoreResult<ConfigView> | undefined) {
  return result?.ok === true && result.value.view === "domains"
    && result.value.domains.some((domain) => domain.status !== "ready" && domain.action?.type !== "deploy");
}

function pollEvery(result: StoreResult<ConfigView> | undefined) {
  if (settling(result)) return DOMAIN_POLL_MS;
  if (result?.ok === true && result.value.view === "sources") return SOURCES_POLL_MS;
  const running = result?.ok === true && result.value.view === "deployment" && (result.value.in_flight || result.value.cleanup === "pending");
  return running ? DEPLOYMENT_POLL_MS : false;
}

export const storeViewPrefix = (organizationSlug: string) => ["store-view", organizationSlug] as const;

/**
 * One bounded Store view: an Environment's Settings, its diff or plan, one page of its Deployments, one Deployment.
 * A refusal (`not_found`, `ambiguous`) is the view's answer, not a failed read; a busy Store (`unavailable`) is a
 * failed read. The Organization change stream refetches it when a table behind it changes; only a settling domains
 * view and a Deployment that runs or cleans up poll.
 */
export function storeViewOptions<Q extends ConfigQuery>(organizationSlug: string, scope: CollectionScope, query: Q) {
  // No abort signal: a page's loader awaits this same read, and a signal lets any unmounting watcher cancel it under the loader.
  const queryFn = async () => {
    const result = await readView(organizationSlug, query);
    // A busy Store is a failed read, retried; the view keeps its last answer.
    if (!result.ok && result.refusal.code === "unavailable") throw new Error(result.refusal.message);
    return result;
  };
  return queryOptions({
    queryKey: [...storeViewPrefix(organizationSlug), scope.sessionId, scope.userId, query] as const,
    staleTime: Infinity,
    refetchInterval: (cached) => pollEvery(cached.state.data),
    structuralSharing: keepNewer,
    queryFn,
  });
}

/** Reads `query`'s view: the Store answers each query kind with the view of the same name. */
async function readView<Q extends ConfigQuery>(organizationSlug: string, query: Q, signal?: AbortSignal): Promise<StoreResult<StoreViewOf<Q>>> {
  const result = await readStoreViewServerFn({ data: { organizationSlug, query }, signal });
  if (!result.ok) return result;
  const view = viewOf<Q["query"]>(result.value, query);
  if (view === undefined) throw new Error(`The Store answered a ${query.query} query with a ${result.value.view} view.`);
  return { ok: true, value: view };
}

/**
 * Prefetches bounded Store views, batching 2+ uncached/stale views into one server round trip.
 * Never throws: page boundaries own errors when they read each view.
 */
export async function seedStoreViews(organizationSlug: string, scope: CollectionScope, queries: readonly ConfigQuery[]) {
  const seen = new Set<string>();
  const uncached: Array<{ query: ConfigQuery; options: ReturnType<typeof storeViewOptions> }> = [];
  for (const query of queries) {
    const options = storeViewOptions(organizationSlug, scope, query);
    const hash = hashKey(options.queryKey);
    if (seen.has(hash)) continue;
    seen.add(hash);
    const cached = scope.queryClient.getQueryCache().find({ queryKey: options.queryKey, exact: true });
    const readyOrFetching = cached !== undefined && (
      cached.state.fetchStatus === "fetching"
      || (cached.state.data !== undefined && !cached.isStale())
    );
    if (!readyOrFetching) uncached.push({ query, options });
  }
  if (uncached.length === 0) return;
  const single = uncached[0];
  if (uncached.length === 1 && single) {
    await scope.queryClient.prefetchQuery(single.options);
    return;
  }
  try {
    for (let offset = 0; offset < uncached.length; offset += MAX_BATCH_READ_VIEWS) {
      const slice = uncached.slice(offset, offset + MAX_BATCH_READ_VIEWS);
      const results = await readStoreViewsBatchServerFn({
        data: { organizationSlug, queries: slice.map((entry) => entry.query) },
      });
      for (let index = 0; index < slice.length; index += 1) {
        const entry = slice[index];
        const result = results[index];
        if (!entry || !result) continue;
        // Skip `unavailable` refusals so the view retries normally when read.
        if (!result.ok && result.refusal.code === "unavailable") continue;
        if (result.ok && viewOf(result.value, entry.query) === undefined) continue;
        scope.queryClient.setQueryData(entry.options.queryKey, (old) => keepNewer(old, result));
      }
    }
  } catch {
    // Match `prefetchRemote` semantics: never throw from prefetch; page boundaries own errors.
  }
}

const isStoreQuery = Schema.is(StoreQuery);

export function queryOf(query: Query): ConfigQuery | null {
  const [prefix, , , , config] = query.queryKey;
  return prefix === "store-view" && isStoreQuery(config) ? config : null;
}

/** Views with one more read queued behind the read in flight. */
const rereads = new WeakSet<Query>();

/** Highest change-log cursor already covered by a write's answers for each query. */
const answeredCursor = new WeakMap<Query, number>();

type DeferredStoreRefetch = {
  scope: CollectionScope;
  names: Set<StoreViewName>;
  maxCursor: number;
};

type OrgWriteSync = {
  inFlight: number;
  deferred: DeferredStoreRefetch | null;
};

const writeSyncByClient = new WeakMap<QueryClient, Map<string, OrgWriteSync>>();

function orgWriteSync(queryClient: QueryClient, organizationSlug: string): OrgWriteSync {
  let byOrg = writeSyncByClient.get(queryClient);
  if (!byOrg) {
    byOrg = new Map();
    writeSyncByClient.set(queryClient, byOrg);
  }
  let state = byOrg.get(organizationSlug);
  if (!state) {
    state = { inFlight: 0, deferred: null };
    byOrg.set(organizationSlug, state);
  }
  return state;
}

/**
 * Marks a Store write as in flight for `organizationSlug`. Live SSE change events arriving before `putAnswers`
 * records `answeredCursor` are buffered and flushed when the last in-flight write settles, preventing own-write
 * echo refetches while preserving concurrent remote updates.
 */
export function beginStoreWrite(queryClient: QueryClient, organizationSlug: string) {
  orgWriteSync(queryClient, organizationSlug).inFlight += 1;
}

export function endStoreWrite(queryClient: QueryClient, organizationSlug: string) {
  const state = orgWriteSync(queryClient, organizationSlug);
  state.inFlight = Math.max(0, state.inFlight - 1);
  if (state.inFlight > 0 || state.deferred === null) return;
  const { scope, names, maxCursor } = state.deferred;
  state.deferred = null;
  refetchStoreViews(organizationSlug, scope, [...names], maxCursor);
}

const SOURCE_EDIT_FIELDS = new Set(["image", "repository", "branch", "rootDir", "rootDirectory", "imageFrom", "autoDeploy", "registryCredential"]);
const DOMAIN_EDIT_FIELDS = new Set(["port", "ports", "privateDns", "domains"]);
const RULE_EDIT_FIELDS = new Set(["autoDeploy", "waitForCi", "branch", "repository", "image"]);
const PR_PLAN_EDIT_FIELDS = new Set(["repository", "source"]);

function editTouches(changes: readonly Extract<ConfigCommand, { command: "edit" }>["changes"][number][], fields: ReadonlySet<string>) {
  return changes.some((change) => change.path.split(".").some((segment) => fields.has(segment)));
}

/** Views a plain scalar `edit` cannot change: skipping them avoids external I/O (`sources`, `domains`) and unrelated refetches (`environments`, `pr_plans`). */
function unaffectedByCommand(config: ConfigQuery, command?: ConfigCommand): boolean {
  if (command?.command !== "edit") return false;
  switch (config.query) {
    case "sources": return !editTouches(command.changes, SOURCE_EDIT_FIELDS);
    case "domains":
    case "domain": return !editTouches(command.changes, DOMAIN_EDIT_FIELDS);
    case "deployments":
    case "deployment":
    case "numbered_deployment":
    case "build_log":
    case "versions":
    case "namespace":
    case "environments":
    case "projects":
    case "trash":
    case "open_previews": return true;
    case "pr_plans":
    case "previews":
    case "preview_rule": return !editTouches(command.changes, PR_PLAN_EDIT_FIELDS);
    case "rule": return !editTouches(command.changes, RULE_EDIT_FIELDS);
    default: return false;
  }
}

/**
 * The change stream named Store table families: refetch every view of the Organization they back. A read in flight
 * finishes, and one more read follows it, since it may predate the change. Restarting it instead never finishes
 * while changes come faster than it reads, and the Store still does each abandoned read.
 */
export function refetchStoreViews(organizationSlug: string, scope: CollectionScope, names: readonly StoreViewName[], cursor?: number) {
  if (cursor !== undefined) {
    const sync = writeSyncByClient.get(scope.queryClient)?.get(organizationSlug);
    if (sync && sync.inFlight > 0) {
      if (sync.deferred === null) {
        sync.deferred = { scope, names: new Set(names), maxCursor: cursor };
      } else {
        sync.deferred.scope = scope;
        for (const name of names) sync.deferred.names.add(name);
        if (cursor > sync.deferred.maxCursor) sync.deferred.maxCursor = cursor;
      }
      return;
    }
  }
  const filters = {
    queryKey: storeViewPrefix(organizationSlug),
    predicate: (query: Query) => {
      const config = queryOf(query);
      if (config === null || !storeViewRefreshedBy[config.query].some((name) => names.includes(name))) return false;
      if (cursor !== undefined) {
        const covered = answeredCursor.get(query);
        if (covered !== undefined && covered >= cursor) return false;
      }
      return true;
    },
  };
  for (const query of scope.queryClient.getQueryCache().findAll({ ...filters, fetchStatus: "fetching" })) {
    const reading = query.promise;
    if (reading === undefined || rereads.has(query)) continue;
    rereads.add(query);
    // The reread follows a failed read too; the failure shows on the query itself.
    void reading.catch(() => undefined).finally(() => {
      rereads.delete(query);
      void scope.queryClient.invalidateQueries({ queryKey: query.queryKey, exact: true }, { cancelRefetch: false });
    });
  }
  void scope.queryClient.invalidateQueries(filters, { cancelRefetch: false });
}

/** Whether a cached view reads the Environment: its own views, and a Sync's from either side. */
function isOfEnvironment(query: Query, key: string) {
  const config = queryOf(query);
  if (config?.query === "sync") return [config.from, config.into].some((side) => side && environmentKey(side) === key);
  return config !== null && "environment" in config && environmentKey(config.environment) === key;
}

/**
 * The views this tab shows of a write's Environments, newest read first (cap `MAX_SHOWN_VIEWS`): the write's answer
 * carries each, read after it committed. Only views with an observer are shown; the rest are invalidated.
 */
export function shownQueries(queryClient: QueryClient, organizationSlug: string, keys: ReadonlySet<string> | null, command?: ConfigCommand) {
  return viewsOf(queryClient, organizationSlug, keys)
    .filter((query) => {
      if (query.getObserversCount() <= 0 || isPaged(query)) return false;
      const config = queryOf(query);
      return config !== null && !unaffectedByCommand(config, command);
    })
    .sort((a, b) => b.state.dataUpdatedAt - a.state.dataUpdatedAt)
    .flatMap((query) => queryOf(query) ?? [])
    .slice(0, MAX_SHOWN_VIEWS);
}

/**
 * Drops the views nothing shows whose answer is a refusal. A Project renamed to a name this tab saw go (a rename
 * back) would otherwise keep reading `not_found` there: views never go stale on their own, and a hidden one only
 * rereads after its stale answer has shown.
 */
export function dropHiddenRefusals(queryClient: QueryClient, organizationSlug: string) {
  queryClient.removeQueries({
    queryKey: storeViewPrefix(organizationSlug),
    predicate: (query) => queryOf(query) !== null && query.getObserversCount() === 0 && isRefusal(query.state.data),
  });
}

const isRefusal = Schema.is(Schema.Struct({ ok: Schema.Literal(false) }));

function viewsOf(queryClient: QueryClient, organizationSlug: string, keys: ReadonlySet<string> | null) {
  return queryClient.getQueryCache().findAll({ queryKey: storeViewPrefix(organizationSlug) })
    .filter((query) => queryOf(query) !== null && (keys === null || [...keys].some((key) => isOfEnvironment(query, key))));
}

/** A paged list (Deployments) caches pages, not one view: a write's answer can't replace it, so it is reread. */
const isPaged = (query: Query) => carriesPages(query.state.data);

const carriesPages = Schema.is(Schema.Struct({ pages: Schema.Array(Schema.Unknown) }));

/**
 * A write's answers, in every cached view of the same query, through `keepNewer`: a read already in flight is
 * cancelled first, so it can't land over them. Views of the write's Environments it didn't answer, or answered with a
 * refusal, are reread.
 */
export async function putAnswers(
  queryClient: QueryClient,
  organizationSlug: string,
  keys: ReadonlySet<string> | null,
  answers: readonly ViewAnswer[],
  changeCursor?: number,
  command?: ConfigCommand,
) {
  const answered = new Set<Query>();
  // Cover org-wide and project-wide views (e.g. `environments`, `pr_plans`) unaffected by this command
  // so our own write's SSE echo cursor does not trigger unnecessary refetches of them.
  for (const query of queryClient.getQueryCache().findAll({ queryKey: storeViewPrefix(organizationSlug) })) {
    const config = queryOf(query);
    if (config !== null && unaffectedByCommand(config, command)) {
      answered.add(query);
      if (changeCursor !== undefined) {
        const prev = answeredCursor.get(query);
        if (prev === undefined || changeCursor > prev) answeredCursor.set(query, changeCursor);
      }
    }
  }
  for (const query of viewsOf(queryClient, organizationSlug, keys)) {
    if (answered.has(query)) continue;
    const config = queryOf(query);
    const answer = answers.find((candidate) => JSON.stringify(candidate.query) === JSON.stringify(config));
    if (answer === undefined || !answer.result.ok) continue;
    answered.add(query);
    if (changeCursor !== undefined) {
      const prev = answeredCursor.get(query);
      if (prev === undefined || changeCursor > prev) answeredCursor.set(query, changeCursor);
    }
    await queryClient.cancelQueries({ queryKey: query.queryKey, exact: true });
    queryClient.setQueryData(query.queryKey, answer.result);
  }
  await invalidateViews(queryClient, organizationSlug, keys, answered);
}

/** Rereads the views of `keys` (null, every view of the Organization), except `skip`. */
export function invalidateViews(queryClient: QueryClient, organizationSlug: string, keys: ReadonlySet<string> | null, skip: ReadonlySet<Query> = new Set()) {
  const leftovers = new Set(viewsOf(queryClient, organizationSlug, keys).filter((query) => !skip.has(query)));
  return queryClient.invalidateQueries({ queryKey: storeViewPrefix(organizationSlug), predicate: (query) => leftovers.has(query) });
}

/**
 * The one revision guard: a read or a write's answer never replaces a view with an older one of the same Environment.
 * Working State's revision orders views, then a diff's Saved revision, which a publish moves alone. Nothing else is
 * ordered: a view of another Environment under the name (one deleted and recreated) replaces, and so does a Deploy's
 * progress, which no revision counts.
 */
function keepNewer<T>(old: T | undefined, next: T): T {
  if (!carriesRevision(old) || !carriesRevision(next) || old.value.environment.id !== next.value.environment.id) return replaceEqualDeep(old, next);
  const working = next.value.environment.revision - old.value.environment.revision;
  return working < 0 || (working === 0 && (next.value.saved ?? 0) < (old.value.saved ?? 0)) ? old : replaceEqualDeep(old, next);
}

const carriesRevision = Schema.is(Schema.Struct({
  ok: Schema.Literal(true),
  value: Schema.Struct({
    environment: Schema.Struct({ id: Schema.String, revision: Schema.Number }),
    saved: Schema.optional(Schema.NullOr(Schema.Number)),
  }),
}));

/** The newest Working State revision any cached view of the Environment shows. */
export function cachedRevision(queryClient: QueryClient, organizationSlug: string, key: string) {
  let latest: number | null = null;
  for (const query of queryClient.getQueryCache().findAll({ queryKey: storeViewPrefix(organizationSlug) })) {
    if (!isOfEnvironment(query, key)) continue;
    const result = query.state.data;
    const revision = carriesRevision(result) ? result.value.environment.revision : undefined;
    if (revision !== undefined && (latest === null || revision > latest)) latest = revision;
  }
  return latest;
}

const carriesCanvasDiff = Schema.is(Schema.Struct({
  ok: Schema.Literal(true),
  value: Schema.Struct({
    view: Schema.Literal("canvas"),
    diff: Schema.Struct({
      environment: Schema.Struct({ revision: Schema.Number }),
      version: Schema.String,
    }),
  }),
}));

const carriesDiff = Schema.is(Schema.Struct({
  ok: Schema.Literal(true),
  value: Schema.Struct({
    view: Schema.Literal("diff"),
    environment: Schema.Struct({ revision: Schema.Number }),
    version: Schema.String,
  }),
}));

/** The newest `diff.version` any cached `canvas` or `diff` view of the Environment holds, if any. */
export function cachedDiffVersion(queryClient: QueryClient, organizationSlug: string, environment: EnvironmentRef): string | null {
  const key = environmentKey(environment);
  let latestRevision = -1;
  let version: string | null = null;
  for (const query of queryClient.getQueryCache().findAll({ queryKey: storeViewPrefix(organizationSlug) })) {
    if (!isOfEnvironment(query, key)) continue;
    const result = query.state.data;
    const diff = carriesCanvasDiff(result) ? result.value.diff : carriesDiff(result) ? result.value : null;
    if (diff && diff.environment.revision >= latestRevision) {
      latestRevision = diff.environment.revision;
      version = diff.version;
    }
  }
  return version;
}

/** Unified canvas snapshot: compact Settings, Services, Diff, Volumes, Configs, Namespace and Rule in one Store read. */
export function canvasQuery(environment: EnvironmentRef): { query: "canvas" } & CanvasQuery {
  return { query: "canvas", environment };
}

/** An Environment's Settings (every one, defaults included): the view Service editors read and edit. */
export function environmentSettingsQuery(environment: EnvironmentRef): { query: "environment" } & EnvironmentQuery {
  return { query: "environment", environment, path: null, all: true };
}

export function appliedQuery(environment: EnvironmentRef): { query: "applied" } & AppliedQuery {
  return { query: "applied", environment };
}

/** An Environment's Services, staged removals included: what its canvas draws. */
export function servicesQuery(environment: EnvironmentRef): { query: "services" } & ServicesQuery {
  return { query: "services", environment };
}

/** The Namespace an Environment runs in: how runtime evidence names its Services (`NAMESPACE/PRIVATE_DNS`). */
export function namespaceQuery(environment: EnvironmentRef): { query: "namespace" } & NamespaceQuery {
  return { query: "namespace", environment };
}

/** What the next Deploy changes in an Environment: the pink trail on its canvas and drawers. */
export function diffQuery(environment: EnvironmentRef): { query: "diff" } & DiffQuery {
  return { query: "diff", environment };
}

/** An Environment's automatic deploy rule, beside the Saved settings a new approval of it would pin. */
export function ruleQuery(environment: EnvironmentRef): { query: "rule" } & RuleQuery {
  return { query: "rule", environment };
}

export function domainsQuery(environment: EnvironmentRef): { query: "domains" } & DomainsQuery {
  return { query: "domains", environment, service: null };
}

export function volumesQuery(environment: EnvironmentRef): { query: "volumes" } & VolumesQuery {
  return { query: "volumes", environment };
}

/** An Environment's Configs with their files (no text) and where Services mount them: the canvas's trays and nodes. */
export function configsQuery(environment: EnvironmentRef): { query: "configs" } & ConfigsQuery {
  return { query: "configs", environment };
}

export function configQuery(environment: EnvironmentRef, config: string): { query: "config" } & ConfigItemQuery {
  return { query: "config", environment, config };
}

/** The order Git builds run in for the Organization's Servers: the Builds settings. */
export function buildOrderQuery() {
  return { query: "build_order" } as const;
}

export function historyQuery(environment: EnvironmentRef, limit: number | null = null): Extract<ConfigQuery, { query: "history" }> {
  return limit === null ? { query: "history", environment } : { query: "history", environment, limit };
}

/** What taking one Saved version's `action` (or one `change` of it) would stage. */
export function historyPreviewQuery(environment: EnvironmentRef, revision: number, action: HistoryAction, change?: string): Extract<ConfigQuery, { query: "history_preview" }> {
  return { query: "history_preview", environment, revision, action, change };
}

export function projectsQuery(): { query: "projects" } & ProjectsQuery {
  return { query: "projects" };
}

export function trashQuery(): { query: "trash" } & TrashQuery {
  return { query: "trash" };
}

/** A Project's Environments: which is the Default, what each was copied from, and any removal from the Servers. */
export function environmentsQuery(project: string): { query: "environments" } & EnvironmentsQuery {
  return { query: "environments", project };
}

/** The Volumes whose data taking the Environment off the Servers deletes. */
export function removalsQuery(environment: EnvironmentRef): { query: "removals" } & RemovalsQuery {
  return { query: "removals", environment, remove: true };
}

export function deploymentQuery(id: string): { query: "deployment" } & DeploymentQuery {
  return { query: "deployment", id };
}

export function buildLogQuery(deployment: string, service: string): { query: "build_log" } & BuildLogQuery {
  return { query: "build_log", deployment, service };
}

/** What a Sync from `from` into `into` (by name) would carry, when the Store lands it: the Sync dialog's rows. */
export function syncQuery(from: EnvironmentRef, into: string): { query: "sync" } & SyncQuery {
  return { query: "sync", from, into: { project: from.project, environment: into } };
}

/** Plans a template install in `query.environment` (atomic Batch, secret slots, canvas groups, post-batch custom domains). */
export function templatePlanQuery(query: TemplatePlanQuery): { query: "template_plan" } & TemplatePlanQuery {
  return { query: "template_plan", ...query };
}

const FIRST_PAGE: string | null = null;

const deploymentsPage = (environment: EnvironmentRef, cursor: string | null): { query: "deployments" } & DeploymentsQuery =>
  ({ query: "deployments", environment, limit: null, cursor });

/**
 * An Environment's Deployments, newest first, a Store page at a time: whoever admitted them, CLI or dashboard. Keyed
 * like a Store view (its first page's query), so the change stream and a committed write refetch every loaded page.
 */
export function storeDeploymentsOptions(organizationSlug: string, scope: CollectionScope, environment: EnvironmentRef) {
  return infiniteQueryOptions({
    queryKey: [...storeViewPrefix(organizationSlug), scope.sessionId, scope.userId, deploymentsPage(environment, null)] as const,
    staleTime: Infinity,
    initialPageParam: FIRST_PAGE,
    // No loader awaits these pages, so leaving cancels the rest of a refetch.
    queryFn: async ({ pageParam, signal }) => {
      return requireView(await readView(organizationSlug, deploymentsPage(environment, pageParam), signal));
    },
    getNextPageParam: (page) => page.next_cursor,
  });
}

export function useStoreDeployments(organizationSlug: string, environment: EnvironmentRef) {
  return useSuspenseInfiniteQuery(storeDeploymentsOptions(organizationSlug, useCollectionScope(), environment));
}

/** An Environment's Deployments in flight, newest number first: the view carries them, whatever page they fall on. */
export function useInFlightDeployments(organizationSlug: string, environment: EnvironmentRef) {
  return useStoreDeployments(organizationSlug, environment).data.pages[0]?.in_flight ?? [];
}

/** A view the page can't show without: a refusal fails the route, whose error component words it. */
export function requireView<T>(result: StoreResult<T>): T {
  if (!result.ok) throw new Error(result.refusal.message);
  return result.value;
}

/** A fresh read of one Store view as a step of a user command (what a removal deletes, before confirming). */
export async function fetchStoreView<Q extends ConfigQuery>(organizationSlug: string, scope: CollectionScope, query: Q) {
  return requireView(await scope.queryClient.fetchQuery({ ...storeViewOptions(organizationSlug, scope, query), staleTime: 0 }));
}

/** The Services a Sync or On merge row can land in, read fresh: the `receiver` that `receivingValues` seals for. */
export async function receivingEnvironment(organizationSlug: string, scope: CollectionScope, destination: EnvironmentRef) {
  const view = await fetchStoreView(organizationSlug, scope, servicesQuery(destination));
  return { environment: view.environment.id, services: view.services };
}

/**
 * Reads Store views together, prefetched by the page's loader (`prefetchStoreViews`). Each shows the marks of this
 * tab's pending writes over the committed view (`store-pending.ts`); a write's answer replaces both.
 */
export function useStoreViews<const Qs extends readonly ConfigQuery[]>(organizationSlug: string, queries: Qs):
  { [K in keyof Qs]: StoreResult<StoreViewOf<Qs[K]>> } {
  const scope = useCollectionScope();
  const results = useSuspenseQueries({ queries: queries.map((query) => storeViewOptions(organizationSlug, scope, query)) });
  const marks = usePendingMarks(organizationSlug);
  // SAFETY: `readView` checked each result against the query at its index; `map` types the tuple as an array.
  return results.map(({ data: result }, index) => {
    if (result.ok && result.value.view === "canvas") {
      attachCompactDefaults(result.value.settings, result.value.service_defaults, result.value.services.services);
    }
    const query = queries[index];
    if (marks.length === 0 || !result.ok || !query || !("environment" in query)) return result;
    const key = environmentKey(query.environment);
    const mine = marks.filter((mark) => "environment" in mark && environmentKey(mark.environment) === key);
    if (mine.length === 0) return result;
    return { ok: true, value: showPending(result.value, mine) };
  }) as { [K in keyof Qs]: StoreResult<StoreViewOf<Qs[K]>> };
}

export function useStoreView<Q extends ConfigQuery>(organizationSlug: string, query: Q): StoreResult<StoreViewOf<Q>> {
  return useStoreViews(organizationSlug, [query] as const)[0];
}

/**
 * A Store view for chrome that must not wait on it (null reads nothing): the cached answer, if any, kept fresh like any
 * other. The canvas lights an open Deployment Page's nodes from the view that page's loader prefetched.
 */
export function useCachedStoreView<Q extends ConfigQuery>(organizationSlug: string, query: Q | null): StoreResult<StoreViewOf<Q>> | undefined {
  return useCachedQuery(organizationSlug, query)?.data;
}

export type CachedStoreRead<T> = { result: StoreResult<T> | undefined; failed: boolean };

/**
 * `useCachedStoreView`, with whether its latest read failed. Each refetch puts an unanswered query back to pending, so
 * only the read times remember a failure.
 */
export function useCachedStoreRead<Q extends ConfigQuery>(organizationSlug: string, query: Q | null): CachedStoreRead<StoreViewOf<Q>> & { refetch: () => void } {
  const read = useCachedQuery(organizationSlug, query);
  return { result: read?.data, failed: read !== undefined && read.errorUpdatedAt > read.dataUpdatedAt, refetch: () => void read?.refetch() };
}

function useCachedQuery<Q extends ConfigQuery>(organizationSlug: string, query: Q | null) {
  const scope = useCollectionScope();
  const queries: ReturnType<typeof storeViewOptions<Q>>[] = query ? [storeViewOptions(organizationSlug, scope, query)] : [];
  const read = useQueries({ queries })[0];
  if (read?.data?.ok) {
    const view: ConfigView = read.data.value;
    if (view.view === "canvas") attachCompactDefaults(view.settings, view.service_defaults, view.services.services);
  }
  return read;
}

export function useUnstagedVersion(organizationSlug: string, environment: EnvironmentRef) {
  const diff = useStoreView(organizationSlug, diffQuery(environment));
  return { version: diff.ok && diff.value.holds_staged ? diff.value.version : null, staged: diff.ok && !diff.value.holds_staged };
}
