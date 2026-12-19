import { randomUUID } from "node:crypto";
import { testConfigEnvironment } from "#/test/config-environment";
import { ConfigProvider, Effect, Layer, Result } from "effect";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { readStartFresh } from "#/modules/sealing/start-fresh.server";
import { AppConfig } from "#/server/config.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";

const ownerId = "00000000-0000-4000-8000-000000000f52";
const memberId = "00000000-0000-4000-8000-000000000f53";

describe("Start over", () => {
  let organizationId: string;
  let harness: PostgresTestHarness;

  const run = <A, E>(operation: Effect.Effect<A, E, never>) => harness.runEffect(Effect.result(operation));
  const provide = <A, E, R>(operation: Effect.Effect<A, E, R>) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    return operation.pipe(Effect.provide(config)) as Effect.Effect<A, E, never>;
  };

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
  }, 60_000);

  afterAll(async () => {
    await harness?.stop();
  });

  beforeEach(async () => {
    organizationId = randomUUID();
    await harness.pool.query(`
      truncate table organization, "user" cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme Inc', 'acme');
      insert into "user" (id, email, name) values ('${ownerId}', 'owner@example.com', 'Owner'), ('${memberId}', 'member@example.com', 'Member');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${ownerId}', 'owner', now()),
        (gen_random_uuid(), '${organizationId}', '${memberId}', 'member', now());
    `);
  });

  it("names no key to abandon while Cloud records none", async () => {
    const read = await run(provide(readStartFresh({ userId: ownerId }, "acme")));

    expect(read).toEqual(Result.succeed({ sealingKey: null }));
  });

  it("names the public Sealing Key Cloud records", async () => {
    const sealingKey = `${"A".repeat(42)}k=`;
    await harness.pool.query(
      `insert into organization_sealing_key (organization_id, public_key, recovery_blob, recovery_generation) values ($1, $2, $3, 1)`,
      [organizationId, sealingKey, `${"B".repeat(103)}=`],
    );

    const read = await run(provide(readStartFresh({ userId: ownerId }, "acme")));

    expect(Result.isSuccess(read) && read.success.sealingKey).toBe(sealingKey);
  });

  it("refuses a member who may not remove Servers", async () => {
    const read = await run(provide(readStartFresh({ userId: memberId }, "acme")));

    expect(Result.isFailure(read) && read.failure._tag).toBe("Forbidden");
  });
});
