import "@tanstack/react-start/server-only";
import { Socket } from "node:net";
import { PgClient } from "@effect/sql-pg";
import {
  type EffectPgDatabase,
  makeWithDefaults,
} from "drizzle-orm/effect-postgres";
import { EffectDrizzleQueryError } from "drizzle-orm/effect-core";
import { drizzle, type NodePgDatabase } from "drizzle-orm/node-postgres";
import type { SQL } from "drizzle-orm";
import { PgDialect, type PgTransactionConfig } from "drizzle-orm/pg-core";
import { Cause, Context, Data, Effect, Layer, Option, type Scope } from "effect";
import * as Reactivity from "effect/unstable/reactivity/Reactivity";
import {
  isSqlError,
  isSqlErrorReason,
  SqlError,
} from "effect/unstable/sql/SqlError";
import { Client, Pool, type PoolConfig, type QueryResultRow } from "pg";
import { AppConfig } from "#/server/config.server";
import { runRedactedLog } from "#/server/log-redaction";

export interface DatabaseService {
  readonly drizzle: EffectPgDatabase;
  readonly afterCommit: <A, E, R>(program: Effect.Effect<A, E, R>) => Effect.Effect<void, E, R>;
  readonly transaction: <A, E, R>(
    program: Effect.Effect<A, E, R>,
    config?: PgTransactionConfig,
  ) => Effect.Effect<A, E | SqlError | DatabasePostCommitFailure, Exclude<R, Database>>;
}

export class Database extends Context.Service<Database, DatabaseService>()(
  "ployz/Database",
) {}

export function sqlErrorFrom(cause: unknown): SqlError | undefined {
  const seen = new Set<unknown>();

  const walk = (cause: unknown): SqlError | undefined => {
    if (cause == null || seen.has(cause)) return undefined;
    seen.add(cause);
    if (isSqlError(cause)) return cause;
    if (isSqlErrorReason(cause)) return new SqlError({ reason: cause });
    if (cause instanceof EffectDrizzleQueryError) return walk(cause.cause);
    if (Cause.isCause(cause)) {
      const error = Cause.findErrorOption(cause);
      if (Option.isSome(error)) return walk(error.value);
    }
    return undefined;
  };

  return walk(cause);
}

export function isUniqueViolation(cause: unknown) {
  const sqlError = sqlErrorFrom(cause);
  return sqlError !== undefined && sqlError.reason._tag === "UniqueViolation";
}

export class BetterAuthDatabase extends Context.Service<
  BetterAuthDatabase,
  { readonly drizzle: NodePgDatabase }
>()("ployz/BetterAuthDatabase") {}

export class DatabaseConnectFailure extends Data.TaggedError("DatabaseConnectFailure")<{ readonly cause: unknown }> {}

export class DatabaseQueryFailure extends Data.TaggedError("DatabaseQueryFailure")<{ readonly cause: unknown }> {}

export interface DatabaseConnection {
  /** Runs one statement and returns its rows. A caller that stops waiting for it must close the scope it opened the connection in. */
  readonly execute: <Row extends QueryResultRow>(query: SQL) => Effect.Effect<Row[], DatabaseQueryFailure>;
}

export interface DedicatedConnectionService {
  readonly open: Effect.Effect<DatabaseConnection, DatabaseConnectFailure, Scope.Scope>;
}

/** What every connection to Cloud's database is opened with. The URL carries the TLS settings. */
const connectionOptions = (connectionString: string) => ({ connectionString, application_name: "ployz-cloud" });

/**
 * Opens a connection outside the request pool, for a loop that must take no request's connection. When its scope closes,
 * a connection still opening or still waiting for an answer is destroyed at once, so a silent Postgres holds nothing up.
 */
export class DedicatedConnection extends Context.Service<DedicatedConnection, DedicatedConnectionService>()(
  "ployz/DedicatedConnection",
) {}

export const makeDedicatedConnection = (connectionString: string) => DedicatedConnection.of({
  open: Effect.gen(function* () {
    const connection = yield* Effect.acquireRelease(
      Effect.sync(() => {
        const socket = new Socket();
        const client = new Client({ ...connectionOptions(connectionString), stream: () => socket });
        client.on("error", reportIdlePoolError);
        return { client, socket, opened: false };
      }),
      ({ client, socket, opened }) => Effect.sync(() => {
        void client.end();
        if (!opened) socket.destroy();
      }),
    );
    yield* Effect.tryPromise({ try: () => connection.client.connect(), catch: (cause) => new DatabaseConnectFailure({ cause }) });
    connection.opened = true;
    const dialect = new PgDialect();
    return {
      execute: <Row extends QueryResultRow>(query: SQL) => Effect.tryPromise({
        try: async () => {
          const { sql: text, params } = dialect.sqlToQuery(query);
          return (await connection.client.query<Row>(text, params)).rows;
        },
        catch: (cause) => new DatabaseQueryFailure({ cause }),
      }),
    };
  }),
});

class DatabasePoolCloseFailure extends Data.TaggedError(
  "DatabasePoolCloseFailure",
)<{ readonly cause: unknown }> {}

export class DatabasePostCommitFailure extends Data.TaggedError(
  "DatabasePostCommitFailure",
)<{ readonly cause: unknown }> {}

export function makeDatabaseService(
  drizzle: EffectPgDatabase & { $client: PgClient.PgClient },
): DatabaseService {
  const transactionService = drizzle.$client.transactionService;
  const database = transactionDatabase(drizzle);
  return database;

  function transactionDatabase(drizzle: EffectPgDatabase, pending?: Effect.Effect<void, unknown>[]): DatabaseService {
    return {
      drizzle,
      afterCommit: <A, E, R>(program: Effect.Effect<A, E, R>) => Effect.gen(function* () {
        if (!pending) return yield* Effect.asVoid(program);
        const context = yield* Effect.context<R>();
        // Keep caller services, but never reuse a committed SQL connection or its savepoint depth.
        // SAFETY: SQL transaction state is implicit; declared callback capabilities remain available.
        const committedContext = Context.omit(transactionService)(context) as Context.Context<R>;
        pending.push(program.pipe(
          Effect.provide(Context.add(committedContext, Database, database)),
          Effect.asVoid,
        ));
      }),
      transaction: <A, E, R>(program: Effect.Effect<A, E, R>, config?: PgTransactionConfig) =>
        Effect.gen(function* () {
          const effects: Effect.Effect<void, unknown>[] = [];
          const result = yield* drizzle.transaction(
            (transaction) => Effect.provideService(program, Database, transactionDatabase(transaction, effects)),
            config,
          );
          if (pending) pending.push(...effects);
          else {
            yield* Effect.forEach(effects, effect => effect, { discard: true }).pipe(
              Effect.mapError(cause => new DatabasePostCommitFailure({ cause })),
            );
          }
          return result;
        }),
    };
  }
}

/** Defers work to the outermost commit, which reports DatabasePostCommitFailure.
 * Attach callback-specific recovery to program before registering it. */
export const afterDatabaseCommit = <A, E, R>(program: Effect.Effect<A, E, R>) =>
  Effect.flatMap(Database, database => database.afterCommit(program));

function reportIdlePoolError(cause: Error) {
  runRedactedLog(Effect.logError("An idle PostgreSQL client failed.", cause));
}

function acquirePool(options: PoolConfig) {
  return Effect.gen(function* () {
    const { pool } = yield* Effect.acquireRelease(
      Effect.sync(() => {
        const pool = new Pool(options);
        const clients = { open: 0 };
        pool.on("error", reportIdlePoolError);
        pool.on("connect", () => { clients.open += 1; });
        pool.on("remove", () => { clients.open -= 1; });
        return { pool, clients };
      }),
      ({ pool, clients }) =>
        Effect.tryPromise({
          try: async () => {
            await pool.end();
            // pool.end() resolves before its clients' sockets close, and a closing client still reports errors.
            while (clients.open > 0) await new Promise((resolve) => pool.once("remove", resolve));
          },
          catch: (cause) => new DatabasePoolCloseFailure({ cause }),
        }).pipe(
          Effect.ensuring(
            Effect.sync(() => pool.off("error", reportIdlePoolError)),
          ),
          Effect.orDie,
        ),
    );
    return pool;
  });
}

function effectDatabase(pool: Pool) {
  return Effect.gen(function* () {
    const client = yield* PgClient.fromPool({
      acquire: Effect.succeed(pool),
    }).pipe(Effect.provide(Reactivity.layer));
    const applicationDatabase = yield* makeWithDefaults().pipe(
      Effect.provideService(PgClient.PgClient, client),
    );
    return makeDatabaseService(applicationDatabase);
  });
}


const makeDatabaseViews = Effect.gen(function* () {
  const config = yield* AppConfig;
  const pool = yield* acquirePool(connectionOptions(config.database.url.href));
  const applicationDatabase = yield* effectDatabase(pool);
  const betterAuthDatabase = drizzle({ client: pool });

  return Context.make(Database, applicationDatabase).pipe(
    Context.add(BetterAuthDatabase, { drizzle: betterAuthDatabase }),
    Context.add(DedicatedConnection, makeDedicatedConnection(config.database.url.href)),
  );
});

export const DatabaseLive = Layer.effectContext(makeDatabaseViews);
