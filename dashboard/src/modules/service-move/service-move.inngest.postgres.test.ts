import { type ConfigStore, RpcError, type ServiceMoveReport } from "@ployz/sdk";
import { InngestTestEngine, mockCtx } from "@inngest/test";
import { Effect } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { CloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { makeInngestEffectRunner, type runInngestEffect } from "#/modules/inngest/run.server";
import { moveService } from "#/modules/operations/operations.server";
import { requestServiceAct } from "#/modules/service-act/service-act.server";
import { createCancelServiceMove, createMoveService } from "#/modules/service-move/service-move.inngest";
import { SERVICE_MOVE_RUNNING_LIMIT_MS } from "#/modules/service-move/service-move";
import { bindServiceMoveRun, closeStaleServiceMoves, executeServiceMoveOnce, latestEnvironmentServiceMoves, latestServiceMove, requestServiceMove } from "#/modules/service-move/service-move.server";
import { Database } from "#/server/database.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";

const organizationId = "00000000-0000-4000-8000-000000000d01";
const userId = "00000000-0000-4000-8000-000000000d02";
const caller = { organizationId, userId };
const owner = { userId, organization: { id: organizationId, slug: "acme" }, credential: { kind: "session" as const, id: "session-1" }, role: "owner" as const, support: null, via: "dashboard" as const };
const alpha = "a".repeat(32);
const beta = "b".repeat(32);

const inngest = new Inngest({ id: "service-move-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

const report = (old: ServiceMoveReport["old"]): ServiceMoveReport => ({
  service: "acme-prod/web",
  from: { id: alpha, name: "alpha" },
  to: { id: beta, name: "beta" },
  old,
} as ServiceMoveReport);

describe("move-service", () => {
  let harness: PostgresTestHarness;
  let calls: Array<[string, string, string]>;
  let answer: () => Promise<ServiceMoveReport>;

  const runEffect = makeInngestEffectRunner(<A, E>(operation: Effect.Effect<A, E, Database | InngestClient | CloudStore>) =>
    harness.runEffect(operation.pipe(
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(CloudStore, {
        open: Effect.succeed(asTestDouble<ConfigStore>()({
          moveCopy: (_organization: string, { service, to, from }: { service: string; to: string; from: string }) => {
            calls.push([service, to, from]);
            return answer();
          },
        })),
      }),
    ))) as typeof runInngestEffect;

  const request = (attemptId: string = crypto.randomUUID()) =>
    runEffect(requestServiceMove(caller, {
      attemptId, environmentId: "env-1", service: "web", qualified: "acme-prod/web", from: alpha as never, to: beta as never,
    }));
  const move = (attemptId: string, runId = "run-move") => new InngestTestEngine({
    function: createMoveService(new Inngest({ id: "test" }), runEffect),
    events: [{ name: "service/move.requested", data: { attemptId, organizationId } }],
    transformCtx: (ctx) => ({ ...mockCtx(ctx), runId }),
  }).execute();
  const cancel = (runId: string, attemptId: string) => new InngestTestEngine({
    function: createCancelServiceMove(new Inngest({ id: "test" }), runEffect),
    events: [{
      name: "inngest/function.cancelled",
      data: { function_id: "test-move-service", run_id: runId, event: { name: "service/move.requested", data: { attemptId, organizationId } } },
    }],
  }).execute();
  const latest = () => runEffect(latestServiceMove(organizationId, { environment: "env-1", service: "web" }));

  beforeAll(async () => { harness = await startPostgresTestHarness(); }, 60_000);
  afterAll(async () => { await harness?.stop(); });

  beforeEach(async () => {
    calls = [];
    answer = () => Promise.resolve(report({ kind: "stopped" }));
    send.mockReset();
    send.mockResolvedValue({ ids: [] });
    await harness.pool.query(`
      truncate table organization, "user", operation_outbox cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme');
      insert into "user" (id, email, name) values ('${userId}', 'member@example.com', 'Member');
    `);
  });

  it("moves the copy once, and a second delivery of the event asks the Engine nothing again", async () => {
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    expect(send.mock.calls).toEqual([[expect.objectContaining({ id: `service-move-${admitted.id}` })]]);

    expect((await move(admitted.id)).result).toEqual({ attemptId: admitted.id, state: "moved" });
    expect(calls).toEqual([["acme-prod/web", beta, alpha]]);
    expect(await latest()).toMatchObject({ id: admitted.id, state: "moved", landedOn: "beta", old: "stopped" });

    expect((await move(admitted.id, "run-duplicate")).result).toEqual({ attemptId: admitted.id, state: "moved" });
    expect(calls).toHaveLength(1);
  });

  it("keeps where the old copy still stands when the Engine couldn't confirm it stopped", async () => {
    answer = () => Promise.resolve(report({ kind: "in", unconfirmed: { kind: "failed", detail: "still counted" } }));
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    await move(admitted.id);
    expect(await latest()).toMatchObject({ state: "moved", landedOn: "beta", from: "alpha", old: "in" });
  });

  it("ends failed with the Engine's words when it refuses", async () => {
    answer = () => Promise.reject(new RpcError({ code: "conflict", message: "web doesn't fit on beta: no room", details: null }));
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    expect((await move(admitted.id)).result).toEqual({ attemptId: admitted.id, state: "failed" });
    expect(await latest()).toMatchObject({ state: "failed", endCode: "refused", refusalMessage: "web doesn't fit on beta: no room" });
  });

  it("ends unknown when the Engine stops answering, since the new copy may already run", async () => {
    answer = () => Promise.reject(new RpcError({ code: "unavailable", message: "web did not move: connection reset", details: null }));
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    expect((await move(admitted.id)).result).toEqual({ attemptId: admitted.id, state: "unknown" });
    expect(await latest()).toMatchObject({ state: "unknown", endCode: "lost", refusalMessage: null });
  });

  it("refuses a second move while the first runs, and lets one through once it ends", async () => {
    const first = await request();
    if (!first.ok) throw new Error("refused");
    expect(await request()).toMatchObject({ ok: false, refusal: { code: "conflict", message: "web is already moving." } });
    await move(first.id);
    expect((await request()).ok).toBe(true);
  });

  const restart = () => runEffect(requestServiceAct(caller, {
    attemptId: crypto.randomUUID(), environmentId: "env-1", service: "web", namespace: "acme-prod", runtime: "web", verb: "restart", only: null, digest: "restart",
  }));

  it("refuses a move while a restart runs", async () => {
    expect((await restart()).ok).toBe(true);
    const moved = await runEffect(moveService(owner, {
      environmentId: "env-1", service: "web", qualified: "acme-prod/web", runtime: "web", from: alpha as never, to: beta as never,
    }, { key: null, approved: null }));
    expect(moved).toMatchObject({ ok: false, refusal: { code: "conflict", message: "web is busy: restart web is still running." } });
  });

  it("refuses a restart, start or stop while a move runs", async () => {
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    expect(await restart()).toMatchObject({ ok: false, refusal: { code: "conflict", message: "web is busy: move web is still running." } });
    await move(admitted.id);
    expect((await restart()).ok).toBe(true);
  });

  it("keeps a move whose Engine call is still open active through a cancel and a retried step", async () => {
    let settle: (moved: ServiceMoveReport) => void = () => undefined;
    answer = () => new Promise((resolve) => { settle = resolve; });
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    const request_ = { attemptId: admitted.id, organizationId };
    await runEffect(bindServiceMoveRun(request_, "run-held"));
    const first = runEffect(executeServiceMoveOnce(request_, "run-held"));
    await vi.waitFor(() => expect(calls).toHaveLength(1));

    await cancel("run-held", admitted.id);
    expect(await latest()).toMatchObject({ state: "running" });
    expect(await runEffect(executeServiceMoveOnce(request_, "run-held"))).toEqual({ attemptId: admitted.id, state: "running" });
    expect(await request()).toMatchObject({ ok: false, refusal: { message: "web is already moving." } });
    expect(calls).toHaveLength(1);

    settle(report({ kind: "stopped" }));
    expect(await first).toEqual({ attemptId: admitted.id, state: "moved" });
    expect((await request()).ok).toBe(true);
  });

  it("leaves the row running when two invocations race to claim it, and asks the Engine once", async () => {
    let settle: (moved: ServiceMoveReport) => void = () => undefined;
    answer = () => new Promise((resolve) => { settle = resolve; });
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    const request_ = { attemptId: admitted.id, organizationId };
    await runEffect(bindServiceMoveRun(request_, "run-race"));
    const invocations = [runEffect(executeServiceMoveOnce(request_, "run-race")), runEffect(executeServiceMoveOnce(request_, "run-race"))];
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    const second = await Promise.race(invocations);
    expect(second).toEqual({ attemptId: admitted.id, state: "running" });
    expect(await latest()).toMatchObject({ state: "running" });

    settle(report({ kind: "stopped" }));
    expect((await Promise.all(invocations)).map(({ state }) => state).sort()).toEqual(["moved", "running"]);
    expect(calls).toHaveLength(1);
    expect(await latest()).toMatchObject({ state: "moved" });
  });

  it("keeps a move still retiring its old copy past its deadline running until the sweep's bound", async () => {
    let settle: (moved: ServiceMoveReport) => void = () => undefined;
    answer = () => new Promise((resolve) => { settle = resolve; });
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    const request_ = { attemptId: admitted.id, organizationId };
    await runEffect(bindServiceMoveRun(request_, "run-retiring"));
    const first = runEffect(executeServiceMoveOnce(request_, "run-retiring"));
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    const startedAgo = (ms: number) =>
      harness.pool.query("update service_move set started_at = now() - make_interval(secs => $1) where id = $2", [ms / 1000, admitted.id]);

    await startedAgo(70 * 60_000);
    expect(await runEffect(executeServiceMoveOnce(request_, "run-retiring"))).toEqual({ attemptId: admitted.id, state: "running" });
    expect(await runEffect(closeStaleServiceMoves())).toEqual({ failed: 0, unknown: 0 });
    expect(await latest()).toMatchObject({ state: "running" });
    expect(await request()).toMatchObject({ ok: false, refusal: { message: "web is already moving." } });

    settle(report({ kind: "stopped" }));
    expect(await first).toEqual({ attemptId: admitted.id, state: "moved" });
  });

  it("lets the sweep end a running move only past the longest a retiring call can take", async () => {
    let settle: (moved: ServiceMoveReport) => void = () => undefined;
    answer = () => new Promise((resolve) => { settle = resolve; });
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    const request_ = { attemptId: admitted.id, organizationId };
    await runEffect(bindServiceMoveRun(request_, "run-gone"));
    const late = runEffect(executeServiceMoveOnce(request_, "run-gone"));
    await vi.waitFor(() => expect(calls).toHaveLength(1));
    await harness.pool.query("update service_move set started_at = now() - make_interval(secs => $1) where id = $2", [SERVICE_MOVE_RUNNING_LIMIT_MS / 1000 + 60, admitted.id]);

    expect(await runEffect(closeStaleServiceMoves())).toEqual({ failed: 0, unknown: 1 });
    expect(await latest()).toMatchObject({ state: "unknown", endCode: "lost" });

    settle(report({ kind: "stopped" }));
    expect(await late).toEqual({ attemptId: admitted.id, state: "unknown" });
  });

  it("admits only one of a move and a restart asked at the same instant", async () => {
    const inTransaction = <A, E extends Error>(admit: Effect.Effect<A, E, Database | InngestClient>) =>
      runEffect(Effect.gen(function* () { return yield* (yield* Database).transaction(admit); }));
    let admitted = () => undefined as void;
    const moveAdmitted = new Promise<void>((resolve) => { admitted = resolve; });
    let release = () => undefined as void;
    const released = new Promise<void>((resolve) => { release = resolve; });
    const moving = inTransaction(requestServiceMove(caller, {
      attemptId: crypto.randomUUID(), environmentId: "env-1", service: "web", qualified: "acme-prod/web", from: alpha as never, to: beta as never,
    }).pipe(Effect.tap(() => Effect.promise(async () => { admitted(); await released; }))));
    await moveAdmitted;
    let restartSettled = false;
    const restarting = inTransaction(requestServiceAct(caller, {
      attemptId: crypto.randomUUID(), environmentId: "env-1", service: "web", namespace: "acme-prod", runtime: "web", verb: "restart", only: null, digest: "restart",
    })).finally(() => { restartSettled = true; });
    await vi.waitFor(async () => {
      const { rows } = await harness.pool.query<{ waiting: number }>("select count(*)::int as waiting from pg_locks where locktype = 'advisory' and not granted");
      expect(restartSettled || (rows[0]?.waiting ?? 0) > 0).toBe(true);
    });
    release();
    const [moved, restarted] = await Promise.all([moving, restarting]);
    expect([moved.ok, restarted.ok].filter(Boolean)).toHaveLength(1);
  });

  it("ends a move cancelled before its run bound it, and the run then asks nothing", async () => {
    const admitted = await request();
    if (!admitted.ok) throw new Error("refused");
    await cancel("run-cancelled", admitted.id);
    expect(await latest()).toMatchObject({ state: "cancelled", endCode: "cancelled" });
    expect((await move(admitted.id)).result).toEqual({ attemptId: admitted.id, state: "cancelled" });
    expect(calls).toEqual([]);
  });

  it("returns the latest move per service for one environment only", async () => {
    const firstWeb = await request();
    if (!firstWeb.ok) throw new Error("refused");
    await move(firstWeb.id);
    const secondWeb = await request();
    if (!secondWeb.ok) throw new Error("refused");
    const api = await runEffect(requestServiceMove(caller, {
      attemptId: crypto.randomUUID(), environmentId: "env-1", service: "api", qualified: "acme-prod/api", from: alpha as never, to: beta as never,
    }));
    if (!api.ok) throw new Error("refused");
    const otherEnv = await runEffect(requestServiceMove(caller, {
      attemptId: crypto.randomUUID(), environmentId: "env-2", service: "worker", qualified: "acme-staging/worker", from: alpha as never, to: beta as never,
    }));
    if (!otherEnv.ok) throw new Error("refused");

    const byService = await runEffect(latestEnvironmentServiceMoves(organizationId, "env-1"));
    expect(Object.keys(byService).sort()).toEqual(["api", "web"]);
    expect(byService["web"]).toMatchObject({ id: secondWeb.id, state: "pending" });
    expect(byService["api"]).toMatchObject({ id: api.id, state: "pending" });
  });
});
