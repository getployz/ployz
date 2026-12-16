import "@tanstack/react-start/server-only";
import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { appliedServices, environmentsWithServices, servicesAppliedBy } from "#/modules/config-store/store-places.server";
import { resolveByResource } from "#/modules/notifications/notifications.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";
import { editUptimeCheckStatement } from "./incident-fence";
import { type UptimeExpect, uptimeCheck } from "./tables";

/** What a check needs of a Service as config_applied stores it: the Store's SavedServiceIntent JSON. */
const AppliedService = Schema.fromJsonString(Schema.Struct({
  slug: Schema.String,
  config: Schema.Struct({
    healthcheck: Schema.Union([
      Schema.Struct({ type: Schema.Literal("http"), path: Schema.String }),
      Schema.Struct({ type: Schema.Literals(["none", "command"]) }),
    ]),
    managedHostnames: Schema.Array(Schema.Struct({ prefix: Schema.String, login: Schema.optional(Schema.Unknown) })),
    routes: Schema.Array(Schema.Struct({ hostname: Schema.String, login: Schema.optional(Schema.Unknown) })),
  }),
}));
const decodeAppliedService = Schema.decodeUnknownEffect(AppliedService);

/**
 * The check a Service gets: its generated domain, else its first custom one, at its HTTP healthcheck path held to
 * below 400, or at `/` held to below 500, since many apps answer `/` with a 404.
 */
type WantedCheck = {
  readonly serviceId: string;
  readonly name: string;
  readonly url: string;
  readonly expect: UptimeExpect;
  /** The hostname, when it is behind the Ployz login and only its pass reaches the health check path. */
  readonly gated: string | null;
};

/**
 * The check `node` wants, or null when it has no public domain. A generated hostname is expanded with the Cluster
 * Domain the applying Deployment froze, as the Store's own expansion does.
 */
const wantedCheck = Effect.fn("Uptime.wantedCheck")(function* (row: { serviceId: string; node: string; clusterDomain: string | null }) {
  const service = yield* decodeAppliedService(row.node);
  const [generated] = service.config.managedHostnames;
  const [custom] = service.config.routes;
  const [hostname, login] = generated !== undefined && row.clusterDomain !== null
    ? [`${generated.prefix}.${row.clusterDomain}`, generated.login]
    : [custom?.hostname, custom?.login];
  if (hostname === undefined) return null;
  const { healthcheck } = service.config;
  const { path, expect }: { path: string; expect: UptimeExpect } = healthcheck.type === "http"
    ? { path: healthcheck.path, expect: "below_400" }
    : { path: "/", expect: "below_500" };
  const gated = login !== undefined && login !== null && healthcheck.type === "http" ? hostname : null;
  return { serviceId: row.serviceId, name: service.slug, url: `https://${hostname}${path}`, expect, gated } satisfies WantedCheck;
});

/**
 * A URL or pass-rule change to a Service's check: a config edit, so it bumps the revision and closes an open incident
 * as check_changed, writing no alert. The table's interval, timeout and enabled stay as they are.
 */
const updateUptimeCheck = Effect.fn("Uptime.updateCheck")(function* (check: typeof uptimeCheck.$inferSelect, want: WantedCheck, loginPass: string | null) {
  const { drizzle } = yield* Database;
  yield* drizzle.execute(editUptimeCheckStatement({
    id: check.id, organizationId: check.organizationId, url: want.url, expect: want.expect,
    intervalSeconds: check.intervalSeconds, timeoutMs: check.timeoutMs, enabled: check.enabled, loginPass,
  }));
});

/**
 * Each gated hostname's uptime pass, from a Server, which derives it from the Cluster's Sealing Key. Empty when no
 * Server answers, so a check keeps the pass it has.
 */
const readLoginPasses = Effect.fn("Uptime.readLoginPasses")(function* (organizationId: string, hostnames: readonly string[]) {
  const runtime = yield* Effect.serviceOption(OrganizationRuntime);
  if (hostnames.length === 0 || Option.isNone(runtime)) return new Map<string, string>();
  const session = yield* runtime.value.open(organizationId);
  if (session.status !== "connected") return new Map<string, string>();
  return new Map(Object.entries(yield* session.connected.readUptimePasses(hostnames)));
}, Effect.scoped, Effect.catch((error) =>
  Effect.logWarning("Read no uptime passes; login domains keep the passes they have.", error).pipe(Effect.as(new Map<string, string>()))));

/**
 * Make `environmentId`'s uptime checks match its Applied State: one per Service with a public domain. Creates the
 * missing, updates a changed URL or pass rule, deletes a check whose Service or domain is gone, and leaves the rest.
 * Running it again changes nothing. Syncs of one Environment run one at a time. With `probed`, the Deployment that
 * just applied, the checks of every Service it applied are probed now.
 */
export const syncUptimeChecks = Effect.fn("Uptime.sync")(function* (organizationId: string, environmentId: string, probed?: string) {
  const database = yield* Database;
  const gated: string[] = [];
  for (const row of yield* appliedServices(organizationId, environmentId)) {
    const check = yield* wantedCheck(row);
    if (check?.gated) gated.push(check.gated);
  }
  const passes = yield* readLoginPasses(organizationId, gated);
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    // A Deployment's slot serializes its own syncs but not the backfill. With the lock, the later sync reads the
    // Applied State committed before it and so writes last.
    yield* drizzle.execute(sql`select pg_advisory_xact_lock(hashtext(${`uptime-sync:${environmentId}`}))`);
    const applied = yield* appliedServices(organizationId, environmentId);
    const wanted = new Map<string, WantedCheck>();
    for (const row of applied) {
      const check = yield* wantedCheck(row);
      if (check !== null) wanted.set(check.serviceId, check);
    }
    const existing = yield* drizzle.select().from(uptimeCheck)
      .where(and(eq(uptimeCheck.organizationId, organizationId), eq(uptimeCheck.environmentId, environmentId)));
    const passOf = (want: WantedCheck, held: string | null) => want.gated === null ? null : passes.get(want.gated) ?? held;
    for (const check of existing) {
      const want = wanted.get(check.serviceId);
      wanted.delete(check.serviceId);
      if (want === undefined) {
        yield* drizzle.delete(uptimeCheck).where(eq(uptimeCheck.id, check.id));
        yield* resolveByResource(organizationId, "service", check.serviceId, { kinds: ["uptime"] });
        continue;
      }
      const loginPass = passOf(want, new URL(check.url).hostname === want.gated ? check.loginPass : null);
      if (want.url !== check.url || want.expect !== check.expect || loginPass !== check.loginPass) yield* updateUptimeCheck(check, want, loginPass);
    }
    if (wanted.size > 0) {
      yield* drizzle.insert(uptimeCheck).values([...wanted.values()].map((want) => ({
        organizationId, environmentId, serviceId: want.serviceId, name: want.name, url: want.url, expect: want.expect,
        loginPass: passOf(want, null),
      })));
    }
    if (probed !== undefined) {
      // The clock after the lock: now() is the transaction's start, which a long lock wait leaves already stale.
      yield* drizzle.update(uptimeCheck).set({ probeRequestedAt: sql`clock_timestamp()` }).where(and(
        eq(uptimeCheck.organizationId, organizationId),
        eq(uptimeCheck.environmentId, environmentId),
        inArray(uptimeCheck.serviceId, servicesAppliedBy(environmentId, probed)),
      ));
    }
  }));
});

/**
 * Sync every Environment that has an applied Service. Deployments sync their own Environment, so this is for the
 * Services applied before uptime checks existed. Each sync is idempotent, so running it again changes nothing.
 */
export const backfillUptimeChecks = Effect.fn("Uptime.backfill")(function* () {
  const environments = yield* environmentsWithServices();
  for (const { organizationId, environmentId } of environments) yield* syncUptimeChecks(organizationId, environmentId);
  return environments.length;
});
