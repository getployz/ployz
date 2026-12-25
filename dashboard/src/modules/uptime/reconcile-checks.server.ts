import "@tanstack/react-start/server-only";
import type { ResolvedServiceSpec } from "@ployz/sdk";
import { and, eq, inArray, isNotNull, isNull, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { isIngress } from "#/modules/live-cluster/domain-login";
import { wholeCluster } from "#/modules/machines/departed-servers";
import { listActiveNotificationsByKind, resolveNotification } from "#/modules/notifications/notifications.server";
import { listOrganizationServers } from "#/modules/runtime/connections.server";
import { clusterRead, OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";
import { uptimeAlert, uptimeCheck, uptimeIncident } from "./tables";

type Check = Pick<typeof uptimeCheck.$inferSelect, "id" | "organizationId" | "namespace" | "url" | "revision" | "retiredAt">;

const publishes = (specs: readonly Pick<ResolvedServiceSpec, "ports">[], check: Check) => {
  const { hostname } = new URL(check.url);
  return specs.some(({ ports }) => ports.some((port) => isIngress(port) && port.hostname === hostname));
};

/** The checks a person hasn't turned off: the ones being probed and the retired ones. */
const kept = or(eq(uptimeCheck.enabled, true), isNotNull(uptimeCheck.retiredAt));

export const listCheckedOrganizationIds = Effect.fn("Uptime.listCheckedOrganizations")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ organizationId: uptimeCheck.organizationId }).from(uptimeCheck).where(kept);
  return rows.map((row) => row.organizationId);
});

/**
 * Which of `checks` to retire and which to revive, by whether a Service in the check's Environment still publishes its
 * hostname. A check's Service ID can't say: the Config Store minted it, and the Servers mint their own. The replicated
 * rows only pick the Environments to ask about; each Server's own list of its containers decides.
 *
 * Absence counts only on a complete read: every Server the Cluster lists is up and listed its containers, and every
 * Server Cloud holds for this pairing is among them, so an entry that knows only part of its Cluster retires nothing.
 */
const readChanges = Effect.fn("Uptime.readChanges")(function* (organizationId: string, checks: readonly Check[]) {
  const changes = { gone: new Array<Check>(), back: new Array<Check>() };
  const servers = yield* listOrganizationServers(organizationId);
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return changes;
  const { connected } = opened;
  const view = yield* clusterRead(connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS));
  const listed = new Set<string>(view.machines.map(({ machine }) => machine.id));
  const whole = wholeCluster(view) && servers.length > 0 && servers.every(({ id }) => listed.has(id));
  const running = view.containers.filter(({ runtime }) => runtime.state === "running");
  const unsettled = checks.filter((check) => {
    const specs = running.filter(({ namespace }) => namespace === check.namespace).map((container) => container.resolved_spec);
    return publishes(specs, check) === (check.retiredAt !== null);
  });
  for (const namespace of new Set(unsettled.map((check) => check.namespace))) {
    const installed = yield* clusterRead(connected.installedSpecs(namespace));
    for (const check of unsettled.filter((check) => check.namespace === namespace)) {
      const published = publishes(installed.specs, check);
      if (published && check.retiredAt !== null) changes.back.push(check);
      if (!published && check.retiredAt === null && whole && installed.complete) changes.gone.push(check);
    }
  }
  return changes;
}, Effect.scoped);

/** The check as it was read: a run that decided on an older revision changes nothing. */
const asRead = (check: Check) => and(eq(uptimeCheck.id, check.id), eq(uptimeCheck.revision, check.revision), kept);

/**
 * Stop probing `check` and close what it had open, telling nobody. The check's row is changed first and stays locked, so
 * an incident the checker is opening is either seen here or refused by the new revision.
 */
const retire = (check: Check, now: Date) => Effect.gen(function* () {
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const retired = yield* drizzle.update(uptimeCheck)
      .set({ enabled: false, retiredAt: now, revision: sql`${uptimeCheck.revision} + 1`, updatedAt: now })
      .where(asRead(check)).returning({ id: uptimeCheck.id });
    if (retired.length === 0) return 0;
    const ofCheck = eq(uptimeIncident.checkId, check.id);
    yield* drizzle.update(uptimeIncident)
      .set({ closedAt: sql`greatest(${now.toISOString()}::timestamptz, ${uptimeIncident.openedAt})`, closedBy: { kind: "check_retired" } })
      .where(and(ofCheck, isNull(uptimeIncident.closedAt)));
    const incidents = yield* drizzle.select({ id: uptimeIncident.id }).from(uptimeIncident).where(ofCheck);
    if (incidents.length === 0) return 1;
    yield* drizzle.update(uptimeAlert).set({ state: "expired", updatedAt: now }).where(and(
      inArray(uptimeAlert.incidentId, incidents.map(({ id }) => id)),
      inArray(uptimeAlert.state, ["pending", "sending"]),
    ));
    const active = yield* listActiveNotificationsByKind(check.organizationId, "uptime", now);
    for (const { id } of incidents) {
      if (active.has(`uptime:${id}`)) yield* resolveNotification(check.organizationId, `uptime:${id}`, now);
    }
    return 1;
  }));
});

const revive = Effect.fn("Uptime.revive")(function* (check: Check, now: Date) {
  const { drizzle } = yield* Database;
  const revived = yield* drizzle.update(uptimeCheck)
    .set({ enabled: true, retiredAt: null, revision: sql`${uptimeCheck.revision} + 1`, updatedAt: now })
    .where(asRead(check)).returning({ id: uptimeCheck.id });
  return revived.length;
});

/**
 * Match the Organization's uptime checks with what its Servers run: retire a check whose Service or domain was removed,
 * and bring a retired one back, with its history, once its hostname is published again. Servers that can't be read change
 * nothing.
 */
export const reconcileUptimeChecks = Effect.fn("Uptime.reconcileChecks")(function* (organizationId: string, now: Date) {
  const { drizzle } = yield* Database;
  const checks = yield* drizzle.select({
    id: uptimeCheck.id, organizationId: uptimeCheck.organizationId, namespace: uptimeCheck.namespace, url: uptimeCheck.url,
    revision: uptimeCheck.revision, retiredAt: uptimeCheck.retiredAt,
  }).from(uptimeCheck).where(and(eq(uptimeCheck.organizationId, organizationId), kept));
  if (checks.length === 0) return { retired: 0, revived: 0 };
  const { gone, back } = yield* readChanges(organizationId, checks).pipe(
    Effect.catch((error) => Effect.logInfo("Uptime checks stay as they are: the Servers couldn't be read.", { organizationId, error }).pipe(
      Effect.as({ gone: [], back: [] }),
    )),
  );
  const retired = yield* Effect.forEach(gone, (check) => retire(check, now));
  const revived = yield* Effect.forEach(back, (check) => revive(check, now));
  const sum = (counts: readonly number[]) => counts.reduce((total, count) => total + count, 0);
  return { retired: sum(retired), revived: sum(revived) };
});
