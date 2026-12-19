import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { isNeedsProduction, type NeedsProduction } from "#/modules/billing/billing";
import { refused } from "#/lib/refusal";
import { defineCommand, WITHIN_CLI_REQUEST } from "#/modules/commands/define";
import { and, eq } from "drizzle-orm";
import { findEnvironment } from "#/modules/places/places";
import type { Caller } from "#/modules/identity/actor";
import { refusedFor } from "#/modules/operations/gate.server";
import { Database } from "#/server/database.server";
import { uptimeCheck } from "./tables";
import { landsIn } from "#/modules/policy/decide";
import { causeText, chartWindow, checkSteps, observationText, openIncident, uptimePercent } from "./uptime";
import { DEFAULT_RANGE, isRangeEdge, resolveRange, type TimeRange } from "#/lib/time-range";
import { type RegionNames, type ServiceUptime, type UptimeCheckResult, IncidentObservation } from "./uptime-status";
import { readEnvironmentUptime, readServiceUptime, requestUptimeProbe } from "./uptime-status.server";

const Name = (description: string) => Schema.NonEmptyString.annotate({ description });

const EnvironmentScope = {
  project: Schema.optionalKey(Name("The Project, by name, e.g. shop. Leave it out when the Organization has only one Project")),
  environment: Schema.optionalKey(Name("The Environment, by name, e.g. staging. Defaults to the Project's Default Environment")),
};
type EnvironmentScope = { readonly project?: string; readonly environment?: string };

const ServiceScope = {
  service: Name("The Service's name, e.g. web. Fails if it has no public address, since nothing checks it"),
  project: Schema.optionalKey(Name("The Service's Project, by name, e.g. shop. Leave it out when the Organization has only one Project")),
  environment: Schema.optionalKey(Name("The Service's Environment, by name, e.g. staging. Defaults to the Project's Default Environment")),
};
type ServiceScope = EnvironmentScope & { readonly service: string };

const Edge = (description: string) => Schema.optionalKey(Schema.String.annotate({ description }).check(isRangeEdge));

const Result = Schema.Struct({
  region: Schema.String,
  at: Schema.String,
  kind: IncidentObservation.fields.kind,
  verdict: IncidentObservation.fields.verdict,
  answer: Schema.String,
  ms: Schema.Number,
});

const Region = Schema.Struct({
  region: Schema.String,
  latest: Schema.NullOr(Result),
  last_error: Schema.NullOr(Schema.Struct({ at: Schema.String, error: Schema.String })),
});

const Incident = Schema.Struct({
  opened_at: Schema.String,
  closed_at: Schema.NullOr(Schema.String),
  cause: Schema.String,
  observations: Schema.Array(Schema.Struct({
    region: Schema.String,
    at: Schema.String,
    verdict: IncidentObservation.fields.verdict,
    answer: Schema.String,
  })),
});

const Status = Schema.Literals(["pending", "up", "unreachable"]);

const Series = Schema.Struct({
  name: Schema.String,
  ms: Schema.Array(Schema.NullOr(Schema.Number)),
});

const Range = {
  from: Edge("Start of the range: how far back from now, e.g. 15m, 6h or 7d, or a UTC instant, e.g. 2026-10-11T14:00:00.000Z (default 1h)"),
  to: Edge("End of the range: now, or an offset or UTC instant like from (default now)"),
};

const Listed = Schema.Struct({
  service: Schema.String,
  status: Status,
  url: Schema.String,
  uptime: Schema.NullOr(Schema.String),
  incident: Schema.NullOr(Schema.Struct({ opened_at: Schema.String, cause: Schema.String })),
});

const Shown = Schema.Struct({
  service: Schema.NullOr(Schema.String),
  url: Schema.NullOr(Schema.String),
  status: Schema.NullOr(Status),
  checking: Schema.NullOr(Schema.Boolean),
  answered: Schema.NullOr(Schema.Boolean),
  uptime: Schema.NullOr(Schema.String),
  regions: Schema.Array(Region),
  results: Schema.Array(Result),
  series_from: Schema.NullOr(Schema.String),
  series_step_seconds: Schema.NullOr(Schema.Number),
  series: Schema.Array(Series),
  incidents: Schema.Array(Incident),
  services: Schema.Array(Listed),
});

const NOTHING = {
  service: null, url: null, status: null, checking: null, answered: null, uptime: null, regions: [], results: [],
  series_from: null, series_step_seconds: null, series: [], incidents: [], services: [],
} satisfies typeof Shown.Type;

/** Each Namespace the Organization's checks are in. */
const checkedNamespaces = Effect.fn("Uptime.checkedNamespaces")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ namespace: uptimeCheck.namespace }).from(uptimeCheck)
    .where(eq(uptimeCheck.organizationId, organizationId));
  return rows.map((row) => row.namespace);
});

/** Each checked Service of `namespace`, by the name its check keeps. */
const checkedServices = Effect.fn("Uptime.checkedServices")(function* (organizationId: string, namespace: string) {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ serviceId: uptimeCheck.serviceId, name: uptimeCheck.name }).from(uptimeCheck)
    .where(and(eq(uptimeCheck.organizationId, organizationId), eq(uptimeCheck.namespace, namespace)));
});

const heldOut = (caller: Caller, namespace: string) => refusedFor(caller, "metrics:read", landsIn(namespace));

const regionName = (regions: RegionNames, code: string) => regions[code] ?? code;

const resultLine = (regions: RegionNames, result: UptimeCheckResult): typeof Result.Type => ({
  region: regionName(regions, result.region),
  at: result.at,
  kind: result.kind,
  verdict: result.verdict,
  answer: result.status === 0 ? "No response" : String(result.status),
  ms: result.ms,
});

const SERIES_MAX_VALUES = 60;

export function responseSeries(uptime: ServiceUptime, range: TimeRange) {
  const window = chartWindow(resolveRange(range, uptime.at), uptime.at, uptime.check.intervalSeconds * 1000, SERIES_MAX_VALUES - 1);
  const steps = checkSteps(uptime.points, window);
  const ms = (value: number | null | undefined) => value === null || value === undefined ? null : Math.round(value);
  const regions = Object.keys(uptime.regions).sort().map((code) => ({
    name: regionName(uptime.regions, code),
    ms: steps.map((step) => ms(step.regions.find((point) => point.region === code)?.medianMs)),
  }));
  return {
    series_from: new Date(window.from).toISOString(),
    series_step_seconds: window.stepMs / 1000,
    series: [{ name: "all regions", ms: steps.map((step) => ms(step.medianMs)) }, ...regions],
  };
}

const shown = (name: string, uptime: ServiceUptime, range: TimeRange): typeof Shown.Type => ({
  ...NOTHING,
  service: name,
  url: uptime.check.url,
  status: uptime.status,
  checking: uptime.probe !== null && !uptime.probe.answered,
  uptime: uptimePercent(uptime.uptime),
  regions: Object.keys(uptime.regions).sort().map((code) => {
    const latest = uptime.latest.find((result) => result.region === code);
    const error = uptime.points.filter((point) => point.region === code && point.lastError !== null).at(-1)?.lastError ?? null;
    return {
      region: regionName(uptime.regions, code),
      latest: latest === undefined ? null : resultLine(uptime.regions, latest),
      last_error: error === null ? null : { at: error.at, error: error.text },
    };
  }),
  ...responseSeries(uptime, range),
  incidents: uptime.incidents.map((incident) => ({
    opened_at: incident.openedAt,
    closed_at: incident.closedAt,
    cause: causeText(incident),
    observations: incident.observations.map((observation) => ({
      region: regionName(uptime.regions, observation.region),
      at: observation.at,
      verdict: observation.verdict,
      answer: observationText(observation),
    })),
  })),
});

const ABOUT = [
  "Without service: every Service with an uptime check in the Environment under `services`: whether visitors reach it now (up, unreachable, or pending before its first probe), its URL, its uptime percentage over the range, and its open incident with when it opened and what the check got back. Use it to find which Services are down.",
  "With service: its uptime over the range: whether visitors reach it now, its uptime percentage, each region's latest result and last error, its response time in ms, and its incidents with what each region saw. The response time is `series`: all regions together first, then each region, one value per step of series_step_seconds from series_from (the first step starts at series_from, later ones on whole steps), at most 60 values, null where no probe passed.",
  "With service and check true: checks its public address right now from every region, waits up to about ten seconds, then answers its status and each region's verdict, HTTP answer and response time under `results`. If answered is false, results are still coming in.",
  "Changes no setting",
].join(" ");

const notChecked = (name: string) =>
  refused("not_checked", `${name} has no uptime check here. Ployz checks a Service that had a public address when Cloud last knew it.`);

const needsProductionRefusal = () =>
  refused("needs_production", "Uptime is part of Production. Ployz keeps checking. Add Production to this Organization to see it.");

const listed = (caller: Caller, input: EnvironmentScope, range: TimeRange) => Effect.gen(function* () {
  const place = findEnvironment(yield* checkedNamespaces(caller.organization.id), input);
  if (!place.ok) return place;
  const { namespace } = place.found;
  const held = heldOut(caller, namespace);
  if (held !== null) return held;
  const scope = { organizationSlug: caller.organization.slug, namespace };
  const checks = yield* readEnvironmentUptime(caller, scope);
  if (isNeedsProduction(checks)) return needsProductionRefusal();
  const names = new Map((yield* checkedServices(caller.organization.id, namespace)).map((service) => [service.serviceId, service.name]));
  const rows = yield* Effect.forEach(checks, (check) => Effect.gen(function* () {
    const name = names.get(check.serviceId);
    if (name === undefined) return [];
    const read = (over: TimeRange) => readServiceUptime(caller, { ...scope, serviceId: check.serviceId, ...over });
    const uptime = yield* read(range);
    if (uptime === null || isNeedsProduction(uptime)) return [];
    const opened = check.openIncidentAt;
    const sinceOpened = opened === null || openIncident(uptime.incidents) !== null ? uptime : yield* read({ from: opened, to: "now" });
    const open = sinceOpened === null || isNeedsProduction(sinceOpened) ? null : openIncident(sinceOpened.incidents);
    return [{
      service: name,
      status: uptime.status,
      url: check.url,
      uptime: uptimePercent(uptime.uptime),
      incident: open === null ? null : { opened_at: open.openedAt, cause: causeText(open) },
    }];
  }), { concurrency: 4 });
  const services = rows.flat().sort((a, b) => a.service.localeCompare(b.service));
  const output = { ...NOTHING, services };
  if (services.length > 0) return { ok: true, output } as const;
  return { ok: true, output, message: "No Service in this Environment has an uptime check yet. Add a domain to a Service to check it." } as const;
});

const probeOf = (read: ServiceUptime | null | NeedsProduction) => read === null || isNeedsProduction(read) ? null : read.probe;

/**
 * Repeats `read` each second while it shows the probe in flight, for at most 9 s, and answers with the last read. The
 * CLI gives up on a request after 15 s, so a round the checker is slow to judge answers as not yet answered instead.
 * The checker can mark a round answered up to a second before it flushes the round's results, so an answered read is
 * read once more after 1.5 s.
 */
export const whileChecking = <A extends ServiceUptime | null | NeedsProduction, E, R>(read: Effect.Effect<A, E, R>) =>
  read.pipe(
    Effect.repeat({
      schedule: WITHIN_CLI_REQUEST,
      while: (current) => probeOf(current)?.answered === false,
    }),
    Effect.flatMap((last) => probeOf(last)?.answered ? read.pipe(Effect.delay("1500 millis")) : Effect.succeed(last)),
  );

const checked = (caller: Caller, scope: { organizationSlug: string; namespace: string; serviceId: string }, name: string) =>
  Effect.gen(function* () {
    yield* requestUptimeProbe(caller, scope);
    const read = yield* whileChecking(readServiceUptime(caller, { ...scope, ...DEFAULT_RANGE }));
    if (isNeedsProduction(read)) return needsProductionRefusal();
    if (read === null) return notChecked(name);
    const answered = read.probe?.answered ?? false;
    const requestedAt = read.probe?.requestedAt ?? null;
    const round = requestedAt === null ? [] : (read.checks ?? []).filter((result) => result.kind === "triggered" && result.at >= requestedAt);
    const output = {
      ...NOTHING,
      service: name,
      url: read.check.url,
      status: read.status,
      answered,
      results: round.map((result) => resultLine(read.regions, result)),
    };
    if (answered) return { ok: true, output } as const;
    return { ok: true, output, message: `The check hasn't answered yet. Run ployz uptime ${name} to see it land.` } as const;
  });

export const uptimeCommand = defineCommand({
  name: "uptime",
  requires: "project:read",
  path: ["uptime"],
  about: ABOUT,
  title: "Show or check uptime",
  examples: ["ployz uptime", "ployz uptime web --from 6h", "ployz uptime web --check true", "ployz uptime --project shop --env staging"],
  kind: "read",
  agents: true,
  openWorld: true,
  positional: ["service"],
  input: Schema.Struct({
    ...ServiceScope,
    service: Schema.optionalKey(Name("The Service's name, e.g. web. Fails if it has no public address, since nothing checks it. Leave it out to list every checked Service in the Environment")),
    check: Schema.optionalKey(Schema.Boolean.annotate({ description: "true to check the Service's public address now from every region and answer that round instead. Needs service" })),
    ...Range,
  }),
  output: Shown,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const range = { from: input.from ?? DEFAULT_RANGE.from, to: input.to ?? DEFAULT_RANGE.to };
    const environment = { project: input.project, environment: input.environment };
    if (input.service === undefined) {
      return input.check === true ? refused("invalid_argument", "Name the Service to check, e.g. ployz uptime web --check true.") : yield* listed(caller, environment, range);
    }
    const place = findEnvironment(yield* checkedNamespaces(caller.organization.id), environment);
    if (!place.ok) return place;
    const held = heldOut(caller, place.found.namespace);
    if (held !== null) return held;
    const known = (yield* checkedServices(caller.organization.id, place.found.namespace)).find((one) => one.name === input.service);
    if (known === undefined) return notChecked(input.service);
    const service = { name: known.name, namespace: place.found.namespace, serviceId: known.serviceId };
    const scope = { organizationSlug: caller.organization.slug, namespace: service.namespace, serviceId: service.serviceId };
    if (input.check === true) return yield* checked(caller, scope, service.name);
    const read = yield* readServiceUptime(caller, { ...scope, ...range });
    if (isNeedsProduction(read)) return needsProductionRefusal();
    return read === null ? notChecked(service.name) : { ok: true, output: shown(service.name, read, range) } as const;
  }),
});
