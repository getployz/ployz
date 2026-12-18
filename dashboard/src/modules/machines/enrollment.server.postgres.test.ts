import { randomUUID } from "node:crypto";
import { inspect } from "node:util";
import { testConfigEnvironment } from "#/test/config-environment";
import { loadOrganizationConnections, SERVER_REACH_TIMEOUT_MS } from "#/modules/runtime/connections.server";
import { machineFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import type { Client, ConfigCommand, ConnectOptions, EnrollmentAssignment, EnrollmentSnapshot, JoinApproval, MachineId, MachineRow, Signed, Row } from "@ployz/sdk";
import { approvePasskeyJoin, readPendingJoins } from "./add-server/passkey-join.server";
import { enrollmentIdentitySchema, registerRequestFromEnrollmentIdentity } from "./enrollment";
import { rustMachineIdSchema } from "#/lib/schema";
import { ConfigProvider, Effect, Exit, Layer, ManagedRuntime, Result, Schema } from "effect";
import { Inngest } from "inngest";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import {
  type PostgresTestHarness,
  startPostgresTestHarness,
} from "#/test/postgres";
import {
  completeMachineEnrollment,
  enrollmentPublicKeys,
  publishMachineEnrollment,
  enrollMachine,
  reserveEnrollmentAssignment,
  hashEnrollmentToken,
  mintCliMachineEnrollment,
  CLUSTER_NOT_FRESH,
  CANNOT_KEEP_DOORS,
  CLUSTER_UNREACHABLE,
  readMachineEnrollment,
  recordMachineSetupReport,
  resetPendingOrganizationEnrollment,
} from "#/modules/machines/enrollment.server";
import { PostHog, type PostHogService } from "#/modules/analytics/posthog.server";
import type { SetupReport } from "#/modules/machines/enrollment";
import { recordSetupStarted } from "#/modules/machines/add-server/setup-failure.server";
import { disableOrganizationPairing, revokeOrganizationPairing } from "#/modules/machines/pairing-removal.server";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { asTestDouble } from "#/lib/test-double";
import { sealedSecret } from "#/test/sealed-secret";
import { recoveryDigest } from "#/modules/sealing/sealing-key.server";
import { readCollection } from "#/collections/read.server";
import { firstRuntimeRows, OrganizationRuntime, SESSION_CLOSE_CLUSTER_MS } from "#/modules/runtime/organization-runtime.server";
import { OrganizationRuntimeLive } from "#/modules/machines/runtime-records.server";
import { makePloyzLayer, RpcError } from "#/modules/runtime/ployz.server";
import { changesOf, fakeRuntimeRows } from "#/test/runtime-rows-fake";
import { InngestClient } from "#/modules/inngest/client";
import { GithubApi } from "#/modules/github/github-observation.api";
import { Polar } from "#/modules/billing/polar-provider.server";
import { fakeGithubApi } from "#/test/fake-github";
import { connectionAborts } from "#/test/connection-aborts";
import { CloudStore, openCloudStore } from "#/modules/config-store/store-sdk.server";
import { AppConfig } from "#/server/config.server";
import { Database, DatabaseLive } from "#/server/database.server";
import { encodePublicError, statusForPublicError } from "#/server/public-error";
import {
  makeSecretEncryption,
  SecretEncryption,
} from "#/utils/encrypted-secret.server";

const disposeClients: Array<() => Promise<void>> = [];
/** The harness's Config Store, opened once so its tables exist. */
let store: CloudStore["Service"];
const organizationId = "00000000-0000-4000-8000-000000000401";
const userId = "00000000-0000-4000-8000-000000000402";
const tokens = ["pmet_founding_cas_a", "pmet_founding_cas_b"];
const founderMachineId = Schema.decodeUnknownSync(rustMachineIdSchema)("00000000000000000000000000000001");
const capability = "ployz1:protected-founder";
const snapshot: EnrollmentSnapshot = { network: "10.42.0.0/16", machines: [] };
/** The Organization's Cluster once `assignment`'s Machine joined: it lists it running its daemon. */
const joinedSnapshot = (assignment: EnrollmentAssignment | undefined): EnrollmentSnapshot => {
  if (!assignment) throw new Error("Assignment missing");
  return { ...snapshot, machines: [{ ...assignment.machine, runtime: { ...assignment.machine.runtime, daemon_version: "0.5.0" } }] };
};
/** An assignment as Cloud saves it: without the claims it adds only to the Register it dispatches. */
const asSaved = (assignment: EnrollmentAssignment | undefined): EnrollmentAssignment => {
  if (!assignment) throw new Error("Assignment missing");
  const { capabilities: _capabilities, join_confirmation: _confirmation, ...request } = assignment.request;
  return { ...assignment, request };
};
const enrollmentSettings = {
  encryption: makeSecretEncryption("test-app-encryption-secret-1234567890"),
};

function identity(index: number) {
  return {
    protocolVersion: 2 as const,
    machineId: Schema.decodeUnknownSync(rustMachineIdSchema)((index + 1).toString(16).padStart(32, "0")),
    initialPolicy: {
      labels: {},
      accepts_builds: true,
      accepts_services: true,
      accepts_ingress: true,
    },
    name: `node-${index}`,
    publicKey: Array.from({ length: 32 }, () => index + 1),
    waypostKey: Array.from({ length: 32 }, () => index + 32),
    advertisedEndpoints: [`10.0.0.${index + 1}:51820`],
    publicIp: `203.0.113.${index + 1}`,
    requestedStorage: "none" as const,
  };
}

function changedWaypostKey(index: number) {
  const machine = identity(index);
  machine.waypostKey[31] = 255;
  return machine;
}

function serverAt(index: number, version: string) {
  const request = registerRequestFromEnrollmentIdentity(identity(index));
  return machineFixture(request.machine_id, request.name, {
    subnet: `10.42.${index}.0/24`,
    public_key: request.public_key,
    waypost_key: request.waypost_key,
    public_ip: request.public_ip,
    advertised_endpoints: request.advertised_endpoints,
    runtime: { ...request.runtime, daemon_version: version },
  });
}

function fakeSession(database: PostgresTestHarness["database"]) {
  let registerCalls = 0;
  let observations = 0;
  const fail = { publish: false, inspect: false, unconfirmed: false };
  const published: EnrollmentAssignment[] = [];
  const connected: ConnectOptions[] = [];
  const aborts = connectionAborts();
  let closed = 0;
  const connection = {
    error: null as Error | null,
    closeHangs: false,
    beforeConnect: async (_options: ConnectOptions) => {},
    preferred: undefined as MachineId | undefined,
    pending: (_entry?: MachineId): JoinApproval[] => [],
    approve: (_approval: Signed, _entry?: MachineId) => {},
    beforeRegister: async (_assignment: EnrollmentAssignment, _entry?: MachineId) => {},
    beforeObserve: async () => {},
  };
  const initial: EnrollmentSnapshot = { ...snapshot, machines: [serverAt(0, "0.5.0")] };
  /** The Machines each Runtime Watch frame reports, as `[id, name]`. */
  /** With `joins`, every Machine registered through the fake is then listed running in the Cluster it joined. */
  const cluster = { frames: [] as Array<Array<[string, string]>>, snapshot: initial, joins: false, managementClients: ["cloud"], revocable: false, inspectedId: undefined as string | undefined, accepted: undefined as string | undefined };
  const coordinator = enrollmentTestClient(database, async (options) => {
    connected.push(options);
    aborts.watch(options.signal);
    await connection.beforeConnect(options);
    if (connection.error) throw connection.error;
    const entry = options.connections.find((candidate) => candidate.machine_id === connection.preferred) ?? options.connections[0];
    return asTestDouble<Client>()({
      pendingJoins: async () => ({ joins: connection.pending(entry?.machine_id) }),
      approveJoin: async (approval: Signed) => connection.approve(approval, entry?.machine_id),
      entryMachine: () => fail.unconfirmed ? null : entry?.machine_id ?? null,
      cluster: () => null,
      close: () => {
        closed += 1;
        return connection.closeHangs ? new Promise<void>(() => {}) : Promise.resolve();
      },
      observeEnrollment: async () => {
        observations += 1;
        await connection.beforeObserve();
        const view = cluster.snapshot;
        if (!cluster.joins) return view;
        const joined = published.filter((assignment) => !view.machines.some((machine) => machine.id === assignment.machine.id));
        return { ...view, machines: [...view.machines, ...joined.flatMap((assignment) => joinedSnapshot(assignment).machines)] };
      },
      inspect: async () => {
        if (fail.inspect) throw new Error("Docker unavailable");
        // An operational RPC activates the credential it came in on, as the daemon does.
        if (entry && "management" in entry) cluster.accepted = entry.management;
        return { id: cluster.inspectedId ?? (entry && "machine_id" in entry ? entry.machine_id : ""), management_clients: cluster.managementClients };
      },
      setPushTarget: async () => {},
      clearManagementClient: async (label: string) => {
        if (!cluster.revocable) throw new Error("Revocation unanswered");
        cluster.managementClients = cluster.managementClients.filter((held) => held !== label);
      },
      register: async (assignment: EnrollmentAssignment) => {
        registerCalls += 1;
        published.push(assignment);
        await connection.beforeRegister(assignment, entry?.machine_id);
        if (fail.publish) throw new Error("Lost publication response");
        const registration = { assigned_machine: assignment.machine };
        return assignment.request.join_confirmation
          ? { ...registration, restrictions: { removed_keys: [], removed_members: [], floors: {}, tag: "cd".repeat(32) } }
          : registration;
      },
      listMachines: async () => ({
        machines: (cluster.frames.at(-1) ?? []).map(([id, name]) => ({ membership: "up", machine: { id, name, runtime: { capabilities: ["ployz.machine.enforced.v1"] } } })),
      }),
      runtime: {
        // Every Machine listed runs Ployz 0.4; with no views set, the one view Cloud reads before a change lists none.
        changes: () => changesOf("entry", (cluster.frames.length === 0 ? [[]] : cluster.frames).map((machines) =>
          machines.map(([id, name]): Row => ({ kind: "machine", row: asTestDouble<MachineRow>()({ membership: "up", machine: { id, name, runtime: { capabilities: ["ployz.machine.enforced.v1"] } } }) })))),
      },
    });
  });
  return {
    coordinator, connected, aborts, connection, published, fail, cluster,
    closed: () => closed,
    observations: () => observations,
    registerCalls: () => registerCalls,
  };
}

function enrollmentTestClient(
  database: PostgresTestHarness["database"],
  connect: (options: ConnectOptions) => Promise<Client>,
) {
  const provider = ConfigProvider.fromEnv({
    env: {
      ...testConfigEnvironment(),
      NODE_ENV: "test",
      DATABASE_URL: "postgres://unused",
      APP_URL: "https://cloud.example.test",
    },
  });
  const config = AppConfig.layer.pipe(
    Layer.provide(ConfigProvider.layer(provider)),
  );
  // Completion requests a Cluster Domain sync; the test never reaches Inngest.
  const inngest = new Inngest({ id: "enrollment-test" });
  vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
  const dependencies = Layer.mergeAll(
    config,
    makePloyzLayer({ connect, rows: fakeRuntimeRows }),
    Layer.succeed(Database, database),
    Layer.succeed(InngestClient, inngest),
    Layer.succeed(SecretEncryption, enrollmentSettings.encryption),
    // The founder's join asks for its published Environments to deploy (an Inngest event); these tests publish none.
    Layer.succeed(GithubApi, fakeGithubApi().service),
    Layer.succeed(Polar, { mode: "self_hosted" }),
  );
  const layer = Layer.mergeAll(OrganizationRuntimeLive, Layer.succeed(CloudStore, store)).pipe(Layer.provideMerge(dependencies));
  const runtime = ManagedRuntime.make(layer);
  disposeClients.push(() => runtime.dispose());
  return {
    inngest,
    pending: () => runtime.runPromise(readPendingJoins({ userId }, organizationId)),
    approve: (approval: Signed) => runtime.runPromise(Effect.result(approvePasskeyJoin({ userId }, { organizationSlug: "enroll", approval: JSON.stringify(approval) }))),
    disable: (id = organizationId) => runtime.runPromise(disableOrganizationPairing(id)),
    dropRemoved: (input: Parameters<typeof dropRemovedServer>[0]) => runtime.runPromise(dropRemovedServer(input)),
    /** `signal` aborts the publication as the callback route's request would. */
    publish: (input: Parameters<typeof publishMachineEnrollment>[0], signal?: AbortSignal) => runtime.runPromise(
      Effect.result(publishMachineEnrollment(input)), { signal },
    ),
    connections: (id = organizationId) => runtime.runPromise(loadOrganizationConnections(id)),
    open: (id = organizationId) => runtime.runPromise(Effect.scoped(
      Effect.gen(function* () { return yield* (yield* OrganizationRuntime).open(id); }),
    )),
    firstRows: (id = organizationId) => runtime.runPromise(firstRuntimeRows(id)),
    /** One stream of runtime rows, folded through to its end. */
    foldAll: (id = organizationId) => runtime.runPromise(Effect.scoped(Effect.gen(function* () {
      const session = yield* (yield* OrganizationRuntime).open(id);
      if (session.status !== "connected") throw new Error("Cluster not connected");
      return yield* session.connected.runtimeRows(10_000, { settled: () => false, patienceMs: 10_000 });
    }))),
    enroll: (input: Parameters<typeof enrollMachine>[0]) => runtime.runPromise(Effect.result(enrollMachine(input))),
    completeFounding: (input: Parameters<typeof completeMachineEnrollment>[0]) =>
      runtime.runPromise(
        Effect.result(
          completeMachineEnrollment(input),
        ),
      ),
    mintCli: () => runtime.runPromise(mintCliMachineEnrollment({ userId }, { organizationId })),
    read: (id: string, actor = userId) => runtime.runPromise(
      Effect.result(readMachineEnrollment({ userId: actor }, { organizationId, id })),
    ),
    resetPendingEnrollment: (_organizationId: string) =>
      runtime.runPromise(
        Effect.result(
          resetPendingOrganizationEnrollment(
            { userId },
            {
              organizationSlug: "enroll",
              confirmedFounderStoppedOrErased: true,
            },
          ),
        ),
      ),
    tryRevokePairing: (organizationId: string) =>
      runtime.runPromise(
        revokeOrganizationPairing(organizationId).pipe(
          Effect.map((outcome) => outcome.confirmed),
          Effect.provide(layer),
        ),
      ),
  };
}

describe("organization enrollment coordinator", () => {
  let harness: PostgresTestHarness;

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
    const opened = await harness.runEffect(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
    store = { open: Effect.succeed(opened) };
  }, 60_000);

  afterEach(async () => {
    await Promise.all(disposeClients.splice(0).map((dispose) => dispose()));
  });

  afterAll(async () => {
    await harness.stop();
  });

  let issued = 0;
  /** An enrollment token nobody has claimed yet, or one already claimed by `claimedBy`. */
  async function issueToken(claimedBy?: ReturnType<typeof identity>) {
    issued += 1;
    const token = `pmet_issued_${issued}`;
    await harness.pool.query(`insert into machine_enrollment_token (
      organization_id, created_by_user_id, token_hash, expires_at, claimed_machine_id, claimed_public_key, claimed_at
    ) values ($1, $2, $3, now() + interval '1 day', $4, $5, case when $4::text is null then null else now() end)`, [
      organizationId, userId, hashEnrollmentToken(token), claimedBy?.machineId ?? null, claimedBy ? enrollmentPublicKeys(registerRequestFromEnrollmentIdentity(claimedBy)) : null,
    ]);
    return token;
  }

  beforeEach(async () => {
    await harness.pool.query(`
      truncate table organization_machine, organization_pairing,
        machine_enrollment_token, "user", organization cascade;
      insert into organization (id, name, slug)
      values ('${organizationId}', 'Enroll', 'enroll');
      insert into "user" (id, email, name)
      values ('${userId}', 'enroll@example.com', 'Owner');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${userId}', 'owner', now());
      insert into machine_enrollment_token (
        organization_id, created_by_user_id, token_hash, expires_at
      ) values
        ('${organizationId}', '${userId}', '${hashEnrollmentToken(tokens[0] ?? "")}', now() + interval '1 day'),
        ('${organizationId}', '${userId}', '${hashEnrollmentToken(tokens[1] ?? "")}', now() + interval '1 day');
    `);
  });

  it("uses Actor and the managed database for enrollment commands", async () => {
    const provider = ConfigProvider.fromEnv({
      env: {
        ...testConfigEnvironment(),
        NODE_ENV: "test",
        DATABASE_URL: harness.databaseUrl,
        APP_URL: "https://cloud.example.test",
      },
    });
    const config = AppConfig.layer.pipe(
      Layer.provide(ConfigProvider.layer(provider)),
    );
    const layer = DatabaseLive.pipe(Layer.provideMerge(config));

    await Effect.runPromise(
      Effect.scoped(
        Effect.gen(function* () {
          const enrollment = { table: "organization_enrollment", organizationSlug: "enroll", userId } as const;
          // No pairing row: the Org Store holds no enrollment row, which reads as unclaimed.
          expect((yield* readCollection({ userId }, enrollment)).rows).toEqual([]);

          const minted = yield* mintCliMachineEnrollment({ userId }, { organizationId });
          expect(minted.token).toMatch(/^pmet_/u);

          const outsider = "00000000-0000-4000-8000-000000000499";
          const denied = yield* readCollection({ userId: outsider }, { ...enrollment, userId: outsider }).pipe(Effect.exit);
          expect(Exit.isFailure(denied)).toBe(true);

          yield* Effect.promise(() => harness.pool.query(`insert into organization_pairing
            (organization_id, encrypted_pairing_secret, founder_public_key, founder_claim_machine_id)
            values ($1, '{"secret":"never-leaves-the-server"}'::jsonb, 'founder', $2)`, [organizationId, identity(0).machineId]));
          // Only the derived status leaves the server; the encrypted pairing secret never does.
          expect((yield* readCollection({ userId }, enrollment)).rows).toEqual([{ id: organizationId, status: "pending" }]);
        }).pipe(Effect.provide(layer)),
      ),
    );

    const tokens = await harness.pool.query<{ count: number }>(
      "select count(*)::int as count from machine_enrollment_token where created_by_user_id = $1",
      [userId],
    );
    expect(tokens.rows[0]?.count).toBe(3);
  });

  it("grants exactly one Organization founding attempt across twenty Machines with their own tokens", async () => {
    const fake = fakeSession(harness.database);
    const coordinator = fake.coordinator;
    // One token per Machine: a token claimed by the founder refuses every other Machine.
    const machineTokens = Array.from({ length: 20 }, (_, index) => tokens[index] ?? `pmet_founding_cas_${index}`);
    for (const token of machineTokens.slice(tokens.length)) {
      await harness.pool.query(
        `insert into machine_enrollment_token (organization_id, created_by_user_id, token_hash, expires_at)
         values ($1, $2, $3, now() + interval '1 day')`,
        [organizationId, userId, hashEnrollmentToken(token)],
      );
    }

    const outcomes = await Promise.all(
      machineTokens.map((token, index) => coordinator.enroll({ token, identity: identity(index) })),
    );
    const directives = outcomes.flatMap((outcome) =>
      Result.isFailure(outcome) ? [] : [outcome.success],
    );

    expect(directives).toHaveLength(20);
    expect(directives.filter((value) => value.kind === "initialize")).toEqual([
      expect.objectContaining({ kind: "initialize", resumed: false }),
    ]);
    expect(directives.filter((value) => value.kind === "not_yet")).toHaveLength(
      19,
    );
    expect(fake.observations()).toBe(0);
  });

  describe("a founding Server's Sealing Key recovery", () => {
    const sealingKey = `${"A".repeat(43)}=`;
    const backup = Buffer.concat([Buffer.from([1]), Buffer.alloc(76, 2)]).toString("base64");
    const storeOrganizationKey = (recoveryBlob: string | null) => harness.pool.query(
      "insert into organization_sealing_key (organization_id, public_key, recovery_blob) values ($1, $2, $3)",
      [organizationId, sealingKey, recoveryBlob],
    );
    const found = async () => {
      const { coordinator } = fakeSession(harness.database);
      return coordinator.enroll({ token: tokens[0] ?? "", identity: identity(0) });
    };
    const recoveryOf = (outcome: Awaited<ReturnType<typeof found>>) =>
      Result.isSuccess(outcome) && outcome.success.kind === "initialize" ? outcome.success.recovery : "not initialized";
    const organizationKey = async () => (await harness.pool.query(
      "select public_key, recovery_blob from organization_sealing_key where organization_id = $1", [organizationId],
    )).rows;
    let sealedProjects = 0;
    const sealValue = async () => {
      sealedProjects += 1;
      const project = `sealed-${sealedProjects}`;
      const opened = await harness.runEffect(store.open);
      const api = { environment: randomUUID(), service: randomUUID() };
      const production = { project, environment: "production" };
      const commands: ConfigCommand[] = [
        { command: "create_project", id: randomUUID(), name: project, default_environment: api.environment },
        { command: "create_service", id: api.service, environment: production, name: "api", image: "whoami:1" },
        { command: "edit", environment: production, expect: null, changes: [
          { op: "set", path: "api.env.SECRET_KEY", value: sealedSecret(api, "SECRET_KEY") },
        ] },
      ];
      for (const command of commands) await opened.write(organizationId, command);
    };

    beforeEach(async () => {
      await harness.pool.query("delete from config_project where organization_id = $1", [organizationId]);
    });

    it("asks the first Server to back up the key it makes", async () => {
      expect(recoveryOf(await found())).toEqual({ kind: "back_up" });
    });

    it("seeds a Server with its Organization's key and backup, and again on resume", async () => {
      await storeOrganizationKey(backup);
      await sealValue();
      const seed = { kind: "seed", expectedPublicKey: sealingKey, backup };

      expect(recoveryOf(await found())).toEqual(seed);
      expect(recoveryOf(await found())).toEqual(seed);
    });

    it("seeds a backed-up key that seals nothing, which older bucket backups may still need", async () => {
      await storeOrganizationKey(backup);

      expect(recoveryOf(await found())).toEqual({ kind: "seed", expectedPublicKey: sealingKey, backup });
      expect(await organizationKey()).toEqual([{ public_key: sealingKey, recovery_blob: backup }]);
    });

    it("asks for a new key and its backup when no backup holds the Organization's key", async () => {
      await storeOrganizationKey(null);

      expect(recoveryOf(await found())).toEqual({ kind: "back_up" });
    });

    describe("held by a passkey's copy alone", () => {
      const copies = async () => (await harness.pool.query(
        "select sealing_public_key from organization_recovery_copy where organization_id = $1", [organizationId],
      )).rows;

      beforeEach(async () => {
        await storeOrganizationKey(null);
        await harness.pool.query(`insert into passkey (user_id, code, credential_id, algorithm, public_key, account)
          values ($1, 'aaaaaaaaaa', 'Y3JlZGVudGlhbA', 'es256', 'a2V5', 'enroll@example.com')`, [userId]);
        await harness.pool.query(`insert into organization_recovery_copy (organization_id, user_id, holder_kind, holder_code, passkey_code, sealing_public_key, copy)
          values ($1, $2, 'passkey', 'aaaaaaaaaa', 'aaaaaaaaaa', $3, $4)`, [organizationId, userId, sealingKey, Buffer.alloc(80, 3).toString("base64")]);
      });

      afterEach(async () => {
        await harness.pool.query("delete from passkey where user_id = $1", [userId]);
      });

      it("seeds a Server to await the Organization's key", async () => {
        await sealValue();

        expect(recoveryOf(await found())).toEqual({ kind: "seed", expectedPublicKey: sealingKey, backup: null });
      });

      it("seeds it and keeps the copies, though it seals nothing", async () => {
        expect(recoveryOf(await found())).toEqual({ kind: "seed", expectedPublicKey: sealingKey, backup: null });
        expect(await copies()).toEqual([{ sealing_public_key: sealingKey }]);
      });
    });
  });

  it("resumes only the matching founder forever and parks every other Machine without connecting", async () => {
    const fake = fakeSession(harness.database);
    fake.connection.error = new Error("Candidate unreachable");
    const coordinator = fake.coordinator;

    const first = await coordinator.enroll({ token: tokens[0] ?? "", identity: identity(0) });
    expect(Result.isFailure(first)).toBe(false);
    if (Result.isFailure(first) || first.success.kind !== "initialize") return;

    await harness.pool.query(`
      update organization_pairing
      set updated_at = now() - interval '1 year'
      where organization_id = '${organizationId}'
    `);
    const resumed = await coordinator.enroll({ token: tokens[0] ?? "", identity: identity(0) });
    const waiter = await coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });

    expect(Result.isFailure(resumed)).toBe(false);
    expect(Result.isFailure(waiter)).toBe(false);
    if (Result.isFailure(resumed) || Result.isFailure(waiter)) return;
    expect(resumed.success).toEqual({ ...first.success, resumed: true });
    expect(waiter.success).toEqual({ kind: "not_yet", retryAfter: 2 });
    expect(fake.observations()).toBe(0);
  });

  it("commits ready only after protected publication and scoped negotiation, then joins waiters", async () => {
    const fake = fakeSession(harness.database);
    const coordinator = fake.coordinator;
    const first = await coordinator.enroll({ token: tokens[0] ?? "", identity: identity(0) });
    expect(Result.isFailure(first)).toBe(false);
    if (Result.isFailure(first) || first.success.kind !== "initialize") return;

    const beforePublication = await coordinator.completeFounding({
      token: tokens[0] ?? "",
      machineId: founderMachineId,
      pairingCredential: first.success.pairing.secret,
    });
    expect(Result.isFailure(beforePublication)).toBe(true);

    await coordinator.publish({ token: tokens[0] ?? "", machineId: identity(0).machineId, pairingCredential: first.success.pairing.secret, capability });
    const completed = await coordinator.completeFounding({
      token: tokens[0] ?? "",
      machineId: founderMachineId,
      pairingCredential: first.success.pairing.secret,
    });
    const repeated = await coordinator.completeFounding({
      token: tokens[0] ?? "",
      machineId: founderMachineId,
      pairingCredential: first.success.pairing.secret,
    });
    expect(Result.isFailure(completed)).toBe(false);
    expect(Result.isFailure(repeated)).toBe(false);
    if (Result.isFailure(completed) || Result.isFailure(repeated)) return;
    expect(completed.success).toEqual({ machineId: founderMachineId });
    expect(repeated.success).toEqual(completed.success);
    // Only staging or deploying a generated domain reserves the Cluster Domain.
    expect((await harness.pool.query("select name from organization_cluster_domain")).rows).toEqual([]);

    const waiterTokens = await Promise.all(Array.from({ length: 19 }, () => issueToken()));
    const waiters = await Promise.all(
      waiterTokens.map((token, index) => coordinator.enroll({ token, identity: identity(index + 1) })),
    );
    expect(
      waiters.every(
        (outcome) => !Result.isFailure(outcome) && outcome.success.kind === "join",
      ),
    ).toBe(true);
    expect(fake.registerCalls()).toBe(19);
    expect(new Set(fake.published.map((a) => a.machine.subnet)).size).toBe(19);
    expect(fake.published.map((a) => a.machine.id).sort()).toEqual(
      Array.from({ length: 19 }, (_, index) => identity(index + 1).machineId).sort(),
    );

    const state = await harness.pool.query<{
      founder_machine_id: string | null;
    }>(
      `select founder_machine_id from organization_pairing
       where organization_id = '${organizationId}'`,
    );
    expect(state.rows[0]?.founder_machine_id).toBe(founderMachineId);

    const calls = fake.registerCalls();
    fake.connection.error = new Error("Candidate unreachable");
    const indeterminate = await coordinator.enroll({ token: await issueToken(), identity: identity(31) });
    expect(indeterminate).toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_UNREACHABLE } });
    expect(fake.registerCalls()).toBe(calls);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows)
      .toEqual([{ founder_machine_id: founderMachineId }]);
  });

  it("retains the committed assignment after publication failure and lets an unjoined rerun change its inputs", async () => {
    const fake = fakeSession(harness.database);
    const founder = await fake.coordinator.enroll({ token: (tokens[0] ?? ""), identity: identity(0) });
    if (Result.isFailure(founder) || founder.success.kind !== "initialize") throw new Error("Founder missing");
    await fake.coordinator.publish({ token: tokens[0] ?? "", machineId: identity(0).machineId, pairingCredential: founder.success.pairing.secret, capability });
    await fake.coordinator.completeFounding({ token: (tokens[0] ?? ""), machineId: founderMachineId, pairingCredential: founder.success.pairing.secret });
    fake.fail.publish = true;
    const failed = await fake.coordinator.enroll({ token: (tokens[1] ?? ""), identity: identity(1) });
    expect(failed).toMatchObject({ failure: { _tag: "PloyzProviderError" } });
    expect(fake.registerCalls()).toBe(1);
    expect(fake.closed()).toBe(3);
    const saved = await harness.pool.query("select assignments from enrollment_allocation");
    expect(saved.rows[0].assignments).toEqual(fake.published.map(asSaved));
    fake.fail.publish = false;
    // A fresh coordinator has no worker-local retry state.
    const fresh = fakeSession(harness.database);
    const swapped = changedWaypostKey(1);
    expect(await fresh.coordinator.enroll({ token: tokens[1] ?? "", identity: swapped })).toMatchObject({ failure: { _tag: "Unauthorized" } });
    const other = await issueToken();
    expect(await fresh.coordinator.enroll({ token: other, identity: swapped })).toMatchObject({ failure: { _tag: "Conflict" } });
    const attempt = { token: other, machineId: swapped.machineId, pairingCredential: founder.success.pairing.secret };
    expect(await fresh.coordinator.publish({ ...attempt, capability })).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(await fresh.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fresh.published).toEqual([]);
    expect((await harness.pool.query("select assignments from enrollment_allocation")).rows).toEqual(saved.rows);
    const resumed = await fresh.coordinator.enroll({ token: (tokens[1] ?? ""), identity: identity(1) });
    expect(resumed).toMatchObject({ success: { kind: "join" } });
    expect(fresh.published).toEqual(fake.published);
    const registered = fresh.published[0]?.machine;
    if (!registered) throw new Error("Missing registered Machine");
    fresh.cluster.snapshot = { ...snapshot, machines: [{ ...registered, waypost_key: swapped.waypostKey }] };
    expect(await fresh.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) })).toMatchObject({ failure: { _tag: "Conflict" } });
    // Before confirmation the allocation is reserved only in Cloud.
    fresh.cluster.snapshot = snapshot;
    const changed = await fresh.coordinator.enroll({ token: (tokens[1] ?? ""), identity: { ...identity(1), requestedStorage: "zfs" } });
    expect(changed).toMatchObject({ success: { kind: "join", storage: "zfs" } });
    expect(fresh.published).toHaveLength(2);
    expect(fresh.published[1]?.machine).toEqual(fresh.published[0]?.machine);
    expect(fresh.published[1]?.request.storage).toBe("zfs");
    const replaced = await harness.pool.query("select assignments from enrollment_allocation");
    expect(replaced.rows[0].assignments).toEqual([asSaved(fresh.published[1])]);
  });

  it("relays a joiner's confirmation in Register and keeps it out of the saved assignment", async () => {
    const fake = fakeSession(harness.database);
    const founder = await fake.coordinator.enroll({ token: (tokens[0] ?? ""), identity: identity(0) });
    if (Result.isFailure(founder) || founder.success.kind !== "initialize") throw new Error("Founder missing");
    await fake.coordinator.publish({ token: tokens[0] ?? "", machineId: identity(0).machineId, pairingCredential: founder.success.pairing.secret, capability });
    await fake.coordinator.completeFounding({ token: (tokens[0] ?? ""), machineId: founderMachineId, pairingCredential: founder.success.pairing.secret });
    expect(await fake.coordinator.enroll({ token: (tokens[1] ?? ""), identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    const confirmation = "ab".repeat(32);
    const confirmed = await fake.coordinator.enroll({ token: (tokens[1] ?? ""), identity: { ...identity(1), joinConfirmation: confirmation } });
    expect(confirmed).toMatchObject({ success: { kind: "join" } });
    expect(fake.published.map((assignment) => assignment.request.join_confirmation)).toEqual([undefined, confirmation]);
    const saved = await harness.pool.query("select assignments from enrollment_allocation");
    expect(saved.rows[0].assignments).toEqual([asSaved(fake.published[0])]);
  });

  it("relays a joiner's capability claim in Register, claims nothing when absent, and keeps it out of the saved assignment", async () => {
    const fake = fakeSession(harness.database);
    const founder = await fake.coordinator.enroll({ token: (tokens[0] ?? ""), identity: identity(0) });
    if (Result.isFailure(founder) || founder.success.kind !== "initialize") throw new Error("Founder missing");
    await fake.coordinator.publish({ token: tokens[0] ?? "", machineId: identity(0).machineId, pairingCredential: founder.success.pairing.secret, capability });
    await fake.coordinator.completeFounding({ token: (tokens[0] ?? ""), machineId: founderMachineId, pairingCredential: founder.success.pairing.secret });
    expect(await fake.coordinator.enroll({ token: (tokens[1] ?? ""), identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    const claim = ["ployz.cluster.doors.v1"];
    expect(await fake.coordinator.enroll({ token: (tokens[1] ?? ""), identity: { ...identity(1), capabilities: claim } })).toMatchObject({ success: { kind: "join" } });
    expect(fake.published.map((assignment) => assignment.request.capabilities)).toEqual([[], claim]);
    const saved = await harness.pool.query("select assignments from enrollment_allocation");
    expect(saved.rows[0].assignments).toEqual([asSaved(fake.published[0])]);
    expect(saved.rows[0].assignments[0].request).not.toHaveProperty("capabilities");
  });

  it("tells a joiner whose Ployz can't keep the Cluster's Doors to upgrade it and rerun", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    fake.connection.beforeRegister = async () => {
      throw new RpcError({ code: "unsupported", message: "Server node-1 needs a newer Ployz.", details: { target: "node-1", capability: "ployz.cluster.doors.v1" } });
    };
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) })).toMatchObject({
      failure: { _tag: "Conflict", userFacing: true, message: CANNOT_KEEP_DOORS },
    });
    expect(CANNOT_KEEP_DOORS).toBe("This Server's Ployz can't keep the Cluster's Doors. Upgrade ployz on it and rerun the join command.");
  });

  it("refuses a mixed Cluster before allocating or registering, but tolerates missing profiles", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    const join = { token: await issueToken(), identity: identity(1) };
    fake.cluster.snapshot = { ...snapshot, machines: [serverAt(0, "0.5.0"), serverAt(2, "0.4.0")] };
    expect(await fake.coordinator.enroll(join)).toMatchObject({ failure: { _tag: "Conflict", userFacing: true } });
    expect((await harness.pool.query("select assignments from enrollment_allocation")).rows).toEqual([]);
    expect(fake.published).toEqual([]);
    fake.cluster.snapshot = { ...snapshot, machines: [serverAt(0, "0.5.0"), serverAt(2, "")] };
    expect(await fake.coordinator.enroll(join)).toMatchObject({ success: { kind: "join" } });
  });

  it("refuses a joined Server's rerun with other options, and says how to proceed", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    const first = await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) });
    const registered = fake.published[0]?.machine;
    if (!Result.isSuccess(first) || !registered) throw new Error("expected a join");
    fake.cluster.snapshot = { ...snapshot, machines: [registered] };
    const changed = await fake.coordinator.enroll({ token: await issueToken(), identity: { ...identity(1), requestedStorage: "zfs" } });
    expect(changed).toMatchObject({ failure: { _tag: "Conflict", userFacing: true, message: expect.stringContaining("ployz-uninstall") } });
    expect(fake.registerCalls()).toBe(1);
  });

  it("serializes identical requests and keeps organization and Cluster histories independent", async () => {
    const reserve = (organizationId: string, pairing: string, index: number) => harness.runEffect(
      reserveEnrollmentAssignment({ organizationId, pairing, identity: registerRequestFromEnrollmentIdentity(identity(index)), snapshot }),
    );
    const identical = await Promise.all(Array.from({ length: 20 }, () => reserve(organizationId, "cluster-a", 1)));
    expect(identical.every((assignment) => JSON.stringify(assignment) === JSON.stringify(identical[0]))).toBe(true);
    const next = await reserve(organizationId, "cluster-a", 2);
    expect(next.machine.subnet).not.toBe(identical[0]?.machine.subnet);
    const otherOrganization = "00000000-0000-4000-8000-000000000403";
    await harness.pool.query("insert into organization (id,name,slug) values ($1,'Other','other')", [otherOrganization]);
    const [otherCluster, otherOrg] = await Promise.all([
      reserve(organizationId, "cluster-b", 1), reserve(otherOrganization, "cluster-a", 1),
    ]);
    expect(otherCluster.machine.subnet).toBe(identical[0]?.machine.subnet);
    expect(otherOrg.machine.subnet).toBe(identical[0]?.machine.subnet);
    const histories = await harness.pool.query("select jsonb_array_length(assignments) as count from enrollment_allocation order by count");
    expect(histories.rows).toEqual([{ count: 1 }, { count: 1 }, { count: 2 }]);
  });

  it("releases transaction locks before publication and never retries a failed mutation", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    await fake.coordinator.completeFounding(attempt);
    fake.cluster.snapshot = joinedSnapshot(await harness.runEffect(reserveEnrollmentAssignment({
      organizationId, pairing: attempt.pairingCredential,
      identity: registerRequestFromEnrollmentIdentity(identity(3)), snapshot,
    })));
    await fake.coordinator.publish({
      ...attempt, token: await issueToken(identity(3)), machineId: identity(3).machineId, capability: "ployz1:other-entry",
    });
    fake.connection.beforeRegister = async (assignment) => {
      // Independent transaction must proceed while the network call is in flight.
      const next = await harness.runEffect(reserveEnrollmentAssignment({
        organizationId, pairing: attempt.pairingCredential,
        identity: registerRequestFromEnrollmentIdentity(identity(2)), snapshot,
      }));
      expect(next.machine.subnet).not.toBe(assignment.machine.subnet);
    };
    fake.fail.publish = true;
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) }))
      .toMatchObject({ failure: { _tag: "PloyzProviderError" } });
    // The joiner's publication also asked its Organization's Cluster whether it joined.
    expect(fake.connected).toHaveLength(5);
    expect(fake.connected.at(-1)).toMatchObject({ connections: [
      { management: capability, machine_id: attempt.machineId },
      { management: "ployz1:other-entry", machine_id: identity(3).machineId },
    ] });
    expect(fake.observations()).toBe(4);
    expect(fake.registerCalls()).toBe(1);
    expect(fake.closed()).toBe(5);
  });

  async function pendingFounder(fake: ReturnType<typeof fakeSession>, token = tokens[0] ?? "") {
    const result = await fake.coordinator.enroll({ token, identity: identity(0) });
    if (Result.isFailure(result) || result.success.kind !== "initialize") throw new Error("Founder missing");
    return { token, machineId: identity(0).machineId, pairingCredential: result.success.pairing.secret };
  }

  async function readyFounder(fake: ReturnType<typeof fakeSession>) {
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    return founder;
  }

  it("reports the Server that completed enrollment with a CLI-minted token, and only to members", async () => {
    const fake = fakeSession(harness.database);
    const minted = await fake.coordinator.mintCli();
    expect(minted.token).toMatch(/^pmet_/u);
    expect(await fake.coordinator.read(minted.id)).toMatchObject({ success: { status: "pending" } });
    expect(await fake.coordinator.read(minted.id, "00000000-0000-4000-8000-000000000499")).toMatchObject({ failure: {} });
    const plainMember = "00000000-0000-4000-8000-000000000497";
    await harness.pool.query(`
      insert into "user" (id, email, name) values ('${plainMember}', 'member@example.com', 'Member');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${plainMember}', 'member', now());
    `);
    expect(await fake.coordinator.read(minted.id, plainMember)).toMatchObject({ success: { status: "pending" } });

    const report = (body: SetupReport | null) => Effect.runPromise((body === null ? recordSetupStarted(minted.token) : recordMachineSetupReport({ token: minted.token, report: body })).pipe(
      Effect.provideService(Database, harness.database),
      Effect.provideService(PostHog, asTestDouble<PostHogService>()({ capture: () => Effect.void })),
    ));
    const failed = (error: string, more: Partial<Extract<SetupReport, { outcome: "failed" }>> = {}): SetupReport => ({
      outcome: "failed", profile: {}, steps: [], totalSeconds: 1, failedStep: "install", failedStepSeconds: 1, error, ...more,
    });
    await report(failed("Docker 26.1.5 is too old"));
    await report(failed("2 things to fix", {
      blockers: [{ code: "buildx_too_old", message: "Buildx 0.13.1 is too old" }, { code: "docker_containerd_store_off", message: "Image store off" }],
      fix: "replace_docker",
    }));
    expect(await fake.coordinator.read(minted.id, plainMember)).toMatchObject({ success: { status: "failed", failure: {
      step: "install",
      error: "2 things to fix",
      blockers: [{ code: "buildx_too_old", message: "Buildx 0.13.1 is too old" }, { code: "docker_containerd_store_off", message: "Image store off" }],
      fix: "replace_docker",
    } } });
    await report(null);
    expect(await fake.coordinator.read(minted.id)).toMatchObject({ success: { status: "pending" } });
    await report(failed("timed out", { failedStep: "storage" }));
    expect(await fake.coordinator.read(minted.id)).toMatchObject({ success: { status: "failed", failure: { step: "storage", blockers: [], fix: null } } });

    const attempt = await pendingFounder(fake, minted.token);
    const founder = attempt;
    await fake.coordinator.publish({ ...attempt, capability });
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: founder.machineId } });
    expect(await fake.coordinator.read(minted.id)).toMatchObject({ success: { status: "joined", machineId: founder.machineId } });
    expect(await fake.coordinator.read(minted.id, plainMember)).toMatchObject({ success: { status: "joined", machineId: founder.machineId } });
    expect(await Effect.runPromise(Effect.result(recordSetupStarted(minted.token)).pipe(Effect.provideService(Database, harness.database)))).toMatchObject({ failure: { _tag: "NotFound" } });

    await harness.pool.query("update machine_enrollment_token set joined_machine_id = null, expires_at = $2 where id = $1", [minted.id, new Date(Date.now() - 1000)]);
    expect(await fake.coordinator.read(minted.id)).toMatchObject({ success: { status: "expired" } });
    expect(await fake.coordinator.read("00000000-0000-4000-8000-000000000498")).toMatchObject({ failure: { _tag: "NotFound" } });
  });

  it("captures a setup report for the token's creator only when the token fits the outcome", async () => {
    const [pending = "", joined = ""] = tokens;
    await harness.pool.query("update machine_enrollment_token set joined_machine_id = $1 where token_hash = $2", [
      founderMachineId,
      hashEnrollmentToken(joined),
    ]);
    const steps = [{ name: "install", seconds: 1 }] as const;
    const succeeded: SetupReport = { outcome: "succeeded", profile: { arch: "x86_64" }, steps, totalSeconds: 2 };
    const failed: SetupReport = {
      outcome: "failed", profile: { arch: "x86_64" }, steps, totalSeconds: 2,
      failedStep: "enroll", failedStepSeconds: 1, error: "refused",
    };
    const record = async (token: string, report: SetupReport) => {
      const captured: Parameters<PostHogService["capture"]>[0][] = [];
      const recorder: PostHogService = {
        capture: (input) => Effect.sync(() => void captured.push(input)),
        identify: () => Effect.void,
        identifyOrganization: () => Effect.void,
      };
      const result = await Effect.runPromise(recordMachineSetupReport({ token, report }).pipe(
        Effect.result,
        Effect.provideService(Database, harness.database),
        Effect.provideService(PostHog, recorder),
      ));
      return { ok: Result.isSuccess(result), captured };
    };

    expect(await record(joined, succeeded)).toEqual({ ok: true, captured: [{
      userId,
      organizationId,
      event: "server_setup_succeeded",
      properties: { arch: "x86_64", step_install_seconds: 1, total_seconds: 2 },
    }] });
    expect(await record(pending, failed)).toEqual({ ok: true, captured: [{
      userId,
      organizationId,
      event: "server_setup_failed",
      properties: {
        arch: "x86_64", step_install_seconds: 1, total_seconds: 2,
        failed_step: "enroll", failed_step_seconds: 1, error: "refused",
      },
    }] });
    for (const [token, report] of [[pending, succeeded], [joined, failed], ["pmet_unknown", succeeded]] as const) {
      expect(await record(token, report), `${token} ${report.outcome}`).toEqual({ ok: false, captured: [] });
    }
  });

  it("encrypts the authenticated candidate before completion and preserves it on exact retry", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(await fake.coordinator.completeFounding({ ...attempt, stage: "publish", capability })).toMatchObject({ success: { machineId: attempt.machineId } });
    const saved = await harness.pool.query("select encrypted_capability, cluster_key from organization_machine");
    expect(JSON.stringify(saved.rows)).not.toContain(capability);
    expect(enrollmentSettings.encryption.decrypt(saved.rows[0].encrypted_capability)).toBe(capability);
    expect(saved.rows[0].cluster_key).toBe(hashEnrollmentToken(attempt.pairingCredential));
    expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
    expect((await harness.pool.query("select encrypted_capability, cluster_key from organization_machine")).rows).toEqual(saved.rows);
    expect((await harness.pool.query("select founder_machine_id, founder_claim_machine_id from organization_pairing")).rows).toEqual([
      { founder_machine_id: null, founder_claim_machine_id: attempt.machineId },
    ]);
    expect(fake.connected).toEqual([expect.objectContaining({ connections: [{ management: capability, machine_id: attempt.machineId }] })]);
    expect(fake.observations()).toBe(1);
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    expect(fake.connected).toEqual([expect.objectContaining({ connections: [{ management: capability, machine_id: attempt.machineId }] }), expect.objectContaining({ connections: [{ management: capability, machine_id: attempt.machineId, name: "node-0" }] })]);
    expect(fake.closed()).toBe(2);
    expect(fake.observations()).toBe(2);
    expect(await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(0) })).toMatchObject({ success: { kind: "initialize", resumed: true } });
    expect(await fake.coordinator.tryRevokePairing(organizationId)).toBe(false);
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({
      failure: { _tag: "Conflict", userFacing: true, message: expect.stringContaining("already finished joining") },
    });
  });

  it("refreshes credentials after a lost acknowledgement", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(0) }))
      .toMatchObject({ success: { kind: "initialize", resumed: true } });
    const before = await harness.pool.query("select cluster_key, is_dial_entry from organization_machine");
    expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" }))
      .toMatchObject({ success: { machineId: attempt.machineId } });
    expect(fake.connected.at(-1)).toMatchObject({ connections: [{ management: "ployz1:rotated", machine_id: attempt.machineId }] });
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    expect(fake.connected.at(-1)).toMatchObject({ connections: [{ management: "ployz1:rotated", machine_id: attempt.machineId }] });
    expect((await harness.pool.query("select cluster_key, is_dial_entry from organization_machine")).rows).toEqual(before.rows);
    expect(fake.closed()).toBe(fake.connected.length);
  });

  it("refreshes credentials within its Cluster time, and aborts the connection, when the Machine's session never closes", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.closeHangs = true;
    const started = performance.now();
    expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" }))
      .toMatchObject({ success: { machineId: attempt.machineId } });
    expect(performance.now() - started).toBeLessThan(SESSION_CLOSE_CLUSTER_MS + 8_000);
    expect(fake.aborts.aborted().at(-1)).toBe(true);
  }, 30_000);

  it("answers a join, and aborts the connection, when the shared Cluster session never closes", async () => {
    const fake = fakeSession(harness.database);
    await readyFounder(fake);
    fake.connection.closeHangs = true;
    const started = performance.now();
    expect(await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    expect(performance.now() - started).toBeLessThan(SESSION_CLOSE_CLUSTER_MS + 8_000);
    expect(fake.aborts.aborted().at(-1)).toBe(true);
  }, 30_000);

  const cantReach = expect.objectContaining({
    _tag: "Unavailable", userFacing: true, message: expect.stringContaining("through the relay or directly"),
  });

  const undialed = () => new RpcError({ code: "unavailable", message: "tcp connect error", details: null, unanswered: true });
  const unrouted = () => new RpcError({ code: "unavailable", message: "relay could not dial", details: null, targetUnreached: true });
  const refused = () => new RpcError({ code: "permission_denied", message: "identity mismatch", details: null });

  it.each([
    ["the dial fails", (fake: ReturnType<typeof fakeSession>) => { fake.connection.error = undialed(); }],
    ["the entry can't dial it", (fake: ReturnType<typeof fakeSession>) => { fake.connection.error = unrouted(); }],
    ["nothing answers in time", (fake: ReturnType<typeof fakeSession>) => { fake.connection.beforeConnect = () => new Promise(() => {}); }],
  ])("answers a refresh Cloud can't reach because %s with a retryable 503 that says why", async (_case, unreachable) => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    unreachable(fake);
    const refreshed = await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" });
    if (!Result.isFailure(refreshed)) throw new Error("Refresh succeeded without reaching the Machine");
    expect(refreshed.failure).toEqual(cantReach);
    expect(statusForPublicError(encodePublicError(refreshed.failure))).toBe(503);
  }, 45_000);

  it("keeps a Server's refusal of a refresh, so the Server doesn't retry it as unreachable", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = refused();
    const refreshed = await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" });
    if (!Result.isFailure(refreshed)) throw new Error("Refresh succeeded past the Server's refusal");
    expect(refreshed.failure).toMatchObject({ _tag: "PloyzProviderError" });
    expect(statusForPublicError(encodePublicError(refreshed.failure))).not.toBe(503);
  });

  it("answers a completion Cloud can't reach with a retryable 503 that says why, within its reach time", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.beforeConnect = () => new Promise(() => {});
    const started = performance.now();
    const completed = await fake.coordinator.completeFounding(attempt);
    expect(performance.now() - started).toBeLessThan(SERVER_REACH_TIMEOUT_MS + 2_000);
    if (!Result.isFailure(completed)) throw new Error("Completion succeeded without reaching the Machine");
    expect(completed.failure).toEqual(cantReach);
    expect(statusForPublicError(encodePublicError(completed.failure))).toBe(503);
  }, 45_000);

  it("doesn't call a completion that failed without the SDK's answer a refusal", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = new Error("Connecting to the organization's machines timed out");
    const completed = await fake.coordinator.completeFounding(attempt);
    if (!Result.isFailure(completed)) throw new Error("Completion succeeded without reaching the Machine");
    expect(completed.failure).toEqual(cantReach);
  });

  it("names a Server's refusal of completion instead of blaming the relay", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = refused();
    const completed = await fake.coordinator.completeFounding(attempt);
    if (!Result.isFailure(completed)) throw new Error("Completion succeeded past the Server's refusal");
    expect(completed.failure).toMatchObject({ _tag: "Unavailable", message: "This Server refused Cloud's connection." });
    expect(statusForPublicError(encodePublicError(completed.failure))).toBe(503);
  });

  it.each([
    ["names its release", "Machine 0123 runs Ployz 0.3.2, which can't show which Cluster it belongs to. Upgrade it to 0.3.3 or later over SSH: ployz server upgrade stable SERVER --connect ssh://USER@HOST", "This Server runs Ployz 0.3.2,"],
    ["says older than 0.3.3 without one", "Server machine-3 needs an upgrade: runs Ployz, which can't show which Cluster it belongs to. Upgrade it to 0.3.3 or later over SSH", "This Server runs a Ployz older than 0.3.3,"],
  ])("tells a Server too old to show its Cluster to upgrade, then rerun (%s)", async (_case, message, opening) => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = new RpcError({ code: "internal", message, details: null });
    const completed = await fake.coordinator.completeFounding(attempt);
    if (!Result.isFailure(completed)) throw new Error("Completion succeeded past the Server's refusal");
    expect(completed.failure).toMatchObject({ _tag: "Unavailable", userFacing: true });
    expect(completed.failure.message.startsWith(opening)).toBe(true);
    expect(completed.failure.message).toContain("Update ployz where you run ployz server add: curl -fsSL https://ployz.sh | sh (with sudo on the Server).");
    expect(completed.failure.message).toContain("rerun ployz server add while a server that holds your cluster's key is online");
    expect(statusForPublicError(encodePublicError(completed.failure))).toBe(503);
  });

  const keyed = (key: number, secret = 0xee) => `ployz1:${Buffer.concat([Buffer.alloc(32, key), Buffer.alloc(32, secret)]).toString("base64url")}`;

  it("keeps the management key a refreshed capability carries, and asks for its push target again", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    const saved = async () => (await harness.pool.query("select management_identity, push_target from organization_machine")).rows;
    const requests = () => vi.mocked(fake.coordinator.inngest.send).mock.calls
      .filter(([event]) => !Array.isArray(event) && "name" in event && event.name === "observe/push-target.requested").length;
    await fake.coordinator.publish({ ...attempt, capability: keyed(0xab) });
    expect(await saved()).toEqual([{ management_identity: "ab".repeat(32), push_target: null }]);
    expect(requests()).toBe(1);
    await harness.pool.query("update organization_machine set push_target = 'https://cloud.example.test/api/machines/x/observe'");
    expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x11) }))
      .toMatchObject({ success: { machineId: attempt.machineId } });
    expect(await saved()).toEqual([{ management_identity: "ab".repeat(32), push_target: null }]);
    expect(requests()).toBe(2);
  });

  describe("a founder's Cluster", () => {
    /** A Machine of the Cluster other than the founder. */
    async function otherMachine(attempt: { pairingCredential: string }) {
      const reserved = await harness.runEffect(reserveEnrollmentAssignment({
        organizationId, pairing: attempt.pairingCredential,
        identity: registerRequestFromEnrollmentIdentity(identity(2)), snapshot,
      }));
      // It joined some other way: the Organization's own allocation holds no claim to it.
      await harness.pool.query("delete from enrollment_allocation");
      return reserved.machine;
    }
    const dialRows = async () => (await harness.pool.query("select machine_id from organization_machine")).rows;
    const founderRow = async () => (await harness.pool.query("select founder_machine_id from organization_pairing")).rows;

    /** A refused first publication leaves the Organization free to start over: a new token founds another Server. */
    async function expectReleased(fake: ReturnType<typeof fakeSession>, attempt: Awaited<ReturnType<typeof pendingFounder>>) {
      expect(await dialRows()).toEqual([]);
      expect(await founderRow()).toEqual([]);
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(0) })).toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) }))
        .toMatchObject({ success: { kind: "initialize", resumed: false } });
    }

    it("refuses publication while the Cluster has other Machines, and lets go of the attempt", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      fake.cluster.snapshot = { ...snapshot, machines: [await otherMachine(attempt)] };
      expect(await fake.coordinator.publish({ ...attempt, capability }))
        .toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_NOT_FRESH } });
      await expectReleased(fake, attempt);
    });

    it("refuses a founder that changes one Waypost key byte on retry or publication", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      const swapped = changedWaypostKey(0);
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: swapped })).toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.enroll({ token: await issueToken(), identity: swapped })).toMatchObject({ failure: { _tag: "Conflict" } });
      fake.cluster.snapshot = { ...snapshot, machines: [{ ...serverAt(0, "0.5.0"), waypost_key: swapped.waypostKey }] };
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ failure: { _tag: "Conflict" } });
      await expectReleased(fake, attempt);
    });

    it("keeps no connection to a founder running another release line", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      fake.cluster.snapshot = { ...snapshot, machines: [serverAt(0, "0.4.0")] };
      expect(await fake.coordinator.publish({ ...attempt, capability }))
        .toMatchObject({ failure: { _tag: "Conflict", userFacing: true } });
      expect(await dialRows()).toEqual([]);
    });

    it("publishes a founder that trusts the Device its First Key named", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      fake.cluster.managementClients = ["cloud", "device-first-key"];
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it.each([["laptop"], ["cli-other-organization"]])(
      "refuses a first publication while the Server holds a %s management client", async (label) => {
        const fake = fakeSession(harness.database);
        const attempt = await pendingFounder(fake);
        fake.cluster.managementClients = ["cloud", label];
        expect(await fake.coordinator.publish({ ...attempt, capability }))
          .toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_NOT_FRESH } });
        expect(fake.cluster.managementClients).toEqual(["cloud", label]);
        await expectReleased(fake, attempt);
      },
    );

    it("keeps the claim when a token that only resumed it is refused", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      const token = await issueToken();
      const resumed = await fake.coordinator.enroll({ token, identity: identity(0) });
      if (Result.isFailure(resumed) || resumed.success.kind !== "initialize") throw new Error("No resumed claim");
      fake.cluster.managementClients = ["cloud", "laptop"];
      expect(await fake.coordinator.publish({ ...attempt, token, pairingCredential: resumed.success.pairing.secret, capability }))
        .toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_NOT_FRESH } });
      expect(await founderRow()).toHaveLength(1);
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(0) }))
        .toMatchObject({ success: { kind: "initialize", resumed: true } });
    });

    it("refuses a Server that answers as another Machine", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      fake.cluster.inspectedId = identity(2).machineId;
      expect(await fake.coordinator.publish({ ...attempt, capability }))
        .toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_NOT_FRESH } });
      expect(await dialRows()).toEqual([]);
    });

    it.each(["the Cluster grew", "the founder changed its Waypost key"])(
      "refuses a refresh after %s and keeps the working credential for reset", async (change) => {
        const fake = fakeSession(harness.database);
        const attempt = await pendingFounder(fake);
        await fake.coordinator.publish({ ...attempt, capability });
        const machine = change === "the Cluster grew" ? await otherMachine(attempt)
          : { ...serverAt(0, "0.5.0"), waypost_key: changedWaypostKey(0).waypostKey };
        fake.cluster.snapshot = { ...snapshot, machines: [machine] };
        expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" }))
          .toMatchObject({ failure: { _tag: "Conflict" } });
        expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Conflict" } });
        expect(await founderRow()).toEqual([{ founder_machine_id: null }]);
        const saved = (await harness.pool.query("select encrypted_capability from organization_machine")).rows;
        expect(saved.map((row) => enrollmentSettings.encryption.decrypt(row.encrypted_capability))).toEqual(["ployz1:rotated"]);
        fake.cluster.revocable = true;
        expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
      },
    );

    /** Holds the next connection until the returned release, and resolves `held` once it waits. */
    function holdNextConnection(fake: ReturnType<typeof fakeSession>) {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      const state = { held: false };
      fake.connection.beforeConnect = async () => {
        if (state.held) return;
        state.held = true;
        await gate;
      };
      return { release, waiting: () => vi.waitFor(() => expect(state.held).toBe(true)) };
    }

    it("takes one Machine's publications in turn, none waiting, saving the credential its Server accepted last", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      const hold = holdNextConnection(fake);
      const first = fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x01) });
      await hold.waiting();
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x02) })).toMatchObject({ failure: { _tag: "Unavailable" } });
      hold.release();
      expect(await first).toMatchObject({ success: { machineId: attempt.machineId } });
      // The CLI retries the 503.
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x02) })).toMatchObject({ success: { machineId: attempt.machineId } });
      const saved = (await harness.pool.query("select encrypted_capability from organization_machine")).rows;
      expect(saved.map((row) => enrollmentSettings.encryption.decrypt(row.encrypted_capability))).toEqual([fake.cluster.accepted]);
      expect(fake.cluster.accepted).toBe(keyed(0xab, 0x02));
      expect((await harness.pool.query("select founder_publication from organization_pairing")).rows).toEqual([{ founder_publication: null }]);
    });

    it("saves the credential a founder's reads activated even when its request is cancelled", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x01) })).toMatchObject({ success: { machineId: attempt.machineId } });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      let observing = false;
      fake.connection.beforeObserve = async () => { observing = true; await gate; };
      const request = new AbortController();
      const rotated = fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x02) }, request.signal).catch(() => undefined);
      await vi.waitFor(() => expect(observing).toBe(true));
      expect(fake.cluster.accepted).toBe(keyed(0xab, 0x02));
      request.abort();
      release();
      await rotated;
      await vi.waitFor(async () => {
        const saved = (await harness.pool.query("select encrypted_capability from organization_machine")).rows;
        expect(saved.map((row) => enrollmentSettings.encryption.decrypt(row.encrypted_capability))).toEqual([keyed(0xab, 0x02)]);
      });
      await vi.waitFor(async () => {
        expect((await harness.pool.query("select founder_publication from organization_pairing")).rows).toEqual([{ founder_publication: null }]);
      });
    });

    it("keeps the credential a refresh's first read activated when a later read fails", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x01) })).toMatchObject({ success: { machineId: attempt.machineId } });
      fake.connection.beforeObserve = () => new Promise(() => {});
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xab, 0x02) })).toMatchObject({ failure: { _tag: "Unavailable" } });
      expect(fake.cluster.accepted).toBe(keyed(0xab, 0x02));
      const saved = (await harness.pool.query("select encrypted_capability from organization_machine")).rows;
      expect(saved.map((row) => enrollmentSettings.encryption.decrypt(row.encrypted_capability))).toEqual([keyed(0xab, 0x02)]);
    });

    it("takes the turn of a publication that never finished once it lapses", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      await harness.pool.query("update organization_pairing set founder_publication=gen_random_uuid(), founder_publication_until=now()+interval '1 minute'");
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ failure: { _tag: "Unavailable" } });
      await harness.pool.query("update organization_pairing set founder_publication_until=now()-interval '1 second'");
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
      expect((await harness.pool.query("select founder_publication from organization_pairing")).rows).toEqual([{ founder_publication: null }]);
    });

    it("lets another Organization's founder publish while one Organization's founder verifies", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      const otherId = "00000000-0000-4000-8000-000000000403";
      const otherToken = "pmet_other_organization";
      await harness.pool.query("insert into organization(id,name,slug) values($1,'Other','other')", [otherId]);
      await harness.pool.query("insert into machine_enrollment_token(organization_id,created_by_user_id,token_hash,expires_at) values($1,$2,$3,now()+interval '1 day')", [otherId, userId, hashEnrollmentToken(otherToken)]);
      const other = await fake.coordinator.enroll({ token: otherToken, identity: identity(1) });
      if (Result.isFailure(other) || other.success.kind !== "initialize") throw new Error("Other founder missing");
      const hold = holdNextConnection(fake);
      const held = fake.coordinator.publish({ ...attempt, capability });
      await hold.waiting();
      fake.cluster.snapshot = { ...snapshot, machines: [serverAt(1, "0.5.0")] };
      expect(await fake.coordinator.publish({ token: otherToken, machineId: identity(1).machineId, pairingCredential: other.success.pairing.secret, capability }))
        .toMatchObject({ success: { machineId: identity(1).machineId } });
      fake.cluster.snapshot = { ...snapshot, machines: [serverAt(0, "0.5.0")] };
      hold.release();
      expect(await held).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it("counts the slots Cloud fills through its connection as Cloud's", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      await fake.coordinator.publish({ ...attempt, capability });
      fake.cluster.managementClients = ["cloud", "cli-signed-in", "device-approved"];
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
      expect(await founderRow()).toEqual([{ founder_machine_id: attempt.machineId }]);
    });

    it("refuses completion once another Machine is in the Cluster, keeping the credential reset revokes", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
      fake.cluster.snapshot = { ...snapshot, machines: [await otherMachine(attempt)] };
      expect(await fake.coordinator.completeFounding(attempt))
        .toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_NOT_FRESH } });
      expect(await founderRow()).toEqual([{ founder_machine_id: null }]);
      expect(await dialRows()).toEqual([{ machine_id: attempt.machineId }]);
      fake.cluster.revocable = true;
      expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
    });

    it("accepts a completion that raced the one committing the founder, once the Cluster grew", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      await fake.coordinator.publish({ ...attempt, capability });
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      let holding = true;
      fake.connection.beforeConnect = async () => { if (holding) { holding = false; await held; } };
      const late = fake.coordinator.completeFounding(attempt);
      await vi.waitFor(() => expect(holding).toBe(false));
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
      fake.cluster.managementClients = ["cloud", "laptop"];
      release();
      expect(await late).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it("lets a refusing founder let go of its claim", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.completeFounding({ ...attempt, stage: "release" }))
        .toMatchObject({ success: { machineId: attempt.machineId, released: true } });
      await expectReleased(fake, attempt);
    });

    it("keeps a claim Cloud already holds a connection for", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      await fake.coordinator.publish({ ...attempt, capability });
      expect(await fake.coordinator.completeFounding({ ...attempt, stage: "release" })).toMatchObject({ failure: { _tag: "Conflict" } });
      expect(await dialRows()).toHaveLength(1);
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it("keeps a claim whose pairing the release doesn't name", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.completeFounding({ ...attempt, pairingCredential: "ppair_fake", stage: "release" }))
        .toMatchObject({ failure: { _tag: "Conflict" } });
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it("keeps a claim for a release under a token that only resumed it", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      const token = await issueToken();
      const resumed = await fake.coordinator.enroll({ token, identity: identity(0) });
      if (Result.isFailure(resumed) || resumed.success.kind !== "initialize") throw new Error("No resumed claim");
      expect(await fake.coordinator.completeFounding({ ...attempt, token, pairingCredential: resumed.success.pairing.secret, stage: "release" }))
        .toMatchObject({ failure: { _tag: "Conflict" } });
      expect(await founderRow()).toHaveLength(1);
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(0) }))
        .toMatchObject({ success: { kind: "initialize", resumed: true } });
    });

    it("keeps a committed founder", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      await fake.coordinator.publish({ ...attempt, capability });
      await fake.coordinator.completeFounding(attempt);
      expect(await fake.coordinator.completeFounding({ ...attempt, stage: "release" })).toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await founderRow()).toEqual([{ founder_machine_id: attempt.machineId }]);
    });

    it("founds a Cluster whose only Machine is the founder, holding only Cloud's management client", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await pendingFounder(fake);
      expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ success: { machineId: attempt.machineId } });
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
      expect(await founderRow()).toEqual([{ founder_machine_id: attempt.machineId }]);
    });

    it("lets a founded Cluster grow: joins and a retried completion don't need it fresh", async () => {
      const fake = fakeSession(harness.database);
      const attempt = await readyFounder(fake);
      fake.cluster.managementClients = ["cloud", "laptop"];
      fake.cluster.snapshot = { ...snapshot, machines: [await otherMachine(attempt)] };
      expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
      expect(await founderRow()).toEqual([{ founder_machine_id: attempt.machineId }]);
    });
  });

  it("refuses a refresh that hands Cloud a different management key", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability: keyed(0xab) });
    const before = await harness.pool.query("select * from organization_machine");
    const connections = fake.connected.length;
    expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0xcd) })).toMatchObject({
      failure: { _tag: "Conflict", reason: "identity_changed", userFacing: true },
    });
    expect((await harness.pool.query("select * from organization_machine")).rows).toEqual(before.rows);
    expect(enrollmentSettings.encryption.decrypt(before.rows[0].encrypted_capability)).toBe(keyed(0xab));
    expect(fake.connected).toHaveLength(connections);
  });

  it.each([
    ["unreachable", undialed, "Unavailable"],
    ["identity mismatch", refused, "PloyzProviderError"],
  ])("preserves saved credentials when refresh verification fails: %s", async (_case, error, tag) => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    const before = await harness.pool.query("select * from organization_machine");
    fake.connection.error = error();
    expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:unverified" }))
      .toMatchObject({ failure: { _tag: tag } });
    expect((await harness.pool.query("select * from organization_machine")).rows).toEqual(before.rows);
  });

  // A founder's publications take turns instead ("takes one Machine's publications in turn"), so a joiner's refresh is overtaken.
  it.each(["new publication", "removal", "expired token"])("rejects a refresh overtaken by %s", async (change) => {
    const fake = fakeSession(harness.database);
    const founder = await readyFounder(fake);
    expect(await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    fake.cluster.snapshot = joinedSnapshot(fake.published[0]);
    const attempt = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    await fake.coordinator.publish({ ...attempt, capability });
    let entered = () => {};
    let release = () => {};
    const verifying = new Promise<void>((resolve) => { entered = resolve; });
    const resume = new Promise<void>((resolve) => { release = resolve; });
    fake.connection.beforeConnect = async (options) => {
      if ("connections" in options && options.connections.some((connection) => "management" in connection && connection.management === "ployz1:delayed")) {
        entered();
        await resume;
      }
    };
    const delayed = fake.coordinator.publish({ ...attempt, capability: "ployz1:delayed" });
    await verifying;
    try {
      if (change === "new publication") {
        expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:newer" }))
          .toMatchObject({ success: { machineId: attempt.machineId } });
      } else if (change === "removal") {
        await fake.coordinator.disable();
      } else {
        await harness.pool.query("update machine_enrollment_token set expires_at = now() - interval '1 second'");
      }
      const before = await harness.pool.query("select * from organization_machine");
      release();
      expect(Result.isFailure(await delayed)).toBe(true);
      expect((await harness.pool.query("select * from organization_machine")).rows).toEqual(before.rows);
      expect(fake.closed()).toBe(fake.connected.length);
    } finally {
      release();
      await delayed;
    }
  });

  it("publishes and confirms a joining candidate from its saved assignment without changing the founder", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    const joined = await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
    expect(joined).toMatchObject({ success: { kind: "join" } });
    const assignment = fake.published[0];
    expect(assignment?.machine.id).toBe(identity(1).machineId);
    expect(assignment?.machine).toMatchObject({ public_key: identity(1).publicKey, waypost_key: identity(1).waypostKey });
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: { ...identity(1), publicKey: identity(2).publicKey } }))
      .toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fake.published).toHaveLength(1);
    fake.cluster.snapshot = joinedSnapshot(assignment);

    const candidate = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    const connectionCount = fake.connected.length;
    for (const invalid of [
      { ...candidate, machineId: identity(2).machineId },
      { ...candidate, pairingCredential: "ppair_stale" },
      { ...candidate, token: "pmet_invalid" },
    ]) {
      expect(Result.isFailure(await fake.coordinator.publish({ ...invalid, capability: "ployz1:joining" }))).toBe(true);
      expect(Result.isFailure(await fake.coordinator.completeFounding(invalid))).toBe(true);
    }
    expect(await fake.coordinator.completeFounding(candidate)).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fake.connected).toHaveLength(connectionCount);
    expect(await fake.coordinator.completeFounding({ ...candidate, stage: "publish", capability: "ployz1:joining" }))
      .toMatchObject({ success: { machineId: candidate.machineId } });
    expect(await fake.coordinator.publish({ ...candidate, capability: "ployz1:joining" }))
      .toMatchObject({ success: { machineId: candidate.machineId } });
    expect(await fake.coordinator.publish({ ...candidate, capability: "ployz1:replacement" }))
      .toMatchObject({ success: { machineId: candidate.machineId } });

    const dialsBeforeCompletion = fake.connected.length;
    expect(await fake.coordinator.completeFounding(candidate)).toMatchObject({ success: { machineId: candidate.machineId } });
    expect(await fake.coordinator.completeFounding(candidate)).toMatchObject({ success: { machineId: candidate.machineId } });
    expect(fake.connected).toHaveLength(dialsBeforeCompletion);
    expect(fake.connected).toContainEqual(expect.objectContaining({ connections: [{
      management: "ployz1:replacement", machine_id: candidate.machineId, addresses: ["203.0.113.2", "10.0.0.2"],
    }] }));
    expect((await harness.pool.query("select founder_machine_id, founder_claim_machine_id from organization_pairing")).rows)
      .toEqual([{ founder_machine_id: founder.machineId, founder_claim_machine_id: founder.machineId }]);
    await harness.pool.query("update organization_machine set is_dial_entry = (machine_id = $1)", [candidate.machineId]);
    expect(await fake.coordinator.connections()).toEqual({ kind: "ready", generation: hashEnrollmentToken(founder.pairingCredential), connections: [
      { management: "ployz1:replacement", machine_id: candidate.machineId, name: "node-1", addresses: ["203.0.113.2", "10.0.0.2"] },
      { management: capability, machine_id: founder.machineId, name: "node-0" },
    ], sealingPublicKey: null });
    expect(await fake.coordinator.open()).toMatchObject({ status: "connected" });
    expect(fake.connected.at(-1)).toMatchObject({ connections: [
      { management: "ployz1:replacement", machine_id: candidate.machineId },
      { management: capability, machine_id: founder.machineId },
    ] });
  });

  it("stores the name each Server enrolled with, and refreshes it from what the Cluster reports", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const names = async () => (await harness.pool.query<{ machine_id: string; machine_name: string | null }>(
      "select machine_id, machine_name from organization_machine order by machine_id",
    )).rows.map((row) => [row.machine_id, row.machine_name]);
    const founder = await readyFounder(fake);
    await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
    const joiner = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    await fake.coordinator.publish({ ...joiner, capability: "ployz1:joining" });
    // Claimed before Cloud kept names: nothing to store until the Cluster names it.
    fake.cluster.snapshot = joinedSnapshot(await harness.runEffect(reserveEnrollmentAssignment({
      organizationId, pairing: founder.pairingCredential,
      identity: registerRequestFromEnrollmentIdentity(identity(2)), snapshot,
    })));
    await fake.coordinator.publish({
      ...founder, token: await issueToken(identity(2)), machineId: identity(2).machineId, capability: "ployz1:unnamed",
    });
    expect(await names()).toEqual([
      [founder.machineId, "node-0"], [joiner.machineId, "node-1"], [identity(2).machineId, null],
    ]);

    // A Server the Cluster doesn't report keeps the name Cloud has.
    fake.cluster.frames = [[[founder.machineId, "web-1"], [identity(2).machineId, "node-2"], [identity(9).machineId, "stranger"]]];
    await fake.coordinator.firstRows();
    // The read hands its names to a write it doesn't wait on.
    await expect.poll(names).toEqual([
      [founder.machineId, "web-1"], [joiner.machineId, "node-1"], [identity(2).machineId, "node-2"],
    ]);

    fake.cluster.frames = [[[founder.machineId, "web-1"]], [[founder.machineId, "web-2"], [joiner.machineId, "db-1"]]];
    expect((await fake.coordinator.foldAll()).machines).toHaveLength(2);
    await expect.poll(names).toEqual([
      [founder.machineId, "web-2"], [joiner.machineId, "db-1"], [identity(2).machineId, "node-2"],
    ]);
    // What Cloud dials with, a Deployment's runner included, names each Server.
    await harness.pool.query("update organization_machine set machine_name = null where machine_id = $1", [identity(2).machineId]);
    const dialed = await fake.coordinator.connections();
    expect(dialed.kind === "ready" ? dialed.connections.map(({ machine_id, name }) => [machine_id, name]) : dialed)
      .toEqual(expect.arrayContaining([
        [founder.machineId, "web-2"], [joiner.machineId, "db-1"], [identity(2).machineId, undefined],
      ]));
    expect(dialed.kind === "ready" && dialed.connections.find(({ machine_id }) => machine_id === identity(2).machineId))
      .not.toHaveProperty("name");
  });

  it("rejects unauthorized, stale, and wrong-Machine publications and completions before connecting", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    for (const input of [
      { ...attempt, token: "pmet_invalid" },
      { ...attempt, pairingCredential: "ppair_stale" },
      { ...attempt, machineId: identity(1).machineId },
    ]) {
      expect(Result.isFailure(await fake.coordinator.publish({ ...input, capability }))).toBe(true);
      expect(Result.isFailure(await fake.coordinator.completeFounding(input))).toBe(true);
    }
    expect((await harness.pool.query("select * from organization_machine")).rowCount).toBe(0);
    expect(fake.connected).toEqual([]);
    const changedMachine = await fake.coordinator.enroll({ token: attempt.token, identity: { ...identity(0), machineId: identity(1).machineId } });
    expect(changedMachine).toMatchObject({ failure: { _tag: "Unauthorized" } });
    await harness.pool.query("update machine_enrollment_token set expires_at = now() - interval '1 second'");
    expect(Result.isFailure(await fake.coordinator.publish({ ...attempt, capability }))).toBe(true);
    expect(Result.isFailure(await fake.coordinator.completeFounding(attempt))).toBe(true);
  });

  it("scopes colliding Machine IDs by Organization and current pairing", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    const otherId = "00000000-0000-4000-8000-000000000403";
    const otherToken = "pmet_other_organization";
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Other','other')", [otherId]);
    await harness.pool.query("insert into machine_enrollment_token(organization_id,created_by_user_id,token_hash,expires_at) values($1,$2,$3,now()+interval '1 day')", [otherId, userId, hashEnrollmentToken(otherToken)]);
    const other = await fake.coordinator.enroll({ token: otherToken, identity: identity(0) });
    if (Result.isFailure(other) || other.success.kind !== "initialize") throw new Error("Other founder missing");
    const otherAttempt = { ...attempt, token: otherToken, pairingCredential: other.success.pairing.secret };
    expect(await fake.coordinator.publish({ ...attempt, token: otherToken, capability })).toMatchObject({ failure: { _tag: "Conflict" } });
    await fake.coordinator.publish({ ...attempt, capability });
    await fake.coordinator.publish({ ...otherAttempt, capability: "ployz1:other" });
    expect(await fake.coordinator.connections()).toEqual({ kind: "ready", generation: hashEnrollmentToken(attempt.pairingCredential), connections: [{ management: capability, machine_id: attempt.machineId, name: "node-0" }], sealingPublicKey: null });
    expect(await fake.coordinator.connections(otherId)).toEqual({ kind: "ready", generation: hashEnrollmentToken(otherAttempt.pairingCredential), connections: [{ management: "ployz1:other", machine_id: attempt.machineId, name: "node-0" }], sealingPublicKey: null });
    await harness.pool.query("update organization_pairing set encrypted_pairing_secret = $1::jsonb where organization_id = $2", [JSON.stringify(enrollmentSettings.encryption.encrypt("ppair_replacement")), organizationId]);
    expect(await fake.coordinator.connections()).toEqual({ kind: "ready", generation: hashEnrollmentToken("ppair_replacement"), connections: [], sealingPublicKey: null });
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(await fake.coordinator.completeFounding({ ...attempt, pairingCredential: "ppair_replacement" })).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fake.connected).toHaveLength(2);
  });

  it.each(["connection timed out", "Machine identity mismatch"])("keeps the published claim pending after %s", async (message) => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = new Error(message);
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Unavailable" } });
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows).toEqual([{ founder_machine_id: null }]);
    expect(await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(0) })).toMatchObject({ success: { kind: "initialize", resumed: true } });
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) })).toMatchObject({ success: { kind: "not_yet" } });
    fake.connection.error = null;
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    expect(fake.observations()).toBe(2);
  });

  it("accepts both exact completions racing the ready transaction", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    fake.connection.beforeConnect = async () => {
      if (fake.connected.length === 2) release();
      await gate;
    };
    const results = await Promise.all([fake.coordinator.completeFounding(attempt), fake.coordinator.completeFounding(attempt)]);
    expect(results.every(Result.isSuccess)).toBe(true);
    expect(fake.closed()).toBe(3);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows).toEqual([{ founder_machine_id: attempt.machineId }]);
  });

  it("rejects a pairing replacement during joining before allocating or registering", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    fake.connection.beforeConnect = async () => {
      await harness.pool.query("update organization_pairing set encrypted_pairing_secret = $1::jsonb where organization_id = $2", [
        JSON.stringify(enrollmentSettings.encryption.encrypt("ppair_replacement")), organizationId,
      ]);
    };
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) }))
      .toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fake.observations()).toBe(3);
    expect(fake.registerCalls()).toBe(0);
    expect(fake.closed()).toBe(3);
    expect((await harness.pool.query("select * from enrollment_allocation")).rowCount).toBe(0);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows)
      .toEqual([{ founder_machine_id: founder.machineId }]);
  });

  it("rejects a pairing replacement that races shared connection confirmation", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.beforeConnect = async () => {
      await harness.pool.query("update organization_pairing set encrypted_pairing_secret = $1::jsonb where organization_id = $2", [
        JSON.stringify(enrollmentSettings.encryption.encrypt("ppair_replacement")), organizationId,
      ]);
    };
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(fake.closed()).toBe(2);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows).toEqual([{ founder_machine_id: null }]);
    await harness.pool.query("delete from organization_pairing where organization_id = $1", [organizationId]);
    expect(await fake.coordinator.connections()).toEqual({ kind: "missing" });
    expect(await fake.coordinator.tryRevokePairing(organizationId)).toBe(false);
  });

  const sealingKeys = () => harness.pool.query<{ cluster_key: string; public_key: string }>(
    "select cluster_key, public_key from cluster_sealing_key where organization_id = $1", [organizationId],
  ).then((result) => result.rows);
  const held = (letter: string) => ({ kind: "held" as const, publicKey: `${letter.repeat(43)}=` });
  /** Effect's default logger writes every level through `console.log`, naming the level before the message. */
  const logged = (level: "WARN" | "ERROR", text: string) => {
    const spy = vi.spyOn(console, "log");
    return {
      count: () => spy.mock.calls.map((args) => inspect(args, { depth: null })).filter((line) => line.includes(` ${level} `) && line.includes(text)).length,
      [Symbol.dispose]: () => spy.mockRestore(),
    };
  };

  it("keeps the first Sealing Key its pairing reports and logs a different one as an error", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: held("A") })).toMatchObject({ success: { machineId: founder.machineId } });
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: held("A") })).toMatchObject({ success: { machineId: founder.machineId } });
    const recorded = [{ cluster_key: hashEnrollmentToken(founder.pairingCredential), public_key: held("A").publicKey }];
    expect(await sealingKeys()).toEqual(recorded);

    await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
    const joiner = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    await fake.coordinator.publish({ ...joiner, capability: "ployz1:joining" });
    using errors = logged("ERROR", "unlike the one its Cluster first reported");
    expect(await fake.coordinator.completeFounding({ ...joiner, sealing: held("B") })).toMatchObject({ success: { machineId: joiner.machineId } });
    expect(await sealingKeys()).toEqual(recorded);
    expect(errors.count()).toBe(1);
  });

  it("refuses a Server whose Cluster's Sealing Key another Organization recorded, and records nothing", async () => {
    const other = "00000000-0000-4000-8000-0000000089aa";
    await harness.pool.query("insert into organization (id,name,slug) values ($1,'Owner','sealing-owner')", [other]);
    await harness.pool.query("insert into sealing_key_owner (public_key, organization_id) values ($1,$2)", [held("A").publicKey, other]);
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    using errors = logged("ERROR", "another Organization's Cluster recorded");
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: held("A") })).toMatchObject({
      failure: {
        _tag: "Conflict",
        userFacing: true,
        message: "This Server's Cluster is already connected to another Organization in Ployz Cloud. Contact Ployz support to move it.",
      },
    });
    expect(await sealingKeys()).toEqual([]);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows).toEqual([{ founder_machine_id: null }]);
    expect(errors.count()).toBe(1);
    expect((await harness.pool.query("select organization_id from sealing_key_owner")).rows).toEqual([{ organization_id: other }]);

    // A Server of its own Cluster still completes.
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: held("B") })).toMatchObject({ success: { machineId: founder.machineId } });
    expect(await sealingKeys()).toEqual([{ cluster_key: hashEnrollmentToken(founder.pairingCredential), public_key: held("B").publicKey }]);
  });

  it("records no Sealing Key for a Server that joined without one, and warns", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    using warnings = logged("WARN", "joined without its Cluster's Sealing Key");
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: { kind: "needs_access" } }))
      .toMatchObject({ success: { machineId: founder.machineId } });
    expect(await sealingKeys()).toEqual([]);
    expect(warnings.count()).toBe(1);
  });

  it("records no first Sealing Key a joining Server reports, and still completes it", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    expect(await fake.coordinator.completeFounding({ ...founder, sealing: { kind: "needs_access" } }))
      .toMatchObject({ success: { machineId: founder.machineId } });

    await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
    const joiner = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    await fake.coordinator.publish({ ...joiner, capability: "ployz1:joining" });
    using warnings = logged("WARN", "waits for the first Server's report");
    expect(await fake.coordinator.completeFounding({ ...joiner, sealing: held("B") })).toMatchObject({ success: { machineId: joiner.machineId } });
    expect(await sealingKeys()).toEqual([]);
    expect(warnings.count()).toBe(1);
  });

  it("drops the Sealing Key of a completion its Organization re-paired under", async () => {
    const fake = fakeSession(harness.database);
    const founder = await readyFounder(fake);
    await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
    const joiner = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };
    await fake.coordinator.publish({ ...joiner, capability: "ployz1:joining" });
    fake.connection.beforeConnect = async () => {
      await harness.pool.query("update organization_pairing set encrypted_pairing_secret = $1::jsonb where organization_id = $2", [
        JSON.stringify(enrollmentSettings.encryption.encrypt("ppair_replacement")), organizationId,
      ]);
    };
    expect(await fake.coordinator.completeFounding({ ...joiner, sealing: held("B") })).toMatchObject({ failure: { _tag: "Conflict" } });
    expect(await sealingKeys()).toEqual([]);
  });

  describe("the founder's recovery backup", () => {
    const backup = (fill: number) => Buffer.concat([Buffer.from([1]), Buffer.alloc(76, fill)]).toString("base64");
    const organizationKey = () => harness.pool.query<{ public_key: string; recovery_blob: string | null }>(
      "select public_key, recovery_blob from organization_sealing_key where organization_id = $1", [organizationId],
    ).then((result) => result.rows);
    const storeOrganizationKey = (letter: string, recoveryBlob: string | null) => harness.pool.query(
      "insert into organization_sealing_key (organization_id, public_key, recovery_blob) values ($1, $2, $3)",
      [organizationId, held(letter).publicKey, recoveryBlob],
    );
    const founderMachine = () => harness.pool.query<{ founder_machine_id: string | null }>("select founder_machine_id from organization_pairing")
      .then((result) => result.rows);
    const completeWithBackup = async (recoveryBackup: { publicKey: string; backup: string }) => {
      const fake = fakeSession(harness.database);
      const founder = await pendingFounder(fake);
      await fake.coordinator.publish({ ...founder, capability });
      const complete = () => fake.coordinator.completeFounding({ ...founder, sealing: held("A"), recoveryBackup });
      return { founder, complete };
    };

    it("is stored with the key, echoed as its digest, and accepted again on retry", async () => {
      const { founder, complete } = await completeWithBackup({ publicKey: held("A").publicKey, backup: backup(2) });
      const completed = { success: { machineId: founder.machineId, recoveryBackupDigest: recoveryDigest(backup(2)) } };

      expect(await complete()).toMatchObject(completed);
      expect(await complete()).toMatchObject(completed);
      expect(await organizationKey()).toEqual([{ public_key: held("A").publicKey, recovery_blob: backup(2) }]);
    });

    it("fills the Organization's recorded key that has no backup", async () => {
      const { complete } = await completeWithBackup({ publicKey: held("A").publicKey, backup: backup(2) });
      await storeOrganizationKey("A", null);

      expect(await complete()).toMatchObject({ success: { recoveryBackupDigest: recoveryDigest(backup(2)) } });
      expect(await organizationKey()).toEqual([{ public_key: held("A").publicKey, recovery_blob: backup(2) }]);
    });

    it("replaces another key that has no backup", async () => {
      const { complete } = await completeWithBackup({ publicKey: held("A").publicKey, backup: backup(2) });
      await storeOrganizationKey("B", null);

      expect(await complete()).toMatchObject({ success: { recoveryBackupDigest: recoveryDigest(backup(2)) } });
      expect(await organizationKey()).toEqual([{ public_key: held("A").publicKey, recovery_blob: backup(2) }]);
    });

    it("refuses another backup or another backed-up key, writes nothing and leaves the founder uncommitted", async () => {
      for (const [letter, stored] of [["A", backup(3)], ["B", backup(2)]] as const) {
        await harness.pool.query("delete from organization_sealing_key");
        const { complete } = await completeWithBackup({ publicKey: held("A").publicKey, backup: backup(2) });
        await storeOrganizationKey(letter, stored);

        expect(await complete()).toMatchObject({ failure: { _tag: "Conflict" } });
        expect(await organizationKey()).toEqual([{ public_key: held(letter).publicKey, recovery_blob: stored }]);
        expect(await sealingKeys()).toEqual([]);
        expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
      }
    });

    it("is required to commit another key while a backup or a copy holds the Organization's", async () => {
      const fake = fakeSession(harness.database);
      const founder = await pendingFounder(fake);
      await fake.coordinator.publish({ ...founder, capability });
      await storeOrganizationKey("B", backup(3));

      expect(await fake.coordinator.completeFounding({ ...founder, sealing: held("A") })).toMatchObject({ failure: { reason: "sealing_key_changed" } });
      expect(await organizationKey()).toEqual([{ public_key: held("B").publicKey, recovery_blob: backup(3) }]);
      expect(await sealingKeys()).toEqual([]);
      expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
    });

    it("is refused when it backs up a key other than the one the Server holds", async () => {
      const { complete } = await completeWithBackup({ publicKey: held("B").publicKey, backup: backup(2) });

      expect(await complete()).toMatchObject({ failure: { _tag: "Validation" } });
      expect(await organizationKey()).toEqual([]);
    });

    it("is refused as any callback for a token Cloud doesn't know", async () => {
      const { founder } = await completeWithBackup({ publicKey: held("A").publicKey, backup: backup(2) });
      const fake = fakeSession(harness.database);
      const recoveryBackup = { publicKey: held("A").publicKey, backup: backup(2) };

      expect(await fake.coordinator.completeFounding({ ...founder, token: "pmet_unknown", sealing: held("A"), recoveryBackup }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
    });
  });

  describe("a founder whose command abandons the Organization's key", () => {
    const oldPairing = hashEnrollmentToken("old-pairing");
    const backup = (fill: number) => Buffer.concat([Buffer.from([1]), Buffer.alloc(76, fill)]).toString("base64");
    const abandoned = held("K").publicKey;
    const fresh = held("N");
    const freshBackup = { publicKey: fresh.publicKey, backup: backup(4) };
    const otherCopy = held("C").publicKey;
    const keyRows = () => harness.pool.query<{ public_key: string; recovery_blob: string | null }>(
      "select public_key, recovery_blob from organization_sealing_key where organization_id = $1", [organizationId],
    ).then((result) => result.rows);
    const copyKeys = () => harness.pool.query<{ sealing_public_key: string }>(
      "select sealing_public_key from organization_recovery_copy where organization_id = $1 order by sealing_public_key", [organizationId],
    ).then((result) => result.rows.map((row) => row.sealing_public_key));
    const founderMachine = () => harness.pool.query<{ founder_machine_id: string | null }>("select founder_machine_id from organization_pairing")
      .then((result) => result.rows);
    /** Everything that could still recover K: its backup, a passkey's copies of it and of an older key, and an old pairing's record. */
    const recoverable = async () => ({
      key: await keyRows(),
      copies: await copyKeys(),
      oldPairing: (await harness.pool.query("select public_key from cluster_sealing_key where cluster_key = $1", [oldPairing])).rows,
    });
    const intact = {
      key: [{ public_key: abandoned, recovery_blob: backup(3) }],
      copies: [otherCopy, abandoned].sort(),
      oldPairing: [{ public_key: abandoned }],
    };
    const abandoning = { ...identity(0), abandonsSealingKey: abandoned };
    const enroll = (fake: ReturnType<typeof fakeSession>, machine: typeof abandoning | ReturnType<typeof identity> = abandoning) =>
      fake.coordinator.enroll({ token: tokens[0] ?? "", identity: machine });
    /** A founder whose enroll abandoned K, published, and its completion as the CLI sends it. */
    const claimed = async (fake = fakeSession(harness.database)) => {
      const result = await enroll(fake);
      if (Result.isFailure(result) || result.success.kind !== "initialize") throw new Error("Founder missing");
      const founder = { token: tokens[0] ?? "", machineId: abandoning.machineId, pairingCredential: result.success.pairing.secret };
      await fake.coordinator.publish({ ...founder, capability });
      const complete = (extra: Partial<Parameters<typeof fake.coordinator.completeFounding>[0]> = {}) =>
        fake.coordinator.completeFounding({ ...founder, sealing: fresh, recoveryBackup: freshBackup, abandonsSealingKey: abandoned, ...extra });
      return { fake, founder, recovery: result.success.recovery, complete };
    };
    const demote = () => harness.pool.query("update member set role = 'member' where user_id = $1", [userId]);
    const recoveryOf = (outcome: Awaited<ReturnType<typeof enroll>>) =>
      Result.isSuccess(outcome) && outcome.success.kind === "initialize" ? outcome.success.recovery : "not initialized";

    beforeEach(async () => {
      await harness.pool.query(
        "insert into organization_sealing_key (organization_id, public_key, recovery_blob) values ($1, $2, $3)",
        [organizationId, abandoned, backup(3)],
      );
      await harness.pool.query("insert into cluster_sealing_key (organization_id, cluster_key, public_key) values ($1, $2, $3)", [organizationId, oldPairing, abandoned]);
      await harness.pool.query(`insert into passkey (user_id, code, credential_id, algorithm, public_key, account)
        values ($1, 'aaaaaaaaaa', 'Y3JlZGVudGlhbA', 'es256', 'a2V5', 'enroll@example.com')`, [userId]);
      for (const key of [abandoned, otherCopy]) {
        await harness.pool.query(`insert into organization_recovery_copy (organization_id, user_id, holder_kind, holder_code, passkey_code, sealing_public_key, copy)
          values ($1, $2, 'passkey', 'aaaaaaaaaa', 'aaaaaaaaaa', $3, $4)`, [organizationId, userId, key, Buffer.alloc(80, 3).toString("base64")]);
      }
    });

    afterEach(async () => {
      await harness.pool.query("delete from passkey where user_id = $1", [userId]);
    });

    it("forgets nothing at claim, so a founder that never commits leaves K recoverable", async () => {
      const { recovery, complete } = await claimed();

      expect(recovery).toEqual({ kind: "back_up" });
      expect(await recoverable()).toEqual(intact);
      // The same Server rerun without the flag waits for K again, and can't commit a new key in its place.
      expect(recoveryOf(await enroll(fakeSession(harness.database), identity(0)))).toEqual({ kind: "seed", expectedPublicKey: abandoned, backup: backup(3) });
      expect(await complete({ abandonsSealingKey: undefined })).toMatchObject({ failure: { reason: "sealing_key_changed" } });
      expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
      expect(await recoverable()).toEqual(intact);
    });

    it("forgets K, its exact copies and nothing else as the founder commits its new key, once", async () => {
      const { complete } = await claimed();
      const committed = { success: { machineId: abandoning.machineId, recoveryBackupDigest: recoveryDigest(freshBackup.backup) } };

      expect(await complete()).toMatchObject(committed);
      const after = {
        key: [{ public_key: fresh.publicKey, recovery_blob: freshBackup.backup }],
        copies: [otherCopy],
        oldPairing: [{ public_key: abandoned }],
      };
      expect(await recoverable()).toEqual(after);
      // A lost reply's retry changes nothing more, and neither does the command's rerun before Cloud recorded the join.
      expect(await complete()).toMatchObject(committed);
      await harness.pool.query("update machine_enrollment_token set joined_machine_id = null");
      expect(recoveryOf(await enroll(fakeSession(harness.database))))
        .toEqual({ kind: "seed", expectedPublicKey: fresh.publicKey, backup: freshBackup.backup });
      expect(await recoverable()).toEqual(after);
    });

    it("commits one of two racing completions and forgets K once", async () => {
      const { complete } = await claimed();
      const outcomes = await Promise.all([complete(), complete()]);

      expect(outcomes).toEqual([expect.objectContaining({ success: expect.anything() }), expect.objectContaining({ success: expect.anything() })]);
      expect(await recoverable()).toMatchObject({ key: [{ public_key: fresh.publicKey }], copies: [otherCopy] });
    });

    it("is refused at claim, claiming nothing, when K isn't the Organization's key", async () => {
      for (const setup of [
        "update organization_sealing_key set public_key = '" + held("B").publicKey + "'",
        "delete from organization_sealing_key",
      ]) {
        await harness.pool.query(setup);
        const before = await recoverable();

        expect(await enroll(fakeSession(harness.database))).toMatchObject({ failure: { reason: "sealing_key_not_awaited" } });
        expect((await harness.pool.query("select * from organization_pairing")).rowCount).toBe(0);
        expect((await harness.pool.query("select claimed_machine_id from machine_enrollment_token where claimed_machine_id is not null")).rowCount).toBe(0);
        expect(await recoverable()).toEqual(before);
      }
    });

    it("is refused at commit when the Organization's key changed since the claim", async () => {
      const { complete } = await claimed();
      await harness.pool.query("update organization_sealing_key set public_key = $1", [held("B").publicKey]);

      expect(await complete()).toMatchObject({ failure: { reason: "sealing_key_not_awaited" } });
      expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
      expect(await keyRows()).toEqual([{ public_key: held("B").publicKey, recovery_blob: backup(3) }]);
      expect(await copyKeys()).toEqual(intact.copies);
    });

    it("is refused unless the token's maker may still remove Servers, at claim and at commit", async () => {
      await demote();
      expect(await enroll(fakeSession(harness.database))).toMatchObject({ failure: { _tag: "Forbidden" } });
      expect((await harness.pool.query("select * from organization_pairing")).rowCount).toBe(0);

      await harness.pool.query("update member set role = 'owner' where user_id = $1", [userId]);
      const { complete } = await claimed();
      await demote();
      expect(await complete()).toMatchObject({ failure: { _tag: "Forbidden" } });
      expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
      expect(await recoverable()).toEqual(intact);
    });

    it("is refused at commit without the new key and its backup", async () => {
      const { complete } = await claimed();
      for (const missing of [
        { recoveryBackup: undefined },
        { sealing: { kind: "needs_access" as const }, recoveryBackup: undefined },
        { sealing: undefined, recoveryBackup: undefined },
        { sealing: held("K"), recoveryBackup: { publicKey: abandoned, backup: backup(5) } },
      ]) {
        expect(await complete(missing)).toMatchObject({ failure: { reason: "sealing_key_changed" } });
        expect(await founderMachine()).toEqual([{ founder_machine_id: null }]);
        expect(await recoverable()).toEqual(intact);
      }
    });

    it("leaves K alone when the pairing it was claimed under is reset", async () => {
      const fake = fakeSession(harness.database);
      const { complete } = await claimed(fake);
      fake.cluster.revocable = true;
      expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });

      expect(await complete()).toMatchObject({ failure: {} });
      expect(await recoverable()).toEqual(intact);
    });

    it("is refused for a Server joining another founder's Cluster, claiming, reaching and registering nothing", async () => {
      const fake = fakeSession(harness.database);
      const founder = await pendingFounder(fake);
      const joiner = { token: tokens[1] ?? "", identity: { ...identity(1), abandonsSealingKey: abandoned } };
      const state = async () => ({
        pairing: (await harness.pool.query("select * from organization_pairing")).rows,
        tokens: (await harness.pool.query("select token_hash, claimed_machine_id, claimed_public_key, join_drafter, joined_machine_id from machine_enrollment_token order by token_hash")).rows,
        allocations: (await harness.pool.query("select * from enrollment_allocation")).rows,
        machines: (await harness.pool.query("select * from organization_machine")).rows,
        recoverable: await recoverable(),
      });

      // While another Server founds, it waits without claiming its token.
      const pending = await state();
      expect(await fake.coordinator.enroll(joiner)).toMatchObject({ success: { kind: "not_yet" } });
      expect(await state()).toEqual(pending);

      await fake.coordinator.publish({ ...founder, capability });
      await fake.coordinator.completeFounding(founder);
      const observed = fake.observations();
      const before = await state();
      expect(await fake.coordinator.enroll(joiner)).toMatchObject({ failure: { reason: "founded_elsewhere" } });
      expect(await state()).toEqual(before);
      expect(fake.observations()).toBe(observed);
      expect(fake.registerCalls()).toBe(0);

      // The same Server and token, without the flag, joins.
      expect(await fake.coordinator.enroll({ ...joiner, identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
      expect(fake.registerCalls()).toBe(1);
    });
  });

  /** Whether each of `issued` is still a live enrollment token. */
  const live = async (...issued: string[]) => {
    const { rows } = await harness.pool.query<{ token_hash: string }>("select token_hash from machine_enrollment_token where expires_at > now()");
    const hashes = new Set(rows.map((row) => row.token_hash));
    return issued.map((token) => hashes.has(hashEnrollmentToken(token)));
  };

  it("resets a first server that never published, ending its claim and keeping every other token", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    const joiner = await issueToken();
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
    expect((await harness.pool.query("select * from organization_pairing")).rowCount).toBe(0);
    expect(await live(attempt.token, tokens[1] ?? "", joiner)).toEqual([false, true, true]);
    expect(fake.observations()).toBe(0);
    expect(await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) }))
      .toMatchObject({ success: { kind: "initialize" } });
  });

  it("leaves the reset claim's Machine unable to enroll, publish or complete", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
    expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(0) })).toMatchObject({ failure: { _tag: "Unauthorized" } });
    expect(await fake.coordinator.publish({ ...attempt, capability })).toMatchObject({ failure: { _tag: "Unauthorized" } });
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Unauthorized" } });
    expect(fake.registerCalls()).toBe(0);
  });

  it("clears a founding claim an earlier reset left waiting on an unconfirmable removal", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.disable();
    expect((await harness.pool.query("select removal_endpoints from organization_pairing")).rows)
      .toEqual([{ removal_endpoints: [{ machineId: attempt.machineId, status: "unknown" }] }]);
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
    expect((await harness.pool.query("select * from organization_pairing")).rowCount).toBe(0);
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) }))
      .toMatchObject({ success: { kind: "initialize" } });
  });

  it("resets an Organization with no founding claim", async () => {
    const fake = fakeSession(harness.database);
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({ success: { reset: true } });
    expect(await live(...tokens)).toEqual([true, true]);
  });

  it("refuses a reset, writing nothing, while a reserved Join may hold the pairing", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await harness.pool.query(
      "insert into enrollment_allocation (organization_id, cluster_key, assignments) values ($1, $2, $3)",
      [organizationId, hashEnrollmentToken(attempt.pairingCredential), JSON.stringify([{ machine: { id: "a".repeat(32) } }])],
    );
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({
      failure: { _tag: "Conflict", message: "An earlier server may still hold Cloud's pairing. Use Forget Servers." },
    });
    expect((await harness.pool.query("select removal_started_at from organization_pairing")).rows).toEqual([{ removal_started_at: null }]);
    expect(await live(attempt.token, tokens[1] ?? "")).toEqual([true, true]);
  });

  it("keeps other tokens when a published first server can't be reached to confirm the reset", async () => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    fake.connection.error = new Error("Candidate unreachable");
    expect(await fake.coordinator.resetPendingEnrollment(organizationId)).toMatchObject({
      failure: { _tag: "Conflict", message: "Cloud access is disabled, but Cloud couldn't reach the first server to confirm. Try again, or use Forget Servers." },
    });
    expect(await live(attempt.token, tokens[1] ?? "")).toEqual([false, true]);
    expect(await fake.coordinator.connections()).toEqual({ kind: "missing" });
    const [removal] = (await harness.pool.query("select removal_endpoints from organization_pairing")).rows;
    expect(removal.removal_endpoints).toMatchObject([{ machineId: attempt.machineId, status: "pending" }]);
  });

  it.each(["join", "completion"])("removal cancels an in-progress %s connection and retains its protected credential", async (phase) => {
    const fake = fakeSession(harness.database);
    const attempt = await pendingFounder(fake);
    await fake.coordinator.publish({ ...attempt, capability });
    if (phase === "join") await fake.coordinator.completeFounding(attempt);
    let entered = () => {};
    const dialing = new Promise<void>((resolve) => { entered = resolve; });
    let aborted = false;
    fake.connection.beforeConnect = (options) => new Promise<void>((_resolve, reject) => {
      if (!("connections" in options) || !options.signal) throw new Error("Expected scoped SDK signal");
      options.signal.addEventListener("abort", () => {
        aborted = true;
        reject(new Error("Cloud access removed"));
      }, { once: true });
      entered();
    });
    const pending = phase === "join"
      ? fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) })
      : fake.coordinator.completeFounding(attempt);
    await dialing;
    await fake.coordinator.disable();
    expect(await pending).toMatchObject({ failure: { _tag: phase === "join" ? "Conflict" : "Unavailable" } });
    expect(aborted).toBe(true);
    expect(fake.registerCalls()).toBe(0);
    expect(fake.observations()).toBe(phase === "join" ? 2 : 1);
    expect(await fake.coordinator.open()).toEqual({ status: "no_connection" });
    expect((await harness.pool.query("select * from organization_machine")).rowCount).toBe(0);
    expect((await harness.pool.query("select * from enrollment_allocation")).rowCount).toBe(0);
    const row = (await harness.pool.query("select founder_claim_machine_id, founder_machine_id, removal_endpoints from organization_pairing")).rows[0];
    expect(row.founder_claim_machine_id).toBe(attempt.machineId);
    expect(row.founder_machine_id).toBe(phase === "join" ? attempt.machineId : null);
    expect(enrollmentSettings.encryption.decrypt(row.removal_endpoints[0].encryptedExpected)).toBe(capability);
  });

  it("opens the actual Organization runtime from one protected candidate without connecting List", async () => {
    const fake = fakeSession(harness.database);
    expect(await fake.coordinator.open()).toEqual({ status: "no_connection" });
    const attempt = await pendingFounder(fake);
    expect(await fake.coordinator.open()).toEqual({ status: "unreachable", error: null });
    await fake.coordinator.publish({ ...attempt, capability });
    expect(await fake.coordinator.open()).toMatchObject({ status: "connected" });
    expect(fake.connected).toEqual([expect.objectContaining({ connections: [{ management: capability, machine_id: attempt.machineId }] }), expect.objectContaining({ connections: [{ management: capability, machine_id: attempt.machineId, name: "node-0" }] })]);
    expect(fake.closed()).toBe(2);
    fake.connection.error = new Error("candidate unreachable");
    expect(await fake.coordinator.open()).toMatchObject({ status: "unreachable", error: { _tag: "PloyzProviderError" } });
    expect(fake.observations()).toBe(1);
    expect((await harness.pool.query("select founder_machine_id from organization_pairing")).rows).toEqual([{ founder_machine_id: null }]);
  });

  it("spends a token on the first Machine identity that claims it", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    expect(await fake.coordinator.enroll({ token: founder.token, identity: identity(1) }))
      .toMatchObject({ failure: { _tag: "Unauthorized" } });
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);

    const token = await issueToken();
    expect(await fake.coordinator.enroll({ token, identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    for (const other of [identity(2), { ...identity(1), publicKey: identity(2).publicKey }, { ...identity(2), publicKey: identity(1).publicKey }]) {
      expect(await fake.coordinator.enroll({ token, identity: other })).toMatchObject({ failure: { _tag: "Unauthorized" } });
    }
    expect(fake.published.map((assignment) => assignment.machine.id)).toEqual([identity(1).machineId]);
    expect((await harness.pool.query("select assignments from enrollment_allocation")).rows[0].assignments).toHaveLength(1);
  });

  it("refuses a token that expires while its claim waits behind a lock that changed nothing", async () => {
    const fake = fakeSession(harness.database);
    const token = tokens[0] ?? "";
    const hash = hashEnrollmentToken(token);
    await harness.pool.query("update machine_enrollment_token set expires_at = clock_timestamp() + interval '1 second' where token_hash = $1", [hash]);
    const holder = await harness.pool.connect();
    try {
      await holder.query("begin");
      await holder.query("select 1 from machine_enrollment_token where token_hash = $1 for update", [hash]);
      const enrolled = fake.coordinator.enroll({ token, identity: identity(0) });
      await vi.waitFor(async () => {
        const { rows } = await harness.pool.query(`select 1 from pg_stat_activity
          where datname = current_database() and wait_event_type = 'Lock' and query like '%"machine_enrollment_token"%'`);
        expect(rows).not.toHaveLength(0);
      }, { timeout: 30_000 });
      // The token lapses inside the wait, and the holder lets go of the row unchanged.
      await vi.waitFor(async () => {
        const { rows } = await harness.pool.query("select expires_at <= clock_timestamp() as ended from machine_enrollment_token where token_hash = $1", [hash]);
        expect(rows).toEqual([{ ended: true }]);
      }, { timeout: 5_000, interval: 50 });
      await holder.query("commit");
      expect(await enrolled).toMatchObject({ failure: { _tag: "Unauthorized" } });
    } finally {
      holder.release();
    }
  }, 60_000);

  it("lets the claiming identity resume with its own token", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    expect(await fake.coordinator.enroll({ token: founder.token, identity: identity(0) }))
      .toMatchObject({ success: { kind: "initialize", resumed: true } });
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    const token = await issueToken();
    const first = await fake.coordinator.enroll({ token, identity: identity(1) });
    const again = await fake.coordinator.enroll({ token, identity: identity(1) });
    expect(first).toMatchObject({ success: { kind: "join" } });
    expect(again).toEqual(first);
    expect(new Set(fake.published.map((assignment) => JSON.stringify(assignment))).size).toBe(1);
  });

  it.each(["", "0.5.0"])("resumes a confirmed join after a lost callback with daemon version %j", async (version) => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    await fake.coordinator.publish({ ...founder, capability });
    await fake.coordinator.completeFounding(founder);
    const token = await issueToken();
    const first = await fake.coordinator.enroll({ token, identity: identity(1) });
    const registered = fake.published[0]?.machine;
    if (!Result.isSuccess(first) || first.success.kind !== "join" || !registered) throw new Error("expected a join");
    const joined = { ...registered, runtime: { ...registered.runtime, daemon_version: version } };
    fake.cluster.snapshot = { ...snapshot, machines: [joined] };
    for (const rerun of [token, await issueToken()]) {
      const resumed = await fake.coordinator.enroll({ token: rerun, identity: identity(1) });
      if (Result.isFailure(resumed) || resumed.success.kind !== "join") throw new Error("Expected resumption");
      expect(resumed.success.registration).toEqual({ assigned_machine: joined });
    }
  });

  it("lets exactly one of two racing identities claim a fresh token", async () => {
    const fake = fakeSession(harness.database);
    await readyFounder(fake);
    const token = await issueToken();
    const results = await Promise.all([1, 2].map((index) => fake.coordinator.enroll({ token, identity: identity(index) })));
    expect(results.filter((result) => Result.isSuccess(result) && result.success.kind === "join")).toHaveLength(1);
    expect(results.filter((result) => Result.isFailure(result))).toEqual([expect.objectContaining({ failure: expect.objectContaining({ _tag: "Unauthorized" }) })]);
    expect(fake.published).toHaveLength(1);
  });

  it("publishes only for the WireGuard key Cloud assigned the Machine", async () => {
    const fake = fakeSession(harness.database);
    const founder = await readyFounder(fake);
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    const impostor = { ...identity(1), publicKey: identity(7).publicKey };
    const stolen = await issueToken();
    expect(await fake.coordinator.enroll({ token: stolen, identity: impostor })).toMatchObject({ failure: { _tag: "Conflict" } });
    const connections = fake.connected.length;
    expect(await fake.coordinator.publish({
      token: stolen, machineId: impostor.machineId, pairingCredential: founder.pairingCredential, capability: keyed(0x77),
    })).toMatchObject({ failure: { _tag: "Conflict" } });
    expect((await harness.pool.query("select * from organization_machine where machine_id = $1", [impostor.machineId])).rowCount).toBe(0);
    expect(fake.connected).toHaveLength(connections);

    const founderImpostor = await issueToken({ ...identity(0), publicKey: identity(7).publicKey });
    expect(await fake.coordinator.publish({ ...founder, token: founderImpostor, capability: keyed(0x77) }))
      .toMatchObject({ failure: { _tag: "Conflict" } });
  });

  it("refuses publication and completion under a token another Machine claimed", async () => {
    const fake = fakeSession(harness.database);
    const founder = await pendingFounder(fake);
    for (const token of [await issueToken(identity(1)), await issueToken()]) {
      const attempt = { ...founder, token };
      expect(Result.isFailure(await fake.coordinator.publish({ ...attempt, capability }))).toBe(true);
      expect(Result.isFailure(await fake.coordinator.completeFounding(attempt))).toBe(true);
      expect(Result.isFailure(await fake.coordinator.completeFounding({ ...attempt, stage: "publish", capability }))).toBe(true);
    }
    expect((await harness.pool.query("select * from organization_machine")).rowCount).toBe(0);
    expect(fake.connected).toEqual([]);
  });

  async function joinedServer(fake: ReturnType<typeof fakeSession>, founder: Awaited<ReturnType<typeof readyFounder>>, index: number) {
    const token = await issueToken();
    expect(await fake.coordinator.enroll({ token, identity: identity(index) })).toMatchObject({ success: { kind: "join" } });
    const attempt = { token, machineId: identity(index).machineId, pairingCredential: founder.pairingCredential };
    expect(await fake.coordinator.publish({ ...attempt, capability: keyed(index) })).toMatchObject({ success: {} });
    return attempt;
  }

  it("requires a confirmed entry for the first Register even when Inspect works", async () => {
    const fake = fakeSession(harness.database);
    await readyFounder(fake);
    fake.fail.unconfirmed = true;
    const input = { token: await issueToken(), identity: identity(1) };
    expect(await fake.coordinator.enroll(input)).toMatchObject({ failure: { _tag: "Conflict", message: CLUSTER_UNREACHABLE } });
    expect(fake.published).toEqual([]);
  });

  it("finds, approves and resumes a join on the Server that drafted it after the default entry changes", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const second = await joinedServer(fake, founder, 1);
    await fake.coordinator.completeFounding(second);
    fake.cluster.joins = false;
    const input = { token: await issueToken(), identity: identity(2) };
    const draft = asTestDouble<JoinApproval>()({ machine: serverAt(2, ""), admitting_machines: [second.machineId] });
    const approval = { body: JSON.stringify(draft, null, 2), signatures: [], proposal: { body: "signed bundle", signatures: [] } };
    let approved: Signed | undefined;
    fake.fail.inspect = true;
    fake.connection.preferred = second.machineId;
    fake.connection.beforeRegister = async (_, entry) => {
      if (entry !== second.machineId || !approved) {
        throw new RpcError({ code: "forbidden", message: "Approval required", details: { capability: "ployz.machine.join.device-approval.v1" } });
      }
    };
    fake.connection.approve = (answer, entry) => {
      if (entry === second.machineId) approved = answer;
    };
    expect(await fake.coordinator.enroll(input)).toMatchObject({ failure: { _tag: "JoinApprovalRequired" } });
    fake.connection.preferred = founder.machineId;
    const other = asTestDouble<JoinApproval>()({ machine: serverAt(3, ""), admitting_machines: [founder.machineId] });
    await fake.coordinator.enroll({ token: await issueToken(), identity: identity(3) });
    fake.connection.pending = (entry) => entry === second.machineId
      ? [draft, { ...other, admitting_machines: [second.machineId] }]
      : [other, { ...draft, admitting_machines: [founder.machineId] }];
    expect(await fake.coordinator.pending()).toMatchObject({ joins: expect.arrayContaining([
      expect.objectContaining({ join: draft }), expect.objectContaining({ join: other }),
    ]) });
    fake.connection.pending = (entry) => entry === second.machineId ? [draft] : [other];
    for (const admitting_machines of [[], [second.machineId, founder.machineId], ["invalid"]]) {
      expect(await fake.coordinator.approve({ body: JSON.stringify({ admitting_machines }), signatures: [] }))
        .toMatchObject({ failure: { _tag: "Validation" } });
    }
    await fake.coordinator.approve(approval);
    expect(approved).toEqual(approval);
    expect(await fake.coordinator.enroll(input)).toMatchObject({ success: { kind: "join" } });

    await harness.pool.query("update machine_enrollment_token set expires_at = now() where token_hash = $1", [hashEnrollmentToken(input.token)]);
    expect(await fake.coordinator.pending()).toMatchObject({ joins: [{ join: other }] });
    expect(await fake.coordinator.enroll(input)).toMatchObject({ failure: { _tag: "Unauthorized" } });
  });

  it("keeps overlapping polls on different workers from drafting on two Servers", async () => {
    const first = fakeSession(harness.database);
    first.cluster.joins = true;
    const founder = await readyFounder(first);
    const second = await joinedServer(first, founder, 1);
    await first.coordinator.completeFounding(second);
    first.cluster.joins = false;
    const other = fakeSession(harness.database);
    first.connection.preferred = founder.machineId;
    other.connection.preferred = second.machineId;
    const input = { token: await issueToken(), identity: identity(2) };
    const drafts = new Set<MachineId | undefined>();
    first.connection.beforeRegister = other.connection.beforeRegister = async (_, entry) => { drafts.add(entry); };
    first.connection.beforeObserve = async () => {
      first.connection.beforeObserve = async () => {};
      expect(await other.coordinator.enroll(input)).toMatchObject({ success: { kind: "join" } });
    };
    expect(await first.coordinator.enroll(input)).toMatchObject({ failure: { _tag: "Unavailable" } });
    expect(await first.coordinator.enroll(input)).toMatchObject({ success: { kind: "join" } });
    expect(drafts).toEqual(new Set([second.machineId]));
    const approved = { ...input.identity, admittingMachineId: founder.machineId };
    expect(await first.coordinator.enroll({ ...input, identity: approved })).toMatchObject({ success: { kind: "join" } });
    expect(drafts.has(founder.machineId)).toBe(true);
  });

  it("routes an approved join only to its admitting Server and lets the joiner retry when it is missing", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const token = await issueToken();
    const admittingMachineId = identity(1).machineId;
    const approved = Schema.decodeUnknownSync(enrollmentIdentitySchema)({ ...identity(2), admittingMachineId });
    const missing = await fake.coordinator.enroll({ token, identity: approved });
    if (Result.isSuccess(missing)) throw new Error("Registered through a different Server");
    expect(statusForPublicError(encodePublicError(missing.failure))).toBe(503);

    const admitting = await joinedServer(fake, founder, 1);
    expect(await fake.coordinator.completeFounding(admitting)).toMatchObject({ success: { machineId: admittingMachineId } });
    fake.connection.error = new Error("Candidate unreachable");
    expect(await fake.coordinator.enroll({ token, identity: approved })).toMatchObject({ failure: { _tag: "Unavailable" } });
    fake.connection.error = null;
    expect(await fake.coordinator.enroll({ token, identity: approved })).toMatchObject({ success: { kind: "join" } });
    expect(fake.connected.at(-1)?.connections).toMatchObject([{ machine_id: admittingMachineId }]);
  });

  it("spends a token for good once its Machine completes enrollment, keeping only the completion retry", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const joiner = await joinedServer(fake, founder, 1);
    expect(await fake.coordinator.completeFounding(joiner)).toMatchObject({ success: { machineId: joiner.machineId } });
    const saved = await harness.pool.query("select * from organization_machine order by machine_id");
    const assignments = fake.published.length;
    for (const [attempt, index] of [[founder, 0], [joiner, 1]] as const) {
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(index) }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.publish({ ...attempt, capability: "ployz1:rotated" }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.completeFounding({ ...attempt, stage: "publish", capability: "ployz1:rotated" }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    }
    expect((await harness.pool.query("select * from organization_machine order by machine_id")).rows).toEqual(saved.rows);
    expect(fake.published).toHaveLength(assignments);
  });

  it("refuses a removed Server's token for enrollment, publication and completion", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const joiner = await joinedServer(fake, founder, 1);
    await fake.coordinator.completeFounding(joiner);
    const unfinished = await joinedServer(fake, founder, 2);
    const generation = hashEnrollmentToken(founder.pairingCredential);
    for (const [attempt, index] of [[founder, 0], [unfinished, 2]] as const) {
      expect(await fake.coordinator.dropRemoved({ organizationId, machineId: attempt.machineId, generation, removal: "removed" }))
        .toEqual({ kind: "others_remain" });
      expect(await fake.coordinator.enroll({ token: attempt.token, identity: identity(index) }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.publish({ ...attempt, capability: keyed(0x77) }))
        .toMatchObject({ failure: { _tag: "Unauthorized" } });
      expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ failure: { _tag: "Unauthorized" } });
    }
    expect((await harness.pool.query("select machine_id from organization_machine")).rows).toEqual([{ machine_id: joiner.machineId }]);
  });

  it("resumes a founder Cloud still lists, and joins one it forgot like any other Server", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const joiner = await joinedServer(fake, founder, 1);
    await fake.coordinator.completeFounding(joiner);
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(0) }))
      .toMatchObject({ success: { kind: "initialize", resumed: true } });

    const generation = hashEnrollmentToken(founder.pairingCredential);
    expect(await fake.coordinator.dropRemoved({ organizationId, machineId: founder.machineId, generation, removal: "unconfirmed" }))
      .toEqual({ kind: "others_remain" });
    fake.cluster.snapshot = snapshot;
    const registered = fake.registerCalls();
    expect(await fake.coordinator.enroll({ token: await issueToken(), identity: identity(0) })).toMatchObject({
      success: { kind: "join", registration: { assigned_machine: { id: founder.machineId } } },
    });
    expect(fake.registerCalls()).toBe(registered + 1);
    expect((await harness.pool.query("select machine_id from organization_machine")).rows).toEqual([{ machine_id: joiner.machineId }]);
  });

  it("refuses a publication that waited on the pairing lock while its Server was removed", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const unfinished = await joinedServer(fake, founder, 2);
    const removal = await harness.pool.connect();
    try {
      await removal.query("begin");
      await removal.query("select 1 from organization_pairing where organization_id = $1 for update", [organizationId]);
      const pid = (await removal.query<{ pid: number }>("select pg_backend_pid() as pid")).rows[0]?.pid;
      const publication = fake.coordinator.publish({ ...unfinished, capability: keyed(0x77) });
      await vi.waitFor(async () => {
        expect((await harness.pool.query("select 1 from pg_stat_activity where $1 = any(pg_blocking_pids(pid))", [pid])).rowCount)
          .toBeGreaterThan(0);
      });
      await removal.query("delete from organization_machine where machine_id = $1", [unfinished.machineId]);
      await removal.query("update machine_enrollment_token set expires_at = clock_timestamp() where claimed_machine_id = $1", [
        unfinished.machineId,
      ]);
      await removal.query("commit");
      expect(await publication).toMatchObject({ failure: { _tag: "Unauthorized" } });
    } finally {
      removal.release();
    }
    expect((await harness.pool.query("select 1 from organization_machine where machine_id = $1", [unfinished.machineId])).rowCount)
      .toBe(0);
  });

  it("keeps pairing decrypt failures in the typed Effect channel", async () => {
    const stale = makeSecretEncryption("stale-app-encryption-secret-1234567890");
    await harness.pool.query(
      `insert into organization_pairing (
        organization_id, encrypted_pairing_secret, founder_public_key, founder_claim_machine_id
      ) values ($1, $2::jsonb, $3, $4)`,
      [
        organizationId,
        JSON.stringify(stale.encrypt("ppair_stale")),
        enrollmentPublicKeys(registerRequestFromEnrollmentIdentity(identity(0))),
        identity(0).machineId,
      ],
    );

    const fake = fakeSession(harness.database);
    const enrolled = await fake.coordinator.enroll({
      token: tokens[0] ?? "",
      identity: identity(0),
    });
    expect(Result.isFailure(enrolled)).toBe(true);
    if (!Result.isFailure(enrolled)) return;
    expect(enrolled.failure).toMatchObject({ _tag: "PairingSecretDecryptFailure" });

    await expect(fake.coordinator.tryRevokePairing(organizationId)).rejects.toMatchObject({ _tag: "Conflict" });
    expect((await harness.pool.query("select removal_started_at from organization_pairing")).rows)
      .toEqual([{ removal_started_at: null }]);
  });

  it("requires a valid Machine owner for pending and ready claims", async () => {
    for (const completedMachineId of [null, identity(0).machineId]) {
      await expect(harness.pool.query(`
        insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_public_key, founder_machine_id)
        values ($1, '{}'::jsonb, 'founder', $2)
      `, [organizationId, completedMachineId])).rejects.toMatchObject({ code: "23502" });
      await expect(harness.pool.query(`
        insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_public_key, founder_machine_id, founder_claim_machine_id)
        values ($1, '{}'::jsonb, 'founder', $2, 'not-a-machine')
      `, [organizationId, completedMachineId])).rejects.toMatchObject({ code: "23514" });
    }
  });


  it("rejects invalid pending and ready Organization Pairing shapes", async () => {
    await expect(
      harness.pool.query(`
        insert into organization_pairing (
          organization_id, encrypted_pairing_secret, founder_claim_machine_id
        ) values ('${organizationId}', '{}'::jsonb, '${identity(0).machineId}')
      `),
    ).rejects.toMatchObject({ code: "23514" });

    await expect(
      harness.pool.query(`
        insert into organization_pairing (
          organization_id, encrypted_pairing_secret, founder_machine_id, founder_claim_machine_id
        ) values (
          '${organizationId}', '{}'::jsonb,
          'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
        )
      `),
    ).resolves.toBeDefined();

    await harness.pool.query(
      `delete from organization_pairing where organization_id = '${organizationId}'`,
    );

    await expect(
      harness.pool.query(`
        insert into organization_pairing (
          organization_id, encrypted_pairing_secret,
          founder_public_key, founder_machine_id, founder_claim_machine_id
        ) values (
          '${organizationId}', '{}'::jsonb, 'founder', 'not-a-machine', '${identity(0).machineId}'
        )
      `),
    ).rejects.toMatchObject({ code: "23514" });
  });

  it("answers a joiner's publication with a retryable 503 while Cloud can't reach it, then completes", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const token = await issueToken();
    expect(await fake.coordinator.enroll({ token, identity: identity(1) })).toMatchObject({ success: { kind: "join" } });
    const attempt = { token, machineId: identity(1).machineId, pairingCredential: founder.pairingCredential };

    fake.connection.error = new RpcError({ code: "unavailable", message: "tcp connect error", details: null, unanswered: true });
    const unreachable = await fake.coordinator.publish({ ...attempt, capability: keyed(1) });
    if (!Result.isFailure(unreachable)) throw new Error("Publication succeeded without reaching the Machine");
    expect(statusForPublicError(encodePublicError(unreachable.failure))).toBe(503);
    expect(Result.isFailure(await fake.coordinator.completeFounding(attempt))).toBe(true);

    fake.connection.error = null;
    expect(await fake.coordinator.publish({ ...attempt, capability: keyed(1) })).toMatchObject({ success: { machineId: attempt.machineId } });
    expect(await fake.coordinator.completeFounding(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
  });

  it("returns the admitting Server's restrictions when a confirmation reply was lost", async () => {
    const fake = fakeSession(harness.database);
    fake.cluster.joins = true;
    const founder = await readyFounder(fake);
    const admitting = await joinedServer(fake, founder, 1);
    await fake.coordinator.completeFounding(admitting);
    fake.cluster.joins = false;
    const token = await issueToken();
    const claim = { ...identity(2), admittingMachineId: admitting.machineId, capabilities: ["ployz.machine.join-trust.v1"] };
    expect(await fake.coordinator.enroll({ token, identity: claim })).toMatchObject({ success: { kind: "join" } });
    const retry = { token, identity: { ...claim, joinConfirmation: "ab".repeat(32) } };
    fake.fail.publish = true;
    expect(await fake.coordinator.enroll(retry)).toMatchObject({ failure: { _tag: "PloyzProviderError" } });
    fake.fail.publish = false;
    fake.cluster.snapshot = joinedSnapshot(fake.published.at(-1));
    fake.connection.preferred = founder.machineId;
    fake.connection.beforeRegister = async (assignment, entry) => {
      if (entry !== admitting.machineId || assignment.request.join_confirmation !== retry.identity.joinConfirmation) {
        throw new Error("Confirmation missed its issuer");
      }
    };
    expect(await fake.coordinator.enroll(retry)).toMatchObject({
      success: { kind: "join", registration: { restrictions: { tag: "cd".repeat(32) } } },
    });
  });

  describe("a joiner's connection", () => {
    const joinerCapability = `ployz1:${Buffer.concat([Buffer.alloc(32, 0xcd), Buffer.alloc(32, 0x01)]).toString("base64url")}`;
    const dialRows = async () => (await harness.pool.query("select machine_id from organization_machine order by created_at")).rows;

    async function registeredJoiner(fake: ReturnType<typeof fakeSession>) {
      const founder = await readyFounder(fake);
      const joined = await fake.coordinator.enroll({ token: tokens[1] ?? "", identity: identity(1) });
      if (Result.isFailure(joined) || joined.success.kind !== "join") throw new Error("Joiner missing");
      const attempt = { token: tokens[1] ?? "", machineId: identity(1).machineId, pairingCredential: joined.success.pairing.secret, capability: joinerCapability };
      return { founder, attempt, assignment: fake.published.at(-1) };
    }

    it("keeps no connection for an unconfirmed registration", async () => {
      const fake = fakeSession(harness.database);
      const { founder, attempt } = await registeredJoiner(fake);
      const before = fake.connected.length;
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ failure: { _tag: "Unavailable" } });
      // Cloud asks the Organization through the connection it already holds, not through the Server asking to join.
      expect(fake.connected.slice(before).map((options) => options.connections.map((entry) => "management" in entry ? entry.management : undefined)))
        .toEqual(expect.arrayContaining([[capability], [joinerCapability]]));
      expect(await dialRows()).toEqual([{ machine_id: founder.machineId }]);
      const connections = await fake.coordinator.connections();
      expect(connections.kind === "ready" ? connections.connections.map((entry) => entry.machine_id) : connections).toEqual([founder.machineId]);
    });

    it("keeps the connection once the assignment arrives, even before the Server profile", async () => {
      const fake = fakeSession(harness.database);
      const { founder, attempt, assignment } = await registeredJoiner(fake);
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ failure: { _tag: "Unavailable" } });
      if (!assignment) throw new Error("Assignment missing");
      fake.cluster.snapshot = { ...snapshot, machines: [assignment.machine] };
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
      expect(await dialRows()).toEqual([{ machine_id: founder.machineId }, { machine_id: attempt.machineId }]);
    });

    it.each([
      { public_key: registerRequestFromEnrollmentIdentity(identity(2)).public_key },
      { waypost_key: changedWaypostKey(1).waypostKey },
    ])("keeps no connection for a listed Machine under another key %o", async (changed) => {
      const fake = fakeSession(harness.database);
      const { attempt, assignment } = await registeredJoiner(fake);
      const listed = joinedSnapshot(assignment);
      fake.cluster.snapshot = { ...listed, machines: listed.machines.map((machine) => ({ ...machine, ...changed })) };
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ failure: { _tag: "Unavailable" } });
      expect(await dialRows()).toHaveLength(1);
    });

    it("asks the Organization's Cluster while the Server's own connection still opens", async () => {
      const fake = fakeSession(harness.database);
      const { attempt, assignment } = await registeredJoiner(fake);
      fake.cluster.snapshot = joinedSnapshot(assignment);
      const dialed = new Map<string, () => void>();
      const started = (management: string) => new Promise<void>((resolve) => { dialed.set(management, resolve); });
      const organizationDialed = started(capability);
      const serverDialed = started(joinerCapability);
      fake.connection.beforeConnect = async (options) => {
        const [entry] = options.connections;
        if (!entry || !("management" in entry)) return;
        dialed.get(entry.management)?.();
        // Each answers only once Cloud is dialing the other too, so asking one after the other runs out of time.
        if (entry.management === capability) await serverDialed;
        if (entry.management === joinerCapability) await organizationDialed;
      };
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ success: { machineId: attempt.machineId } });
    });

    it("waits while the Organization's Cluster can't be asked", async () => {
      const fake = fakeSession(harness.database);
      const { attempt, assignment } = await registeredJoiner(fake);
      fake.cluster.snapshot = joinedSnapshot(assignment);
      fake.connection.beforeConnect = async (options) => {
        if (options.connections.some((entry) => "management" in entry && entry.management === capability)) throw new Error("Organization unreachable");
      };
      expect(await fake.coordinator.publish(attempt)).toMatchObject({ failure: { _tag: "Unavailable" } });
      expect(await dialRows()).toHaveLength(1);
    });
  });
});
