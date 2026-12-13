import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { afterAll, beforeAll, expect, it } from "vitest";
import { openCloudStore } from "#/modules/config-store/store-sdk.server";
import { Database } from "#/server/database.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";

let harness: PostgresTestHarness;

beforeAll(async () => {
  harness = await startPostgresTestHarness();
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

it("migrates once when db:migrate and the worker open a new Store at once, and a later open finds nothing to do", async () => {
  const open = () => Effect.runPromise(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
  await Promise.all([open(), open()]);
  const migrations = async () => (await harness.pool.query<{ name: string }>("select name from config_migration order by name")).rows;
  const applied = await migrations();
  expect(applied.length).toBeGreaterThan(0);
  expect(new Set(applied.map(({ name }) => name)).size).toBe(applied.length);
  const writer = await harness.pool.connect();
  try {
    await writer.query("begin; lock table config_applied in row exclusive mode");
    await Effect.runPromise(harness.database.transaction(Effect.gen(function* () {
      const database = yield* Database;
      yield* database.drizzle.execute(sql`set local lock_timeout = '250ms'`);
      yield* database.drizzle.execute(sql`set local quote_all_identifiers = on`);
      yield* openCloudStore(harness.databaseUrl, database, "test-encryption-secret");
    })));
  } finally {
    await writer.query("rollback");
    writer.release();
  }
  expect(await migrations()).toEqual(applied);
}, 60_000);

it("leaves Cloud untouched on a refused Store upgrade and lets two installers retry together", async () => {
  const fresh = await startPostgresTestHarness();
  try {
    await fresh.pool.query(`
      alter schema public rename to previous;
      alter schema drizzle rename to previous_history;
      create schema public;
      create table config_migration (name text primary key);
      insert into config_migration values ('0001_config_store');
    `);
    const install = () => Effect.runPromise(openCloudStore(fresh.databaseUrl, fresh.database, "test-encryption-secret", "migrate"));
    const hasCloud = async () => (await fresh.pool.query<{ installed: boolean }>(
      "select to_regclass('public.organization') is not null as installed",
    )).rows[0]?.installed;
    await expect(install()).rejects.toThrow();
    expect(await hasCloud()).toBe(false);
    await fresh.pool.query("drop table config_migration");
    await Promise.all([install(), install()]);
    expect(await hasCloud()).toBe(true);
    const installed = await fresh.pool.query("select name, hash from drizzle.__drizzle_migrations order by name");
    const expected = await fresh.pool.query("select name, hash from previous_history.__drizzle_migrations order by name");
    expect(installed.rows).toEqual(expected.rows);
  } finally {
    await fresh.stop();
  }
}, 60_000);
