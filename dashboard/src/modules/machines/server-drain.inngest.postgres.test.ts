import { type ConfigStore, type DrainReport, type DrainScope, RpcError, type RuntimeChange, type RuntimeView } from "@ployz/sdk";
import { InngestTestEngine, mockCtx } from "@inngest/test";
import { Effect, Fiber } from "effect";
import { TestClock } from "effect/testing";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { CloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { createCancelServerDrain, createCloseStaleServerDrains, createDrainServer } from "#/modules/machines/server-drain.inngest";
import { DRAIN_PENDING_LIMIT_MS, DRAIN_RUNNING_LIMIT_MS } from "#/modules/machines/server-drain";
import { drainView } from "#/modules/machines/server-drain-view";
import {
  executeDrainOnce, latestDrainOf, listLatestServerDrains, readCliServerDrain, requestCliServerDrain, requestServerDrain,
} from "#/modules/machines/server-drain.server";
import { applyServerPolicyChangeActivity, requestServerPolicyChange } from "#/modules/machines/server-policy.server";
import { operationsOn } from "#/modules/operations/operation-history.server";
import { OrganizationRuntime, type ScopedRuntimeClientSession } from "#/modules/runtime/organization-runtime.server";
import { foldRuntimeRows, type PloyzSession, type RuntimeRowsFold, type Settle } from "#/modules/runtime/ployz.server";
import type { Database } from "#/server/database.server";
import { serverDrainAttempt } from "#/modules/machines/tables";
import { makeInngestEffectRunner, type runInngestEffect } from "#/modules/inngest/run.server";
import * as ids from "#/test/ids";
import { invokeOnFailure } from "#/test/inngest-failure";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { withRows } from "#/test/organization-runtime";

const organizationId = "00000000-0000-4000-8000-000000000d01";
const userId = "00000000-0000-4000-8000-000000000d02";
const actor = { userId };
const caller = { userId, organization: { id: organizationId, slug: "acme" }, credential: { kind: "session" as const, id: "session-1" }, role: "owner" as const, support: null, via: "dashboard" as const };
const machineId = ids.machineId("a");
const otherMachineId = ids.machineId("b");
const requestId = "00000000-0000-4000-8000-0000000000a1";
const secondTab = "00000000-0000-4000-8000-0000000000a2";
const web1 = { id: "1".repeat(32), name: "web-1" };
const web2 = { id: machineId, name: "web-2" };

/**
 * The cluster a Drain plans from: web-2 runs one owned Service, which moves; nothing is destroyed. Every Server takes
 * services, lists `capabilities` by id, none (unknown) when absent, and answers but `unanswered`, as the entry, web-1,
 * heard once it probed them.
 */
const frameOf = (mode: "replicated" | "global", capabilities: Record<string, string[]> = {}, unanswered: string[] = [], heard = [web1.id, web2.id, otherMachineId]) => asTestDouble<RuntimeView>()({
  incomplete: [],
  machines: [web1, web2, { id: otherMachineId, name: "web-3" }].map((machine) => ({
    machine: { ...machine, accepts_services: true, runtime: { capabilities: capabilities[machine.id] ?? [] } },
    heard: unanswered.includes(machine.id) ? "unanswered" : heard.includes(machine.id) ? "answered" : undefined,
  })),
  services: [{
    identity: "shop-production/api",
    service_id: "api",
    containers: [{
      kind: "service_container", machine_id: machineId, runtime: { state: "running" }, created_at_unix_nanos: 1,
      resolved_spec: { mode: { mode }, volumes: [], mounts: [] },
    }],
  }],
});

/** Rows that read `views` in turn, one per change: this file's Drains read views, not row ops. */
const wholeViews = (views: readonly RuntimeView[]): RuntimeRowsFold => {
  let view: RuntimeView | undefined;
  let next = 0;
  return {
    apply: () => {
      view = views[next++];
      return [{ op: "incomplete", kind: "machine", key: "" }];
    },
    ready: () => view !== undefined,
    view: () => view ?? expect.fail("No view yet"),
  };
};

const inngest = new Inngest({ id: "server-drain-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

/** A partial report: one moved, one failed after a move, one stayed for its volume, one Global stopped, then a stop. */
const partialReport = {
  server: asTestDouble<DrainReport["server"]>()({ id: machineId, name: "web-2" }),
  services_role: "turned_off",
  services: [
    { service: "shop/metrics", result: "retired" },
    { service: "shop/api", result: "moved", moves: [{ from: web2, to: web1 }] },
    {
      service: "shop/worker",
      result: "failed",
      moves: [{ from: web2, to: web1 }],
      failure: { stage: "not_serving", from: web2, to: web1, detail: "health check timed out", replacement_removed: true },
    },
    { service: "shop/db", result: "stays", reason: { kind: "volume", server: web2 } },
    { service: "shop/web", result: "not_attempted" },
  ],
  stopped: { kind: "cancelled" },
  remaining: { kind: "observed", services: ["shop/db", "shop/worker", "shop/web"] },
} as DrainReport;

/** The partial report as the drain keeps it: it stopped before planning, so the Volume it left reads not tried. */
const keptReport: DrainReport = {
  ...partialReport,
  services: partialReport.services.map((entry) => entry.service === "shop/db" ? { ...entry, detail: "not tried" } : entry),
};

describe("drain-server", () => {
  let harness: PostgresTestHarness;
  /** The Namespaces the Config Store says the Organization's Environments own. */
  let namespaces: string[];
  /** Whether the Config Store fails its read. */
  let storeDown: boolean;
  /** Whether the Config Store's next open after it reads the owned Namespaces fails, once. */
  let failAfterRead: boolean;
  let failNextOpen: boolean;
  let drainCalls: Array<[string, DrainScope]>;
  /** What the Engine answers a Drain with. */
  let drainAnswer: () => Promise<DrainReport>;
  let updates: unknown[][];
  /** What the Engine shows Cloud of the cluster when a Drain plans: the watch's first frame, then `later`. */
  let frame: RuntimeView;
  let later: RuntimeView[];
  /** Called once the watch has sent every frame it has, and waits. */
  let watchIdle: () => void;
  /** How many more times Cloud finds the cluster not answering. */
  let silentOpens: number;
  /** Whether the Organization has no Cluster paired. */
  let unpaired: boolean;
  /** What happens while the run waits for a silent Server. */
  let whileWaiting: () => Promise<void>;
  /** What happens while Cloud waits for the cluster that doesn't answer. */
  let whileSilent: () => void;

  const runEffect = makeInngestEffectRunner(<A, E>(operation: Effect.Effect<A, E, Database | OrganizationRuntime | InngestClient | CloudStore>) =>
    harness.runEffect(operation.pipe(
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(CloudStore, {
        open: Effect.suspend(() => {
          if (!failNextOpen) return Effect.void;
          failNextOpen = false;
          return Effect.die(new Error("config store unavailable"));
        }).pipe(Effect.as(asTestDouble<ConfigStore>()({
          read: async () => {
            if (storeDown) throw new Error("config store unavailable");
            failNextOpen = failAfterRead;
            failAfterRead = false;
            return { namespaces: namespaces.map((namespace) => ({ namespace })) };
          },
          drainMachine: (_organization: string, machine: string, scope: DrainScope) => {
            drainCalls.push([machine, scope]);
            return drainAnswer();
          },
        }))),
      }),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: (): Effect.Effect<ScopedRuntimeClientSession> => unpaired ? Effect.succeed({ status: "no_connection" as const }) : silentOpens > 0 ? Effect.sync(() => {
          silentOpens -= 1;
          whileSilent();
          return { status: "unreachable" as const, error: null };
        }) : Effect.succeed({ status: "connected" as const, connected: asTestDouble<PloyzSession>()({
          updateMachine: (...args: unknown[]) => Effect.sync(() => void updates.push(args)),
          runtimeRows: (timeoutMs: number, settle?: Settle) => foldRuntimeRows(() => watchOf([frame, ...later].length), wholeViews([frame, ...later]), timeoutMs, settle),
        }) }),
      })),
    ))) as typeof runInngestEffect;

  /** A stream that sends `frames` changes and then nothing, as a daemon whose Cluster stays as it is, until it is closed. */
  async function* watchOf(frames: number): AsyncGenerator<RuntimeChange> {
    for (let sent = 0; sent < frames; sent += 1) yield { t: "ready" };
    watchIdle();
    await new Promise(() => {});
  }
  const request = (id = requestId, machine = machineId) =>
    runEffect(requestServerDrain(caller, { organizationSlug: "acme", machineId: machine, requestId: id }));
  /** One run of the Drain. The test engine mints a run ID per step execution; Inngest keeps one per run. */
  const drain = (attemptId = requestId, machine = machineId, runId = "run-drain") => new InngestTestEngine({
    function: createDrainServer(new Inngest({ id: "test" }), runEffect),
    events: [{ name: "server/drain.requested", data: { attemptId, organizationId, machineId: machine } }],
    transformCtx: (ctx) => ({ ...mockCtx(ctx), runId }),
    // Each wait for a silent Server ends at once.
    steps: Array.from({ length: 10 }, (_, tried) => ({ id: `wait-for-server-${tried + 1}`, handler: () => whileWaiting() })),
  }).execute();
  /** The cancellation Inngest sends for `runId`, naming the event that started it. */
  const cancel = (runId: string, functionId = "test-drain-server", attemptId = requestId) => new InngestTestEngine({
    function: createCancelServerDrain(new Inngest({ id: "test" }), runEffect),
    events: [{
      name: "inngest/function.cancelled",
      data: {
        function_id: functionId,
        run_id: runId,
        event: { name: "server/drain.requested", data: { attemptId, organizationId, machineId } },
      },
    }],
  }).execute();
  const latest = async () => (await runEffect(listLatestServerDrains(actor, { organizationSlug: "acme" }))).servers;
  const rows = async () => (await harness.pool.query(
    `select id, machine_id, state, inngest_run_id, report, end_code, refusal_message, started_at, ended_at
     from server_drain_attempt order by requested_at, id`,
  )).rows as Array<{
    id: string; machine_id: string; state: string; inngest_run_id: string | null; report: unknown;
    end_code: string | null; refusal_message: string | null; started_at: Date | null; ended_at: Date | null;
  }>;
  /** Bind the row to `runId` and claim it, as a run that reached the Engine leaves it. */
  const claim = (id: string, runId: string) => harness.pool.query(
    `update server_drain_attempt set inngest_run_id = $2, state = 'running', started_at = now() where id = $1`, [id, runId]);
  const request0 = { attemptId: requestId, organizationId, machineId };
  const sweep = () => new InngestTestEngine({ function: createCloseStaleServerDrains(new Inngest({ id: "test" }), runEffect) }).execute();
  /** Each durable wait the run took. */
  const sleeps = (output: Awaited<ReturnType<typeof drain>>) => vi.mocked(output.ctx.step.sleep).mock.calls;
  /** Inngest gave up on the run, as it does once a step fails past its retries. */
  const failRun = (runId = "run-drain") =>
    invokeOnFailure(createDrainServer(new Inngest({ id: "test" }), runEffect), runId, { name: "server/drain.requested", data: request0 });
  /** Age the Drain's request by `ms`. */
  const age = async (ms: number) => {
    await harness.pool.query(
      `update server_drain_attempt set requested_at = requested_at - make_interval(secs => $1) where id = $2`, [ms / 1_000, requestId]);
  };
  /** Another Drain in the Organization, on web-3, that ended `ago` ms ago. */
  const endedAgo = (ago: number) => harness.pool.query(
    `insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, requested_at, started_at, ended_at, end_code)
     values ('00000000-0000-4000-8000-0000000000e1', $1, $2, 'unknown', 'run-ahead', now() - interval '1 hour', now() - interval '1 hour',
             now() - make_interval(secs => $3), 'lost')`,
    [organizationId, otherMachineId, ago / 1_000]);
  /** Each row's state by the last two characters of its id. */
  const states = (all: Array<{ id: string; state: string }>) => Object.fromEntries(all.map(({ id, state }) => [id.slice(-2), state]));

  beforeAll(async () => { harness = await startPostgresTestHarness(); }, 60_000);
  afterAll(async () => { await harness?.stop(); });

  beforeEach(async () => {
    namespaces = ["shop-production"];
    storeDown = false;
    failAfterRead = false;
    failNextOpen = false;
    frame = frameOf("replicated");
    later = [];
    watchIdle = () => {};
    silentOpens = 0;
    unpaired = false;
    whileWaiting = async () => {};
    whileSilent = () => {};
    drainCalls = [];
    drainAnswer = async () => partialReport;
    updates = [];
    send.mockReset();
    send.mockResolvedValue({ ids: [] });
    await harness.pool.query(`
      truncate table organization, "user", operation_outbox cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme');
      insert into "user" (id, email, name) values ('${userId}', 'owner@example.com', 'Owner');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${userId}', 'owner', now());
    `);
  });

  /** Cloud keeps `name` for web-2, as it enrolled or as the Cluster last reported it. */
  const keep = (name: string) => harness.pool.query(
    `insert into organization_machine (organization_id, machine_id, cluster_key, encrypted_capability, machine_name)
     values ($1, $2, $3, $4, $5)
     on conflict (organization_id, machine_id) do update set machine_name = excluded.machine_name`,
    [organizationId, machineId, "a".repeat(64), {}, name],
  );
  const runNames = async () =>
    (await runEffect(operationsOn(organizationId, { kind: "server", machine: machineId }, null, 5))).map(({ run }) => run);

  // Catches a dashboard Drain stored under the name Cloud kept before a rename reached it, not the one its page showed.
  it("names a dashboard drain by the Server's name in the frame while Cloud still keeps its old one", async () => {
    await keep("old");

    await request();

    expect(await runNames()).toEqual(["drain web-2"]);
    await keep("web-2");
    expect(await runNames()).toEqual(["drain web-2"]);
  });

  // Catches a drain the frame names no Server for frozen under Cloud's kept name, so a later rename never reaches it.
  it("keeps no name for a drain whose frame names its Server nothing, so it reads the name Cloud keeps now", async () => {
    frame = { ...frame, machines: frame.machines.map((observed) =>
      observed.machine.id === machineId ? { ...observed, machine: { ...observed.machine, name: "" } } : observed) };
    await keep("web-2");

    await request();
    await keep("web-3");

    expect(await runNames()).toEqual(["drain web-3"]);
  });

  it("writes one pending row per request: the same UUID returns it, and a second tab gets the active one", async () => {
    const event = {
      id: `server-drain-${requestId}`,
      name: "server/drain.requested",
      data: { attemptId: requestId, organizationId, machineId },
    };
    expect(await request()).toEqual({ drain: { attemptId: requestId, state: "pending", requestedAt: expect.any(String), serversSilent: false } });
    expect(send.mock.calls).toEqual([[event]]);

    expect(await request(secondTab)).toMatchObject({ drain: { attemptId: requestId, state: "pending" } });
    await claim(requestId, "run-1");
    expect(await request(secondTab)).toMatchObject({ drain: { attemptId: requestId, state: "running" } });
    expect(await request()).toMatchObject({ drain: { attemptId: requestId, state: "running" } });
    expect(send.mock.calls).toEqual([[event]]);
    expect((await rows()).map(({ id }) => id)).toEqual([requestId]);

    expect(await request(secondTab, otherMachineId)).toMatchObject({ drain: { attemptId: secondTab, state: "pending" } });
  });

  it("sends its event once: the same request again answers the row and leaves resending to the outbox", async () => {
    await request();
    expect(await request()).toMatchObject({ drain: { attemptId: requestId, state: "pending" } });
    expect(send.mock.calls).toEqual([[expect.objectContaining({ id: `server-drain-${requestId}` })]]);
  });

  it("keeps the pending row and its unsent event when the send fails, so the sweep starts it", async () => {
    send.mockRejectedValueOnce(new Error("inngest unavailable"));
    expect(await request()).toMatchObject({ drain: { attemptId: requestId, state: "pending" } });
    expect((await harness.pool.query("select event_id, sent_at from operation_outbox")).rows)
      .toEqual([{ event_id: `server-drain-${requestId}`, sent_at: null }]);
  });

  it("asks the Engine once for the services its plan names and stores its partial report, which a member reads", async () => {
    await request();
    const output = await drain();

    expect(output.error).toBeUndefined();
    expect(output.result).toEqual({ attemptId: requestId, state: "finished" });
    expect(drainCalls).toEqual([[machineId, { scope: "services", services: ["shop-production/api"] }]]);
    await harness.pool.query(`update member set role = 'member' where user_id = '${userId}'`);
    expect(await latest()).toEqual({
      [machineId]: {
        attemptId: requestId,
        state: "finished",
        endedAt: expect.any(String),
        report: keptReport,
        lines: { "shop/db": { tone: "stayed", text: "not tried" } },
      },
    });

    expect((await drain(requestId, machineId, "run-duplicate")).result).toEqual({ attemptId: requestId, state: "finished" });
    expect(drainCalls).toHaveLength(1);
  });

  it("refuses a Drain a move could land on a Server too old to ensure Containers, before turning anything off", async () => {
    frame = frameOf("replicated", { [web1.id]: ["ployz.logs.tail.v1"], [machineId]: ["ployz.container.ensure.v1", "ployz.serving.routes.live.v1"] });
    await request();

    expect((await drain()).result).toEqual({ attemptId: requestId, state: "failed" });
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ end_code: "refused", refusal_message: "Drains need a newer Ployz on web-1." }]);
  });

  it("drains only the services a CLI request previewed, not every owned Namespace", async () => {
    const attemptId = await runEffect(requestCliServerDrain({ organizationId, userId }, {
      attemptId: requestId,
      machineId,
      targets: ["shop-production/api", "shop-production/db"],
      planDigest: "",
      approved: false,
      serverName: null,
    }));
    await drain(attemptId);

    expect(drainCalls).toEqual([[machineId, { scope: "services", services: ["shop-production/api", "shop-production/db"] }]]);
  });

  // Catches a CLI yes to retiring a Global's last copy draining a plan nobody saw once that copy no longer was the last.
  it("refuses a CLI Drain a person said yes to once its plan changed, even to one that destroys nothing", async () => {
    frame = frameOf("replicated");
    const yesTo = (approved: boolean) => runEffect(requestCliServerDrain({ organizationId, userId }, {
      attemptId: approved ? requestId : secondTab, machineId, targets: ["shop-production/api"], planDigest: "drain:the-plan-said-yes-to", approved, serverName: null,
    }));

    await drain(await yesTo(true));
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{
      end_code: "refused", refusal_message: "The drain changed since you said yes. Drain the server again to review it.",
    }]);

    await drain(await yesTo(false), machineId, "run-unasked");
    expect(drainCalls).toEqual([[machineId, { scope: "services", services: ["shop-production/api"] }]]);
  });

  // Catches a Drain admitted by an approval row before upgrade draining a changed plan, read as nobody's yes.
  it("reads a Drain row that names an older approval as a yes, so a changed plan runs nothing", async () => {
    frame = frameOf("replicated");
    const attemptId = await runEffect(requestCliServerDrain({ organizationId, userId }, {
      attemptId: requestId, machineId, targets: ["shop-production/api"], planDigest: "drain:the-plan-said-yes-to", approved: false, serverName: null,
    }));
    await harness.pool.query(`update server_drain_attempt set approval_id = $1`, [crypto.randomUUID()]);

    await drain(attemptId);
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ end_code: "refused", refusal_message: "The drain changed since you said yes. Drain the server again to review it." }]);
  });

  // Catches a yes to one plan reaching the Store with no plan at all once its Server left the frame.
  it("runs nothing for a Drain a person said yes to once its Server is gone from the frame", async () => {
    const replicated = frameOf("replicated");
    frame = asTestDouble<RuntimeView>()({ ...replicated, machines: replicated.machines.filter(({ machine }) => machine.id !== machineId) });
    const attemptId = await runEffect(requestCliServerDrain({ organizationId, userId }, {
      attemptId: requestId, machineId, targets: ["shop-production/api"], planDigest: "drain:the-plan-said-yes-to", approved: true, serverName: null,
    }));

    await drain(attemptId);
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ end_code: "refused" }]);
  });

  it("a dashboard Drain that destroys nothing records no approval and drains only the services it planned", async () => {
    await request();
    await drain();

    expect((await harness.pool.query(`select targets, approval_id from server_drain_attempt`)).rows)
      .toEqual([{ targets: ["shop-production/api"], approval_id: null }]);
    expect(drainCalls).toEqual([[machineId, { scope: "services", services: ["shop-production/api"] }]]);
  });

  // Catches a dashboard yes to a Drain the Engine refuses, since a Global's copy here may be its last that works.
  it("refuses a dashboard Drain of a Server running a Global, and records nothing", async () => {
    frame = frameOf("global");
    await expect(request()).rejects.toThrow("api runs on every server, and draining could stop its last working copy.");
    expect(await rows()).toEqual([]);
  });

  it("plans again when its turn comes and refuses a Global seen since, without asking the Engine", async () => {
    await request();
    frame = frameOf("global");
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{
      state: "failed",
      end_code: "refused",
      refusal_message: "api runs on every server, and draining could stop its last working copy. Remove it, deploy, then add it back with a replica count.",
      started_at: null,
    }]);
  });

  /** A watch's first frame from web-1: sent before it probed anyone, so it has heard only from itself. */
  const unprobed = () => frameOf("replicated", {}, [], [web1.id]);

  // Catches a Drain admitted, and run, from a watch's first frame, which the entry sends before it probes a Server: its
  // empty `unanswered` read as web-2 answering, though web-2's rows may miss a Global it runs now.
  it("reads past a watch's first frame and refuses a Server not answering, at the request and at its turn", async () => {
    frame = unprobed();
    later = [frameOf("replicated", {}, [machineId])];
    await expect(request()).rejects.toThrow("web-2 isn't answering, so Cloud can't tell what draining it would stop.");
    expect(await rows()).toEqual([]);

    later = [frameOf("replicated")];
    await request();
    later = [frameOf("replicated", {}, [machineId])];
    await drain();

    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ end_code: "refused", refusal_message: expect.stringContaining("web-2 isn't answering") }]);
  });

  it("refuses a Drain whose Server the entry still hasn't heard from once Cloud stops waiting, so it can be tried again", async () => {
    frame = unprobed();
    const idle = new Promise<void>((resolve) => { watchIdle = resolve; });

    await expect(runEffect(Effect.gen(function* () {
      const fiber = yield* Effect.forkChild(requestServerDrain(caller, { organizationSlug: "acme", machineId, requestId }));
      yield* Effect.promise(() => idle);
      yield* TestClock.adjust("20 seconds");
      return yield* Fiber.join(fiber);
    }).pipe(Effect.provide(TestClock.layer())))).rejects.toThrow(
      "web-2 isn't answering, so Cloud can't tell what draining it would stop. Try again once it answers.",
    );
    expect(await rows()).toEqual([]);
  });

  // Catches a Drain nobody said yes to reaching the Engine once its Server left the frame, read as destroying nothing.
  it("runs nothing for a Drain that needed no yes once its Server is gone from the frame", async () => {
    await request();
    const replicated = frameOf("replicated");
    frame = asTestDouble<RuntimeView>()({ ...replicated, machines: replicated.machines.filter(({ machine }) => machine.id !== machineId) });

    await drain();

    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ end_code: "refused", refusal_message: "The server isn't answering, so Cloud can't tell what draining it would stop. Try again once it answers." }]);
  });

  it("passes a plan with nothing owned as no services, so the Engine selects nothing rather than everything", async () => {
    namespaces = [];
    drainAnswer = async () => ({ ...partialReport, services: [], stopped: null });
    await request();
    await drain();

    expect(drainCalls).toEqual([[machineId, { scope: "services", services: [] }]]);
    expect(await rows()).toMatchObject([{ state: "finished" }]);
  });

  it("ends failed with the Engine's words when it refuses, and never asks again", async () => {
    drainAnswer = () => Promise.reject(new RpcError({ code: "not_found", message: "no server named web-2", details: null }));
    await request();
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(drainCalls).toHaveLength(1);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "refused", refusal_message: "no server named web-2" }]);
    expect(await latest()).toEqual({ [machineId]: {
      attemptId: requestId, state: "failed", endedAt: expect.any(String), endCode: "refused", refusalMessage: "no server named web-2",
    } });
  });

  it("waits out a Server silent for longer than Inngest's retries, and drains once it answers", async () => {
    await request();
    // A step gets one try and 3 retries; the Server stays silent for more tries than that.
    silentOpens = 5;
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "finished" });
    expect(sleeps(output)).toHaveLength(5);
    expect(drainCalls).toEqual([[machineId, { scope: "services", services: ["shop-production/api"] }]]);
    expect(await rows()).toMatchObject([{ state: "finished", end_code: null, report: partialReport }]);
  });

  it("reads waiting for its servers, not queued behind another Drain that runs meanwhile, until its servers answer", async () => {
    const other = "00000000-0000-4000-8000-0000000000b1";
    const serverNames = new Map([[web1.id, web1.name], [web2.id, web2.name], [otherMachineId, "web-3"]]);
    const viewOf = async () => drainView({ server: web2, latest: await latest(), serverNames, requested: null });
    await request();
    await request(other, otherMachineId);
    await claim(other, "run-other");
    await harness.pool.query(`update server_drain_attempt set report = $2 where id = $1`, [other, JSON.stringify(partialReport)]);
    expect(await viewOf()).toEqual({ kind: "queued", behind: "web-3" });

    silentOpens = 1;
    const seen: unknown[] = [];
    whileWaiting = async () => { seen.push(await viewOf()); };
    drainAnswer = async () => {
      seen.push(await viewOf());
      return partialReport;
    };
    await drain();

    expect(seen).toEqual([{ kind: "waiting" }, { kind: "running", since: expect.any(String), moving: null, volumes: [] }]);
  });

  it("stops reading waiting once its servers answer, even when a later step of that try fails and is retried", async () => {
    const viewOf = async () => drainView({ server: web2, latest: await latest(), serverNames: new Map(), requested: null });
    await request();
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-1' where id = $1`, [requestId]);
    silentOpens = 1;
    expect(await runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).toEqual({ attemptId: requestId, state: "pending" });
    expect(await viewOf()).toEqual({ kind: "waiting" });

    storeDown = true;
    await expect(runEffect(executeDrainOnce(request0, "run-1", { waited: true }))).rejects.toThrow();

    expect(await viewOf()).toEqual({ kind: "queued", behind: null });
  });

  it("stops waiting once the request is older than the pending limit, and ends never started", async () => {
    await request();
    silentOpens = Number.POSITIVE_INFINITY;
    // Each wait ages the request by a third of the limit.
    whileWaiting = () => age(DRAIN_PENDING_LIMIT_MS / 3);
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(output)).toHaveLength(3);
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "not_started", started_at: null }]);
    expect(await runEffect(readCliServerDrain(organizationId, requestId)))
      .toEqual({ state: "ended", code: "not_started", message: "The drain never started." });
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 0 });
  });

  it("ends never started when its Server answers only after the pending limit, without asking the Engine", async () => {
    await request();
    silentOpens = 1;
    whileWaiting = () => age(DRAIN_PENDING_LIMIT_MS + 60_000);
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(output)).toHaveLength(1);
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "not_started", started_at: null }]);
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 0 });
  });

  it.each([
    ["behind a Drain that just ended", 30_000],
    ["so late that even the sweep's limit has passed", DRAIN_PENDING_LIMIT_MS + 60_000],
  ])("drains a request whose turn comes late %s when its Server answers at once", async (_, aheadEnded) => {
    await request();
    await age(DRAIN_PENDING_LIMIT_MS + 5 * 60_000);
    await endedAgo(aheadEnded);
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "finished" });
    expect(sleeps(output)).toEqual([]);
    expect(drainCalls).toHaveLength(1);
  });

  it("ends never started on its first try when the request is past the limit and its Server is silent, so no retry drains it", async () => {
    await request();
    await age(DRAIN_PENDING_LIMIT_MS + 60_000);
    silentOpens = 1;
    const first = await drain();

    expect(first.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(first)).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "not_started", started_at: null }]);
    // The Server answers by the time Inngest retries the step.
    expect(await runEffect(executeDrainOnce(request0, "run-drain", { waited: false }))).toEqual({ attemptId: requestId, state: "failed" });
    expect(drainCalls).toEqual([]);
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 0 });
  });

  it.each([
    ["on its first try", 0],
    ["on a try after a wait", 1],
  ])("ends never started %s when its Server's silence outlasts the pending limit, without waiting again", async (_, waits) => {
    await request();
    await age(DRAIN_PENDING_LIMIT_MS - 30_000);
    silentOpens = Number.POSITIVE_INFINITY;
    const now = Date.now;
    const clock = vi.spyOn(Date, "now");
    onTestFinished(() => clock.mockRestore());
    let reads = 0;
    // The try starts 30 s before the limit, and the Server's silence comes back 30 s after it.
    whileSilent = () => {
      reads += 1;
      if (reads === waits + 1) clock.mockImplementation(() => now() + 60_000);
    };
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(output)).toHaveLength(waits);
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "not_started", started_at: null }]);
  });

  it("keeps its deadline at the request's pending limit while the Organization's other Drains end", async () => {
    await request();
    silentOpens = 3;
    let waits = 0;
    whileWaiting = async () => {
      waits += 1;
      await age(10 * 60_000);
      await harness.pool.query(
        `insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, requested_at, started_at, ended_at, end_code)
         values ($1, $2, $3, 'unknown', $4, now() - interval '1 hour', now() - interval '1 minute', now() - interval '30 seconds', 'lost')`,
        [`00000000-0000-4000-8000-0000000000f${waits}`, organizationId, otherMachineId, `run-other-${waits}`],
      );
    };
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(output)).toHaveLength(2);
    expect(drainCalls).toEqual([]);
    expect((await rows()).find(({ id }) => id === requestId)).toMatchObject({ state: "failed", end_code: "not_started", started_at: null });
  });

  it("fails at once, without waiting, when the Organization has no Cluster paired", async () => {
    await request();
    unpaired = true;
    const output = await drain();

    expect(output.error).toBeDefined();
    expect(sleeps(output)).toEqual([]);
    expect(drainCalls).toEqual([]);
    await failRun();
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "not_started" }]);
  });

  it("never waits once it asked the Engine: a Server lost mid-drain ends the row refused, as before", async () => {
    drainAnswer = () => Promise.reject(new RpcError({ code: "unavailable", message: "connection reset", details: null }));
    await request();
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "failed" });
    expect(sleeps(output)).toEqual([]);
    expect(drainCalls).toHaveLength(1);
    expect(await rows()).toMatchObject([{ state: "failed", end_code: "refused", refusal_message: "connection reset" }]);
  });

  it("keeps the row pending when the Store doesn't open before the Engine is asked, so the retry drains", async () => {
    await request();
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-1' where id = $1`, [requestId]);
    failAfterRead = true;
    await expect(runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).rejects.toThrow();
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "pending" }]);

    expect(await runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).toEqual({ attemptId: requestId, state: "running" });
    expect(drainCalls).toHaveLength(1);
  });

  it("ends the row lost when the drain fails without the Engine's own error, since copies may have moved", async () => {
    drainAnswer = () => Promise.reject(new Error("the report didn't cross the binding"));
    await request();
    const output = await drain();

    expect(output.result).toEqual({ attemptId: requestId, state: "unknown" });
    expect(drainCalls).toHaveLength(1);
    expect(await rows()).toMatchObject([{ state: "unknown", end_code: "lost", refusal_message: null }]);
  });

  it("a waiting run and the sweep end the row once: the run that wakes after the sweep finds it ended", async () => {
    await request();
    await harness.pool.query(
      `update server_drain_attempt set inngest_run_id = 'run-1', requested_at = now() - make_interval(secs => $1)`,
      [DRAIN_PENDING_LIMIT_MS / 1_000 + 60],
    );
    expect((await sweep()).result).toEqual({ failed: 1, unknown: 0 });
    const swept = await rows();

    // The Server answers again by the time the run wakes.
    expect(await runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).toEqual({ attemptId: requestId, state: "failed" });
    expect(drainCalls).toEqual([]);
    await failRun("run-1");
    expect(await rows()).toEqual(swept);
    expect(swept).toMatchObject([{ state: "failed", end_code: "not_started" }]);
  });

  it("a retried execute step that finds the row running closes it unknown and never asks the Engine", async () => {
    await request();
    await claim(requestId, "run-1");

    expect(await runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).toEqual({ attemptId: requestId, state: "unknown" });
    expect(drainCalls).toEqual([]);
    expect(await rows()).toMatchObject([{ state: "unknown", end_code: "lost", refusal_message: null, ended_at: expect.any(Date) }]);

    expect(await runEffect(executeDrainOnce(request0, "run-1", { waited: false }))).toEqual({ attemptId: requestId, state: "unknown" });
    expect(drainCalls).toEqual([]);
  });

  it("a retried execute step that finds the row finished returns the stored result", async () => {
    await request();
    await drain();
    const [{ inngest_run_id: runId } = { inngest_run_id: null }] = await rows();
    if (runId === null) return expect.fail("the run binds its row");

    expect(await runEffect(executeDrainOnce(request0, runId, { waited: false })))
      .toEqual({ attemptId: requestId, state: "finished" });
    expect(drainCalls).toHaveLength(1);
    expect((await rows())[0]?.report).toEqual(keptReport);
  });

  it("a cancel while the Engine works keeps the row running, so the Server isn't drained twice, until the report finishes it", async () => {
    await request();
    drainAnswer = async () => {
      const [{ inngest_run_id: runId } = { inngest_run_id: null }] = await rows();
      expect((await cancel(String(runId))).result).toEqual({ closed: 1 });
      expect((await cancel(String(runId))).result).toEqual({ closed: 0 });
      expect(await rows()).toMatchObject([{ state: "running", end_code: null, ended_at: null }]);
      expect(await request(secondTab)).toMatchObject({ drain: { attemptId: requestId, state: "running" } });
      return partialReport;
    };

    expect((await drain()).result).toEqual({ attemptId: requestId, state: "finished" });
    expect(await rows()).toMatchObject([{ state: "finished", end_code: null, refusal_message: null, report: partialReport }]);
    // Catches a Volume the drain never got to try read as the Engine's stay.
    const read = await runEffect(readCliServerDrain(organizationId, requestId));
    expect(read?.state === "finished" && read.report.services.find((entry) => entry.service === "shop/db")?.detail).toBe("not tried");
  });

  // Catches a drain cancelled, failed or swept while its Volumes move losing what the Engine already did.
  it.each([
    ["a cancel", async () => { await cancel("run-1"); }],
    ["a run that failed for good", async () => { await failRun("run-1"); }],
    ["the hourly sweep", async () => {
      await harness.pool.query(`update server_drain_attempt set started_at = now() - interval '25 hours'`);
      await sweep();
    }],
  ])("%s while the Engine's answer is kept ends the row finished with that report", async (_, end) => {
    await request();
    await claim(requestId, "run-1");
    await harness.pool.query(`update server_drain_attempt set report = $2 where id = $1`, [requestId, JSON.stringify(partialReport)]);

    await end();

    expect(await rows()).toMatchObject([{ state: "finished", end_code: null, report: partialReport, ended_at: expect.any(Date) }]);
    expect(await runEffect(readCliServerDrain(organizationId, requestId))).toEqual({ state: "finished", report: partialReport });
  });

  it("a Drain of another Server waits while a cancelled Drain's Engine call is out, and drains once it answers", async () => {
    await request();
    await claim(requestId, "run-1");
    await cancel("run-1");
    await request(secondTab, otherMachineId);
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-2' where id = $1`, [secondTab]);
    const second = { attemptId: secondTab, organizationId, machineId: otherMachineId };

    expect(await runEffect(executeDrainOnce(second, "run-2", { waited: false }))).toEqual({ attemptId: secondTab, state: "pending" });
    expect(drainCalls).toEqual([]);

    await harness.pool.query(`update server_drain_attempt set state = 'finished', report = $2, ended_at = now() where id = $1`,
      [requestId, JSON.stringify(partialReport)]);
    expect(await runEffect(executeDrainOnce(second, "run-2", { waited: true }))).toEqual({ attemptId: secondTab, state: "running" });
    expect(drainCalls.map(([machine]) => machine)).toEqual([otherMachineId]);
  });

  it("a Drain past the pending limit waits behind another's Engine call without probing, so an outage then doesn't end it", async () => {
    await request();
    await claim(requestId, "run-1");
    await request(secondTab, otherMachineId);
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-2', requested_at = now() - interval '20 minutes' where id = $1`, [secondTab]);
    silentOpens = 1;

    expect(await runEffect(executeDrainOnce({ attemptId: secondTab, organizationId, machineId: otherMachineId }, "run-2", { waited: true })))
      .toEqual({ attemptId: secondTab, state: "pending" });
    expect((await rows()).find(({ id }) => id === secondTab)).toMatchObject({ state: "pending", end_code: null });
    expect(silentOpens).toBe(1);
  });

  it("the cancel handler marks its own run's running row once and ends a pending one cancelled", async () => {
    await request();
    await claim(requestId, "run-1");

    expect((await cancel("run-1", "test-roll-out-server-upgrade")).result).toEqual({ skipped: true });
    expect((await cancel("run-1")).result).toEqual({ closed: 1 });
    expect((await cancel("run-1")).result).toEqual({ closed: 0 });
    expect(await rows()).toMatchObject([{ state: "running", end_code: null, ended_at: null }]);

    await request(secondTab, otherMachineId);
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-2' where id = $1`, [secondTab]);
    expect((await cancel("run-2", "test-drain-server", secondTab)).result).toEqual({ closed: 1 });
    expect((await rows())[1]).toMatchObject({ state: "cancelled", end_code: "cancelled" });
  });

  it("the cancel handler ends the pending row its run was cancelled before binding, but not one another run bound", async () => {
    await request();
    expect((await cancel("run-never-bound")).result).toEqual({ closed: 1 });
    expect(await rows()).toMatchObject([{ state: "cancelled", end_code: "cancelled", inngest_run_id: null }]);

    await request(secondTab, otherMachineId);
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-2' where id = $1`, [secondTab]);
    expect((await cancel("run-other", "test-drain-server", secondTab)).result).toEqual({ closed: 0 });
    expect((await rows())[1]).toMatchObject({ state: "pending", inngest_run_id: "run-2" });
  });

  it("ends the row unknown inside the step when the Engine gives no answer in a day", async () => {
    let asked: () => void = () => {};
    const engineAsked = new Promise<void>((resolve) => { asked = resolve; });
    drainAnswer = () => {
      asked();
      return new Promise<never>(() => {});
    };
    await request();
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-1' where id = $1`, [requestId]);

    const ended = await runEffect(Effect.gen(function* () {
      const fiber = yield* Effect.forkChild(executeDrainOnce(request0, "run-1", { waited: false }));
      yield* Effect.promise(() => engineAsked);
      yield* TestClock.adjust(DRAIN_RUNNING_LIMIT_MS);
      return yield* Fiber.join(fiber);
    }).pipe(Effect.provide(TestClock.layer())));

    expect(ended).toEqual({ attemptId: requestId, state: "unknown" });
    expect(await rows()).toMatchObject([{ state: "unknown", end_code: "lost", refusal_message: null }]);
  });

  it("stores an end only in the state its code ends in, with words exactly for a refusal", async () => {
    const end = (state: string, code: string, message: string | null) => harness.pool.query(
      `insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, started_at, ended_at, end_code, refusal_message)
       values (gen_random_uuid(), $1, $2, $3, gen_random_uuid()::text, now(), now(), $4, $5)`,
      [organizationId, machineId, state, code, message],
    );
    await expect(end("failed", "lost", null)).rejects.toThrow(/server_drain_attempt_end_code_check/);
    await expect(end("failed", "refused", null)).rejects.toThrow(/server_drain_attempt_refusal_check/);
    await expect(end("failed", "not_started", "no server named web-2")).rejects.toThrow(/server_drain_attempt_refusal_check/);
    await end("unknown", "lost", null);
    await end("failed", "refused", "no server named web-2");
    expect((await rows()).map(({ state, end_code: code }) => [state, code])).toEqual(expect.arrayContaining([
      ["unknown", "lost"],
      ["failed", "refused"],
    ]));
  });

  it("reads a row without its state's evidence as a defect, not as a Drain", async () => {
    await request();
    const [pending] = await harness.db.select().from(serverDrainAttempt);
    if (pending === undefined) return expect.fail("the request writes its row");
    await expect(Effect.runPromise(latestDrainOf({ ...pending, state: "running" })))
      .rejects.toThrow(`Drain ${requestId} is running without its start time.`);
    await expect(Effect.runPromise(latestDrainOf({ ...pending, state: "unknown" })))
      .rejects.toThrow(`Drain ${requestId} is unknown without its end.`);
  });

  it("onFailure ends a pending row failed and a running one unknown, and leaves an ended row alone", async () => {
    const worker = createDrainServer(new Inngest({ id: "test" }), runEffect);
    await request();
    await harness.pool.query(`update server_drain_attempt set inngest_run_id = 'run-1' where id = $1`, [requestId]);
    await request(secondTab, otherMachineId);
    await claim(secondTab, "run-2");

    const fail = (runId: string) => invokeOnFailure(worker, runId, { name: "server/drain.requested", data: request0 });
    await fail("run-1");
    await fail("run-2");
    await fail("run-2");

    expect((await rows()).map(({ state, end_code: code }) => [state, code])).toEqual([
      ["failed", "not_started"],
      ["unknown", "lost"],
    ]);
  });

  it("onFailure leaves alone a pending row its run never bound, even when the failed run's event names it", async () => {
    await request();

    await invokeOnFailure(createDrainServer(new Inngest({ id: "test" }), runEffect), "run-never-bound", {
      name: "server/drain.requested",
      data: request0,
    });

    expect(await rows()).toMatchObject([{ state: "pending", end_code: null, inngest_run_id: null }]);
  });

  it("the hourly sweep fails requests no run picked up in time and closes day-old Drains unknown", async () => {
    await harness.pool.query(`
      insert into server_drain_attempt (id, organization_id, machine_id, state, requested_at)
      values ('00000000-0000-4000-8000-0000000000b1', '${organizationId}', '${machineId}', 'pending', now() - interval '20 minutes');
      insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, requested_at, started_at)
      values ('00000000-0000-4000-8000-0000000000b2', '${organizationId}', '${otherMachineId}', 'running', 'run-old', now() - interval '25 hours', now() - interval '25 hours');
    `);

    // b1 waited behind b2; its time starts once b2 ends.
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 1 });
    await harness.pool.query(`update server_drain_attempt set ended_at = now() - interval '20 minutes' where state = 'unknown'`);
    expect((await sweep()).result).toEqual({ failed: 1, unknown: 0 });
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 0 });
    expect(states(await rows())).toEqual({ b1: "failed", b2: "unknown" });
  });

  it("the hourly sweep ends a cancelled Drain the Engine never answered interrupted, and an Engine failure after the cancel failed", async () => {
    await request();
    await claim(requestId, "run-1");
    await cancel("run-1");
    await harness.pool.query(`update server_drain_attempt set started_at = now() - interval '25 hours'`);

    expect((await sweep()).result).toEqual({ failed: 0, unknown: 1 });
    expect(await rows()).toMatchObject([{ state: "unknown", end_code: "interrupted", ended_at: expect.any(Date) }]);

    await request(secondTab);
    drainAnswer = async () => {
      await cancel("run-2", "test-drain-server", secondTab);
      throw new RpcError({ code: "not_found", message: "no server named web-2", details: null });
    };
    await drain(secondTab, machineId, "run-2");
    expect((await rows())[1]).toMatchObject({ state: "failed", end_code: "refused", refusal_message: "no server named web-2" });
  });

  it("the hourly sweep leaves a request waiting its turn: behind a running Drain, an earlier request, or one that just ended", async () => {
    const otherOrganization = "00000000-0000-4000-8000-000000000d03";
    const lastOrganization = "00000000-0000-4000-8000-000000000d04";
    await harness.pool.query(`
      insert into organization (id, name, slug) values ('${otherOrganization}', 'Other', 'other'), ('${lastOrganization}', 'Last', 'last');
      insert into server_drain_attempt (id, organization_id, machine_id, state, requested_at)
      values ('00000000-0000-4000-8000-0000000000b4', '${otherOrganization}', '${machineId}', 'pending', now() - interval '20 minutes'),
             ('00000000-0000-4000-8000-0000000000c1', '${organizationId}', '${machineId}', 'pending', now() - interval '40 minutes'),
             ('00000000-0000-4000-8000-0000000000c2', '${organizationId}', '${otherMachineId}', 'pending', now() - interval '30 minutes'),
             ('00000000-0000-4000-8000-0000000000d1', '${lastOrganization}', '${machineId}', 'pending', now() - interval '30 minutes');
      insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, requested_at, started_at)
      values ('00000000-0000-4000-8000-0000000000b3', '${otherOrganization}', '${otherMachineId}', 'running', 'run-new', now() - interval '1 hour', now() - interval '1 hour');
      insert into server_drain_attempt (id, organization_id, machine_id, state, inngest_run_id, requested_at, started_at, ended_at, end_code)
      values ('00000000-0000-4000-8000-0000000000d2', '${lastOrganization}', '${otherMachineId}', 'unknown', 'run-last', now() - interval '2 hours', now() - interval '2 hours', now() - interval '5 minutes', 'lost');
    `);

    // c1 is first in its Organization and stale; c2 waits behind it, and its time starts once c1 ends.
    expect((await sweep()).result).toEqual({ failed: 1, unknown: 0 });
    expect((await sweep()).result).toEqual({ failed: 0, unknown: 0 });
    expect(states(await rows())).toEqual({ c1: "failed", c2: "pending", b4: "pending", b3: "running", d2: "unknown", d1: "pending" });
  });

  it("reads each Server's latest Drain", async () => {
    await request();
    await drain();
    await request(secondTab);

    expect(await latest()).toEqual({
      [machineId]: { attemptId: secondTab, state: "pending", requestedAt: expect.any(String), serversSilent: false },
    });
  });

  it("Server Policy refuses turning services back on while a Drain is active, at request and at apply", async () => {
    await request();
    send.mockClear();
    const change = (acceptsServices: boolean) => ({ organizationSlug: "acme", machineId, change: { acceptsServices } });

    // The Inngest runner marks a Conflict non-retriable, so a refused apply never retries.
    const conflict = { cause: { _tag: "Conflict", message: "A drain is running on this server. Wait for it to finish." } };
    await expect(runEffect(requestServerPolicyChange(actor, change(true)))).rejects.toMatchObject(conflict);
    await expect(runEffect(Effect.scoped(applyServerPolicyChangeActivity({ organizationId, machineId, change: { acceptsServices: true } }))))
      .rejects.toMatchObject(conflict);
    expect(send).not.toHaveBeenCalled();
    expect(updates).toEqual([]);

    await runEffect(requestServerPolicyChange(actor, change(false)));
    expect(send).toHaveBeenCalledTimes(1);
    await drain();
    await runEffect(Effect.scoped(applyServerPolicyChangeActivity({ organizationId, machineId, change: { acceptsServices: true } })));
    expect(updates).toEqual([[machineId, { accepts_services: true }]]);
  });
});
