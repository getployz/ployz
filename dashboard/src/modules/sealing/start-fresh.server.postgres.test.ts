import { randomUUID } from "node:crypto";
import { testConfigEnvironment } from "#/test/config-environment";
import type { ConfigCommand } from "@ployz/sdk";
import { ConfigProvider, Effect, Layer, Result } from "effect";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { CloudStore, openCloudStore } from "#/modules/config-store/store-sdk.server";
import { readStartFresh } from "#/modules/sealing/start-fresh.server";
import { AppConfig } from "#/server/config.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { sealedSecret } from "#/test/sealed-secret";

const ownerId = "00000000-0000-4000-8000-000000000f52";
const memberId = "00000000-0000-4000-8000-000000000f53";

describe("Start over", () => {
  let organizationId: string;
  let harness: PostgresTestHarness;
  let store: CloudStore["Service"];

  const run = <A, E>(operation: Effect.Effect<A, E, never>) => harness.runEffect(Effect.result(operation));
  const provide = <A, E, R>(operation: Effect.Effect<A, E, R>) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    return operation.pipe(Effect.provideService(CloudStore, store), Effect.provide(config)) as Effect.Effect<A, E, never>;
  };

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
    const opened = await harness.runEffect(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
    store = { open: Effect.succeed(opened) };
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
    const opened = await harness.runEffect(store.open);
    const api = { environment: randomUUID(), service: randomUUID() };
    const production = { project: "shop", environment: "production" };
    const commands: ConfigCommand[] = [
      { command: "create_project", id: randomUUID(), name: "shop", default_environment: api.environment },
      { command: "create_service", id: api.service, environment: production, name: "api", image: "whoami:1" },
      { command: "edit", environment: production, expect: null, changes: [
        { op: "set", path: "api.env.LOG_LEVEL", value: "debug" },
        { op: "set", path: "api.env.SECRET_KEY", value: sealedSecret(api, "SECRET_KEY") },
      ] },
    ];
    for (const command of commands) await opened.write(organizationId, command);
  });

  it("lists every Sealed value to set again, and no plain one, with no key to abandon while Cloud records none", async () => {
    const read = await run(provide(readStartFresh({ userId: ownerId }, "acme")));

    expect(read).toEqual(Result.succeed({
      values: [{ project: "shop", environment: "production", service: "api", key: "SECRET_KEY" }],
      sealingKey: null,
    }));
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
