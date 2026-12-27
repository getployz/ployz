import { randomUUID } from "node:crypto";
import type { Drive, DriveReport, JsonValue, PatchEdit, PushRule } from "@ployz/sdk";
import { Effect } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { SHIP_TOOLS } from "#/modules/agent/ship-tools.server";
import { shipsCliRoutes } from "#/modules/agent/ships.cli.server";
import type { CliCall } from "#/modules/commands/cli-call.server";
import { closeLostDrive } from "#/modules/driver/branch-ship.server";
import { handOffSignedPlan, runDrive } from "#/modules/driver/drive.server";
import type { driveRequested } from "#/modules/driver/driver.events";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GithubApi } from "#/modules/github/github-observation.api";
import { linkGithubInstallation, upsertCachedGithubRepositories } from "#/modules/github/github.repository";
import type { AgentCaller } from "#/modules/identity/actor";
import { InngestClient } from "#/modules/inngest/client";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { fakeGithubApiBy, fakeGithubAuthority } from "#/test/fake-github";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness } from "#/test/postgres";

type Asked = ReturnType<typeof driveRequested.create>;
type Ended = DriveReport["deploys"][number]["ended"];

const REPOSITORY = 42;
const HEAD = "b".repeat(40);
const [shop, ada, eve] = [randomUUID(), randomUUID(), randomUUID()];
const rule = (namespace: string, services: string[], branch = "main"): PushRule =>
  asTestDouble<PushRule>()({ rule: `rule-${namespace}-${branch}`, namespace, source: { repository_id: REPOSITORY, branch }, services });

const inngest = new Inngest({ id: "ship-tools-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
let harness: Awaited<ReturnType<typeof startPostgresTestHarness>>;
let rules: PushRule[] = [];

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
  await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com'),($2,'Eve','eve@example.com')", [ada, eve]);
  await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'member')", [ada, shop]);
  await harness.pool.query("insert into github_installation(installation_id,account_login,account_type) values(7,'acme','Organization')");
  await harness.runEffect(linkGithubInstallation({ organizationId: shop, installationId: 7, connectedByUserId: null, connectedGithubLogin: "ada" }));
  await harness.runEffect(upsertCachedGithubRepositories({ installationId: 7, syncedAt: new Date(), repositories: [{
    id: REPOSITORY, name: "web", full_name: "acme/web", default_branch: "main", private: true, html_url: "https://github.com/acme/web", repo_updated_at: new Date().toISOString(),
  }] }));
});
afterAll(() => harness.stop());
beforeEach(async () => {
  send.mockClear();
  rules = [rule("shop--production", ["web", "worker"])];
  await harness.pool.query("truncate branch_ship, service_pick, operation_outbox");
});

const github = fakeGithubApiBy((request): JsonValue | undefined => {
  if (request.path === `/repositories/${REPOSITORY}/collaborators/ada/permission`) return { permission: "admin" };
  return request.path.startsWith("/repos/acme/web/git/ref/") ? { ref: "refs/heads/main", object: { type: "commit", sha: HEAD } } : undefined;
});
const drives: Drive[] = [];
const servers = (deploy: () => Effect.Effect<Ended>) => asTestDouble<OrganizationRuntimeService>()({
  open: () => Effect.succeed({
    status: "connected" as const,
    connected: asTestDouble<ConnectedRuntimeClient>()({
      pushRules: () => Effect.sync(() => rules),
      drive: (asked: Drive) => Effect.map(Effect.suspend(() => { drives.push(asked); return deploy(); }),
        (ended) => ({ rules: [], deploys: rules.map(({ rule: id, namespace }) => ({ rule: id, namespace, ended })) })),
    }),
  }),
});

const call = async (name: "service_ship" | "service_ship_status", service = "web", userId = ada) => {
  const caller: AgentCaller = {
    userId, organization: { id: shop, slug: "shop" }, credential: { kind: "oauth", id: "grant", client: null }, role: "member", support: null, via: "agent",
  };
  const tool = SHIP_TOOLS.find((found) => found.name === name);
  if (tool === undefined) throw new Error(`No tool ${name}.`);
  const outcome = await harness.runEffect(tool.run(caller, { namespace: "shop--production", service }, new URL("https://cloud.example.com")).pipe(
    Effect.provideService(OrganizationRuntime, servers(() => Effect.die("an ask drives nothing"))),
    Effect.provideService(InngestClient, inngest),
  ));
  return outcome.ok ? outcome.value : outcome.refusal;
};
const asked = () => send.mock.calls.map(([event]) => event as Asked);
const lastAsk = () => {
  const event = asked().at(-1);
  if (event === undefined) throw new Error("Nothing was asked for.");
  return event;
};
const drive = ({ data }: Asked, deploy: () => Effect.Effect<Ended>) => harness.runEffect(runDrive(shop, data.ask, data.key).pipe(
  Effect.provideService(GithubApi, github.service),
  Effect.provideService(GithubAuthority, fakeGithubAuthority().service),
  Effect.provideService(OrganizationRuntime, servers(deploy)),
));
const deployed = (type: "success" | "failed", services: Record<string, string>, more: Partial<Extract<Ended, { status: "deployed" }>> = {}) => asTestDouble<Ended>()({
  status: "deployed", partial: [], unreached: [], left_behind: [], ...more,
  outcome: { type, completed: [], services: Object.entries(services).map(([service, result]) => ({ service, result })) },
} as Partial<Ended>);

it("asks for nothing where no signed rule covers the Service, more than one branch ships it, or the caller isn't a member", async () => {
  rules = [rule("shop--staging", ["web"]), rule("shop--production", ["worker"])];
  expect(await call("service_ship")).toMatchObject({ code: "approval_required", message: expect.stringContaining("A person has to approve") });
  rules = [rule("shop--production", ["web"]), rule("shop--production", ["web"], "dev")];
  expect(await call("service_ship")).toMatchObject({ code: "conflict", message: expect.stringContaining("main, dev") });
  rules = [rule("shop--production", ["web"])];
  for (const name of ["service_ship", "service_ship_status"] as const) expect(await call(name, "web", eve)).toHaveProperty("code");
  expect(send).not.toHaveBeenCalled();
  expect(await call("service_ship_status")).toMatchObject({ state: "unknown" });
});

it("builds for the CLI that asks, and tells it how that goes", async () => {
  const cli = async (method: "GET" | "POST", service: string) => {
    const caller = { userId: ada, organization: { id: shop, slug: "shop" }, credential: { kind: "session", id: "device" }, role: "member", support: null, via: "cli" } as const;
    const request = new Request(`https://cloud.example.com/api/cli/ships/shop--production?service=${service}`, { method });
    return await harness.runEffect(shipsCliRoutes[`${method} ships/:id`](asTestDouble<CliCall>()({ caller, request, id: "shop--production" })).pipe(
      Effect.provideService(OrganizationRuntime, servers(() => Effect.die("an ask drives nothing"))),
      Effect.provideService(InngestClient, inngest),
    ));
  };
  expect(await cli("GET", "web")).toEqual({ state: "unknown", commit: null, reason: null });
  expect(await cli("POST", "web")).toEqual({ state: "waiting", commit: null, reason: null });
  await drive(lastAsk(), () => Effect.succeed({ status: "refused", message: "web didn't build: no Dockerfile" }));
  expect(await cli("GET", "web")).toEqual({ state: "failed", commit: HEAD, reason: "web didn't build: no Dockerfile" });
  expect(await cli("POST", "unruled")).toHaveProperty("status", 409);
});

it("joins the ask that waits, and lets one more wait behind a build that already read the branch", async () => {
  for (let ask = 0; ask < 10; ask += 1) expect(await call("service_ship", ask % 2 === 0 ? "web" : "worker")).toMatchObject({ state: "waiting" });
  expect(asked().map(({ data }) => data.ask)).toMatchObject([{ kind: "head", repositoryId: REPOSITORY, branch: "main" }]);

  await drive(lastAsk(), () => Effect.promise(async () => {
    expect(await call("service_ship_status")).toMatchObject({ state: "building", commit: HEAD, repository: "acme/web", branch: "main" });
    for (let ask = 0; ask < 10; ask += 1) expect(await call("service_ship")).toMatchObject({ state: "waiting", last: { state: "building", commit: HEAD } });
    return deployed("success", { web: "new", worker: "new" });
  }));
  expect(asked()).toHaveLength(2);
  const time = expect.stringMatching(/^\d{4}-\d\d-\d\dT/);
  expect(await call("service_ship_status")).toMatchObject({ state: "waiting", at: time, last: { state: "live", commit: HEAD, at: time } });
  await drive(lastAsk(), () => Effect.succeed({ status: "unchanged", left_behind: [] }));
  expect(await call("service_ship_status")).toMatchObject({ state: "unchanged", commit: HEAD });
});

it("keeps a Service a person rolled back on what they picked until a push sent after it", async () => {
  const clock = Date.now();
  const landed = () => Effect.succeed(deployed("success", { web: "new", worker: "new" }));
  const run = async (ask: Asked["data"]["ask"]) => {
    await drive(asTestDouble<Asked>()({ data: asTestDouble<Asked["data"]>()({ key: randomUUID(), ask }) }), landed);
    const ran = drives.at(-1);
    return ran?.kind === "push" ? ran.only : undefined;
  };
  const shipped = (edit: PatchEdit) => JSON.stringify({ namespace: "shop--production", services: { ["a".repeat(32)]: { edit: { name: "web", edits: [edit] } } } });
  const signed = (edit: PatchEdit, handedAt: number) =>
    run({ kind: "signed", namespace: "shop--production", specs: [], versions: [], shipped: shipped(edit), handedAt });
  const push = (sentAt: number) => run({ kind: "push", installationId: 7, repositoryId: REPOSITORY, repository: "acme/web", branch: "main", commit: HEAD, sentAt });
  const workerAlone = { "shop--production": ["worker"] };

  await signed({ var: { key: "A", from: null, to: "b" } }, clock);
  expect(await push(clock - 1)).toBeUndefined();
  await signed({ image: { from: "web:2", to: "web:1" } }, clock);
  // It waited behind another build when the person rolled back.
  expect(await push(clock - 1)).toEqual(workerAlone);
  expect(await call("service_ship_status")).toMatchObject({ state: "unchanged", message: expect.stringContaining("The next push ships") });
  expect(await call("service_ship_status", "worker")).toMatchObject({ state: "live" });
  expect(await run({ kind: "head", repositoryId: REPOSITORY, branch: "main" })).toEqual(workerAlone);
  expect(await push(clock + 1)).toBeUndefined();
  expect(await call("service_ship_status")).toMatchObject({ state: "live" });

  const rollBack = () => signed({ image: { from: "web:2", to: "web:1" } }, Date.now());
  const turnedOn = () => run({ kind: "head", repositoryId: REPOSITORY, branch: "main", services: [{ namespace: "shop--production", service: "web" }] });
  await rollBack();
  await harness.runEffect(handOffSignedPlan({ userId: ada }, {
    organizationId: shop, key: "k".repeat(16), namespace: "shop--production", specs: [], versions: [], rules: [{}],
    builds: [{ repositoryId: REPOSITORY, branch: "main", services: ["web"] }],
  }).pipe(Effect.provideService(InngestClient, inngest)));
  expect(await turnedOn()).toEqual({ "shop--production": ["web"] });
  await rollBack();
  expect(await turnedOn()).toEqual({});
});

it("ships only the Services it was asked for, and leaves their neighbours' code alone", async () => {
  await call("service_ship");
  await drive(lastAsk(), () => Effect.succeed(deployed("success", { web: "new" })));
  expect(drives.at(-1)).toMatchObject({ only: { "shop--production": ["web"] } });
});

it("says how the drive left each Service, and never calls one live that may not be", async () => {
  const cases: ReadonlyArray<readonly [Ended, string, string, string]> = [
    [deployed("success", { web: "new", worker: "updated" }), "live", "live", "went live"],
    [{ status: "refused", message: "web didn't build: exit code 1" }, "failed", "failed", "web didn't build: exit code 1"],
    [{ status: "refused", message: `web didn't build: \0${"🚀".repeat(1024)}` }, "failed", "failed", "web didn't build: 🚀"],
    [deployed("failed", { web: "old", worker: "new" }, { stopped_by: "web: failed its healthcheck" }), "failed", "live", "web: failed its healthcheck"],
    [deployed("failed", {}, { stopped_by: "deploy cancelled" }), "failed", "failed", "deploy cancelled"],
    [deployed("success", { web: "unconfirmed", worker: "newer" }), "unknown", "unknown", "not every server confirmed"],
    [deployed("success", { web: "new", worker: "new" }, { partial: [machineId("a".repeat(32))] }), "unknown", "unknown", "Another deploy ran"],
    [deployed("success", { web: "new", worker: "new" }, { unreached: [machineId("a".repeat(32))] }), "live", "live", "One server didn't answer"],
  ];
  for (const [ended, web, worker, message] of cases) {
    await call("service_ship");
    await call("service_ship", "worker");
    await drive(lastAsk(), () => Effect.succeed(ended));
    expect(await call("service_ship_status")).toMatchObject({ state: web, commit: HEAD, message: expect.stringContaining(message) });
    expect(await call("service_ship_status", "worker")).toMatchObject({ state: worker });
  }
  // The rule was turned off while the ask waited.
  await call("service_ship");
  rules = [];
  await drive(lastAsk(), () => Effect.die("no rule covers it"));
  expect(await call("service_ship_status")).toMatchObject({ state: "failed", message: expect.stringContaining("turned off") });
});

it("reads a drive whose end nobody saw as unknown, and lets the next ask through", async () => {
  await call("service_ship");
  const lost = lastAsk();
  await expect(drive(lost, () => Effect.die("the worker is killed"))).rejects.toThrow();
  expect(await call("service_ship_status")).toMatchObject({ state: "building" });
  // Inngest gave up on the run, or was lost with it.
  await harness.runEffect(closeLostDrive(shop, lost.data.key, lost.data.ask, "failure"));
  expect(await call("service_ship_status")).toMatchObject({ state: "unknown", message: expect.stringContaining("may or may not be live") });
  await harness.pool.query("update branch_ship set ended_at = null, ends = null, started_at = now() - interval '1 day', asked_at = now() - interval '1 day'");
  expect(await call("service_ship_status")).toMatchObject({ state: "unknown" });

  await call("service_ship");
  const waiting = lastAsk();
  expect(asked()).toHaveLength(2);
  await harness.pool.query("update branch_ship set asked_at = now() - interval '1 day'");
  expect(await call("service_ship_status")).toMatchObject({ state: "unknown" });
  await call("service_ship");
  expect(asked()).toHaveLength(3);
  // The run Cloud gave up on ends late: it closes only its own ask.
  await harness.runEffect(closeLostDrive(shop, waiting.data.key, waiting.data.ask, "cancellation"));
  expect(await call("service_ship_status")).toMatchObject({ state: "waiting" });
  await harness.runEffect(closeLostDrive(shop, lastAsk().data.key, lastAsk().data.ask, "cancellation"));
  expect(await call("service_ship_status")).toMatchObject({ state: "failed", message: expect.stringContaining("Nothing shipped") });
});
