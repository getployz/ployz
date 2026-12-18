import type { MachineId, MachineUpgradeAttempt, MachineUpgradeAttemptId, RuntimeView } from "@ployz/sdk";
import { InngestTestEngine } from "@inngest/test";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { PostHog, type PostHogService } from "#/modules/analytics/posthog.server";
import { InngestClient } from "#/modules/inngest/client";
import type { ServerUpgradeRequestedEventData } from "#/modules/server-upgrade/server-upgrade.events";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { PloyzProviderError, type PloyzSession } from "#/modules/runtime/ployz.server";
import {
  runtimeViewFixture,
  machineFixture,
  machineRowFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import {
  createCancelServerUpgrade,
  createRollOutServerUpgrade,
  createScheduleServerUpgrades,
  executeRollOutServerUpgrade,
} from "#/modules/server-upgrade/server-upgrade.inngest";
import {
  listLatestServerUpgrades,
  readCliServerUpgrade,
  planCliServerUpgrade,
  setServerUpgradeSettings,
} from "#/modules/server-upgrade/server-upgrade.server";
import { admitOperation } from "#/modules/operations/keyed.server";
import { requestServerUpgrade, upgradeBehind } from "#/modules/operations/operations.server";
import type { Caller } from "#/modules/identity/actor";
import { operationsOn } from "#/modules/operations/operation-history.server";
import { AppConfig } from "#/server/config.server";
import type { Database } from "#/server/database.server";
import { makeInngestEffectRunner, type runInngestEffect } from "#/modules/inngest/run.server";
import { testConfigEnvironment } from "#/test/config-environment";
import * as ids from "#/test/ids";
import { invokeOnFailure } from "#/test/inngest-failure";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { withRows } from "#/test/organization-runtime";

const organizationId = "00000000-0000-4000-8000-000000000c01";
const userId = "00000000-0000-4000-8000-000000000c02";
const machineId = ids.machineId("a");
const admin = (): Caller => ({
  userId, role: "admin", organization: { id: organizationId, slug: "acme" }, credential: { kind: "session", id: "s" }, support: null, via: "dashboard",
});
// Every Server's ID repeats one hex digit: web-1 is `1…1`, web-2 `2…2`, web-10 `a…a` above.
const serverId = ids.machineId;
/** The newest release the stable pointer names; the beta pointer names `publishedBeta`, or the same with none. */
let published = "0.2.2";
let publishedBeta: string | null = null;
/** When GitHub says each release was published; a release missing here was published long ago. */
const publishedAt = new Map<string, string>();
/** The `AUTOMATIC_UPGRADE_RELEASE_AGE_HOURS` the runner configures; unset is the 72-hour default. */
let releaseAgeHours: string | undefined;
const release = vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => {
  const tag = /\/releases\/tags\/v(.+)$/u.exec(String(url));
  if (tag !== null) return Response.json({ published_at: publishedAt.get(tag[1] ?? "") ?? "2020-01-01T00:00:00Z" });
  return new Response(`v${String(url).endsWith("/beta") ? publishedBeta ?? published : published}\n`);
});
const inngest = new Inngest({ id: "server-upgrade-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

type Attempt = MachineUpgradeAttempt;
const running = (stage: string): Partial<Attempt> => ({ outcome: "running", stage });

describe("roll-out-server-upgrade", () => {
  let harness: PostgresTestHarness;
  let frame: RuntimeView;
  /**
   * What the fake Server answers the request with; `busy` refuses it as Busy, `refused` as a Server enforcing device
   * approval refuses an unapproved channel, and `unreachable` never answers.
   */
  let requestAnswer: Partial<Attempt> | "busy" | "refused" | "unreachable";
  /** What each resend answers, in order; the last repeats. `unreadable` fails like a restarting daemon. */
  let pollAnswers: Array<Partial<Attempt> | "unreadable">;
  /** Per-Server answers, over the two above. */
  let requestAnswerFor: Record<string, Partial<Attempt> | "busy">;
  let pollAnswersFor: Record<string, Array<Partial<Attempt> | "unreadable">>;
  /** After this many resends, every attempt's `startedAt` moves past the observation limit; null never. */
  let outliveAfterPolls: number | null;
  let polls: number;
  let requests: Array<{ machine: string; attemptId: string; release: string }>;
  let resends: Array<{ machine: string; attemptId: string; release: string }>;
  /** Each request and each terminal answer, in the order the Servers saw them. */
  let log: string[];
  let captured: Parameters<PostHogService["capture"]>[0][];
  let identified: Array<Parameters<PostHogService["identify"]>>;

  const attempt = (attemptId: string, answer: Partial<Attempt>) =>
    ({ attempt_id: attemptId as MachineUpgradeAttemptId, target: published, ...answer }) as Attempt;
  /** A resend of a request the Server already took: the poll. */
  const poll = (machine: string, attemptId: string) => {
    polls += 1;
    const outlive = polls === outliveAfterPolls
      ? Effect.promise(() => harness.pool.query("update server_upgrade_attempt set started_at = started_at - interval '20 minutes'"))
      : Effect.void;
    const answers = pollAnswersFor[machine] ??= [...pollAnswers];
    const answer = answers.length > 1 ? answers.shift() : answers[0];
    if (answer === undefined || answer === "unreadable") {
      return Effect.andThen(outlive, Effect.fail(new PloyzProviderError({ operation: "request machine upgrade", cause: { code: "unavailable" } })));
    }
    if (answer.outcome !== "running") log.push(`${answer.outcome} ${machine}`);
    return Effect.andThen(outlive, Effect.succeed(attempt(attemptId, answer)));
  };
  const configEnvironment = () => {
    const env = { ...testConfigEnvironment(), APP_URL: "https://cloud.example.com", DATABASE_URL: harness.databaseUrl };
    return releaseAgeHours === undefined ? env : { ...env, AUTOMATIC_UPGRADE_RELEASE_AGE_HOURS: releaseAgeHours };
  };
  const runEffect = makeInngestEffectRunner(<A, E>(operation: Effect.Effect<A, E, Database | OrganizationRuntime | InngestClient | AppConfig>) =>
    harness.runEffect(operation.pipe(
      Effect.provide(AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
        env: configEnvironment(),
      }))))),
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(PostHog, {
        capture: (input) => Effect.sync(() => void captured.push(input)),
        identify: (distinctId, properties) => Effect.sync(() => void identified.push([distinctId, properties])),
        identifyOrganization: () => Effect.void,
      }),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<PloyzSession>()({
          runtimeRows: () => Effect.succeed(frame),
          listMachines: () => Effect.succeed({ machines: frame.machines.map(({ machine, membership }) => ({ machine, membership })) }),
          requestMachineUpgrade: (machine: string, attemptId: string, release: string) => {
            if (requests.some((sent) => sent.machine === machine && sent.attemptId === attemptId)) {
              resends.push({ machine, attemptId, release });
              return poll(machine, attemptId);
            }
            requests.push({ machine, attemptId, release });
            log.push(`request ${machine}`);
            const answer = requestAnswerFor[machine] ?? requestAnswer;
            if (answer === "unreachable") {
              return Effect.fail(new PloyzProviderError({ operation: "request machine upgrade", cause: { code: "unavailable" } }));
            }
            if (answer === "refused") {
              return Effect.fail(new PloyzProviderError({
                operation: "request machine upgrade",
                cause: { code: "forbidden", message: "ployz.machine.upgrade.channel.v1: no valid Release Channel approval for this Cluster" },
              }));
            }
            return answer === "busy"
              ? Effect.fail(new PloyzProviderError({ operation: "request machine upgrade", cause: { code: "conflict", message: "busy" } }))
              : Effect.succeed(attempt(attemptId, answer));
          },
        }) }),
      })),
    ))) as typeof runInngestEffect;

  const upgrade = (target: MachineId | null, requestId: string = crypto.randomUUID()) =>
    runEffect(requestServerUpgrade(admin(), { machineId: target, requestId }));
  /** Upgrade on a Server page names its Server; Upgrade and Upgrade the rest on the Servers page name none. */
  const rollOut = (target: MachineId | null = machineId, trigger: "manual" | "automatic" = "manual") =>
    rollOutRequested({ organizationId, machineId: target, trigger, userId: trigger === "manual" ? userId : null });
  const rollOutRequested = (data: ServerUpgradeRequestedEventData) => new InngestTestEngine({
    function: createRollOutServerUpgrade(new Inngest({ id: "test" }), runEffect),
    events: [{ name: "server/upgrade.requested", data }],
    // Each poll's sleep ends at once; `outliveAfterPolls` moves the clock instead.
    steps: [
      ...frame.machines.flatMap(({ machine }) =>
        Array.from({ length: 80 }, (_, poll) => ({ id: `wait-${machine.id}-${poll}`, handler: () => undefined }))),
      { id: "ensure-cluster-sealing-key", handler: () => ({ ids: [] }) },
    ],
  }).execute();
  const server = (digit: string, name: string, version: string, extra: { membership?: string; runningBuilds?: number } = {}) => {
    const machine = machineFixture(serverId(digit), name);
    machine.runtime = { ...machine.runtime, daemon_version: version, running_builds: extra.runningBuilds ?? 0 };
    return machineRowFixture({ machine, membership: extra.membership ?? "up" });
  };
  const rows = async () => (await harness.pool.query(
    `select attempt_id, trigger, requested_by_user_id, channel, from_version, target_version, outcome, stage, error, ended_at, skipped_because
     from server_upgrade_attempt order by started_at`,
  )).rows as Array<{
    attempt_id: string; trigger: string; requested_by_user_id: string | null; channel: string; from_version: string;
    target_version: string | null; outcome: string; stage: string | null; error: string | null; ended_at: Date | null;
    skipped_because: string | null;
  }>;
  const outcomes = async () => Object.fromEntries((await harness.pool.query(
    `select distinct on (machine_id) machine_id, outcome, skipped_because from server_upgrade_attempt order by machine_id, started_at desc`,
  )).rows.map((row: { machine_id: string; outcome: string; skipped_because: string | null }) => [row.machine_id[0], [row.outcome, row.skipped_because]]));
  const inbox = async () => (await harness.pool.query(
    `select kind, status, severity, title, body, resource_id from notification order by created_at`,
  )).rows as Array<{ kind: string; status: string; severity: string; title: string; body: string; resource_id: string }>;

  /** Cloud keeps `name` for web-1, as it enrolled or as the Cluster last reported it. */
  const keep = (name: string) => harness.pool.query(
    `insert into organization_machine (organization_id, machine_id, cluster_key, encrypted_capability, machine_name)
     values ($1, $2, $3, $4, $5)
     on conflict (organization_id, machine_id) do update set machine_name = excluded.machine_name`,
    [organizationId, machineId, "a".repeat(64), {}, name],
  );
  const runNames = async () =>
    (await runEffect(operationsOn(organizationId, { kind: "server", machine: machineId }, null, 5))).map(({ run }) => run);

  beforeAll(async () => { harness = await startPostgresTestHarness(); }, 60_000);
  afterAll(async () => { await harness?.stop(); });

  beforeEach(async () => {
    frame = runtimeViewFixture({ machines: [machineRowFixture({
      machine: machineFixture(machineId, "web-1", {
        runtime: { ...machineFixture(machineId, "web-1").runtime, daemon_version: "0.2.1" },
      }),
    })] });
    requestAnswer = { outcome: "accepted" };
    pollAnswers = [running("restarting"), { outcome: "succeeded", version: "0.2.2" }];
    requestAnswerFor = {};
    pollAnswersFor = {};
    outliveAfterPolls = null;
    polls = 0;
    requests = [];
    resends = [];
    log = [];
    captured = [];
    identified = [];
    published = "0.2.2";
    publishedBeta = null;
    publishedAt.clear();
    releaseAgeHours = undefined;
    send.mockClear();
    await harness.pool.query(`
      truncate table organization, "user", operation_outbox cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme');
      insert into "user" (id, email, name) values ('${userId}', 'member@example.com', 'Member');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${userId}', 'member', now());
    `);
  });

  // Catches a scheduled upgrade stored under the name Cloud kept before a rename reached it, not the one its run observed.
  it("names a scheduled upgrade by the Server's name in the frame while Cloud still keeps its old one", async () => {
    await keep("old");

    expect((await rollOut(null, "automatic")).result).toMatchObject({ results: [{ machineId, outcome: "succeeded" }] });

    expect(await runNames()).toEqual(["upgrade web-1"]);
    await keep("web-1");
    expect(await runNames()).toEqual(["upgrade web-1"]);
  });

  it("records a manual attempt, requests it along stable, and polls it to success", async () => {
    const output = await rollOut();

    expect(output.error).toBeUndefined();
    expect(output.result).toMatchObject({ results: [{ machineId, outcome: "succeeded" }] });
    expect(requests).toEqual([{ machine: machineId, attemptId: expect.stringMatching(/^[0-9a-f]{32}$/u), release: "stable" }]);
    expect(resends).toEqual([requests[0], requests[0]]);
    expect(await rows()).toEqual([{
      attempt_id: requests[0]?.attemptId,
      trigger: "manual",
      requested_by_user_id: userId,
      channel: "stable",
      from_version: "0.2.1",
      target_version: "0.2.2",
      outcome: "succeeded",
      stage: null,
      error: null,
      ended_at: expect.any(Date),
      skipped_because: null,
    }]);
    expect(captured).toEqual([{
      userId,
      organizationId,
      event: "server_upgrade_succeeded",
      properties: { trigger: "manual", channel: "stable", from_version: "0.2.1", to_version: "0.2.2", total_seconds: expect.any(Number) },
    }]);
  });

  it("records a failure with its stage and exact error, polling through an unreadable daemon", async () => {
    const error = "readiness timed out; restored 0.2.1";
    pollAnswers = [running("activating"), "unreadable", { outcome: "failed", stage: "readiness", error }];

    const output = await rollOut();

    expect(output.result).toMatchObject({ results: [{ outcome: "failed" }] });
    expect(await rows()).toMatchObject([{ outcome: "failed", stage: "readiness", error }]);
    expect(captured).toEqual([expect.objectContaining({
      event: "server_upgrade_failed",
      properties: expect.objectContaining({ stage: "readiness", error, from_version: "0.2.1", to_version: "0.2.2" }),
    })]);
  });

  it("records an interrupted attempt with the stage it reached", async () => {
    pollAnswers = [{ outcome: "interrupted", stage: "restarting" }];

    await rollOut();

    expect(await rows()).toMatchObject([{ outcome: "interrupted", stage: "restarting", error: null }]);
    expect(captured).toHaveLength(1);
    expect(captured[0]).toMatchObject({ event: "server_upgrade_interrupted", properties: { stage: "restarting" } });
    expect(captured[0]?.properties).not.toHaveProperty("error");
  });

  it("records unknown with the last stage seen twenty minutes after the attempt started without an outcome", async () => {
    pollAnswers = [running("readiness"), "unreadable"];
    outliveAfterPolls = 3;

    const output = await rollOut();

    expect(output.result).toMatchObject({ results: [{ outcome: "unknown" }] });
    expect(polls).toBe(3);
    expect(await rows()).toMatchObject([{ outcome: "unknown", stage: "readiness", error: null }]);
    expect(captured).toEqual([expect.objectContaining({ event: "server_upgrade_unknown", properties: expect.objectContaining({ stage: "readiness" }) })]);
  });

  it("records unknown, as the sweep and the Server page read it, for an outcome that arrives after twenty minutes", async () => {
    pollAnswers = [running("readiness"), { outcome: "succeeded", version: "0.2.2" }];
    outliveAfterPolls = 1;

    const output = await rollOut();

    expect(output.result).toMatchObject({ results: [{ outcome: "unknown" }] });
    expect(polls).toBe(1);
    expect(await rows()).toMatchObject([{ outcome: "unknown", stage: "readiness" }]);
  });

  it("ends a Busy refusal as skipped, tells the Inbox, sends no event, and a later success clears it", async () => {
    requestAnswer = "busy";

    const output = await rollOut();

    expect(output.result).toEqual({ results: [{ machineId, kind: "skipped", reason: "busy" }] });
    expect(await rows()).toMatchObject([{ outcome: "skipped", skipped_because: "busy", ended_at: expect.any(Date) }]);
    expect(captured).toEqual([]);
    expect(await inbox()).toEqual([{
      kind: "upgrade-failed",
      status: "active",
      severity: "warning",
      title: "web-1 didn't upgrade to 0.2.2",
      body: "It was busy with a build or another upgrade, so nothing changed. Try again in a few minutes.",
      resource_id: machineId,
    }]);

    requestAnswer = { outcome: "accepted" };
    await rollOut();
    expect((await inbox()).map(({ status }) => status)).toEqual(["resolved"]);
  });

  it("keeps one Inbox notification per Server, replaced by each newer attempt", async () => {
    requestAnswer = "busy";
    await rollOut();
    requestAnswer = { outcome: "accepted" };
    pollAnswers = [{ outcome: "failed", stage: "readiness", error: "readiness timed out; restored 0.2.1" }];
    await rollOut();

    expect(await inbox()).toMatchObject([{
      status: "active",
      severity: "destructive",
      title: "web-1 didn't upgrade to 0.2.2",
      body: "Rolled back to 0.2.1. Show details on the server, then try again.",
    }]);
  });

  it("requests nothing for a Server that is building, and records nothing it wasn't asked to", async () => {
    const observed = frame.machines[0];
    if (observed) observed.machine.runtime.running_builds = 1;

    expect((await rollOut()).result).toEqual({ results: [{ machineId, kind: "skipped", reason: "busy" }] });
    expect(requests).toEqual([]);
    expect(await rows()).toEqual([]);
  });

  describe("every Server behind, from the Servers page", () => {
    beforeEach(() => {
      frame = runtimeViewFixture({ machines: [
        server("a", "web-10", "0.2.1"),
        server("2", "web-2", "0.2.1"),
        server("5", "web-5", "0.2.2"),
        server("1", "web-1", "0.2.1"),
      ] });
    });

    it("upgrades them one at a time, in name order, along stable", async () => {
      const output = await rollOut(null);

      expect(output.error).toBeUndefined();
      expect(log).toEqual([
        `request ${serverId("1")}`, `succeeded ${serverId("1")}`,
        `request ${serverId("2")}`, `succeeded ${serverId("2")}`,
        `request ${serverId("a")}`, `succeeded ${serverId("a")}`,
      ]);
      expect(new Set(requests.map(({ release }) => release))).toEqual(new Set(["stable"]));
      expect((await rows()).map(({ outcome }) => outcome)).toEqual(["succeeded", "succeeded", "succeeded"]);
      expect(captured.map(({ event }) => event)).toEqual(Array(3).fill("server_upgrade_succeeded"));
      expect(release).toHaveBeenCalledWith("https://ployz.sh/v0/stable", expect.anything());
    });

    it("stops at the first outcome that isn't succeeded, so the rest never start and only the failure tells the Inbox", async () => {
      pollAnswersFor[serverId("2")] = [{ outcome: "failed", stage: "readiness", error: "readiness timed out; restored 0.2.1" }];

      const output = await rollOut(null);

      expect(log).toEqual([
        `request ${serverId("1")}`, `succeeded ${serverId("1")}`,
        `request ${serverId("2")}`, `failed ${serverId("2")}`,
      ]);
      expect(output.result).toMatchObject({ results: [{ outcome: "succeeded" }, { outcome: "failed" }] });
      expect(captured.map(({ event }) => event)).toEqual(["server_upgrade_succeeded", "server_upgrade_failed"]);
      expect(await outcomes()).toEqual({ "1": ["succeeded", null], "2": ["failed", null], a: ["skipped", "stopped"] });
      expect((await inbox()).map(({ resource_id: id }) => id)).toEqual([serverId("2")]);
    });

    it("queues every Server it takes before the run starts, so the page shows them at once", async () => {
      await harness.pool.query(`update member set role = 'admin' where user_id = '${userId}'`);

      expect(await upgrade(null)).toEqual({ ok: true });

      const latest = (await runEffect(listLatestServerUpgrades({ userId }, { organizationSlug: "acme" }))).servers;
      expect(Object.fromEntries(Object.entries(latest).map(([id, row]) => [id[0], row.outcome])))
        .toEqual({ "1": "queued", "2": "queued", a: "queued" });
      expect(requests).toEqual([]);

      const [event] = send.mock.lastCall ?? [];
      await rollOutRequested((event as { data: ServerUpgradeRequestedEventData }).data);

      expect(requests.map(({ machine, attemptId }) => [machine, attemptId])).toEqual(
        [serverId("1"), serverId("2"), serverId("a")].map((id) => [id, latest[id]?.attemptId]),
      );
      expect(await outcomes()).toEqual({ "1": ["succeeded", null], "2": ["succeeded", null], a: ["succeeded", null] });
    });

    it("answers a second Upgrade with the Rollout already under way, queueing nothing new", async () => {
      await harness.pool.query(`update member set role = 'admin' where user_id = '${userId}'`);
      await upgrade(null);
      await upgrade(null);

      expect(await rows()).toHaveLength(3);
      expect(send).toHaveBeenCalledTimes(1);
    });

    it("skips offline and building Servers, which stay behind", async () => {
      frame = runtimeViewFixture({ machines: [
        server("1", "web-1", "0.2.1", { membership: "down" }),
        server("2", "web-2", "0.2.1", { runningBuilds: 1 }),
        server("3", "web-3", "0.2.1"),
      ] });

      await rollOut(null);

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("3")]);
      expect(await rows()).toHaveLength(1);
    });

    it("skips a Server that refuses as Busy, with no event, and goes on", async () => {
      requestAnswerFor[serverId("1")] = "busy";

      const output = await rollOut(null);

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("1"), serverId("2"), serverId("a")]);
      expect(output.result).toMatchObject({ results: [{ machineId: serverId("1"), kind: "skipped", reason: "busy" }, { outcome: "succeeded" }, { outcome: "succeeded" }] });
      expect(await outcomes()).toEqual({ "1": ["skipped", "busy"], "2": ["succeeded", null], a: ["succeeded", null] });
      expect(captured).toHaveLength(2);
    });

  });

  describe("automatic upgrades", () => {
    const failure = { outcome: "failed", stage: "readiness", error: "readiness timed out; restored 0.2.1" } as const;
    const schedule = () => new InngestTestEngine({
      function: createScheduleServerUpgrades(new Inngest({ id: "test" }), runEffect),
      steps: [{ id: "request-automatic-rollouts", handler: () => ({ ids: [] }) }],
    }).execute();

    beforeEach(() => {
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "0.2.1"), server("2", "web-2", "0.2.1"), server("3", "web-3", "0.2.1")] });
    });

    /** web-1 upgraded and web-2 failed (and restored), so the rollout halted on 0.2.2 before web-3. */
    const halt = async () => {
      pollAnswersFor[serverId("2")] = [failure];
      await rollOut(null, "automatic");
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "0.2.2"), server("2", "web-2", "0.2.1"), server("3", "web-3", "0.2.1")] });
      pollAnswersFor = {};
      requests = [];
      captured = [];
    };

    it("the hourly schedule requests one automatic rollout per paired Organization that turned automatic upgrades on, off by default", async () => {
      const org = (digit: string) => `00000000-0000-4000-8000-00000000000${digit}`;
      await harness.pool.query(`
        insert into organization (id, name, slug) values
          ('${org("1")}', 'Off', 'off'), ('${org("2")}', 'On', 'on'), ('${org("3")}', 'Unpaired', 'unpaired');
        insert into organization_server_upgrades (organization_id, automatic) values ('${org("1")}', false), ('${org("2")}', true);
        insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id) values
          ('${organizationId}', '{}', '${serverId("1")}', '${serverId("1")}'),
          ('${org("1")}', '{}', '${serverId("1")}', '${serverId("1")}'),
          ('${org("2")}', '{}', '${serverId("1")}', '${serverId("1")}');
      `);
      const fn = createScheduleServerUpgrades(new Inngest({ id: "test" }), runEffect);
      expect(fn.opts.triggers).toEqual([{ cron: "TZ=UTC 0 * * * *" }]);

      const output = await schedule();

      expect(output.ctx.step.sendEvent).toHaveBeenCalledTimes(1);
      const [[id, events]] = vi.mocked(output.ctx.step.sendEvent).mock.calls as [[string, unknown[]]];
      expect(id).toBe("request-automatic-rollouts");
      expect(events).toEqual([{
        name: "server/upgrade.requested",
        data: { organizationId: org("2"), machineId: null, trigger: "automatic", userId: null },
      }]);
    });

    it("turning automatic upgrades off and on moves the schedule", async () => {
      await harness.pool.query(`
        insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
        values ('${organizationId}', '{}', '${serverId("1")}', '${serverId("1")}');
      `);
      const requested = async () => (await schedule()).result;

      expect(await runEffect(setServerUpgradeSettings(organizationId, { automatic: false })))
        .toEqual({ id: organizationId, automatic: false, channel: "stable" });
      expect(await requested()).toMatchObject({ organizationCount: 0 });
      await runEffect(setServerUpgradeSettings(organizationId, { automatic: true }));
      expect(await requested()).toMatchObject({ organizationCount: 1 });
    });

    it("saving automatic upgrades on starts a rollout now, with or without a Cluster; off or a channel change sends nothing", async () => {
      const save = (settings: { automatic?: boolean; channel?: "stable" | "beta" }) =>
        runEffect(setServerUpgradeSettings(organizationId, settings));
      const automatic = { name: "server/upgrade.requested", data: { organizationId, machineId: null, trigger: "automatic", userId: null } };
      await save({ automatic: false });
      await save({ channel: "beta" });
      expect(send).not.toHaveBeenCalled();
      await save({ automatic: true });

      await harness.pool.query(`
        insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
        values ('${organizationId}', '{}', '${serverId("1")}', '${serverId("1")}');
      `);
      await save({ automatic: false });
      await save({ automatic: true });
      expect(send.mock.calls).toEqual([[automatic], [automatic]]);
    });

    it("an automatic rollout halts at the first non-success, and the halt holds across hourly runs", async () => {
      pollAnswersFor[serverId("2")] = [failure];

      await rollOut(null, "automatic");

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("1"), serverId("2")]);
      expect((await rows()).map(({ trigger, requested_by_user_id: user }) => [trigger, user]))
        .toEqual([["automatic", null], ["automatic", null], ["automatic", null]]);
      expect(await outcomes()).toEqual({ "1": ["succeeded", null], "2": ["failed", null], "3": ["skipped", "stopped"] });

      frame = runtimeViewFixture({ machines: [server("1", "web-1", "0.2.2"), server("2", "web-2", "0.2.1"), server("3", "web-3", "0.2.1")] });
      requests = [];
      const next = await rollOut(null, "automatic");
      await rollOut(null, "automatic");

      expect(next.result).toEqual({ results: [] });
      expect(requests).toEqual([]);
      expect(await rows()).toHaveLength(3);
    });

    it("an attempt whose request was never answered halts the release it expected, and is closed once", async () => {
      requestAnswer = "unreachable";
      await rollOut(null, "automatic");

      expect(await outcomes()).toEqual({ "1": ["running", null], "2": ["queued", null], "3": ["queued", null] });
      expect(await rows()).toContainEqual(expect.objectContaining({ outcome: "running", target_version: "0.2.2" }));
      await harness.pool.query("update server_upgrade_attempt set started_at = now() - interval '21 minutes'");
      expect((await schedule()).result).toMatchObject({ closed: 1 });
      expect(await outcomes()).toEqual({ "1": ["unknown", null], "2": ["skipped", "stopped"], "3": ["skipped", "stopped"] });
      requestAnswer = { outcome: "accepted" };
      requests = [];
      await rollOut(null, "automatic");
      expect((await schedule()).result).toMatchObject({ closed: 0 });

      expect(requests).toEqual([]);
      expect(await rows()).toContainEqual(expect.objectContaining({ outcome: "unknown", target_version: "0.2.2" }));
      expect(await inbox()).toMatchObject([{ title: "web-1 may not have upgraded to 0.2.2", resource_id: serverId("1") }]);
      expect(captured.map(({ event, properties }) => [event, properties?.["to_version"]])).toEqual([["server_upgrade_unknown", "0.2.2"]]);
    });

    it("a newer release lifts the halt", async () => {
      // Its own release line, so the pointer this test moves stays out of the other tests' pointer cache.
      published = "1.0.1";
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "1.0.0"), server("2", "web-2", "1.0.0"), server("3", "web-3", "1.0.0")] });
      pollAnswersFor[serverId("2")] = [failure];
      await rollOut(null, "automatic");
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "1.0.1"), server("2", "web-2", "1.0.0"), server("3", "web-3", "1.0.0")] });
      pollAnswersFor = {};
      requests = [];
      await rollOut(null, "automatic");
      expect(requests).toEqual([]);

      published = "1.0.2";
      // Past Cloud's few minutes of pointer cache.
      const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now() + 6 * 60_000);
      await rollOut(null, "automatic");
      clock.mockRestore();

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("1"), serverId("2"), serverId("3")]);
    });

    it("an automatic rollout waits 72 hours after a release is published; a manual Upgrade doesn't", async () => {
      // Its own release line, so this pointer and release date stay out of the other tests' caches.
      published = "5.0.1";
      const now = Date.now();
      publishedAt.set("5.0.1", new Date(now).toISOString());
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "5.0.0"), server("2", "web-2", "5.0.0")] });

      await rollOut(null, "automatic");
      expect(requests).toEqual([]);
      expect(release).toHaveBeenCalledWith("https://api.github.com/repos/getployz/ployz/releases/tags/v5.0.1", expect.anything());

      await rollOut(serverId("1"));
      expect(requests.map(({ machine }) => machine)).toEqual([serverId("1")]);
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "5.0.1"), server("2", "web-2", "5.0.0")] });
      requests = [];

      const clock = vi.spyOn(Date, "now").mockReturnValue(now + 71 * 60 * 60_000);
      onTestFinished(() => clock.mockRestore());
      await rollOut(null, "automatic");
      expect(requests).toEqual([]);
      clock.mockReturnValue(now + 72 * 60 * 60_000);
      await rollOut(null, "automatic");

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("2")]);
    });

    it("AUTOMATIC_UPGRADE_RELEASE_AGE_HOURS=0 takes a release as soon as it's out, without reading its date", async () => {
      releaseAgeHours = "0";
      published = "6.0.1";
      publishedAt.set("6.0.1", new Date().toISOString());
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "6.0.0")] });
      release.mockClear();

      await rollOut(null, "automatic");

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("1")]);
      expect(release.mock.calls.map(([url]) => String(url))).not.toContainEqual(expect.stringContaining("api.github.com"));
    });

    it("an automatic rollout upgrades nothing while the release's date can't be read", async () => {
      published = "7.0.1";
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "7.0.0")] });
      release.mockImplementationOnce(async () => new Response("v7.0.1\n")).mockImplementationOnce(async () => new Response(null, { status: 503 }));

      await rollOut(null, "automatic");

      expect(requests).toEqual([]);
    });

    it("a successful manual Upgrade of the halted release lifts the halt", async () => {
      await halt();
      await rollOut(serverId("2"));
      frame = runtimeViewFixture({ machines: [server("1", "web-1", "0.2.2"), server("2", "web-2", "0.2.2"), server("3", "web-3", "0.2.1")] });
      requests = [];

      await rollOut(null, "automatic");

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("3")]);
    });

    it("a manual Upgrade of the rest still runs while halted", async () => {
      await halt();

      await rollOut(null);

      expect(requests.map(({ machine }) => machine)).toEqual([serverId("2"), serverId("3")]);
    });

    it("an Organization on Beta requests beta; on Stable again, Servers ahead of the stable pointer are left alone", async () => {
      // Its own release line, so the pointers this test sets stay out of the other tests' pointer cache.
      published = "3.0.0";
      publishedBeta = "3.0.1-beta.1";
      const beta = { outcome: "succeeded", version: publishedBeta, target: publishedBeta } as const;
      requestAnswer = { outcome: "accepted", target: publishedBeta };
      pollAnswers = [beta];
      frame = runtimeViewFixture({ machines: [
        server("1", "web-1", "3.0.0"), server("2", "web-2", "3.0.0"), server("3", "web-3", "3.0.0-beta.2", { membership: "down" }),
      ] });
      await runEffect(setServerUpgradeSettings(organizationId, { channel: "beta" }));

      await rollOut(null, "automatic");

      expect(requests.map(({ machine, release: channel }) => [machine, channel])).toEqual([[serverId("1"), "beta"], [serverId("2"), "beta"]]);
      expect((await rows()).map(({ channel, target_version: target }) => [channel, target])).toEqual(Array(2).fill(["beta", publishedBeta]));
      expect(captured.map(({ properties }) => properties?.["channel"])).toEqual(["beta", "beta"]);

      expect(await runEffect(setServerUpgradeSettings(organizationId, { channel: "stable" })))
        .toEqual({ id: organizationId, automatic: false, channel: "stable" });
      frame = runtimeViewFixture({ machines: [
        server("1", "web-1", publishedBeta), server("2", "web-2", publishedBeta), server("3", "web-3", "3.0.0-beta.2"),
      ] });
      requests = [];
      requestAnswer = { outcome: "accepted" };
      pollAnswers = [{ outcome: "succeeded", version: "3.0.0" }];

      await rollOut(null, "automatic");

      expect(requests.map(({ machine, release: channel }) => [machine, channel])).toEqual([[serverId("3"), "stable"]]);
    });

    it("credits automatic attempts to the Organization's system person, and manual ones to who clicked", async () => {
      await rollOut(serverId("1"), "automatic");
      await rollOut(serverId("2"));

      expect(captured.map(({ userId: distinctId, organizationId: group }) => [distinctId, group])).toEqual([
        [`system:${organizationId}`, organizationId],
        [userId, organizationId],
      ]);
      expect(identified).toEqual([[`system:${organizationId}`, { name: "Acme (system)", is_system: true }]]);
    });

    it("the hourly run closes an attempt still running after twenty minutes as unknown, and sends its event once", async () => {
      await harness.pool.query(`
        insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, stage, inngest_run_id, started_at)
        values
          ('${organizationId}', '${serverId("1")}', '${"b".repeat(32)}', 'automatic', 'stable', '0.2.1', 'restarting', 'run-1', now() - interval '21 minutes'),
          ('${organizationId}', '${serverId("2")}', '${"c".repeat(32)}', 'automatic', 'stable', '0.2.1', 'restarting', 'run-2', now() - interval '5 minutes');
      `);

      expect((await schedule()).result).toMatchObject({ closed: 1 });
      expect((await schedule()).result).toMatchObject({ closed: 0 });

      expect((await rows()).map(({ attempt_id: id, outcome, stage }) => [id, outcome, stage])
        .sort(([left], [right]) => String(left).localeCompare(String(right)))).toEqual([
        ["b".repeat(32), "unknown", "restarting"],
        ["c".repeat(32), "running", "restarting"],
      ]);
      expect(captured).toEqual([expect.objectContaining({
        userId: `system:${organizationId}`,
        event: "server_upgrade_unknown",
        properties: expect.objectContaining({ trigger: "automatic", stage: "restarting" }),
      })]);
    });

    describe("failure mail", () => {
      const otherUserId = "00000000-0000-4000-8000-000000000c03";
      /** Each `mail/send` event queued, as recipient, key, subject and plain text. */
      const mails = () => send.mock.calls.flatMap(([event]) => [event].flat())
        .filter((event) => event.name === "mail/send")
        .map((event) => ({
          to: event.data["to"],
          id: event.id,
          subject: event.data["subject"],
          text: String(event.data["text"]),
        }));

      beforeEach(async () => {
        await harness.pool.query(`
          insert into "user" (id, email, name) values ('${otherUserId}', 'other@example.com', 'Other');
          insert into member (id, organization_id, user_id, role, created_at)
          values (gen_random_uuid(), '${organizationId}', '${otherUserId}', 'member', now());
        `);
      });

      it("an automatic rollout that fails mails every member once, naming the Server, its versions, stage and error", async () => {
        pollAnswersFor[serverId("2")] = [failure];

        await rollOut(null, "automatic");

        const queued = mails();
        expect(new Set(queued.map(({ to }) => to))).toEqual(new Set(["member@example.com", "other@example.com"]));
        expect(queued).toHaveLength(2);
        const runIds = new Set(queued.map(({ id }) => /^mail-upgrade-rollout:(.+):[^:]+$/u.exec(id ?? "")?.[1]));
        expect(runIds.size).toBe(1);
        const [runId] = [...runIds];
        expect(new Set(queued.map(({ id }) => id))).toEqual(new Set([`mail-upgrade-rollout:${runId}:${userId}`, `mail-upgrade-rollout:${runId}:${otherUserId}`]));
        expect(queued[0]?.subject).toBe("web-2 didn't upgrade to 0.2.2");
        expect(queued[0]?.text).toContain("web-2: Rolled back to 0.2.1");
        expect(queued[0]?.text).toContain(`View server: https://cloud.example.com/cloud/acme/~/servers/${serverId("2")}`);
        expect(queued[0]?.text).not.toContain("web-1");
      });

      it("an automatic attempt that ends unknown mails it as unknown with the last stage seen", async () => {
        frame = runtimeViewFixture({ machines: [server("1", "web-1", "0.2.1")] });
        pollAnswers = [running("activating"), "unreadable"];
        outliveAfterPolls = 3;

        await rollOut(null, "automatic");

        const queued = mails();
        expect(queued).toHaveLength(2);
        expect(queued[0]?.text).toContain("web-1: Stopped reporting partway through");
      });

      it("an automatic rollout that succeeds mails nobody", async () => {
        await rollOut(null, "automatic");

        expect(requests).toHaveLength(3);
        expect(mails()).toEqual([]);
      });

      it("a manual Upgrade that fails mails every member too, without the automatic halt", async () => {
        pollAnswersFor[serverId("2")] = [failure];

        await rollOut(serverId("2"));

        const queued = mails();
        expect(queued).toHaveLength(2);
        expect(queued[0]?.subject).toBe("web-2 didn't upgrade to 0.2.2");
        expect(queued[0]?.text).toContain("Ployz stopped the upgrade in Acme.");
        expect(queued[0]?.text).not.toContain("Automatic upgrades skip");
      });

      it("a Server that never started its upgrade mails nobody; the Inbox says so", async () => {
        requestAnswerFor[serverId("1")] = "busy";

        await rollOut(serverId("1"));

        expect(mails()).toEqual([]);
        expect(await inbox()).toHaveLength(1);
      });

      it("skips a member who chose None for failed upgrades", async () => {
        await harness.pool.query(`
          insert into notification_preference (user_id, type, channel) values ('${otherUserId}', 'upgrade-failed', 'none');
        `);
        pollAnswersFor[serverId("2")] = [failure];

        await rollOut(null, "automatic");

        expect(mails().map(({ to }) => to)).toEqual(["member@example.com"]);
      });

      it("a retried mail step queues the same key per member, so each gets one email", async () => {
        pollAnswersFor[serverId("2")] = [failure];
        const memo = new Map<string, Promise<object | undefined>>();
        const step = {
          run: (id: string, handler: () => Promise<object | undefined>) => {
            const memoized = memo.get(id) ?? handler();
            memo.set(id, memoized);
            return memoized;
          },
          sleep: async () => undefined,
          sendEvent: async () => ({ ids: [] }),
        };
        const event = { data: { organizationId, machineId: null, trigger: "automatic", userId: null } };

        await executeRollOutServerUpgrade({ event, step: asTestDouble<Parameters<typeof executeRollOutServerUpgrade>[0]["step"]>()(step), runId: "run-1" }, runEffect);
        memo.delete("mail-upgrade-failures");
        await executeRollOutServerUpgrade({ event, step: asTestDouble<Parameters<typeof executeRollOutServerUpgrade>[0]["step"]>()(step), runId: "run-1" }, runEffect);

        const keys = mails().map(({ id }) => id);
        expect(keys).toHaveLength(4);
        expect(new Set(keys)).toEqual(new Set([`mail-upgrade-rollout:run-1:${userId}`, `mail-upgrade-rollout:run-1:${otherUserId}`]));
        expect(requests).toHaveLength(2);
      });

      it("a cancelled automatic run mails its attempt as unknown, named from the Runtime Watch", async () => {
        await harness.pool.query(`
          insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, target_version, stage, inngest_run_id, started_at)
          values ('${organizationId}', '${serverId("2")}', '${"b".repeat(32)}', 'automatic', 'stable', '0.2.1', '0.2.2', 'restarting', 'run-9', now());
        `);

        await new InngestTestEngine({
          function: createCancelServerUpgrade(new Inngest({ id: "test" }), runEffect),
          events: [{ name: "inngest/function.cancelled", data: { function_id: "test-roll-out-server-upgrade", run_id: "run-9" } }],
        }).execute();

        const queued = mails();
        expect(new Set(queued.map(({ id }) => id))).toEqual(new Set([`mail-upgrade-rollout:run-9:${userId}`, `mail-upgrade-rollout:run-9:${otherUserId}`]));
        expect(queued[0]?.text).toContain("web-2: Stopped reporting partway through");
      });

      it("the hourly sweep mails an automatic attempt it closes for a lost run", async () => {
        await harness.pool.query(`
          insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, target_version, stage, inngest_run_id, started_at)
          values ('${organizationId}', '${serverId("3")}', '${"b".repeat(32)}', 'automatic', 'stable', '0.2.1', '0.2.2', 'activating', 'run-7', now() - interval '21 minutes');
        `);

        expect((await schedule()).result).toMatchObject({ closed: 1 });

        const queued = mails();
        expect(new Set(queued.map(({ id }) => id))).toEqual(new Set([`mail-upgrade-rollout:run-7:${userId}`, `mail-upgrade-rollout:run-7:${otherUserId}`]));
        expect(queued[0]?.text).toContain("web-3: Stopped reporting partway through");
      });

      it("the hourly sweep mails no attempt whose run never claimed it, since unclaimed attempts share no Rollout", async () => {
        await harness.pool.query(`
          insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, target_version, inngest_run_id, started_at)
          values ('${organizationId}', '${serverId("3")}', '${"d".repeat(32)}', 'manual', 'stable', '0.2.1', '0.2.2', '', now() - interval '21 minutes');
        `);

        expect((await schedule()).result).toMatchObject({ closed: 1 });

        expect(mails()).toEqual([]);
      });

      it("a sweep retried after its send failed mails the Rollout it already closed", async () => {
        await harness.pool.query(`
          insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, target_version, stage, outcome, inngest_run_id, started_at, ended_at)
          values ('${organizationId}', '${serverId("3")}', '${"c".repeat(32)}', 'automatic', 'stable', '0.2.1', '0.2.2', 'activating', 'unknown', 'run-8', now() - interval '25 minutes', now() - interval '1 minute');
        `);

        expect((await schedule()).result).toMatchObject({ closed: 0 });

        expect(new Set(mails().map(({ id }) => id))).toEqual(new Set([`mail-upgrade-rollout:run-8:${userId}`, `mail-upgrade-rollout:run-8:${otherUserId}`]));
      });
    });
  });

  it("a cancelled run closes its attempt as unknown, once", async () => {
    await harness.pool.query(`
      insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, stage, inngest_run_id, started_at)
      values ('${organizationId}', '${machineId}', '${"b".repeat(32)}', 'manual', 'stable', '0.2.1', 'restarting', 'run-1', now());
    `);
    const cancel = () => new InngestTestEngine({
      function: createCancelServerUpgrade(new Inngest({ id: "test" }), runEffect),
      events: [{ name: "inngest/function.cancelled", data: { function_id: "test-roll-out-server-upgrade", run_id: "run-1" } }],
    }).execute();

    expect((await cancel()).result).toEqual({ closed: 1 });
    expect((await cancel()).result).toEqual({ closed: 0 });
    expect(await rows()).toMatchObject([{ outcome: "unknown", stage: "restarting" }]);
    expect(captured.map(({ event }) => event)).toEqual(["server_upgrade_unknown"]);
  });

  it("the cancel handler leaves attempts alone when another function's run is cancelled", async () => {
    await harness.pool.query(`
      insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, inngest_run_id, started_at)
      values ('${organizationId}', '${machineId}', '${"b".repeat(32)}', 'manual', 'stable', '0.2.1', 'run-1', now());
    `);
    const output = await new InngestTestEngine({
      function: createCancelServerUpgrade(new Inngest({ id: "test" }), runEffect),
      events: [{ name: "inngest/function.cancelled", data: { function_id: "test-drain-server", run_id: "run-1" } }],
    }).execute();

    expect(output.result).toEqual({ skipped: true });
    expect(await rows()).toMatchObject([{ outcome: "running" }]);
  });

  it("onFailure closes the failed run's running attempts as unknown, once, and no other run's", async () => {
    const worker = createRollOutServerUpgrade(new Inngest({ id: "test" }), runEffect);
    await harness.pool.query(`
      insert into server_upgrade_attempt (organization_id, machine_id, attempt_id, trigger, channel, from_version, stage, inngest_run_id, started_at)
      values ('${organizationId}', '${machineId}', '${"b".repeat(32)}', 'manual', 'stable', '0.2.1', 'restarting', 'run-1', now()),
             ('${organizationId}', '${machineId}', '${"c".repeat(32)}', 'manual', 'stable', '0.2.1', null, 'run-2', now());
    `);

    const fail = (runId: string) => invokeOnFailure(worker, runId, {
      name: "server/upgrade.requested",
      data: { organizationId, machineId, trigger: "manual", userId },
    });
    await fail("run-1");
    await fail("run-1");

    expect(Object.fromEntries((await rows()).map(({ attempt_id: id, outcome, stage }) => [id[0], [outcome, stage]]))).toEqual({
      b: ["unknown", "restarting"],
      c: ["running", null],
    });
    expect(captured.map(({ event }) => event)).toEqual(["server_upgrade_unknown"]);
  });

  describe("`server upgrade` from the CLI", () => {
    const requestCli = (key: string | null = null) => runEffect(admitOperation(
      organizationId,
      { tool: "server_upgrade", key, body: { machineId } },
      planCliServerUpgrade({ organizationId, userId }, { machineId, channel: undefined }),
    ));
    const readCli = (attemptId: string) => runEffect(readCliServerUpgrade(organizationId, attemptId));
    const rollOutSent = () => {
      const [event] = send.mock.lastCall ?? [];
      return rollOutRequested((event as { data: ServerUpgradeRequestedEventData }).data);
    };
    const requested = async (key: string | null = null) => {
      const answer = await requestCli(key);
      if (!answer.ok) throw new Error(answer.refusal.message);
      return answer.id;
    };

    // Catches a CLI upgrade stored under the name Cloud kept before a rename reached it, not the one the CLI resolved.
    it("names its run by the Server's name in the frame while Cloud still keeps its old one", async () => {
      await keep("old");

      await requested();

      expect(await runNames()).toEqual(["upgrade web-1"]);
    });

    it("reads running from its request on, and the run claims and settles that attempt", async () => {
      const id = await requested();
      expect(await readCli(id)).toEqual({ state: "running" });

      await rollOutSent();

      expect(requests).toEqual([{ machine: machineId, attemptId: id, release: "stable" }]);
      expect(await readCli(id)).toEqual({ state: "finished", outcome: "succeeded", from_version: "0.2.1", target_version: "0.2.2", message: null });
      const claimed = await harness.pool.query("select inngest_run_id from server_upgrade_attempt");
      expect(claimed.rows).toEqual([{ inngest_run_id: expect.stringMatching(/.+/u) }]);
    });

    it("joins the attempt already running on the Server instead of queueing one its run would find busy", async () => {
      const first = await requested();

      expect(await requested()).toBe(first);
      expect(send).toHaveBeenCalledTimes(1);
    });

    it("ends at once, saying why, when its run finds the Server busy, building or gone", async () => {
      requestAnswer = "busy";
      const busy = await requested();
      expect((await rollOutSent()).result).toEqual({ results: [{ machineId, kind: "skipped", reason: "busy" }] });
      expect(await readCli(busy)).toEqual({
        state: "ended", code: "busy", message: "Server web-1 was busy with a build or another upgrade, so it took no upgrade.",
      });

      const building = await requested();
      const observed = frame.machines[0];
      if (observed) observed.machine.runtime.running_builds = 1;
      expect((await rollOutSent()).result).toEqual({ results: [{ machineId, kind: "skipped", reason: "busy" }] });
      expect(await readCli(building)).toEqual({ state: "ended", code: "busy", message: "Server web-1 was busy with a build or another upgrade, so it took no upgrade." });
      expect((await rows()).map(({ outcome }) => outcome)).toEqual(["skipped", "skipped"]);
    });

    it("refuses unavailable, writing and sending nothing, for a Server that can't take an Upgrade now", async () => {
      const observed = frame.machines[0];
      if (observed) observed.machine.runtime.running_builds = 1;

      expect(await requestCli()).toEqual({
        ok: false,
        refusal: { code: "unavailable", message: "This Server is offline or busy with a build, so it can't upgrade now. Try again once it's online and idle.", details: null },
      });
      expect(send).not.toHaveBeenCalled();
      expect(await rows()).toEqual([]);
    });

    it("reads unknown once its attempt outlives the observation limit, and a new request starts its own", async () => {
      const stale = await requested();
      await harness.pool.query("update server_upgrade_attempt set started_at = started_at - interval '20 minutes'");

      expect(await readCli(stale)).toMatchObject({ state: "finished", outcome: "unknown" });
      expect(await requested()).not.toBe(stale);
    });

    it("keeps its attempt and leaves its event for the sweep when the send fails", async () => {
      send.mockRejectedValueOnce(new Error("Inngest is down"));

      const id = await requested();
      expect(await readCli(id)).toEqual({ state: "running" });
      const outbox = await harness.pool.query("select event_id, sent_at from operation_outbox");
      expect(outbox.rows).toEqual([{ event_id: `server-upgrade-${id}`, sent_at: null }]);
    });

    it("answers a replayed request key with its first attempt, even after that attempt ended, and sends nothing new", async () => {
      const id = await requested("lost-reply-1");
      await rollOutSent();
      expect(await readCli(id)).toMatchObject({ state: "finished", outcome: "succeeded" });

      expect(await requested("lost-reply-1")).toBe(id);
      expect(send).toHaveBeenCalledTimes(1);
      expect(requests).toHaveLength(1);
      expect((await rows()).map((row) => row.attempt_id)).toEqual([id]);
    });
  });

  describe("Upgrade every Server behind, by request key", () => {
    const behind = (key: string) => runEffect(upgradeBehind(admin(), "stable", { key, approved: null }));

    it("answers a resent key with the Rollout it queued, even after it ended or the channel moved, and queues another only for a new key", async () => {
      const first = await behind("rollout-1");
      expect(first).toMatchObject({ ok: true, value: { channel: "stable", servers: [{ id: machineId, name: "web-1" }] } });
      const [event] = send.mock.lastCall ?? [];
      await rollOutRequested((event as { data: ServerUpgradeRequestedEventData }).data);
      await harness.pool.query(`insert into organization_server_upgrades (organization_id, channel) values ('${organizationId}', 'beta')`);

      expect(await behind("rollout-1")).toEqual(first);
      expect(send).toHaveBeenCalledTimes(1);
      await harness.pool.query(`delete from organization_server_upgrades where organization_id = '${organizationId}'`);

      const other = await behind("rollout-2");
      expect(other).toMatchObject({ ok: true, value: { servers: [{ id: machineId }] } });
      expect(other.ok && first.ok && other.value.servers[0]?.attempt).not.toBe(first.ok && first.value.servers[0]?.attempt);
      expect(send).toHaveBeenCalledTimes(2);
    });
  });

  it("an admin can Upgrade one Server or every Server behind, and a member reads each Server's latest attempt", async () => {
    await harness.pool.query(`update member set role = 'admin' where user_id = '${userId}'`);
    expect(await upgrade(machineId)).toEqual({ ok: true });
    expect(await rows()).toMatchObject([{ outcome: "running", trigger: "manual", requested_by_user_id: userId }]);
    const [event] = send.mock.lastCall ?? [];
    expect(event).toMatchObject({ name: "server/upgrade.requested", data: { organizationId, machineId, trigger: "manual", userId } });

    await rollOutRequested((event as { data: ServerUpgradeRequestedEventData }).data);
    await harness.pool.query(`update member set role = 'member' where user_id = '${userId}'`);
    expect(await runEffect(listLatestServerUpgrades({ userId }, { organizationSlug: "acme" }))).toEqual({
      servers: {
        [machineId]: {
          attemptId: requests[0]?.attemptId,
          outcome: "succeeded",
          stage: null,
          error: null,
          fromVersion: "0.2.1",
          targetVersion: "0.2.2",
          skipped: null,
          run: expect.any(String),
          startedAt: expect.any(String),
        },
      },
    });
  });

  it("refuses an Upgrade of a Server that isn't online and idle at the click, recording nothing", async () => {
    await harness.pool.query(`update member set role = 'admin' where user_id = '${userId}'`);
    const observed = frame.machines[0];
    if (observed) observed.machine.runtime.running_builds = 1;

    expect(await upgrade(machineId)).toMatchObject({
      ok: false, refusal: { code: "unavailable" },
    });
    expect(await rows()).toEqual([]);
    expect(send).not.toHaveBeenCalled();
  });
});
