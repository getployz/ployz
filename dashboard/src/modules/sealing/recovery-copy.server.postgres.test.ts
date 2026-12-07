import { testConfigEnvironment } from "#/test/config-environment";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { ConfigProvider, Effect, Layer, Result } from "effect";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { OrganizationRuntime, type RuntimeEntry } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { deviceCode } from "@ployz/sdk/authority";
import type { Caller } from "#/modules/identity/actor";
import { keepDeviceCopy, readDeviceCopy, recoverWithPasskey, wrapPasskeyCopy } from "#/modules/sealing/recovery-copy.server";
import type { RecoverSealingKeyWithPasskeyRequest, WrapSealingKeyForPasskeyRequest } from "@ployz/sdk";
import { AppConfig } from "#/server/config.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { withRows } from "#/test/organization-runtime";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const organizationId = "00000000-0000-4000-8000-000000000f61";
const ownerId = "00000000-0000-4000-8000-000000000f62";
const encryption = makeSecretEncryption("passkey-copy-test-encryption-secret");
const machine = (digit: string) => digit.repeat(32) as MachineId;
const sealingKey = (letter: string) => `${letter.repeat(43)}=`;
const blob = (fill: number) => Buffer.alloc(80, fill).toString("base64");
const credentialId = "Y3JlZGVudGlhbA";
const assertion = { credential_id: credentialId, authenticator_data: "AQID", client_data_json: "AQID", signature: "AQID" };
const declaration = (key: string) => JSON.stringify({ holder: { kind: "passkey", credential_id: credentialId }, sealing_key: key });
const otherId = "00000000-0000-4000-8000-000000000f63";
const sessionOf = (digit: string) => `00000000-0000-4000-8000-00000000${digit.repeat(4)}`;
const deviceKey = (digit: string) => digit.repeat(64);
const cli = (userId: string, session: string): Caller => ({
  userId, organization: { id: organizationId, slug: "acme" }, credential: { kind: "session", id: session },
  role: "owner", support: null, via: "cli",
});

type Sealing = { kind: "held"; public_key: string } | { kind: "awaits_recovery"; public_key: string };

describe("recovery copies", () => {
  let harness: PostgresTestHarness;
  let sealings: Sealing[];
  let trustedDevices: string[];
  const opened: (MachineId | undefined)[] = [];
  const wraps: [MachineId, WrapSealingKeyForPasskeyRequest][] = [];
  const recovers: [MachineId, RecoverSealingKeyWithPasskeyRequest][] = [];

  const run = <A, E>(operation: Effect.Effect<A, E, never>) => harness.runEffect(Effect.result(operation));
  const provide = <A, E, R>(operation: Effect.Effect<A, E, R>) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    const session = asTestDouble<PloyzSession>()({
      inspect: () => Effect.succeed({ devices: trustedDevices }),
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        machines: sealings.map((sealing, index) => ({
          machine: { id: machine(String(index + 1)), public_key: Array.from({ length: 32 }, () => index + 1), runtime: { sealing } },
        })),
      })),
      wrapSealingKeyForPasskey: (target: MachineId, request: WrapSealingKeyForPasskeyRequest) => Effect.sync(() => {
        wraps.push([target, request]);
        return { copy: blob(4) };
      }),
      recoverSealingKeyWithPasskey: (target: MachineId, request: RecoverSealingKeyWithPasskeyRequest) => Effect.sync(() => {
        recovers.push([target, request]);
        return { public_key: sealingKey("A") };
      }),
    });
    return operation.pipe(
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: (_: string, entry?: RuntimeEntry) => Effect.sync(() => {
          opened.push(entry !== undefined && "only" in entry ? entry.only : undefined);
          return { status: "connected" as const, connected: session };
        }),
      })),
      Effect.provide(config),
    ) as Effect.Effect<A, E, never>;
  };
  const copies = async () => (await harness.pool.query(
    "select holder_kind, holder_code, sealing_public_key, copy from organization_recovery_copy order by sealing_public_key, holder_kind, holder_code",
  )).rows;

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
  }, 60_000);

  afterAll(async () => {
    await harness?.stop();
  });

  beforeEach(async () => {
    sealings = [{ kind: "held", public_key: sealingKey("A") }];
    trustedDevices = [deviceKey("1"), deviceKey("2")];
    opened.length = 0;
    wraps.length = 0;
    recovers.length = 0;
    await harness.pool.query(`
      truncate table organization, "user" cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme Inc', 'acme');
      insert into "user" (id, email, name) values ('${ownerId}', 'owner@example.com', 'Owner');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${ownerId}', 'owner', now());
      insert into passkey (user_id, code, credential_id, algorithm, public_key, account)
      values ('${ownerId}', 'aaaaaaaaaa', '${credentialId}', 'es256', 'a2V5', 'owner@example.com');
      insert into "user" (id, email, name) values ('${otherId}', 'other@example.com', 'Other');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${otherId}', 'member', now());
      insert into session (id, user_id, token, expires_at) values
        ('${sessionOf("1")}', '${ownerId}', 'one', now() + interval '1 day'),
        ('${sessionOf("2")}', '${ownerId}', 'two', now() + interval '1 day'),
        ('${sessionOf("3")}', '${otherId}', 'three', now() + interval '1 day');
    `);
    await harness.pool.query(
      `insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
       values ($1, $2, $3, $3)`,
      [organizationId, JSON.stringify(encryption.encrypt("passkey-copy-test-pairing-secret")), machine("1")],
    );
  });

  it("keeps the copy a Server holding the key wraps for your passkey, until the passkey goes", async () => {
    sealings = [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "held", public_key: sealingKey("A") }];
    const body = declaration(sealingKey("A"));

    const wrapped = await run(provide(wrapPasskeyCopy({ userId: ownerId }, { organizationSlug: "acme", body, assertion })));

    expect(Result.isSuccess(wrapped)).toBe(true);
    expect(wraps).toEqual([[machine("2"), { declaration: { body, signatures: [], assertions: [assertion] } }]]);
    expect(await copies()).toEqual([{ holder_kind: "passkey", holder_code: "aaaaaaaaaa", sealing_public_key: sealingKey("A"), copy: blob(4) }]);

    await harness.pool.query("delete from passkey where user_id = $1", [ownerId]);
    expect(await copies()).toEqual([]);
  });

  it("asks no Server to wrap a key they don't hold", async () => {
    const wrapped = await run(provide(wrapPasskeyCopy({ userId: ownerId }, {
      organizationSlug: "acme", body: declaration(sealingKey("B")), assertion,
    })));

    expect(Result.isFailure(wrapped) && wrapped.failure).toMatchObject({ _tag: "Conflict" });
    expect(wraps).toEqual([]);
    expect(await copies()).toEqual([]);
  });

  it("hands the key only to the founder awaiting it", async () => {
    sealings = [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "awaits_recovery", public_key: sealingKey("A") }];
    const input = { organizationSlug: "acme", body: "{}", assertion, sealed: blob(5) };

    const recovered = await run(provide(recoverWithPasskey({ userId: ownerId }, input)));

    expect(recovered).toEqual(Result.succeed({ publicKey: sealingKey("A") }));
    expect(opened.at(-1)).toBe(machine("1"));
    expect(recovers).toEqual([[machine("1"), { statement: { body: "{}", signatures: [], assertions: [assertion] }, sealed: blob(5) }]]);
  });

  it.each<[string, Sealing[]]>([
    ["no Server awaits a key", [{ kind: "held", public_key: sealingKey("A") }]],
    ["only a Server other than the founder awaits it", [{ kind: "held", public_key: sealingKey("B") }, { kind: "awaits_recovery", public_key: sealingKey("A") }]],
  ])("refuses to recover when %s", async (_, reported) => {
    sealings = reported;

    const recovered = await run(provide(recoverWithPasskey({ userId: ownerId }, {
      organizationSlug: "acme", body: "{}", assertion, sealed: blob(5),
    })));

    expect(Result.isFailure(recovered) && recovered.failure).toMatchObject({ _tag: "Conflict", reason: "not_awaiting" });
    expect(recovers).toEqual([]);
  });

  describe("a Device's copy", () => {
    const keep = (caller: Caller, device: string, copy = blob(6)) =>
      run(provide(keepDeviceCopy(caller, { device, sealing_public_key: sealingKey("A"), copy })));
    const read = (caller: Caller, device: string) =>
      run(provide(readDeviceCopy(caller, { device, sealing_public_key: sealingKey("A") })));

    it("is kept for a member's full-access Device and read back only by it", async () => {
      expect(await keep(cli(ownerId, sessionOf("1")), deviceKey("1"))).toEqual(Result.succeed({ kept: true, code: deviceCode(deviceKey("1")) }));

      expect(await read(cli(ownerId, sessionOf("1")), deviceKey("1"))).toEqual(Result.succeed({ copy: blob(6) }));
      expect(await read(cli(ownerId, sessionOf("1")), deviceKey("2"))).toEqual(Result.succeed(null));
      expect(await read(cli(otherId, sessionOf("3")), deviceKey("1"))).toEqual(Result.succeed(null));
    });

    it("refuses a session writing another Device's copy", async () => {
      await keep(cli(ownerId, sessionOf("1")), deviceKey("1"));

      expect(await keep(cli(ownerId, sessionOf("1")), deviceKey("2"), blob(7))).toEqual(Result.succeed({ kept: false, reason: "not_yours" }));
      expect(await keep(cli(otherId, sessionOf("3")), deviceKey("1"), blob(7))).toEqual(Result.succeed({ kept: false, reason: "not_yours" }));
      expect((await copies()).map(({ copy }) => copy)).toEqual([blob(6)]);
    });

    it.each<[string, () => Caller, string]>([
      ["a Device the Servers don't trust", () => cli(ownerId, sessionOf("1")), deviceKey("3")],
      ["a scoped grant", () => ({ ...cli(ownerId, sessionOf("1")), credential: asTestDouble<Caller["credential"]>()({ kind: "token", id: sessionOf("9") }) }), deviceKey("1")],
    ])("keeps nothing for %s", async (_, caller, device) => {
      const kept = await keep(caller(), device);

      expect(Result.isSuccess(kept) && kept.success.kept).toBe(false);
      expect(await copies()).toEqual([]);
    });

    it("goes with the Device's session, and every copy goes when its holder leaves", async () => {
      await keep(cli(ownerId, sessionOf("1")), deviceKey("1"));
      await keep(cli(ownerId, sessionOf("2")), deviceKey("2"));
      await harness.pool.query(`insert into organization_recovery_copy
        (organization_id, sealing_public_key, holder_kind, holder_code, user_id, passkey_code, copy)
        values ($1, $2, 'passkey', 'aaaaaaaaaa', $3, 'aaaaaaaaaa', $4)`, [organizationId, sealingKey("A"), ownerId, blob(4)]);

      await harness.pool.query("delete from session where id = $1", [sessionOf("1")]);
      expect((await copies()).map(({ holder_code }) => holder_code)).toEqual([deviceCode(deviceKey("2")), "aaaaaaaaaa"]);

      await harness.pool.query("delete from member where user_id = $1", [ownerId]);
      expect(await copies()).toEqual([]);
    });
  });
});
