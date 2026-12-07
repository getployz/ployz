import { it } from "@effect/vitest";
import { asc, sql } from "drizzle-orm";
import { Deferred, Effect, Fiber } from "effect";
import { Inngest } from "inngest";
import { expect, vi } from "vitest";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import type { MailMessage } from "#/modules/mail/mail.events";
import { resolveCleanDeployNotifications } from "#/modules/config-store/deploy-failed-mail.server";
import { claimCrashMail, pruneCrashEvents } from "#/modules/observe-ingest/crash-mail.server";
import { notification } from "#/modules/notifications/tables";
import { crashEvent } from "#/modules/observe-ingest/tables";
import { Database } from "#/server/database.server";
import { machineId } from "#/test/ids";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000f301";
const PROJECT = "00000000-0000-4000-8000-00000000f302";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000f303";
const MACHINE = machineId("0");
const SERVICE = "00000000-0000-4000-8000-00000000f304";
const DEPLOYMENT = "00000000-0000-4000-8000-00000000f305";
const WEB = "c".repeat(32);
const NAMES = new Map([[MACHINE, "web-1"]]);

const setup = Effect.fn(function* () {
  const inngest = new Inngest({ id: "crash-mail-test" });
  const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
  const services = yield* storeTestCloud({ inngest, env: { APP_URL: "https://cloud.example.com" } });
  const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  yield* provide(seedStoreOrganization(ORGANIZATION, { name: "Acme", slug: "acme" }));
  yield* provide(enrollStoreServer(ORGANIZATION));
  const store = yield* provide(cloudStore);
  yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT }));
  yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_service", id: SERVICE, environment: { project: null, environment: null }, name: "web", image: "nginx:1" }));
  yield* Effect.promise(() => store.write(ORGANIZATION, {
    command: "admit", admit: "deploy", id: DEPLOYMENT, environment: { project: null, environment: null }, services: [], version: null, accept_volume_loss: [],
  }));
  const namespace = yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`
      insert into config_namespace (organization_id, namespace, environment_id) values (${ORGANIZATION}, 'shop-prod', ${ENVIRONMENT})
      on conflict do nothing`);
    const [row] = yield* drizzle.execute<{ namespace: string }>(sql`
      select namespace from config_namespace where environment_id = ${ENVIRONMENT}`, "objects");
    if (row === undefined) throw new Error("no namespace");
    return row.namespace;
  }).pipe(Effect.orDie));

  let count = 0;
  const crash = (at: string, last: { exitCode: number | null; oom: boolean } = { exitCode: 1, oom: false }) =>
    provide(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      count += 1;
      yield* drizzle.insert(crashEvent).values({
        organizationId: ORGANIZATION, machineId: MACHINE, eventId: `crash-${count}`, serviceId: WEB, serviceName: `${namespace}/web`, replica: "1",
        containerId: "b".repeat(64), deploymentId: null, ...last, occurredAt: new Date(at), receivedAt: new Date(at),
      });
    }).pipe(Effect.orDie));
  const unmailed = () => provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return (yield* drizzle.select({ eventId: crashEvent.eventId, mailedAt: crashEvent.mailedAt }).from(crashEvent).orderBy(asc(crashEvent.eventId)))
      .filter(({ mailedAt }) => mailedAt === null).map((row) => row.eventId);
  }).pipe(Effect.orDie));
  const remaining = () => provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return (yield* drizzle.select({ eventId: crashEvent.eventId }).from(crashEvent).orderBy(asc(crashEvent.eventId))).map((row) => row.eventId);
  }).pipe(Effect.orDie));
  const mails = () => send.mock.calls.flatMap(([event]) => (Array.isArray(event) ? event : [event]))
    .map((event) => ({ id: event.id, data: event.data as MailMessage }));
  const claim = (now: string) => provide(claimCrashMail(ORGANIZATION, WEB, new Date(now), NAMES));
  // A cancelled run's claim that holds the rows, then rolls back and is never retried.
  const failingClaim = (locked: Deferred.Deferred<void>, release: Deferred.Deferred<void>) => provide(Effect.gen(function* () {
    const database = yield* Database;
    yield* database.transaction(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.execute(sql`select id from crash_event for update`);
      yield* Deferred.succeed(locked, undefined);
      yield* Deferred.await(release);
      return yield* Effect.fail("rolled back");
    }));
  }).pipe(Effect.ignore));
  const lockWaiter = Effect.promise(() => vi.waitFor(async () => {
    const waiting = await Effect.runPromise(provide(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      return yield* drizzle.execute(sql`select 1 from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'`, "objects");
    }).pipe(Effect.orDie)));
    expect(waiting.length).toBeGreaterThan(0);
  }, { timeout: 10_000 }));
  const prune = (now: string) => provide(pruneCrashEvents(new Date(now)));
  return { provide, crash, unmailed, remaining, mails, claim, failingClaim, lockWaiter, prune };
});

it.live("five crashes queue one mail that counts them, naming the service, its Server and the last exit", () => Effect.gen(function* () {
  const { crash, unmailed, mails, claim } = yield* setup();
  for (const minute of ["01", "02", "03", "04"]) yield* crash(`2026-10-15T03:${minute}:00Z`);
  yield* crash("2026-10-15T03:05:00Z", { exitCode: 137, oom: true });

  expect(yield* claim("2026-10-15T03:06:00Z")).toEqual({ kind: "mailed", count: 5 });

  expect(yield* unmailed()).toEqual([]);
  const sent = mails();
  expect(sent).toHaveLength(1);
  const [mail] = sent;
  expect(mail?.id).toMatch(/^mail-crash:[0-9a-f-]{36}:/);
  expect(mail?.data.to).toBe("ada@example.test");
  expect(mail?.data.subject).toBe("web crashed 5 times in shop / production");
  expect(mail?.data.text).toContain("The last replica to crash was on web-1 and ran out of memory.");
  expect(mail?.data.text).toContain("Oct 15, 03:05 UTC");
  expect(mail?.data.text).toContain(`https://cloud.example.com/cloud/acme/shop/production/services/${SERVICE}?tab=monitoring`);
}));

it.live("a crash row opens the Cloud Service, and a clean deploy of it clears the row", () => Effect.gen(function* () {
  const { provide, crash, claim } = yield* setup();
  const rows = () => provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.select({ dedupeKey: notification.dedupeKey, status: notification.status, target: notification.target }).from(notification);
  }).pipe(Effect.orDie));
  yield* crash("2026-10-15T03:01:00Z");
  yield* claim("2026-10-15T03:02:00Z");

  expect(yield* rows()).toEqual([{
    dedupeKey: `crash:${SERVICE}`,
    status: "active",
    target: { kind: "service", organizationSlug: "acme", project: "shop", environment: "production", serviceId: SERVICE, tab: "logs" },
  }]);

  yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`
      update config_deployment
      set status = 'applied', started = admitted, ended = admitted,
          run = jsonb_set(run::jsonb, array['nodes', ${SERVICE}], '"deployed"'::jsonb)::text
      where id = ${DEPLOYMENT}`);
  }).pipe(Effect.orDie));
  yield* provide(resolveCleanDeployNotifications(ORGANIZATION, ENVIRONMENT, DEPLOYMENT));

  expect((yield* rows()).map((row) => row.status)).toEqual(["resolved"]);
}));

it.live("an exit code wider than 32 bits still mails", () => Effect.gen(function* () {
  const { crash, unmailed, claim } = yield* setup();
  yield* crash("2026-10-15T03:01:00Z", { exitCode: 10_000_000_000, oom: false });

  expect(yield* claim("2026-10-15T03:02:00Z")).toEqual({ kind: "mailed", count: 1 });
  expect(yield* unmailed()).toEqual([]);
}));

it.live("a crash within the hour after a mail waits for the hour to pass, then mails alone", () => Effect.gen(function* () {
  const { crash, unmailed, mails, claim } = yield* setup();
  yield* crash("2026-10-15T03:01:00Z");
  expect(yield* claim("2026-10-15T03:02:00Z")).toEqual({ kind: "mailed", count: 1 });
  yield* crash("2026-10-15T03:20:00Z");

  expect(yield* claim("2026-10-15T03:21:00Z")).toEqual({ kind: "wait", until: "2026-10-15T04:02:00.000Z" });
  expect(mails()).toHaveLength(1);
  expect(yield* unmailed()).toEqual(["crash-2"]);

  expect(yield* claim("2026-10-15T04:02:00Z")).toEqual({ kind: "mailed", count: 1 });
  expect(mails().map((mail) => mail.data.subject)).toEqual(["web crashed in shop / production", "web crashed in shop / production"]);
  expect(yield* claim("2026-10-15T04:03:00Z")).toEqual({ kind: "none" });
}));

it.live("a claim that waits on a cancelled run's rolled-back claim still mails its crashes", () => Effect.gen(function* () {
  const { crash, unmailed, mails, claim, failingClaim, lockWaiter } = yield* setup();
  yield* crash("2026-10-15T03:01:00Z");
  const locked = yield* Deferred.make<void>();
  const release = yield* Deferred.make<void>();
  const cancelled = yield* Effect.forkChild(failingClaim(locked, release));
  yield* Deferred.await(locked);
  const claimed = yield* Effect.forkChild(claim("2026-10-15T03:02:00Z"));
  yield* lockWaiter;
  yield* Deferred.succeed(release, undefined);

  expect(yield* Fiber.join(claimed)).toEqual({ kind: "mailed", count: 1 });
  yield* Fiber.join(cancelled);
  expect(yield* unmailed()).toEqual([]);
  expect(mails()).toHaveLength(1);
}));

it.live("pruning deletes crashes older than 30 days and keeps the rest", () => Effect.gen(function* () {
  const { crash, remaining, prune } = yield* setup();
  yield* crash("2026-09-14T03:00:00Z");
  yield* crash("2026-09-16T03:00:00Z");

  expect(yield* prune("2026-10-15T03:00:00Z")).toBe(1);
  expect(yield* remaining()).toEqual(["crash-2"]);
}));

it.live("pruning keeps an old crash mailed within the hour, because it holds the next mail back", () => Effect.gen(function* () {
  const { crash, remaining, claim, prune } = yield* setup();
  yield* crash("2026-09-14T03:00:00Z");
  expect(yield* claim("2026-10-15T02:30:00Z")).toEqual({ kind: "mailed", count: 1 });

  expect(yield* prune("2026-10-15T03:00:00Z")).toBe(0);
  expect(yield* remaining()).toEqual(["crash-1"]);
  expect(yield* prune("2026-10-15T03:30:00Z")).toBe(1);
}));
