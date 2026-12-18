import { createHash } from "node:crypto";
import { it } from "@effect/vitest";
import type { Act, CloudQuery, LogsAnswer, MachineId, MachineName, MachineUpgradeAttemptId, RuntimeView, ServerRef, ServiceVerb, VolumeId, VolumeRun } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { Inngest } from "inngest";
import { describe, expect, vi } from "vitest";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { asRecord } from "#/lib/json";
import { asTestDouble } from "#/lib/test-double";
import { callCloud, NO_SERVERS_MESSAGE } from "#/modules/agent/call-cloud.server";
import { type Caller, ciGrant, READ_GRANT, type TokenGrant } from "#/modules/identity/actor";
import { forgetEmptiedPairing } from "#/modules/machines/pairing-removal.server";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { requestMachineRemoveAttempt } from "#/modules/machines/machine-removal.repository";
import { enqueueMachineRemove } from "#/modules/machines/machine-removal.server";
import { requestCliServerDrain } from "#/modules/machines/server-drain.server";
import { askRemoval, drainServer, forgetServer, forgetServerFromDashboard, removeServer } from "#/modules/operations/operations.server";
import { machineEnrollmentToken, machineRemoveAttempt, organizationMachine, serverDrainAttempt } from "#/modules/machines/tables";
import { type Admission, attemptIdOf, bodyDigest } from "#/modules/operations/keyed.server";
import { OPERATIONS } from "#/modules/operations/operations";
import { operationsOn } from "#/modules/operations/operation-history.server";
import { operationRequest } from "#/modules/operations/tables";
import { serviceAct } from "#/modules/service-act/tables";
import { operationProposals } from "#/modules/proposals/tables";
import { organizationAsks } from "#/modules/policy/tables";
import { OPERATION_MOVED } from "#/modules/operations/gate.server";
import { session, user } from "#/modules/identity/tables";
import { member as organizationMember } from "#/modules/organization/tables";
import { refusalFor } from "#/modules/organization/permissions";
import { recordUpgradeAttempt } from "#/modules/server-upgrade/server-upgrade.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { ownedNamespaces } from "#/modules/config-store/store-namespaces.server";
import { OrganizationRuntime, type ScopedRuntimeClientSession } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { sealedSecret } from "#/test/sealed-secret";
import { acmeWeb, enrollStoreServer, seedStoreGitService, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";
import { answer, approveSigned, passkeyOf, signedApproval, trusting } from "#/test/passkey-approval";
import { PasskeyTrust } from "#/modules/passkeys/passkey-check.server";
import { isCall } from "#/modules/proposals/proposal";
import { decideProposal, ROLLBACK_UNSIGNED } from "#/modules/proposals/proposals.server";
import { withRows } from "#/test/organization-runtime";

/**
 * `send` from a person's own `ployz`: when Cloud asks them, they say yes, and it goes again with the digest Cloud named.
 */
const YourAsk = Schema.Struct({
  refusal: Schema.Struct({ code: Schema.Literal("approval_required"), details: Schema.Struct({ who: Schema.Literal("you"), approval: Schema.String }) }),
});
const saidYes = <A, E, R>(send: (approved: string | null) => Effect.Effect<A, E, R>) => Effect.gen(function* () {
  const first = yield* send(null);
  const asked = Schema.decodeUnknownOption(YourAsk)(first);
  return asked._tag === "Some" ? yield* send(asked.value.refusal.details.approval) : first;
});

const ORGANIZATION = "00000000-0000-4000-8000-00000000c101";
const DRAIN = "00000000-0000-4000-8000-00000000c102";
const OTHER_DRAIN = "00000000-0000-4000-8000-00000000c103";
const UPGRADE = "b".repeat(32);
const PROJECT = "00000000-0000-4000-8000-00000000c104";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000c105";
const SERVICE = "00000000-0000-4000-8000-00000000c106";
const WEB = { environment: ENVIRONMENT, service: SERVICE };
const DEPLOYMENT = "00000000-0000-4000-8000-00000000c107";
const MACHINE = "a".repeat(32) as MachineId;
const OTHER_MACHINE = "e".repeat(32) as MachineId;
const VOLUME = "00000000-0000-4000-8000-00000000c108" as VolumeId;

describe("callCloud", () => {
  it.live("answers an operations query as OperationsAnswer, the shape the agent tools decode", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });
      const caller: Caller = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "agent" };

      const heard = yield* callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(Effect.provide(services));

      expect(heard).toEqual({
        ok: true,
        value: { operations: [expect.objectContaining({ attempt: DRAIN, run: `drain ${MACHINE}`, state: "accepted" })] },
      });
    }));

  it.live("names a Server run by the name its act resolved when the runtime has no frame", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });

      const [run] = yield* operationsOn(ORGANIZATION, { kind: "server", machine: MACHINE }, DRAIN, 1, "machine-1").pipe(Effect.provide(services));

      expect(run).toEqual(expect.objectContaining({ attempt: DRAIN, run: "drain machine-1" }));
    }));

  it.live("says why a Server's Drain ended without a report", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const endedAt = new Date();
      yield* drizzle.insert(serverDrainAttempt).values([
        { id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, state: "failed", endCode: "not_started", endedAt },
        {
          id: OTHER_DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId,
          state: "failed", endCode: "refused", refusalMessage: "Drains need a newer Ployz on machine-1.", endedAt,
        },
      ]);
      const read = (attempt: string) =>
        operationsOn(ORGANIZATION, { kind: "server", machine: MACHINE }, attempt, 1, "machine-1").pipe(Effect.provide(services));

      expect(yield* read(DRAIN)).toEqual([expect.objectContaining({ state: "failed", reason: "The drain never started." })]);
      expect(yield* read(OTHER_DRAIN)).toEqual([expect.objectContaining({ state: "failed", reason: "Drains need a newer Ployz on machine-1." })]);
    }));

  // Catches a lost Drain and an interrupted one reaching the agent tools as the same `unknown`, told apart only by words.
  it.live("names how a Drain with no verdict ended", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const ran = (inngestRunId: string) => ({ state: "unknown", inngestRunId, startedAt: new Date(), endedAt: new Date() }) as const;
      yield* drizzle.insert(serverDrainAttempt).values([
        { id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, ...ran("run-1"), endCode: "lost" },
        { id: OTHER_DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, ...ran("run-2"), endCode: "interrupted" },
      ]);
      const read = (attempt: string) =>
        operationsOn(ORGANIZATION, { kind: "server", machine: MACHINE }, attempt, 1, "machine-1").pipe(Effect.provide(services));

      expect(yield* read(DRAIN)).toEqual([expect.objectContaining({ state: "unknown", end: "lost" })]);
      expect(yield* read(OTHER_DRAIN)).toEqual([expect.objectContaining({ state: "unknown", end: "interrupted" })]);
    }));

  const LOGS: CloudQuery = {
    query: "logs",
    namespace: "shop-production",
    service: "web",
    deployment: null,
    server: null,
    lines: 50,
    since: { secs: 600, nanos: 0 },
  };
  const TAIL: LogsAnswer = {
    servers: [{ server: "server-1", text: { status: "shown", lines: ["listening on :8080\n", "token [secret TOKEN]\n"], cut: false, redacted: 1 } }],
    seen: { seen_by: null, observed_at: 1, read_at: 1, age_seconds: 0, from: "server", unanswered: [] },
    notes: [],
  };
  const member: Caller = { userId: "user-1", organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "agent" };

  const runtime = (opened: ScopedRuntimeClientSession, opens: Array<string>) => Effect.provideService(OrganizationRuntime, withRows({
    cancel: () => Effect.void, attach: () => Effect.void,
    open: (organizationId: string) => Effect.sync(() => {
      opens.push(organizationId);
      return opened;
    }),
  }));

  // Catches a polled Server run named by its raw id whenever the runtime has no frame to name it.
  it.live("names a polled Server run by the name Cloud keeps when the runtime has no frame", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "machine-1" as MachineName });
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });
      yield* drizzle.insert(machineRemoveAttempt).values({ organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, confirmDataLoss: [] });
      const caller: Caller = { ...member, userId };

      const heard = yield* callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime({ status: "unreachable", error: null }, []), Effect.provide(services));

      expect(heard).toEqual({
        ok: true,
        value: { operations: expect.arrayContaining([
          expect.objectContaining({ attempt: DRAIN, run: "drain machine-1" }),
          expect.objectContaining({ run: "remove machine-1" }),
        ]) },
      });
    }));

  // Catches a failed Drain missing from the answer once later runs fill the limit the agent asked for.
  it.live("answers a Server's operations with its newest Drain with a verdict, past the limit", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "machine-1" as MachineName });
      const longAgo = new Date(Date.now() - 60_000);
      yield* drizzle.insert(serverDrainAttempt).values({
        id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, state: "failed", endCode: "not_started", requestedAt: longAgo, endedAt: longAgo,
      });
      yield* drizzle.insert(machineRemoveAttempt).values({ organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, confirmDataLoss: [] });
      const caller: Caller = { ...member, userId };

      const heard = yield* callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 1 } })
        .pipe(runtime({ status: "unreachable", error: null }, []), Effect.provide(services));

      expect(heard).toEqual({
        ok: true,
        value: {
          operations: [expect.objectContaining({ run: "remove machine-1" })],
          settled_drain: expect.objectContaining({ attempt: DRAIN, run: "drain machine-1", state: "failed" }),
        },
      });
    }));

  // Catches an act's reply naming its Server by a name Cloud kept before a rename reached it.
  it.live("names an act's Server by the name the act resolved, over a stale one Cloud kept", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "old-name" as MachineName });
      const [removal] = yield* drizzle.insert(machineRemoveAttempt).values({
        organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, confirmDataLoss: [],
      }).returning();
      const forget: Act = { attempt: "c".repeat(32), digest: "d".repeat(64), action: { action: "forget_server", server: { machine: MACHINE, name: "machine-1" } } };
      const unreachable = runtime({ status: "unreachable", error: null }, []);

      // This forget's key already started the removal, so the act replays it.
      yield* drizzle.insert(operationRequest).values({
        organizationId: ORGANIZATION, requestKey: forget.attempt, tool: OPERATIONS["server.forget"].idempotency,
        digest: bodyDigest(OPERATIONS["server.forget"].idempotency, { machineId: MACHINE }), attemptId: removal?.id ?? expect.fail("no removal"),
      });

      const acted = yield* callCloud({ ...member, userId }, { act: forget }).pipe(runtime(framed("machine-1"), []), Effect.provide(services));
      const polled = yield* callCloud({ ...member, userId }, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(unreachable, Effect.provide(services));

      expect(acted).toEqual({ ok: true, value: expect.objectContaining({ attempt: removal?.id, run: "remove machine-1" }) });
      // A poll carries no name of its own, so the one Cloud kept is the best it has.
      expect(polled).toEqual({ ok: true, value: { operations: [expect.objectContaining({ attempt: removal?.id, run: "remove old-name" })] } });
    }));

  // Catches a removed Server's runs named by its raw id once Cloud drops its row.
  it.live("names a removed Server's runs by the name it enrolled with while another Server stays", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const generation = createHash("sha256").update("ppair_fixture_store").digest("hex");
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const encryption = yield* SecretEncryption.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "machine-1" as MachineName });
      yield* drizzle.insert(organizationMachine).values({
        organizationId: ORGANIZATION, machineId: OTHER_MACHINE, clusterKey: generation,
        encryptedCapability: encryption.encrypt(`ployz1:cloud:${OTHER_MACHINE}`), machineName: "machine-2" as MachineName,
      });
      yield* drizzle.insert(machineEnrollmentToken).values({
        organizationId: ORGANIZATION, tokenHash: "f".repeat(64), createdByUserId: userId, expiresAt: new Date(Date.now() + 60_000),
        joinedMachineId: MACHINE, claimedMachineId: MACHINE, claimedPublicKey: "machine-key", claimedName: "machine-1" as MachineName, claimedAt: new Date(),
      });
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });
      yield* drizzle.insert(machineRemoveAttempt).values({ organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, confirmDataLoss: [] });
      expect(yield* dropRemovedServer({ organizationId: ORGANIZATION, machineId: MACHINE, generation, removal: "removed" }).pipe(Effect.provide(services)))
        .toEqual({ kind: "others_remain" });

      const heard = yield* callCloud({ ...member, userId }, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime({ status: "unreachable", error: null }, []), Effect.provide(services));

      expect(heard).toEqual({
        ok: true,
        value: { operations: expect.arrayContaining([
          expect.objectContaining({ attempt: DRAIN, run: "drain machine-1" }),
          expect.objectContaining({ run: "remove machine-1" }),
        ]) },
      });
    }));

  /** Starts a drain, a removal and an upgrade of `MACHINE` the way Cloud starts them, each from a caller that showed `serverName`. */
  const startServerRuns = (userId: string, serverName: MachineName) => Effect.gen(function* () {
    yield* requestCliServerDrain({ organizationId: ORGANIZATION, userId }, {
      attemptId: DRAIN, machineId: MACHINE, targets: [], planDigest: "p", approved: false, serverName,
    });
    yield* requestMachineRemoveAttempt({ organizationId: ORGANIZATION, requestedByUserId: userId, machineId: MACHINE, confirmDataLoss: [], serverName });
    yield* recordUpgradeAttempt({
      request: { organizationId: ORGANIZATION, machineId: MACHINE, trigger: "manual", userId },
      attemptId: UPGRADE as MachineUpgradeAttemptId, channel: "stable", fromVersion: "", inngestRunId: "run-1", serverName,
    });
  });
  const serverRuns = (name: string) => ({
    ok: true,
    value: { operations: expect.arrayContaining([
      expect.objectContaining({ attempt: DRAIN, run: `drain ${name}` }),
      expect.objectContaining({ run: `remove ${name}` }),
      expect.objectContaining({ run: `upgrade ${name}` }),
    ]) },
  });

  // Catches a renamed Server's runs named by the name it enrolled with once Cloud drops its row.
  it.live("names a renamed then removed Server's runs by the name it had when they started", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const generation = createHash("sha256").update("ppair_fixture_store").digest("hex");
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const encryption = yield* SecretEncryption.pipe(Effect.provide(services));
      yield* drizzle.insert(organizationMachine).values({
        organizationId: ORGANIZATION, machineId: OTHER_MACHINE, clusterKey: generation,
        encryptedCapability: encryption.encrypt(`ployz1:cloud:${OTHER_MACHINE}`), machineName: "machine-2" as MachineName,
      });
      yield* drizzle.insert(machineEnrollmentToken).values({
        organizationId: ORGANIZATION, tokenHash: "f".repeat(64), createdByUserId: userId, expiresAt: new Date(Date.now() + 60_000),
        joinedMachineId: MACHINE, claimedMachineId: MACHINE, claimedPublicKey: "machine-key", claimedName: "machine-1" as MachineName, claimedAt: new Date(),
      });
      yield* drizzle.update(organizationMachine).set({ machineName: "web-1" as MachineName }).where(sql`${organizationMachine.machineId} = ${MACHINE}`);
      yield* startServerRuns(userId, "web-1").pipe(Effect.provide(services));
      expect(yield* dropRemovedServer({ organizationId: ORGANIZATION, machineId: MACHINE, generation, removal: "removed" }).pipe(Effect.provide(services)))
        .toEqual({ kind: "others_remain" });

      const heard = yield* callCloud({ ...member, userId }, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime({ status: "unreachable", error: null }, []), Effect.provide(services));

      expect(heard).toEqual(serverRuns("web-1"));
    }));

  // Catches the last Server's runs named by its raw id once Cloud forgets the pairing and every name it kept.
  it.live("names the last removed Server's runs by the name it had when they started", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const generation = createHash("sha256").update("ppair_fixture_store").digest("hex");
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "machine-1" as MachineName });
      yield* startServerRuns(userId, "machine-1").pipe(Effect.provide(services));
      expect(yield* dropRemovedServer({ organizationId: ORGANIZATION, machineId: MACHINE, generation, removal: "removed" }).pipe(Effect.provide(services)))
        .toEqual({ kind: "last" });
      expect(yield* forgetEmptiedPairing(ORGANIZATION, generation).pipe(Effect.provide(services))).toEqual({ kind: "released" });

      const heard = yield* callCloud({ ...member, userId }, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime({ status: "unreachable", error: null }, []), Effect.provide(services));

      expect(heard).toEqual(serverRuns("machine-1"));
    }));

  /** A Cluster whose frame names `MACHINE` `name`, online and idle, and whose removal loses nothing. */
  const framed = (name: string): ScopedRuntimeClientSession => ({
    status: "connected",
    connected: asTestDouble<PloyzSession>()({
      listMachines: () => Effect.succeed({ machines: [{ membership: "up", machine: { id: MACHINE, name, runtime: { running_builds: 0, daemon_version: "0.1.0" } } }] }),
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        incomplete: [],
        machines: [{ membership: "up", heard: "answered", machine: { id: MACHINE, name, accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0, daemon_version: "0.1.0" } } }],
        services: [],
        volumes: [],
      })),
      dataLossIfMachineRemoved: () => Effect.succeed({ data_loss: [] }),
    }),
  });

  const freshRuns = [
    ["drain", { action: "drain", server: { machine: MACHINE, name: "new" } }],
    ["upgrade", { action: "upgrade", server: { machine: MACHINE, name: "new" } }],
    ["remove", { action: "remove_server", server: { machine: MACHINE, name: "new" }, loss: null }],
  ] as const satisfies ReadonlyArray<readonly [string, Act["action"]]>;
  for (const [verb, action] of freshRuns) {
    // Catches a fresh run stored under the stale name Cloud kept, so its reply and its poll name the Server's old name.
    it.live(`names a fresh ${verb} by the name its act resolved when Cloud kept a stale one`, () =>
      Effect.gen(function* () {
        const inngest = new Inngest({ id: "call-cloud-test" });
        vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
        const services = yield* storeTestCloud({ inngest });
        const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
        yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
        const { drizzle } = yield* Database.pipe(Effect.provide(services));
        yield* drizzle.update(organizationMachine).set({ machineName: "old" as MachineName });
        const caller: Caller = { ...member, userId, via: "cli" };

        const started = yield* saidYes((approved) => callCloud(caller, { act: { attempt: "c".repeat(32), digest: "d".repeat(64), action } }, approved)
          .pipe(runtime(framed("new"), []), Effect.provide(services)));
        const polled = yield* callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
          .pipe(runtime(framed("new"), []), Effect.provide(services));

        expect(started).toEqual({ ok: true, value: expect.objectContaining({ run: `${verb} new` }) });
        expect(polled).toEqual({ ok: true, value: { operations: [expect.objectContaining({ run: `${verb} new` })] } });
      }));
  }

  // Catches a retry of a lost reply hearing "No such Server" after the Forget or Drain it sent succeeded and the Server left.
  it.live("a retry with the key a Forget or Drain was admitted under replays it once the Server is gone", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const [removal] = yield* drizzle.insert(machineRemoveAttempt).values({
        organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId, confirmDataLoss: [],
      }).returning();
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });
      const stored = (requestKey: string, tool: (typeof OPERATIONS)["server.forget" | "server.drain"]["idempotency"], attemptId: string) =>
        drizzle.insert(operationRequest).values({ organizationId: ORGANIZATION, requestKey, tool, digest: bodyDigest(tool, { machineId: MACHINE }), attemptId });
      yield* stored("forget-key-1", OPERATIONS["server.forget"].idempotency, removal?.id ?? expect.fail("no removal"));
      yield* stored("drain-key-1", OPERATIONS["server.drain"].idempotency, DRAIN);
      // The Server left the Cluster: nothing in the frame has its id.
      const gone = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({ incomplete: [], machines: [], services: [], volumes: [] })),
          dataLossIfMachineRemoved: () => Effect.succeed({ data_loss: [] }),
        }),
      }, []);
      const caller: Caller = { ...member, userId, via: "cli" };

      expect(yield* forgetServer(caller, MACHINE, { key: "forget-key-1", approved: null }).pipe(gone, Effect.provide(services)))
        .toEqual({ ok: true, id: removal?.id });
      expect(yield* drainServer(caller, MACHINE, { key: "drain-key-1", approved: null }).pipe(gone, Effect.provide(services)))
        .toEqual({ ok: true, id: DRAIN });
      expect(yield* forgetServer(caller, OTHER_MACHINE, { key: "forget-key-1", approved: null }).pipe(gone, Effect.provide(services)))
        .toMatchObject({ ok: false, refusal: { code: "conflict" } });
    }));

  const dashboardRuns = [
    ["remove", (caller: Caller) => enqueueMachineRemove(caller, { organizationSlug: "shop", machineId: MACHINE, confirmDataLoss: [] })],
    ["forget", (caller: Caller) => forgetServerFromDashboard({ ...caller, via: "dashboard" }, MACHINE, "forget-1", undefined)],
  ] as const;
  for (const [verb, start] of dashboardRuns) {
    // Catches a dashboard run stored under the name Cloud kept before a rename reached it, not the one the Server's page showed.
    it.live(`names a dashboard ${verb} by the Server's name in the frame while Cloud still keeps its old one`, () =>
      Effect.gen(function* () {
        const inngest = new Inngest({ id: "call-cloud-test" });
        vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
        const services = yield* storeTestCloud({ inngest });
        const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
        yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
        const { drizzle } = yield* Database.pipe(Effect.provide(services));
        const keep = (name: MachineName) => drizzle.update(organizationMachine).set({ machineName: name });
        const caller: Caller = { ...member, userId };
        const poll = () => callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
          .pipe(runtime(framed("web-2"), []), Effect.provide(services));
        yield* keep("old");

        yield* start(caller).pipe(runtime(framed("web-2"), []), Effect.provide(services));

        expect(yield* poll()).toEqual({ ok: true, value: { operations: [expect.objectContaining({ run: "remove web-2" })] } });
        yield* keep("web-2");
        expect(yield* poll()).toEqual({ ok: true, value: { operations: [expect.objectContaining({ run: "remove web-2" })] } });
      }));
  }

  // Catches a replayed act naming its run by the Server's newer name while a poll of the same run names the one it started with.
  it.live("names a replayed upgrade by the name it started with after the Server is renamed", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const upgrade = (name: string): Act => ({ attempt: "c".repeat(32), digest: "d".repeat(64), action: { action: "upgrade", server: { machine: MACHINE, name } } });
      const caller: Caller = { ...member, userId };
      yield* drizzle.update(organizationMachine).set({ machineName: "old" as MachineName });
      const started = yield* callCloud(caller, { act: upgrade("old") }).pipe(runtime(framed("old"), []), Effect.provide(services));
      expect(started).toEqual({ ok: true, value: expect.objectContaining({ run: "upgrade old" }) });

      yield* drizzle.update(organizationMachine).set({ machineName: "new" as MachineName });
      const replayed = yield* callCloud(caller, { act: upgrade("new") }).pipe(runtime(framed("new"), []), Effect.provide(services));
      const polled = yield* callCloud(caller, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime(framed("new"), []), Effect.provide(services));

      expect(replayed).toEqual(started);
      expect(polled).toEqual({ ok: true, value: { operations: [expect.objectContaining({ run: "upgrade old" })] } });
    }));

  // Catches a Server the frame reports with no name read as `drain ` over the name Cloud kept.
  it.live("names a polled Server run by the name Cloud keeps when the frame reports it nameless", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.update(organizationMachine).set({ machineName: "machine-1" as MachineName });
      yield* drizzle.insert(serverDrainAttempt).values({ id: DRAIN, organizationId: ORGANIZATION, machineId: MACHINE, requestedByUserId: userId });
      const nameless: ScopedRuntimeClientSession = {
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [{ membership: "up", heard: "answered", machine: { id: MACHINE, name: "", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0 } } }],
          })),
        }),
      };

      const heard = yield* callCloud({ ...member, userId }, { ask: { query: "operations", subject: { kind: "server", machine: MACHINE }, attempt: null, limit: 5 } })
        .pipe(runtime(nameless, []), Effect.provide(services));

      expect(heard).toEqual({ ok: true, value: { operations: [expect.objectContaining({ attempt: DRAIN, run: "drain machine-1" })] } });
    }));

  const connected = (
    asked: Array<CloudQuery>, readables: Array<ReadonlyArray<string> | null> = [], sealeds: Array<ReadonlyArray<string> | null> = [],
  ): ScopedRuntimeClientSession => ({
    status: "connected",
    connected: asTestDouble<PloyzSession>()({
      agentAsk: (query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) => Effect.sync(() => {
        asked.push(query);
        readables.push(readable);
        sealeds.push(sealed);
        return TAIL;
      }),
    }),
  });

  const observing = (otherServesWeb: boolean): ScopedRuntimeClientSession => ({
    status: "connected",
    connected: asTestDouble<PloyzSession>()({
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        incomplete: [],
        machines: [
          { membership: "up", heard: "answered", machine: { id: MACHINE, name: "web-2", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0 } } },
          { membership: "up", heard: "answered", machine: { id: OTHER_MACHINE, name: "web-3", accepts_ingress: otherServesWeb, public_ip: "203.0.113.3", runtime: { running_builds: 0 } } },
        ],
        certificates: [{ hostname: "shop.example.com" }],
      })),
    }),
  });

  // Catches the logs ask still refused, or its lines and since dropped on the way to the runtime.
  it.live("answers a logs ask with the tail the Organization runtime reads", () =>
    Effect.gen(function* () {
      const asked: Array<CloudQuery> = [];
      const opens: Array<string> = [];
      const services = yield* storeTestCloud();
      const heard = yield* callCloud(member, { ask: LOGS }).pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(heard).toEqual({ ok: true, value: TAIL });
      expect(asked).toEqual([LOGS]);
      expect(opens).toEqual([ORGANIZATION]);
    }));

  it.live("scrubs a logs ask under every name the Store holds Sealed, whatever the ask carries", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const store = yield* cloudStore.pipe(Effect.provide(services));
      const production = { project: "shop", environment: null };
      yield* Effect.promise(async () => {
        await store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT });
        await store.write(ORGANIZATION, { command: "create_service", id: SERVICE, environment: production, name: "web", image: "whoami:1" });
        await store.write(ORGANIZATION, { command: "edit", environment: production, expect: null, changes: [
          { op: "set", path: "web.env.TOKEN", value: sealedSecret(WEB, "TOKEN") },
          { op: "set", path: "web.env.OLD", value: sealedSecret(WEB, "OLD") },
          { op: "set", path: "web.env.PLAIN", value: "hello-plain" },
        ] });
        await store.write(ORGANIZATION, { command: "edit", environment: production, expect: null, changes: [{ op: "unset", path: "web.env.OLD" }] });
      });
      yield* Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`insert into config_namespace (organization_id, namespace, environment_id) values (${ORGANIZATION}, 'shop-production', ${ENVIRONMENT})`);
      }).pipe(Effect.provide(services), Effect.orDie);
      const asked: Array<CloudQuery> = [];
      const sealeds: Array<ReadonlyArray<string> | null> = [];
      const heard = (query: CloudQuery) => callCloud(member, { ask: query }).pipe(runtime(connected(asked, [], sealeds), []), Effect.provide(services));

      const weakened = { ...LOGS, sealed: ["PLAIN"] } as CloudQuery;
      expect(yield* heard(LOGS)).toEqual({ ok: true, value: TAIL });
      expect(yield* heard(weakened)).toEqual({ ok: true, value: TAIL });
      expect(yield* heard({ ...LOGS, namespace: "someone-elses" })).toEqual({ ok: true, value: TAIL });
      expect(sealeds).toEqual([["OLD", "TOKEN"], ["OLD", "TOKEN"], null]);
      expect(asked).toHaveLength(3);
    }));

  it.live("reruns a logs ask under a name sealed while the runtime was being read, and withholds one that never settles", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const store = yield* cloudStore.pipe(Effect.provide(services));
      const production = { project: "shop", environment: null };
      const seal = (name: string) => store.write(ORGANIZATION, {
        command: "edit", environment: production, expect: null, changes: [{ op: "set", path: `web.env.${name}`, value: sealedSecret(WEB, name) }],
      });
      yield* Effect.promise(async () => {
        await store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT });
        await store.write(ORGANIZATION, { command: "create_service", id: SERVICE, environment: production, name: "web", image: "whoami:1" });
        await seal("TOKEN");
      });
      yield* Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`insert into config_namespace (organization_id, namespace, environment_id) values (${ORGANIZATION}, 'shop-production', ${ENVIRONMENT})`);
      }).pipe(Effect.provide(services), Effect.orDie);
      const sealeds: Array<ReadonlyArray<string> | null> = [];
      const racing = (sealing: Array<string | null>): ScopedRuntimeClientSession => ({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          agentAsk: (_query: CloudQuery, _readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) => Effect.promise(async () => {
            sealeds.push(sealed);
            const name = sealing.shift();
            if (name !== undefined && name !== null) await seal(name);
            return TAIL;
          }),
        }),
      });
      const heard = (sealing: Array<string | null>) => callCloud(member, { ask: LOGS }).pipe(runtime(racing(sealing), []), Effect.provide(services));

      expect(yield* heard(["DURING", null])).toEqual({ ok: true, value: TAIL });
      expect(sealeds).toEqual([["TOKEN"], ["DURING", "TOKEN"]]);

      sealeds.length = 0;
      expect(yield* heard(["ONE", "TWO", "THREE"])).toEqual({
        ok: false,
        refusal: { code: "unavailable", message: "Sealed variables kept changing while the logs were read. Ask again.", details: null },
      });
      expect(sealeds).toEqual([["DURING", "TOKEN"], ["DURING", "ONE", "TOKEN"], ["DURING", "ONE", "TOKEN", "TWO"]]);
    }));

  // Catches support reading logs the Organization keeps from it, which the Logs tab refuses.
  it.live("refuses support the Organization doesn't show its logs to, before opening the runtime", () =>
    Effect.gen(function* () {
      const asked: Array<CloudQuery> = [];
      const opens: Array<string> = [];
      const support: Caller = { ...member, role: null, support: { variables: true, configs: true, logs: false } };
      const services = yield* storeTestCloud();
      const heard = yield* callCloud(support, { ask: LOGS }).pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(heard).toEqual({
        ok: false,
        refusal: { code: "forbidden", message: "This Organization doesn't show its container logs to Ployz support.", details: null },
      });
      const showsLogs = { ...member, support: { variables: false, configs: false, logs: true } };
      const serverLogs = yield* callCloud(showsLogs, { ask: { query: "server_logs", process: "ployz", server: null, lines: 100, since: null } })
        .pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(serverLogs).toEqual({
        ok: false,
        refusal: { code: "forbidden", message: "Ployz support can't read an Organization's Server logs.", details: null },
      });
      expect(opens).toEqual([]);
      expect(asked).toEqual([]);

      const allowed = yield* callCloud(showsLogs, { ask: LOGS })
        .pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(allowed).toEqual({ ok: true, value: TAIL });
    }));

  // Catches a read token kept from logs it may read, or a token held to staging reading production's logs, metrics or containers.
  it.live("lets a Read only token read logs, and holds a Deploy token's logs, metrics, containers, copies and Server metrics to its Environment", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const store = yield* cloudStore.pipe(Effect.provide(services));
      const STAGING = "00000000-0000-4000-8000-00000000c109";
      yield* Effect.promise(async () => {
        await store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT });
        await store.write(ORGANIZATION, { command: "create_environment", id: STAGING, project: "shop", name: "staging" });
      });
      yield* Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          insert into config_namespace (organization_id, namespace, environment_id)
          values (${ORGANIZATION}, 'shop-prod', ${ENVIRONMENT}), (${ORGANIZATION}, 'shop-staging', ${STAGING})`);
      }).pipe(Effect.provide(services), Effect.orDie);
      const [production, staging] = ["shop-prod", "shop-staging"];
      const token = (grant: TokenGrant): Caller => ({ ...member, credential: { kind: "token", id: "t", grant, made: "cli" } });
      const reader = token(READ_GRANT);
      const deployer = token(ciGrant(STAGING));
      const logs = (namespace: string): CloudQuery => ({ ...LOGS, namespace });
      const metrics = (namespace: string): CloudQuery => ({ query: "metrics", subject: { kind: "service", namespace, service: "web" }, since: { kind: "minutes_ago", minutes: 10 }, deployment: null });
      const containers = (namespace: string): CloudQuery => ({ query: "containers", namespace, service: null });
      const refused = { ok: false, refusal: { code: "forbidden", message: "This token can deploy only to the Environment it was made for.", details: { environment: STAGING } } };
      const asked: Array<CloudQuery> = [];
      const heard = (caller: Caller, query: CloudQuery) => callCloud(caller, { ask: query }).pipe(runtime(connected(asked), []), Effect.provide(services));

      expect(yield* heard(reader, logs(production))).toEqual({ ok: true, value: TAIL });
      expect(yield* heard(deployer, logs(staging))).toEqual({ ok: true, value: TAIL });
      expect(asked).toEqual([logs(production), logs(staging)]);
      const copies: CloudQuery = { query: "copies", namespace: production, volume: null };
      for (const query of [logs(production), metrics(production), containers(production), copies]) {
        expect(yield* heard(deployer, query)).toEqual(refused);
      }
      expect(yield* heard(deployer, { query: "server_logs", process: "ployz", server: null, lines: 100, since: null })).toEqual(refused);
      expect(asked).toHaveLength(2);
      expect(yield* heard(deployer, containers(staging))).toEqual({ ok: true, value: TAIL });

      // Metrics come from Cloud's ClickHouse, not a Server. Past the permission and Environment checks, a Cloud without
      // ClickHouse says so, and no Server is asked.
      const notEnabled = { ok: false, refusal: { code: "conflict", message: "Metrics aren’t enabled on this Cloud.", details: null } };
      const before = asked.length;
      expect(yield* heard(deployer, metrics(staging))).toEqual(notEnabled);
      const serverMetrics: CloudQuery = { query: "metrics", subject: { kind: "server", server: { machine: MACHINE, name: "web-2" } }, since: { kind: "minutes_ago", minutes: 10 }, deployment: null };
      for (const caller of [member, reader, deployer]) expect(yield* heard(caller, serverMetrics)).toEqual(notEnabled);
      expect(asked).toHaveLength(before);
    }));

  const REMOVE: Act = {
    attempt: "a".repeat(32),
    digest: "b".repeat(64),
    action: { action: "remove_server", server: { machine: MACHINE, name: "web-2" }, loss: null },
  };

  // Catches an Organization that never added a Server told its Servers aren't answering, or its Server list refused.
  it.live("lists no Servers for an Organization with none, and tells it to add one for a logs ask and a removal", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const noServers = {
        ok: false,
        refusal: { code: "conflict", message: NO_SERVERS_MESSAGE, details: { fix: { fix: "connect_servers" } } },
      };
      for (const opened of [{ status: "unreachable", error: null }, { status: "no_connection" }] as const) {
        expect(yield* callCloud(member, { ask: { query: "servers", only: null } }).pipe(runtime(opened, []), Effect.provide(services))).toEqual({
          ok: true,
          value: { servers: [], seen: expect.objectContaining({ from: "cloud_cache", unanswered: [] }), adding: [] },
        });
        expect(yield* callCloud(member, { ask: LOGS }).pipe(runtime(opened, []), Effect.provide(services))).toEqual(noServers);
        expect(yield* callCloud(member, { act: REMOVE }).pipe(runtime(opened, []), Effect.provide(services))).toEqual(noServers);
      }
    }));

  // Catches a token without the permission told the Servers are missing or down, before it hears it may not act.
  it.live("refuses a token its grant before looking for Servers, for a volume move or mirror and a removal", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const deployer: Caller = { ...member, credential: { kind: "token", id: "t", grant: ciGrant("00000000-0000-4000-8000-00000000c109"), made: "cli" } };
      const to: ServerRef = { machine: MACHINE, name: "web-2" };
      const volume = (run: VolumeRun): Act => ({ attempt: "c".repeat(32), digest: "d".repeat(64), action: { action: "volume", volume: VOLUME, run } });
      const lacking = (permission: string) =>
        ({ ok: false, refusal: { code: "forbidden", message: `This token's grant doesn't include ${permission}.`, details: { permission } } });
      for (const opened of [{ status: "unreachable", error: null }, { status: "no_connection" }] as const) {
        const opens: Array<string> = [];
        for (const [run, permission] of [[{ run: "move", to }, "services:control"], [{ run: "mirror", to }, "servers:operate"]] as const) {
          expect(yield* callCloud(deployer, { act: volume(run) }).pipe(runtime(opened, opens), Effect.provide(services))).toEqual(lacking(permission));
        }
        expect(yield* callCloud(deployer, { act: REMOVE }).pipe(runtime(opened, opens), Effect.provide(services))).toEqual(lacking("servers:remove"));
        expect(opens).toEqual([]);
      }
    }));

  // Catches an unreachable Cluster surfacing as a crash, an empty tail, or the no-Servers refusal.
  it.live("refuses a logs ask clearly when the Organization's Servers aren't connected", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]).pipe(Effect.provide(services));
      for (const opened of [{ status: "unreachable", error: null }, { status: "no_connection" }] as const) {
        const heard = yield* callCloud(member, { ask: LOGS }).pipe(runtime(opened, []), Effect.provide(services));
        expect(heard).toEqual({
          ok: false,
          refusal: { code: "unavailable", message: SERVERS_UNANSWERED_MESSAGE, details: { fix: { fix: "connect_servers" } } },
        });
      }
    }));

  // Catches a failed read before the removal reported as a write that may have reached the Servers.
  it.live("says nothing was written when a removal fails while reading what it would lose", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const reading: ScopedRuntimeClientSession = {
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          dataLossIfMachineRemoved: () => Effect.fail(new Error("the Server hung up")),
        }),
      };
      const heard = yield* callCloud(member, { act: REMOVE }).pipe(runtime(reading, []), Effect.provide(services));
      expect(heard).toEqual({ ok: false, refusal: { code: "unavailable", message: "Cloud couldn't answer this. Try again.", details: null } });
    }));

  // Catches a policy change sending values the agent left alone, or answering as a run already done.
  it.live("queues a Server policy change with only the values the agent set, and answers it accepted", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const caller: Caller = { ...member, userId, via: "cli" };
      const set = {
        action: "set_server",
        server: { machine: MACHINE, name: "web-2" },
        accepts_builds: null,
        accepts_services: false,
        accepts_ingress: false,
        build_concurrency: { action: "set", value: 2 },
      } as const satisfies Act["action"];
      const act: Act = {
        attempt: "c".repeat(32),
        digest: "d".repeat(64),
        action: set,
      };
      const attempt = attemptIdOf(ORGANIZATION, "server_set", act.attempt);
      // Catches an attempt another Organization's same request key would share.
      expect(attemptIdOf(DRAIN, "server_set", act.attempt)).not.toBe(attempt);
      const heard = yield* callCloud(caller, { act }).pipe(runtime(observing(true), []), Effect.provide(services));
      expect(heard).toEqual({ ok: true, value: expect.objectContaining({ attempt, run: "set web-2", state: "accepted" }) });
      const id = `server-policy-${attempt}`;
      expect(send.mock.calls).toEqual([[expect.objectContaining({
        id,
        data: { organizationId: ORGANIZATION, machineId: MACHINE, change: { acceptsServices: false, acceptsIngress: false, buildConcurrency: 2 } },
      })]]);
      // Catches a replayed act queuing the change again, or answering a different time, however long after the first.
      const [admitted] = yield* Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.update(operationRequest).set({ createdAt: sql`${operationRequest.createdAt} - interval '1 hour'` })
          .where(eq(operationRequest.organizationId, ORGANIZATION)).returning({ createdAt: operationRequest.createdAt });
      }).pipe(Effect.provide(services));
      const replayed = yield* callCloud(caller, { act }).pipe(runtime(observing(true), []), Effect.provide(services));
      expect(replayed).toEqual({ ...heard, value: { ...asRecord(heard.ok ? heard.value : null), requested_at: Math.floor((admitted?.createdAt.getTime() ?? 0) / 1000) } });
      expect(send).toHaveBeenCalledTimes(1);
      // Catches the same attempt reused for another change, which would answer as the first one ran.
      const reused = yield* callCloud(caller, { act: { ...act, action: { ...set, accepts_services: true } } })
        .pipe(runtime(observing(true), []), Effect.provide(services));
      expect(reused).toEqual({ ok: false, refusal: expect.objectContaining({ code: "conflict" }) });
      expect(send).toHaveBeenCalledTimes(1);
    }));

  it.live("turns web traffic off on the last Server once whoever asked confirms it, an agent as a person does", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const agent: Caller = { ...member, userId };
      const caller: Caller = { ...agent, via: "cli" };
      const act = (attempt: string, approved?: string): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: {
          action: "set_server",
          server: { machine: MACHINE, name: "web-2" },
          accepts_builds: null,
          accepts_services: null,
          accepts_ingress: false,
          build_concurrency: { action: "keep" },
        },
        ...(approved !== undefined && { approved }),
      });

      const asked = yield* callCloud(agent, { act: act("f") }).pipe(runtime(observing(false), []), Effect.provide(services));
      const confirm = Schema.decodeUnknownOption(YourAsk)(asked);
      expect(asked).toEqual({ ok: false, refusal: expect.objectContaining({
        code: "approval_required",
        details: expect.objectContaining({ who: "you", effects: [{ kind: "removes_domain", name: "shop.example.com", node: "shop.example.com", path: "domains/shop.example.com" }] }),
      }) });
      expect(yield* drizzle.select().from(operationProposals)).toEqual([]);
      expect(send).not.toHaveBeenCalled();
      const confirmed = confirm._tag === "Some" ? confirm.value.refusal.details.approval : expect.fail("no confirmation asked");
      const agentRan = yield* callCloud(agent, { act: act("e", confirmed) }).pipe(runtime(observing(false), []), Effect.provide(services));
      expect(agentRan).toEqual({ ok: true, value: expect.objectContaining({ run: "set web-2", state: "accepted" }) });
      expect(send).toHaveBeenCalledTimes(1);

      const ran = yield* saidYes((approved) => callCloud(caller, { act: act("c") }, approved).pipe(runtime(observing(false), []), Effect.provide(services)));
      expect(ran).toEqual({ ok: true, value: expect.objectContaining({ run: "set web-2", state: "accepted" }) });
      expect(send).toHaveBeenCalledTimes(2);
    }));

  const deployedWeb = Effect.gen(function* () {
    const inngest = new Inngest({ id: "call-cloud-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const services = yield* storeTestCloud({ inngest });
    const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
    const store = yield* seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }).pipe(Effect.provide(services));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: { project: null, environment: null }, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    const { drizzle } = yield* Database.pipe(Effect.provide(services));
    yield* drizzle.execute(sql`update config_deployment set status = 'applied' where id = ${DEPLOYMENT}`);
    yield* drizzle.execute(sql`insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
      select environment_id, service->>'id', organization_id, ${DEPLOYMENT}, 'service', service::text
      from config_saved, lateral jsonb_array_elements(intent::jsonb->'services') service where environment_id = ${ENVIRONMENT}`);
    const caller: Caller = { ...member, userId };
    return { services, drizzle, caller, send, store };
  });

  it.live("runs an agent's stop, restart and start straight away", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller, send } = yield* deployedWeb;
      const act = (verb: ServiceVerb, attempt: string, only: ServerRef | null = null): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: { action: "service", environment: ENVIRONMENT, service: "web", only, verb },
      });

      for (const [verb, attempt, only] of [
        ["stop", "1", null],
        ["restart", "2", null],
        ["stop", "4", { machine: MACHINE, name: "fra-1" }],
        ["start", "3", null],
      ] as const) {
        const ran = yield* callCloud(caller, { act: act(verb, attempt, only) }).pipe(Effect.provide(services));
        expect(ran, `${verb} ${attempt}`).toEqual({ ok: true, value: expect.objectContaining({ state: "accepted" }) });
        yield* drizzle.execute(sql`update service_act set state = 'done', ended_at = now()`);
      }
      expect((yield* drizzle.select().from(serviceAct)).map((row) => row.verb)).toEqual(["stop", "restart", "stop", "start"]);
      expect(yield* drizzle.select().from(operationProposals)).toEqual([]);
      expect(send).toHaveBeenCalledTimes(4);
    }));

  // Catches an agent forgetting a Server, losing the Volumes only it holds, with no person; or a person's approval
  // forgetting it after it came to hold a Volume the card never showed.
  it.live("makes an agent's Forget a proposal that runs as its member once approved, and only while the Server loses what the card showed", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const [signedIn] = yield* drizzle.insert(session).values({ userId, token: "agent-session", expiresAt: new Date(Date.now() + 86_400_000) }).returning();
      const agent: Caller = { ...member, userId, credential: { kind: "session", id: signedIn?.id ?? expect.fail("no session") } };
      const person = { userId, organization: agent.organization };
      let volumes: RuntimeView["volumes"] = [];
      const cluster = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [{ membership: "up", heard: "answered", machine: { id: MACHINE, name: "fra-1", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0, daemon_version: "0.1.0" } } }],
            services: [],
            volumes,
          })),
        }),
      }, []);
      const forget = (attempt: string): Act => ({ attempt: attempt.repeat(32), digest: "d".repeat(64), action: { action: "forget_server", server: { machine: MACHINE, name: "fra-1" } } });
      const proposalOf = (answer: Effect.Success<ReturnType<typeof callCloud>>) =>
        Schema.decodeUnknownSync(Schema.Struct({ proposal_id: Schema.String }))(answer.ok ? null : answer.refusal.details).proposal_id;
      const removals = drizzle.select().from(machineRemoveAttempt);

      const moved = proposalOf(yield* callCloud(agent, { act: forget("1") }).pipe(cluster, Effect.provide(services)));
      const [row] = yield* drizzle.select().from(operationProposals);
      expect(row).toMatchObject({ environmentId: null, project: null, steps: [{ verb: "call", title: "Forget fra-1", effects: [{ kind: "removes_server", name: "fra-1" }] }] });
      expect(yield* removals).toEqual([]);

      volumes = [asTestDouble<RuntimeView["volumes"][number]>()({ id: { machine_id: MACHINE, name: "orders_data" }, storage: { kind: "docker" } })];
      const halted = yield* approveSigned(person, moved).pipe(cluster, Effect.provide(services));
      expect(halted).toEqual({ ok: false, message: `It didn't run: ${OPERATION_MOVED}` });
      expect(yield* removals).toEqual([]);

      const shown = proposalOf(yield* callCloud(agent, { act: forget("2") }).pipe(cluster, Effect.provide(services)));
      const approved = yield* approveSigned(person, shown).pipe(cluster, Effect.provide(services));
      expect(approved).toMatchObject({ ok: true, proposal: { status: "approved", progress: [{ state: "started" }] } });
      expect(yield* removals).toMatchObject([{ machineId: MACHINE, requestedByUserId: userId }]);
      expect(send).toHaveBeenCalledTimes(1);
    }));

  it.live("holds an agent's `ployz server rm` and `forget` in a proposal as the agent tools' are, and its approval runs it", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const [signedIn] = yield* drizzle.insert(session).values({ userId, token: "agent-cli-session", expiresAt: new Date(Date.now() + 86_400_000) }).returning();
      const agent: Caller = { ...member, userId, credential: { kind: "session", id: signedIn?.id ?? expect.fail("no session") } };
      const cluster = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [{ membership: "up", heard: "answered", machine: { id: MACHINE, name: "fra-1", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0, daemon_version: "0.1.0" } } }],
            services: [],
            volumes: [],
          })),
        }),
      }, []);
      const linked = Schema.Struct({ proposal_id: Schema.String, status: Schema.Literal("presented"), url: Schema.String });
      const proposalOf = (admission: Admission | null) =>
        Schema.decodeUnknownSync(linked)(admission !== null && !admission.ok && admission.refusal.code === "conflict" ? admission.refusal.details : null).proposal_id;
      const fra1 = { machine: MACHINE, name: "fra-1" };

      const removal = yield* removeServer(agent, MACHINE, [], { key: null, approved: null }).pipe(cluster, Effect.provide(services));
      expect(removal).toEqual({ ok: false, refusal: expect.objectContaining({ code: "conflict", message: expect.stringMatching(/^Waiting for approval at .+\. Nothing ran yet\.$/) }) });
      const again = yield* removeServer(agent, MACHINE, [], { key: null, approved: null }).pipe(cluster, Effect.provide(services));
      expect(proposalOf(again)).toBe(proposalOf(removal));
      const forgetting = proposalOf(yield* forgetServer(agent, MACHINE, { key: null, approved: null }).pipe(cluster, Effect.provide(services)));
      expect((yield* drizzle.select().from(operationProposals)).map(({ steps }) => steps)).toEqual(expect.arrayContaining([
        [expect.objectContaining({ verb: "call", title: "Remove fra-1", call: { act: { digest: expect.any(String), action: { action: "remove_server", server: fra1, loss: null } } } })],
        [expect.objectContaining({ verb: "call", title: "Forget fra-1", call: { act: { digest: expect.any(String), action: { action: "forget_server", server: fra1 } } } })],
      ]));
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);

      const person = { userId, organization: agent.organization };
      const passkey = yield* passkeyOf(userId).pipe(Effect.provide(services));
      const decide = (decision: Parameters<typeof decideProposal>[2]) =>
        decideProposal(person, forgetting, decision).pipe(Effect.provideService(PasskeyTrust, trusting(passkey)), cluster, Effect.provide(services));
      expect(yield* decide({ approve: { passkey: answer(passkey, new Uint8Array(32), { id: "localhost", origin: "http://localhost:3000" }) } })).toMatchObject({ ok: false });
      expect(yield* decide(yield* signedApproval(person, proposalOf(removal)).pipe(Effect.provide(services)))).toMatchObject({ ok: false });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);

      const approved = yield* approveSigned(person, forgetting, false).pipe(cluster, Effect.provide(services));
      expect(approved).toMatchObject({ ok: true, proposal: { status: "approved", progress: [{ state: "started" }] } });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toMatchObject([{ machineId: MACHINE, requestedByUserId: userId }]);

      const [waiting] = yield* drizzle.select().from(operationProposals).where(eq(operationProposals.id, proposalOf(removal)));
      const [step] = waiting?.steps ?? [];
      if (waiting === undefined || step === undefined || !isCall(step)) return expect.fail("no proposal to copy");
      const rollback: Act = { attempt: "9".repeat(32), digest: "d".repeat(64), action: { action: "volume", volume: VOLUME, run: { run: "rollback", snapshot: "manual-1" } } };
      const rolling = crypto.randomUUID();
      yield* drizzle.insert(operationProposals).values({ ...waiting, id: rolling, steps: [{ ...step, title: "Roll back data", call: { act: rollback } }] });
      expect(yield* approveSigned(person, rolling, false).pipe(cluster, Effect.provide(services))).toEqual({ ok: false, message: ROLLBACK_UNSIGNED });
      expect((yield* drizzle.select().from(operationProposals).where(eq(operationProposals.id, rolling)))[0]?.status).toBe("presented");
    }));

  it.live("files a member's Forget as a proposal that only an owner or admin approves, and it runs as them", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const ownerId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      const [person] = yield* drizzle.insert(user).values({ email: "mo@example.test", name: "Mo" }).returning();
      const memberId = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(organizationMember).values({ userId: memberId, organizationId: ORGANIZATION, role: "member" });
      const [signedIn] = yield* drizzle.insert(session).values({ userId: memberId, token: "member-session", expiresAt: new Date(Date.now() + 86_400_000) }).returning();
      const asker: Caller = { ...member, userId: memberId, role: "member", via: "dashboard", credential: { kind: "session", id: signedIn?.id ?? expect.fail("no session") } };
      const cluster = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [MACHINE, OTHER_MACHINE].map((id) => ({ membership: "up", heard: "answered", machine: { id, name: id === MACHINE ? "fra-1" : "fra-2", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0, daemon_version: "0.1.0" } } })),
            services: [],
            volumes: [],
          })),
        }),
      }, []);

      const { url } = yield* askRemoval(asker, MACHINE, null).pipe(cluster, Effect.provide(services));
      const [row] = yield* drizzle.select().from(operationProposals);
      expect(url).toContain(`/cloud/shop/approve/${row?.id}`);
      expect(row).toMatchObject({ requestedByUserId: memberId, via: "dashboard", steps: [{ verb: "call", title: "Forget fra-1", lacks: "servers:remove" }] });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);

      const owner = { ...asker, userId: ownerId, role: "owner" as const };
      expect(yield* Effect.flip(askRemoval(owner, MACHINE, null).pipe(cluster, Effect.provide(services)))).toMatchObject({ message: "You can do this yourself." });

      const id = row?.id ?? expect.fail("nothing proposed");
      const self = yield* approveSigned({ userId: memberId, organization: asker.organization }, id).pipe(cluster, Effect.provide(services));
      expect(self).toEqual({ ok: false, message: refusalFor("servers:remove") });
      expect((yield* drizzle.select().from(operationProposals))[0]?.status).toBe("presented");
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);

      const approved = yield* approveSigned({ userId: ownerId, organization: asker.organization }, id).pipe(cluster, Effect.provide(services));
      expect(approved).toMatchObject({ ok: true, proposal: { status: "approved", progress: [{ state: "started" }] } });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toMatchObject([{ machineId: MACHINE, requestedByUserId: ownerId }]);
    }));

  for (const [title, others] of [
    ["lets an agent forget the last Server where Server removals allows it, once it confirms what goes", [] as MachineId[]],
    ["asks a person to sign an agent's forget where Server removals allows it and another Server must forget it", [OTHER_MACHINE]],
  ] as const) it.live(title, () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE }).pipe(Effect.provide(services));
      const { drizzle } = yield* Database.pipe(Effect.provide(services));
      yield* drizzle.insert(organizationAsks).values({ organizationId: ORGANIZATION, serverRemovals: "allow" });
      const [signedIn] = yield* drizzle.insert(session).values({ userId, token: "agent-forget-session", expiresAt: new Date(Date.now() + 86_400_000) }).returning();
      const agent: Caller = { ...member, userId, credential: { kind: "session", id: signedIn?.id ?? expect.fail("no session") } };
      const cluster = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [MACHINE, ...others].map((id) => ({ membership: "up", heard: "answered", machine: { id, name: id === MACHINE ? "fra-1" : "fra-2", accepts_ingress: true, public_ip: "203.0.113.2", runtime: { running_builds: 0, daemon_version: "0.1.0" } } })),
            services: [],
            volumes: [],
          })),
        }),
      }, []);
      const forget = (attempt: string, approved?: string): Act => ({
        attempt: attempt.repeat(32), digest: "d".repeat(64), action: { action: "forget_server", server: { machine: MACHINE, name: "fra-1" } },
        ...(approved !== undefined && { approved }),
      });

      const asked = yield* callCloud(agent, { act: forget("1") }).pipe(cluster, Effect.provide(services));
      expect(asked).toEqual({ ok: false, refusal: expect.objectContaining({ code: "approval_required", details: expect.objectContaining({ who: "you" }) }) });
      expect(yield* drizzle.select().from(operationProposals)).toEqual([]);
      const confirm = Schema.decodeUnknownOption(YourAsk)(asked);
      const confirmed = confirm._tag === "Some" ? confirm.value.refusal.details.approval : expect.fail("no confirmation asked");
      expect(yield* callCloud(agent, { act: forget("2", "e".repeat(64)) }).pipe(cluster, Effect.provide(services)))
        .toEqual({ ok: false, refusal: expect.objectContaining({ code: "approval_required" }) });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);
      const waiting = yield* callCloud(agent, { act: forget("3", confirmed) }).pipe(cluster, Effect.provide(services));
      if (others.length === 0) {
        expect(waiting).toMatchObject({ ok: true });
        expect(yield* drizzle.select().from(machineRemoveAttempt)).toMatchObject([{ machineId: MACHINE, requestedByUserId: userId }]);
        expect(send).toHaveBeenCalledTimes(1);
        return;
      }
      expect(waiting).toMatchObject({ ok: false, refusal: { code: "conflict", message: expect.stringMatching(/^Waiting for approval at .+\. Nothing ran yet\.$/) } });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toEqual([]);
      const [proposal] = yield* drizzle.select({ id: operationProposals.id }).from(operationProposals);
      const approved = yield* approveSigned({ userId, organization: agent.organization }, proposal?.id ?? expect.fail("nothing proposed")).pipe(cluster, Effect.provide(services));
      expect(approved).toMatchObject({ ok: true, proposal: { status: "approved", progress: [{ state: "started" }] } });
      expect(yield* drizzle.select().from(machineRemoveAttempt)).toMatchObject([{ machineId: MACHINE, requestedByUserId: userId, approval: { body: expect.stringContaining(MACHINE) } }]);
      expect(send).toHaveBeenCalledTimes(1);
    }));

  it.live("runs an agent's drain or services off straight away, and only while Cloud sees the Server", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller: agent, send } = yield* deployedWeb;
      const [owned] = yield* ownedNamespaces(ORGANIZATION).pipe(Effect.provide(services));
      const machine = (id: MachineId, name: string, acceptsServices: boolean) => ({
        membership: "up", heard: "answered", machine: { id, name, accepts_services: acceptsServices, accepts_ingress: false, public_ip: null, runtime: { running_builds: 0 } },
      });
      const cluster = (otherTakesServices: boolean) => runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
            incomplete: [],
            machines: [machine(MACHINE, "fra-1", true), machine(OTHER_MACHINE, "fra-2", otherTakesServices)],
            services: [{
              identity: `${owned ?? expect.fail("no namespace")}/web`,
              containers: [{ kind: "service_container", machine_id: MACHINE, created_at_unix_nanos: 1, resolved_spec: { mode: { mode: "replicated" }, volumes: [] } }],
            }],
            volumes: [],
            certificates: [],
          })),
        }),
      }, []);
      const server = { machine: MACHINE, name: "fra-1" as MachineName };
      const drain = (attempt: string): Act => ({ attempt: attempt.repeat(32), digest: "d".repeat(64), action: { action: "drain", server } });
      const servicesOff = (attempt: string): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: { action: "set_server", server, accepts_builds: null, accepts_services: false, accepts_ingress: null, build_concurrency: { action: "keep" } },
      });

      const dashboard: Caller = { ...agent, via: "dashboard" };
      expect(yield* callCloud(dashboard, { act: servicesOff("5") }, "set:moved").pipe(cluster(true), Effect.provide(services)))
        .toEqual({ ok: false, refusal: expect.objectContaining({ code: "conflict", message: OPERATION_MOVED }) });
      const unseen = runtime({
        status: "connected",
        connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({ incomplete: [], machines: [], services: [], volumes: [], certificates: [] })),
        }),
      }, []);
      expect(yield* callCloud(agent, { act: servicesOff("6") }).pipe(unseen, Effect.provide(services)))
        .toEqual({ ok: false, refusal: expect.objectContaining({ code: "conflict" }) });
      expect(send).not.toHaveBeenCalled();

      expect(yield* callCloud(agent, { act: servicesOff("3") }).pipe(cluster(true), Effect.provide(services)))
        .toEqual({ ok: true, value: expect.objectContaining({ run: "set fra-1", state: "accepted" }) });
      expect(yield* callCloud(agent, { act: drain("1") }).pipe(cluster(true), Effect.provide(services)))
        .toEqual({ ok: true, value: expect.objectContaining({ run: "drain fra-1", state: "accepted" }) });
      expect(yield* drizzle.select().from(operationProposals)).toEqual([]);
      expect(send).toHaveBeenCalled();
    }));

  // Catches an unreadable Environment answering a Volume lookup with an opaque internal error.
  it.live("a Volume action refuses naming the Environment the Store can't read, when the Volume may be there", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller } = yield* deployedWeb;
      yield* drizzle.execute(sql`update config_environment set working = '{"from_the_future":true}' where id = ${ENVIRONMENT}`);
      const sync: Act = { attempt: "8".repeat(32), digest: "d".repeat(64), action: { action: "volume", volume: VOLUME, run: { run: "sync", full: false } } };
      const refused = yield* callCloud(caller, { act: sync }).pipe(Effect.provide(services));
      expect(refused).toEqual({ ok: false, refusal: expect.objectContaining({
        code: "conflict",
        message: expect.stringContaining("can't read shop/production"),
      }) });
    }));

  // Catches an unreadable Environment stopping the Volume actions of every other Environment.
  it.live("a Volume action finds its Volume past an Environment the Store can't read", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller, store } = yield* deployedWeb;
      // zoo sorts after shop, so the lookup meets the unreadable shop first.
      const zoo = { project: "zoo", environment: null };
      const volume = "00000000-0000-4000-8000-00000000c3f4";
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "create_project", id: "00000000-0000-4000-8000-00000000c3f1", name: "zoo", default_environment: "00000000-0000-4000-8000-00000000c3f2",
      }));
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "create_service", id: "00000000-0000-4000-8000-00000000c3f3", environment: zoo, name: "db", image: "nginx:1",
      }));
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "create_volume", id: volume, environment: zoo, name: "keep", storage: { kind: "docker" }, mounts: [{ service: "db", path: "/data" }],
      }));
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "admit", admit: "deploy", id: "00000000-0000-4000-8000-00000000c3f5", environment: zoo, services: [], version: null, accept_volume_loss: [],
      }, acmeWeb()));
      yield* drizzle.execute(sql`update config_environment set working = '{"from_the_future":true}' where id = ${ENVIRONMENT}`);
      const sync: Act = { attempt: "7".repeat(32), digest: "d".repeat(64), action: { action: "volume", volume, run: { run: "sync", full: false } } };
      const answered = yield* callCloud(caller, { act: sync }).pipe(Effect.provide(services));
      // Whatever the sync makes of keep, it was found: neither refused over shop nor missing.
      const said = answered.ok ? "" : `${answered.refusal.code}: ${answered.refusal.message}`;
      expect(said).not.toContain("can't read");
      expect(said).not.toMatch(/^not_found/);
    }));

  // Catches a person's CLI stop made to wait on a yes their terminal already gave, a resend with its key run twice, or a
  // dashboard Stop made to ask.
  it.live("a stop from the CLI runs at once: a retry with its key replays it, and the dashboard never asks", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller } = yield* deployedWeb;
      const cli: Caller = { ...caller, via: "cli" };
      const stop = (attempt: string): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: { action: "service", environment: ENVIRONMENT, service: "web", only: null, verb: "stop" },
      });

      const ran = yield* callCloud(cli, { act: stop("1") }).pipe(Effect.provide(services));
      expect(ran).toEqual({ ok: true, value: expect.objectContaining({ run: "stop web", state: "accepted" }) });
      const retried = yield* callCloud(cli, { act: stop("1") }).pipe(Effect.provide(services));
      expect(retried).toEqual(ran);
      expect(yield* drizzle.select().from(serviceAct)).toHaveLength(1);
      yield* drizzle.execute(sql`update service_act set state = 'done', ended_at = now()`);

      const clicked = yield* callCloud({ ...caller, via: "dashboard" }, { act: stop("4") }).pipe(Effect.provide(services));
      expect(clicked).toEqual({ ok: true, value: expect.objectContaining({ run: "stop web", state: "accepted" }) });
    }));

  // Catches a human asked to approve a restart that can only be refused because another run holds the Service.
  it.live("a stop or restart while the Service is busy is refused before anyone is asked", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller } = yield* deployedWeb;
      const act = (verb: ServiceVerb, attempt: string): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: { action: "service", environment: ENVIRONMENT, service: "web", only: null, verb },
      });
      const stopped = yield* callCloud({ ...caller, via: "dashboard" }, { act: act("stop", "1") }).pipe(Effect.provide(services));
      expect(stopped).toEqual({ ok: true, value: expect.objectContaining({ run: "stop web", state: "accepted" }) });

      for (const [verb, attempt] of [["restart", "2"], ["stop", "3"]] as const) {
        const busy = yield* callCloud(caller, { act: act(verb, attempt) }).pipe(Effect.provide(services));
        expect(busy).toEqual({ ok: false, refusal: expect.objectContaining({ code: "conflict", message: "web is busy: stop web is still running." }) });
      }
      expect((yield* drizzle.select().from(serviceAct)).map((row) => row.verb)).toEqual(["stop"]);
    }));

  // Catches a stop of web on one Server stopping it on another Server that has the same name.
  it.live("a CLI stop of web on one Server stops it there, never on another Server with the same name", () =>
    Effect.gen(function* () {
      const { services, drizzle, caller } = yield* deployedWeb;
      const stop = (attempt: string, machine: MachineId): Act => ({
        attempt: attempt.repeat(32),
        digest: "d".repeat(64),
        action: { action: "service", environment: ENVIRONMENT, service: "web", only: { machine, name: "fra-1" }, verb: "stop" },
      });

      const cli: Caller = { ...caller, via: "cli" };
      const there = yield* callCloud(cli, { act: stop("1", MACHINE) }).pipe(Effect.provide(services));
      expect(there).toEqual({ ok: true, value: expect.objectContaining({ run: "stop web", state: "accepted" }) });
      expect((yield* drizzle.select().from(serviceAct)).map((row) => row.only?.machine)).toEqual([MACHINE]);
    }));

  // Catches an agent's yes to turning web traffic off running a change that also turns other policy off.
  it.live("an agent's yes to turn web traffic off covers no other value a resent change sets, and one for the whole change does", () =>
    Effect.gen(function* () {
      const inngest = new Inngest({ id: "call-cloud-test" });
      const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest });
      const userId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      const agent: Caller = { ...member, userId };
      const off = {
        action: "set_server",
        server: { machine: MACHINE, name: "web-2" },
        accepts_builds: null,
        accepts_services: null,
        accepts_ingress: false,
        build_concurrency: { action: "keep" },
      } as const satisfies Act["action"];
      const call = (attempt: string, action: Act["action"], approved?: string) =>
        callCloud(agent, { act: { attempt: attempt.repeat(32), digest: "d".repeat(64), action, ...(approved !== undefined && { approved }) } })
          .pipe(runtime(observing(false), []), Effect.provide(services));
      const yes = (asked: Effect.Success<ReturnType<typeof call>>) => {
        const confirm = Schema.decodeUnknownOption(YourAsk)(asked);
        return confirm._tag === "Some" ? confirm.value.refusal.details.approval : expect.fail("no confirmation asked");
      };
      const approval = yes(yield* call("1", off));

      for (const [attempt, more] of [
        ["2", { accepts_services: false }],
        ["3", { accepts_builds: false }],
        ["4", { build_concurrency: { action: "set", value: 1 } }],
      ] as const) {
        const replayed = yield* call(attempt, { ...off, ...more }, approval);
        expect(replayed).toEqual({ ok: false, refusal: expect.objectContaining({ code: "approval_required" }) });
      }
      expect(send).not.toHaveBeenCalled();

      const whole = { ...off, accepts_services: false } as const satisfies Act["action"];
      const ran = yield* call("6", whole, yes(yield* call("5", whole)));
      expect(ran).toEqual({ ok: true, value: expect.objectContaining({ run: "set web-2", state: "accepted" }) });
      expect(send).toHaveBeenCalledTimes(1);
    }));
});
