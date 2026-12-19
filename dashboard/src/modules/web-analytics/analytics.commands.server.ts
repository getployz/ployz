import "@tanstack/react-start/server-only";
import { eq } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { refusal, refused } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import { type EnvironmentPlace, findEnvironment } from "#/modules/places/places";
import type { Caller } from "#/modules/identity/actor";
import { refusedFor } from "#/modules/operations/gate.server";
import { landsIn } from "#/modules/policy/decide";
import { Database } from "#/server/database.server";
import type { Conflict, Forbidden, Validation } from "#/server/public-error";
import type { RequestSample, RouteRow } from "./requests/routes";
import {
  ANALYTICS_VIEWS,
  type ClosedGate,
  DEFAULT_RANGE,
  DEFAULT_ROUTE_SORT,
  DEFAULT_WINDOW,
  goalRate,
  isPathPattern,
  isRangeSpec,
  REQUEST_WINDOWS,
  sortRoutes,
} from "./ui/analytics-model";
import { analyticsSite } from "./tables";
import { createGoal, deleteGoal, readAnalyticsView, readApiView, readErrorsView, turnOnAnalytics } from "./ui/analytics.server";

const ROWS = 10;
const ROUTES = 20;

const Name = (description: string) => Schema.NonEmptyString.annotate({ description });

const EnvironmentScope = {
  project: Schema.optionalKey(Name("The Project, by name, e.g. shop. Leave it out when the Organization has only one Project")),
  environment: Schema.optionalKey(Name("The Environment, by name, e.g. production. Defaults to the Project's Default Environment")),
};
type EnvironmentScope = { readonly project?: string; readonly environment?: string };

const READS = [...ANALYTICS_VIEWS, "goals"] as const;
const WRITES = { on: "ployz analytics on", goal_add: "ployz analytics goal add", goal_rm: "ployz analytics goal rm" } as const;
const Mode = Schema.Literals([...READS, "on", "goal_add", "goal_rm"]);
type Mode = typeof Mode.Type;
type ReadMode = (typeof READS)[number];
const isRead = (mode: Mode): mode is ReadMode => READS.some((read) => read === mode);

const Sample = Schema.Struct({
  at: Schema.String,
  service: Schema.String,
  method: Schema.String,
  path: Schema.String,
  status: Schema.Number,
  ms: Schema.Number,
  request_id: Schema.String,
});

const Page = Schema.Struct({ page: Schema.String, visitors: Schema.Number, pageviews: Schema.Number });
const Referrer = Schema.Struct({ source: Schema.String, visitors: Schema.Number, pageviews: Schema.Number });

const Goal = Schema.Struct({ name: Schema.String, path: Schema.String, visitors: Schema.Number, views: Schema.Number, rate: Schema.NullOr(Schema.Number) });

const Shown = Schema.Struct({
  mode: Mode,
  project: Schema.String,
  environment: Schema.String,
  from: Schema.NullOr(Schema.String),
  to: Schema.NullOr(Schema.String),
  note: Schema.optionalKey(Schema.String),
  visitors: Schema.optionalKey(Schema.Number),
  pageviews: Schema.optionalKey(Schema.Number),
  views_per_visit: Schema.optionalKey(Schema.Number),
  bounce_rate: Schema.optionalKey(Schema.Number),
  visit_seconds: Schema.optionalKey(Schema.Number),
  pages: Schema.optionalKey(Schema.Array(Page)),
  referrers: Schema.optionalKey(Schema.Array(Referrer)),
  services: Schema.optionalKey(Schema.Array(Schema.String)),
  routes: Schema.optionalKey(Schema.Array(Schema.Struct({
    route: Schema.String,
    requests: Schema.Number,
    errors: Schema.Number,
    error_rate: Schema.Number,
    p50_ms: Schema.Number,
    p95_ms: Schema.Number,
    p99_ms: Schema.Number,
  }))),
  slowest: Schema.optionalKey(Schema.Array(Sample)),
  client_errors: Schema.optionalKey(Schema.Number),
  server_errors: Schema.optionalKey(Schema.Number),
  failing_routes: Schema.optionalKey(Schema.Array(Schema.Struct({ route: Schema.String, status: Schema.Number, requests: Schema.Number }))),
  newest_failures: Schema.optionalKey(Schema.Array(Sample)),
  goals: Schema.optionalKey(Schema.Array(Goal)),
  goal: Schema.optionalKey(Schema.Struct({ name: Schema.String, path: Schema.String })),
});
type Shown = typeof Shown.Type;

const Place = Schema.Struct({ project: Schema.String, environment: Schema.String });
const GoalOf = Schema.Struct({ project: Schema.String, environment: Schema.String, name: Schema.String, path: Schema.String });

type Place = EnvironmentPlace;

/** The Environment `scope` names among those the Organization has analytics for, or any it names outright. */
const placeOf = (caller: Caller, scope: EnvironmentScope) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const sites = yield* drizzle.select({ namespace: analyticsSite.namespace }).from(analyticsSite)
    .where(eq(analyticsSite.organizationId, caller.organization.id));
  const found = findEnvironment(sites.map((site) => site.namespace), scope);
  return found.ok ? { ok: true, place: found.found } as const : found;
});

const scopeOf = (caller: Caller, place: Place) => ({ organizationSlug: caller.organization.slug, namespace: place.namespace });

const CLOSED = {
  "self-host-off": ["analytics_off", "Analytics is off. Set ANALYTICS_ENABLED=true on this Cloud and restart it to count visits."],
  production: ["needs_production", "Analytics is part of Production. Add Production to see visits. Environments with analytics on keep counting meanwhile."],
  "no-clickhouse": ["no_clickhouse", "Analytics needs ClickHouse. Run the observe profile and set CLICKHOUSE_PASSWORD on this Cloud, then restart it to read visits."],
  "site-off": ["site_off", "Analytics are off for this site. Run ployz analytics on to count visits to this Environment's domains, without cookies."],
} as const satisfies Record<ClosedGate, readonly [string, string]>;

const closed = (gate: ClosedGate) => {
  const [code, message] = CLOSED[gate];
  return refused(code, message);
};

const unwritten = (message: string) => ({ ok: false, refusal: { ...refusal("invalid_argument", message), writes: "none" } }) as const;

const forbidden = (failure: Forbidden) => Effect.succeed(refused("forbidden", failure.message));
const conflict = (failure: Conflict) => Effect.succeed(refused("conflict", failure.message));
const invalid = (failure: Validation) => Effect.succeed(refused("invalid_argument", failure.message));

const tenths = (value: number) => Math.round(value * 10) / 10;
const instant = (ms: number) => new Date(ms).toISOString();
const span = (range: { readonly start: number; readonly end: number }) => ({ from: instant(range.start), to: instant(range.end) });

const sample = (row: Omit<RequestSample, "ts"> & { readonly ts: number }) => ({
  at: instant(row.ts),
  service: row.service,
  method: row.method,
  path: row.path,
  status: row.status,
  ms: Math.round(row.durationMs),
  request_id: row.requestId,
});

const route = (row: RouteRow) => ({
  route: row.route,
  requests: row.requests,
  errors: row.errors,
  error_rate: row.requests === 0 ? 0 : tenths((row.errors / row.requests) * 100),
  p50_ms: Math.round(row.p50),
  p95_ms: Math.round(row.p95),
  p99_ms: Math.round(row.p99),
});

type GoalCount = { readonly name: string; readonly pathPattern: string; readonly visitors: number; readonly conversions: number };

const goals = (rows: ReadonlyArray<GoalCount>, visitors: number) =>
  [...rows].sort((a, b) => b.visitors - a.visitors || a.name.localeCompare(b.name)).slice(0, ROUTES).map((goal) => {
    const rate = goalRate(goal.visitors, visitors);
    return { name: goal.name, path: goal.pathPattern, visitors: goal.visitors, views: goal.conversions, rate: rate === null ? null : tenths(rate) };
  });

const STARTS_AT_OLDEST = "Starts at the oldest day kept.";
const NO_VISITS_YET = "No visits yet. Analytics is on. Numbers appear after the first visits to this Environment's domains.";

const answered = (output: Shown, clamped: boolean) => ({ ok: true, output: { ...output, ...(clamped && { note: STARTS_AT_OLDEST }) } }) as const;

const TAKES = {
  web: ["range"],
  goals: ["range"],
  api: ["window", "service"],
  errors: ["window", "service"],
  on: ["timezone"],
  goal_add: ["name", "path"],
  goal_rm: ["goal"],
} as const satisfies Record<Mode, ReadonlyArray<string>>;
const SCOPE: ReadonlyArray<string> = ["mode", "project", "environment"];

const misplacedFlags = (mode: Mode, given: ReadonlyArray<string>) => {
  const takes: ReadonlyArray<string> = TAKES[mode];
  return given.filter((key) => !SCOPE.includes(key) && !takes.includes(key));
};

const readWeb = Effect.fn("AnalyticsCommands.web")(function* (caller: Caller, place: Place, mode: "web" | "goals", range: string) {
  const read = yield* readAnalyticsView(caller, { ...scopeOf(caller, place), range });
  if (read.gate !== "on") return closed(read.gate);
  const where = { mode, project: place.project, environment: place.environment };
  if (read.empty) {
    const output: Shown = mode === "goals"
      ? { ...where, from: null, to: null, note: NO_VISITS_YET, visitors: 0, goals: goals(read.goals, 0) }
      : { ...where, from: null, to: null, note: NO_VISITS_YET, visitors: 0, pageviews: 0, views_per_visit: 0, bounce_rate: 0, visit_seconds: 0, pages: [], referrers: [] };
    return { ok: true, output } as const;
  }
  const { overview } = read;
  if (mode === "goals") return answered({ ...where, ...span(read.range), visitors: overview.visitors, goals: goals(read.goals, overview.visitors) }, read.clamped);
  return answered({
    ...where,
    ...span(read.range),
    visitors: overview.visitors,
    pageviews: overview.pageviews,
    views_per_visit: overview.visits === 0 ? 0 : tenths(overview.pageviews / overview.visits),
    bounce_rate: overview.bounceRatePercent,
    visit_seconds: overview.avgDurationSeconds,
    pages: read.pages.slice(0, ROWS).map((row) => ({ page: row.value, visitors: row.visitors, pageviews: row.pageviews })),
    referrers: read.sources.slice(0, ROWS).map((row) => ({ source: row.value, visitors: row.visitors, pageviews: row.pageviews })),
  }, read.clamped);
});

const readRequests = Effect.fn("AnalyticsCommands.requests")(function* (caller: Caller, place: Place, mode: "api" | "errors", window: string, service: string | undefined) {
  const input = { ...scopeOf(caller, place), window, ...(service !== undefined && { service }) };
  const where = { mode, project: place.project, environment: place.environment };
  if (mode === "api") {
    const read = yield* readApiView(caller, input);
    if (read.gate !== "on") return closed(read.gate);
    return answered({
      ...where,
      ...span(read.range),
      services: read.services.slice(0, ROUTES),
      routes: sortRoutes(read.routes, DEFAULT_ROUTE_SORT).slice(0, ROUTES).map(route),
      slowest: read.slowest.slice(0, ROWS).map(sample),
    }, read.clamped);
  }
  const read = yield* readErrorsView(caller, input);
  if (read.gate !== "on") return closed(read.gate);
  return answered({
    ...where,
    ...span(read.range),
    services: read.services.slice(0, ROUTES),
    client_errors: read.hourly.reduce((sum, hour) => sum + hour.clientErrors, 0),
    server_errors: read.hourly.reduce((sum, hour) => sum + hour.serverErrors, 0),
    failing_routes: [...read.byRoute].sort((a, b) => b.requests - a.requests || a.route.localeCompare(b.route)).slice(0, ROUTES),
    newest_failures: read.newest.slice(0, ROWS).map(sample),
  }, read.clamped);
});

const GoalName = Name("What the goal is called, e.g. Signed up")
  .check(Schema.isMaxLength(80), Schema.makeFilter((name: string) => name.trim() !== "", { message: "Name the goal" }));
const GoalPath = Schema.String.annotate({ description: "The path it counts, e.g. /signup/done or /docs/*" })
  .check(Schema.makeFilter(isPathPattern, { message: "A goal's path starts with / and has no spaces." }));
const GoalSelector = Name("The goal's name, e.g. Signed up, or the path it counts, e.g. /signup/done");
const TIMEZONE = "the time zone its days are counted in, e.g. Europe/Berlin (default UTC). Ignored once analytics has been on";

type Changed = { readonly project: string; readonly environment: string };
type GoalChanged = Changed & { readonly goal: { readonly name: string; readonly path: string } };

const turnOn = Effect.fn("AnalyticsCommands.turnOn")(function* (caller: Caller, place: Place, timezone: string) {
  yield* turnOnAnalytics(caller, { ...scopeOf(caller, place), timezone });
  const output: Changed = { project: place.project, environment: place.environment };
  return { ok: true, output, message: `Analytics is on for ${place.project}/${place.environment}. Counting starts within five minutes.` } as const;
});

const addGoal = Effect.fn("AnalyticsCommands.addGoal")(function* (caller: Caller, place: Place, name: string, path: string) {
  yield* createGoal(caller, { ...scopeOf(caller, place), name, pathPattern: path });
  const output: GoalChanged = { project: place.project, environment: place.environment, goal: { name: name.trim(), path } };
  return { ok: true, output, message: `Goal ${name.trim()} counts visitors who reach ${path}.` } as const;
});

const removeGoal = Effect.fn("AnalyticsCommands.removeGoal")(function* (caller: Caller, place: Place, selector: string) {
  const scope = scopeOf(caller, place);
  const read = yield* readAnalyticsView(caller, { ...scope, range: "today" });
  if (read.gate !== "on") return closed(read.gate);
  const wanted = selector.trim();
  const named = read.goals.filter((goal) => wanted.startsWith("/") ? goal.pathPattern === wanted : goal.name.toLowerCase() === wanted.toLowerCase());
  const [only, ...rest] = named;
  if (only === undefined) return refused("not_found", `No goal in ${place.project}/${place.environment} is ${selector}.`);
  if (rest.length > 0) {
    const paths = named.map((goal) => goal.pathPattern);
    return refused("ambiguous", `${named.length} goals are named ${selector}: ${paths.join(", ")}. Pick one by its path.`, { candidates: paths });
  }
  yield* deleteGoal(caller, { ...scope, id: only.id });
  const output: GoalChanged = { project: place.project, environment: place.environment, goal: { name: only.name, path: only.pathPattern } };
  return { ok: true, output, message: `Deleted goal ${only.name} (${only.pathPattern}).` } as const;
});

const written = (mode: Exclude<Mode, ReadMode>, ran: { readonly ok: true; readonly output: Changed | GoalChanged; readonly message: string }) =>
  ({ ok: true, output: { mode, ...ran.output, from: null, to: null, note: ran.message } }) as const;

export const analyticsShow = defineCommand({
  name: "analytics",
  requires: "metrics:read",
  path: ["analytics", "show"],
  about: "Read or change an Environment's web analytics, by mode. Reads: web shows visitors, pageviews and the top pages and referrers; api the busiest routes with requests, error rate and p50/p95/p99 latency, and the slowest requests; errors the 4xx and 5xx counts, failures by route and status, and the newest failing requests; goals each goal's visitors, views and conversion rate. Rates are percentages. Changes: on turns analytics on (owner or admin); goal_add adds a goal counting visitors who reach path, where * matches any run of characters; goal_rm deletes a goal by its name or path",
  title: "Show or change web analytics",
  examples: ["ployz analytics show", "ployz analytics show api --window 1h --service web", "ployz analytics show errors --project shop --env production", "ployz analytics show goals --range 7d"],
  kind: "write",
  reads: (input) => isRead(input.mode ?? "web"),
  removes: true,
  idempotent: false,
  gate: "never",
  agents: true,
  openWorld: false,
  positional: ["mode"],
  input: Schema.Struct({
    mode: Schema.optionalKey(Mode.annotate({ description: "web, api, errors or goals to read (default web); on, goal_add or goal_rm to change" })),
    ...EnvironmentScope,
    range: Schema.optionalKey(Schema.String.annotate({
      description: "For web and goals: today, 7d, 30d, or days in the site's time zone as YYYY-MM-DD..YYYY-MM-DD, both included (default 30d)",
    }).check(Schema.makeFilter(isRangeSpec, { message: "Expected today, 7d, 30d or YYYY-MM-DD..YYYY-MM-DD" }))),
    window: Schema.optionalKey(Schema.Literals(REQUEST_WINDOWS.map((option) => option.spec)).annotate({
      description: "For api and errors: how far back to read, 1h, 6h, 24h, 7d or 30d (default 24h)",
    })),
    service: Schema.optionalKey(Name("For api and errors: only this Service's requests, by name, e.g. web")),
    timezone: Schema.optionalKey(Name(`For on: ${TIMEZONE}`)),
    name: Schema.optionalKey(GoalName.annotate({ description: "For goal_add: what the goal is called, e.g. Signed up" })),
    path: Schema.optionalKey(GoalPath.annotate({ description: "For goal_add: the path it counts, e.g. /signup/done or /docs/*" })),
    goal: Schema.optionalKey(GoalSelector.annotate({ description: "For goal_rm: the goal's name, e.g. Signed up, or the path it counts, e.g. /signup/done" })),
  }),
  output: Shown,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const mode = input.mode ?? "web";
    const misplaced = misplacedFlags(mode, Object.keys(input));
    if (misplaced.length > 0) return unwritten(`The ${mode} mode doesn't take ${misplaced.join(" or ")}.`);
    if (!isRead(mode) && caller.via === "cli") return unwritten(`Run ${WRITES[mode]} to change analytics from the CLI.`);
    const placed = yield* placeOf(caller, input);
    if (!placed.ok) return placed;
    const { place } = placed;
    if (mode === "on") return written(mode, yield* turnOn(caller, place, input.timezone ?? "UTC"));
    if (mode === "goal_add") {
      if (input.name === undefined || input.path === undefined) return unwritten("goal_add takes name and path.");
      return written(mode, yield* addGoal(caller, place, input.name, input.path));
    }
    if (mode === "goal_rm") {
      if (input.goal === undefined) return unwritten("goal_rm takes goal, its name or path.");
      const removed = yield* removeGoal(caller, place, input.goal);
      return removed.ok ? written(mode, removed) : removed;
    }
    const held = refusedFor(caller, "metrics:read", landsIn(place.namespace));
    if (held !== null) return held;
    return mode === "web" || mode === "goals"
      ? yield* readWeb(caller, place, mode, input.range ?? DEFAULT_RANGE)
      : yield* readRequests(caller, place, mode, input.window ?? DEFAULT_WINDOW, input.service);
  }).pipe(Effect.catchTag("Forbidden", forbidden), Effect.catchTag("Conflict", conflict), Effect.catchTag("Validation", invalid)),
});

export const analyticsOn = defineCommand({
  name: "analytics_on",
  requires: "org:settings",
  path: ["analytics", "on"],
  about: "Turn on web analytics for an Environment. Ployz counts visits to its domains, without cookies, starting within five minutes. Its days follow the time zone set the first time, which never changes after",
  title: "Turn on web analytics",
  examples: ["ployz analytics on", "ployz analytics on --project shop --env production --timezone Europe/Berlin"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({ ...EnvironmentScope, timezone: Schema.optionalKey(Name(`The time zone its days are counted in, e.g. Europe/Berlin (default UTC). Ignored once analytics has been on`)) }),
  output: Place,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const placed = yield* placeOf(caller, input);
    if (!placed.ok) return placed;
    const { place } = placed;
    return yield* turnOn(caller, place, input.timezone ?? "UTC");
  }).pipe(Effect.catchTag("Forbidden", forbidden), Effect.catchTag("Validation", invalid)),
});

export const analyticsGoalAdd = defineCommand({
  name: "analytics_goal_add",
  requires: "metrics:read",
  path: ["analytics", "goal", "add"],
  about: "Add a goal that counts the visitors who reach a path. In the path, * matches any run of characters. Fails if a goal already counts that path",
  title: "Add an analytics goal",
  examples: ["ployz analytics goal add Signed-up /signup/done", "ployz analytics goal add Docs '/docs/*' --project shop --env production"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["name", "path"],
  input: Schema.Struct({ name: GoalName, path: GoalPath, ...EnvironmentScope }),
  output: GoalOf,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const placed = yield* placeOf(caller, input);
    if (!placed.ok) return placed;
    const { place } = placed;
    const { output, message } = yield* addGoal(caller, place, input.name, input.path);
    return { ok: true, output: { project: output.project, environment: output.environment, ...output.goal }, message } as const;
  }).pipe(Effect.catchTag("Forbidden", forbidden), Effect.catchTag("Conflict", conflict), Effect.catchTag("Validation", invalid)),
});

export const analyticsGoalRm = defineCommand({
  name: "analytics_goal_rm",
  requires: "metrics:read",
  path: ["analytics", "goal", "rm"],
  about: "Delete a goal, by its name or its path. Its counts go with it",
  title: "Delete an analytics goal",
  examples: ["ployz analytics goal rm Signed-up", "ployz analytics goal rm /signup/done --project shop --env production"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["goal"],
  input: Schema.Struct({ goal: GoalSelector, ...EnvironmentScope }),
  output: GoalOf,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const placed = yield* placeOf(caller, input);
    if (!placed.ok) return placed;
    const { place } = placed;
    const removed = yield* removeGoal(caller, place, input.goal);
    if (!removed.ok) return removed;
    const { output, message } = removed;
    return { ok: true, output: { project: output.project, environment: output.environment, ...output.goal }, message } as const;
  }).pipe(Effect.catchTag("Forbidden", forbidden)),
});
