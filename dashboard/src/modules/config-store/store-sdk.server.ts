import "@tanstack/react-start/server-only";
import { type ConfigStore, openConfigStore, RpcError } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { migrate } from "drizzle-orm/effect-postgres/migrator";
import { Context, Data, Effect, Layer, Redacted, Semaphore } from "effect";
import { clusterExpectation, loadOrganizationConnections, logForeignServers } from "#/modules/runtime/connections.server";
import { uptimeForgetServicesTrigger } from "#/modules/uptime/tables";
import { analyticsForgetEnvironmentsTrigger } from "#/modules/web-analytics/tables";
import { storeChangeSources } from "./store.change-sources";
import { ADVISORY_LOCK } from "#/server/advisory-locks";
import { AppConfig } from "#/server/config.server";
import { Database, type DatabaseService } from "#/server/database.server";
import { StoreRefused } from "#/lib/refusal";
import { markUntrusted } from "#/modules/passkeys/passkey-trouble";


/** Whether the Store refused with `code`. */
export const refusedWith = (code: string) => <E>(error: E) => error instanceof StoreRefused && error.code === code;

/**
 * A call into the Config Store's native SDK, as an Effect failing with its refusal. The one place the Store's
 * promises become Effects: anything else it rejects with (a broken binding) is a defect.
 */
export const storeTry = <A>(call: () => Promise<A>): Effect.Effect<A, StoreRefused> =>
  Effect.tryPromise({ try: call, catch: (cause) => cause }).pipe(
    Effect.catch((cause) => cause instanceof RpcError
      ? Effect.fail(new StoreRefused(markUntrusted({ code: cause.code, message: cause.message, details: cause.details })))
      : Effect.die(cause)),
  );

/**
 * The Organization's Servers, to dial, with the Cluster the dial expects them in: its pairing's recorded Sealing Key,
 * else none. No Servers while it has no pairing.
 */
export const deployDialOf = Effect.fn("ConfigStore.deployDialOf")(function* (organizationId: string) {
  const loaded = yield* loadOrganizationConnections(organizationId);
  return loaded.kind === "ready"
    ? { connections: loaded.connections, expect: clusterExpectation(loaded) }
    : { connections: [], expect: null };
});

/** A Store call that dials the Organization's Servers (`deployDialOf`). */
export const dialedStore = <A>(organizationId: string, call: (dial: Effect.Success<ReturnType<typeof deployDialOf>>) => Promise<A>) =>
  Effect.flatMap(deployDialOf(organizationId), (dial) => storeTry(() => call(dial)));

/** `dialedStore` for a call that answers the Servers it left because they run in another Cluster, which it logs. */
export const withDeployDial = <A extends { readonly foreign: readonly string[] }>(
  organizationId: string, call: (dial: Effect.Success<ReturnType<typeof deployDialOf>>) => Promise<A>,
) => Effect.tap(dialedStore(organizationId, call), ({ foreign }) => logForeignServers(organizationId, foreign));

const storeTriggers = [
  ...Object.entries(storeChangeSources).map(([table, { key }]) => ({
    table,
    name: "organization_change_insert",
    create: sql`select organization_change_attach(${table}::regclass, 'organization_id',
      variadic array[${sql.join(key.map(column => sql`${column}::text`), sql`, `)}])`,
  })),
  uptimeForgetServicesTrigger,
  analyticsForgetEnvironmentsTrigger,
];

/**
 * Check the Store before changing Cloud tables. Serialize the Cloud migration and the triggers
 * with other opens, so a failed installation rolls both back.
 */
const attachChangeLog = (mode: "open" | "migrate") => Effect.gen(function* () {
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`select pg_advisory_xact_lock(${ADVISORY_LOCK.storeChangeLog})`);
    if (mode === "migrate") yield* migrate(drizzle, { migrationsFolder: "drizzle" });
    const attached = yield* drizzle.execute<{ relname: string; tgname: string }>(sql`
      select relname, tgname from pg_trigger join pg_class on pg_class.oid = tgrelid
      where not tgisinternal and pg_table_is_visible(tgrelid)
    `, "objects");
    for (const trigger of storeTriggers) {
      if (attached.some(row => row.relname === trigger.table && row.tgname === trigger.name)) continue;
      yield* drizzle.execute(trigger.create);
    }
  }));
});

export class ConfigStoreOpenFailure extends Data.TaggedError("ConfigStoreOpenFailure")<{ readonly cause: unknown }> {
  readonly publicErrorCategory = "internal" as const;
}

/**
 * The Config Store in `database`, whose URL is `url`, with Cloud's change log attached to its tables. It seals secrets
 * with Cloud's encryption secret, so its ciphertext stays readable by Cloud's own sealing.
 */
export const openCloudStore = (
  url: string,
  database: DatabaseService,
  sealingSecret: string,
  mode: "open" | "migrate" = "open",
) =>
  Effect.tryPromise({
    try: () => openConfigStore(url, sealingSecret),
    catch: (cause) => new ConfigStoreOpenFailure({ cause }),
  }).pipe(Effect.tap(() => attachChangeLog(mode).pipe(
    Effect.provideService(Database, database),
    Effect.mapError((cause) => new ConfigStoreOpenFailure({ cause })),
  )));

/** Cloud's Config Store, in Cloud's database: opened on first use, once; a failed open is retried by the next. */
export class CloudStore extends Context.Service<CloudStore, {
  readonly open: Effect.Effect<ConfigStore, ConfigStoreOpenFailure>;
}>()("ployz/CloudStore") {}

export const cloudStoreLayer = (shared?: Map<string, ConfigStore>) => Layer.effect(CloudStore, Effect.gen(function* () {
  const config = yield* AppConfig;
  const database = yield* Database;
  const lock = yield* Semaphore.make(1);
  const url = config.database.url.href;
  const opened = shared ?? new Map<string, ConfigStore>();
  const open = openCloudStore(url, database, Redacted.value(config.encryptionSecret)).pipe(
    Effect.tap((store) => Effect.sync(() => { opened.set(url, store); })),
  );
  return {
    open: lock.withPermits(1)(Effect.suspend(() => {
      const store = opened.get(url);
      return store === undefined ? open : Effect.succeed(store);
    })),
  };
}));

export const CloudStoreLive = cloudStoreLayer();

/** Cloud's Config Store. */
export const cloudStore = Effect.gen(function* () {
  return yield* (yield* CloudStore).open;
});
