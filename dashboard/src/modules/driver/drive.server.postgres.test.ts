import { randomUUID } from "node:crypto";
import { inspect } from "node:util";
import type { Drive, DriveReport, JsonValue, Patch, PatchEdit, PushRule, ServiceId } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { Inngest } from "inngest";
import { expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { dropShippedStaging, editStaging, endHandOff, handOffStaging, readStaging, saveStaging } from "#/modules/drafts/drafts.server";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GithubApi, GithubReadLimited } from "#/modules/github/github-observation.api";
import { linkGithubInstallation, upsertCachedGithubRepositories } from "#/modules/github/github.repository";
import { InngestClient } from "#/modules/inngest/client";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { type InstalledSpecs, PloyzProviderError } from "#/modules/runtime/ployz.server";
import { fakeGithubApiBy, fakeGithubAuthority } from "#/test/fake-github";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness } from "#/test/postgres";
import { executeDriveDeploy } from "./drive-deploy.inngest";
import { driveEnded, driveStarted, endsOf, readServiceShip } from "./branch-ship.server";
import { closeLostPlan, type DriveResult, handOffSignedPlan, HandOffInput, runDrive } from "./drive.server";
import { driveRequested } from "./driver.events";

const REPOSITORY = 42;
const HEAD = "b".repeat(40);
const head = { kind: "head", repositoryId: REPOSITORY, branch: "main" } as const;
const push = { kind: "push", installationId: 7, repositoryId: REPOSITORY, repository: "acme/web", branch: "main", commit: "a".repeat(40) } as const;

it("reads a pushed repository's code only for an Organization whose rule covers it and whose link can still read it, ships a branch's newest commit, and waits out a read limit", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, lab, idle] = [randomUUID(), randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop'),($2,'Lab','lab'),($3,'Idle','idle')", [shop, lab, idle]);
    await harness.pool.query("insert into github_installation(installation_id,account_login,account_type) values(7,'acme','Organization')");
    // Lab was linked by mallory, who has since left acme on GitHub and reads nothing there.
    for (const [organizationId, login] of [[shop, "ada"], [lab, "mallory"], [idle, "ada"]] as const) {
      await harness.runEffect(linkGithubInstallation({ organizationId, installationId: 7, connectedByUserId: null, connectedGithubLogin: login }));
    }
    const github = fakeGithubApiBy((request): JsonValue | undefined => {
      if (request.path === `/repositories/${REPOSITORY}/collaborators/ada/permission`) return { permission: "admin" };
      return request.path.startsWith("/repos/acme/web/git/ref/") ? { ref: "refs/heads/main", object: { type: "commit", sha: HEAD } } : undefined;
    });
    let limited = false;
    const authority = fakeGithubAuthority({
      readToken: () => limited ? Effect.fail(new GithubReadLimited(1500)) : Effect.succeed("fake-read-token-7"),
    });
    const drives: Array<{ readonly organizationId: string; readonly drive: Drive }> = [];
    const session = (organizationId: string) => asTestDouble<ConnectedRuntimeClient>()({
      // Every Organization's Servers hold a signed rule for the branch, except Idle's.
      pushRules: () => Effect.succeed(organizationId === idle ? [] : [{ rule: "r1", namespace: "shop", source: { repository_id: REPOSITORY, branch: "main" }, services: ["web"] }]),
      drive: (drive: Drive) => Effect.sync(() => {
        drives.push({ organizationId, drive });
        return { rules: [], deploys: [] };
      }),
    });
    const runtime = asTestDouble<OrganizationRuntimeService>()({
      open: (organizationId: string) => Effect.succeed({ status: "connected" as const, connected: session(organizationId) }),
    });
    const run = (organizationId: string, ask: typeof push | typeof head = push) => harness.runEffect(runDrive(organizationId, ask, randomUUID()).pipe(
      Effect.provideService(GithubApi, github.service),
      Effect.provideService(GithubAuthority, authority.service),
      Effect.provideService(OrganizationRuntime, runtime),
    ));

    expect(await run(lab)).toEqual({ skipped: "unlinked" });
    expect(await run(idle)).toEqual({ skipped: "no_rule" });
    // Neither its files nor a token for them: what no rule covers must not count against the read limit.
    expect(github.calls.filter((call) => call.path.includes("/contents/"))).toEqual([]);
    expect(authority.calls).toEqual([]);
    expect(drives).toEqual([]);

    expect(await run(shop)).toEqual({ report: { rules: [], deploys: [] } });
    expect(authority.calls).toEqual([{ operation: "readToken", input: 7 }]);
    expect(drives.map(({ organizationId, drive }) => ({ organizationId, reader: "reader" in drive ? drive.reader : null })))
      .toEqual([{ organizationId: shop, reader: "fake-read-token-7" }]);
    // The Servers tell a Service that waits for its first build from one a person discarded by what is still staged.
    expect(drives[0]?.drive).toMatchObject({ staged: { shop: [] } });

    // The newest commit goes only through an installation that lists the repository, read by its GitHub ID.
    expect(await run(shop, head)).toEqual({ skipped: "unlinked" });
    await harness.runEffect(upsertCachedGithubRepositories({ installationId: 7, syncedAt: new Date(), repositories: [{
      id: REPOSITORY, name: "web", full_name: "acme/web", default_branch: "main", private: true, html_url: "https://github.com/acme/web", repo_updated_at: new Date().toISOString(),
    }] }));
    expect(await run(lab, head)).toEqual({ skipped: "unlinked" });
    expect(drives).toHaveLength(1);
    await run(shop, head);
    expect(drives.at(-1)).toMatchObject({ organizationId: shop, drive: { kind: "push", branch: "main", commit: HEAD } });
    drives.pop();

    limited = true;
    expect(await run(shop)).toEqual({ waitSeconds: 1500 });
    expect(drives).toHaveLength(1);
  } finally { await harness.stop(); }
});

/** What a worker released before hand-offs carried rules takes, as that release wrote it. */
const OlderWorkerAsk = Schema.Union([
  Schema.Struct({
    kind: Schema.Literal("signed"), namespace: Schema.NonEmptyString, specs: Schema.Array(Schema.Unknown), versions: Schema.Array(Schema.Unknown),
    removals: Schema.optional(Schema.Array(Schema.NonEmptyString)),
  }),
  Schema.Struct({ kind: Schema.Literal("push") }),
  Schema.Struct({ kind: Schema.Literal("follow") }),
]);
const olderWorkerTakes = Schema.is(Schema.Struct({ data: Schema.Struct({ ask: OlderWorkerAsk }) }));

it("hands rules out in a run that deploys nothing, then queues the plan as one an older worker finishes, and refuses a hand-off that asks nothing", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, ada] = [randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com')", [ada]);
    await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'owner')", [ada, shop]);
    const inngest = new Inngest({ id: "driver-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const handOff = (plan: Partial<typeof HandOffInput.Type>) => harness.runEffect(
      handOffSignedPlan({ userId: ada }, { organizationId: shop, key: "k".repeat(16), namespace: "shop", specs: [], versions: [], ...plan })
        .pipe(Effect.provideService(InngestClient, inngest)),
    );

    for (const empty of [{}, { removals: [], rules: [] }]) await expect(handOff(empty)).rejects.toThrow("nothing to deploy or remove");
    await expect(handOff({ rules: Array.from({ length: 17 }, () => ({})) })).rejects.toThrow("at most 16");
    expect(send).not.toHaveBeenCalled();

    for (const plan of [{ specs: [{}] }, { removals: ["web"] }]) {
      await handOff(plan);
      expect(olderWorkerTakes(send.mock.lastCall?.[0])).toBe(true);
    }
    // Its run only hands out the rules. What deploys is queued as a drive the older worker takes and can finish.
    const drives: Drive[] = [];
    const queued: Array<ReturnType<typeof driveRequested.create>> = [];
    const connected = asTestDouble<ConnectedRuntimeClient>()({
      drive: (drive: Drive) => Effect.sync(() => {
        drives.push(drive);
        return { rules: [{ rule: "r1", generation: 1, branch: { repository_id: REPOSITORY, branch: "main" }, held: [machineId("a".repeat(32))], missed: [] }], deploys: [] };
      }),
    });
    const runtime = asTestDouble<OrganizationRuntimeService>()({ open: () => Effect.succeed({ status: "connected" as const, connected }) });
    const job = (event: (typeof queued)[number]) => executeDriveDeploy({ event, step: asTestDouble<Parameters<typeof executeDriveDeploy>[0]["step"]>()({
      run: () => harness.runEffect(runDrive(shop, event.data.ask, event.data.key).pipe(
        Effect.provideService(OrganizationRuntime, runtime),
        Effect.provideService(GithubApi, fakeGithubApiBy(() => undefined).service),
        Effect.provideService(GithubAuthority, fakeGithubAuthority().service),
      )),
      sendEvent: async (_id: string, events: (typeof queued)[number] | typeof queued) => { queued.push(...[events].flat()); },
    }) }, () => Promise.reject(new Error("the step runs the drive")));
    for (const plan of [{}, { specs: [{ name: "db" }] }]) {
      await handOff({ rules: [{}], ...plan });
      const event = send.mock.lastCall?.[0] as (typeof queued)[number];
      expect(olderWorkerTakes(event)).toBe(false);
      await job(event);
      expect(drives.splice(0)).toEqual([{ kind: "rules", rules: [{}] }]);
    }
    const [head, plan] = queued;
    expect(queued).toHaveLength(2);
    expect(head?.data.ask).toMatchObject({ kind: "head", branch: "main" });
    expect(olderWorkerTakes(plan)).toBe(true);
    expect(plan?.data.ask).toMatchObject({ kind: "signed", namespace: "shop", specs: [{ name: "db" }], ships: [{ repositoryId: REPOSITORY, branch: "main" }] });
  } finally { await harness.stop(); }
});

it("says why a signed plan can't run, and logs a rule many Servers missed in one short entry", async () => {
  const harness = await startPostgresTestHarness();
  const log = vi.spyOn(console, "log").mockImplementation(() => undefined);
  try {
    const run = (drive: ConnectedRuntimeClient["drive"]) => harness.runEffect(
      runDrive("org", { kind: "signed_rules", rules: [{}] }, "k").pipe(
        Effect.provideService(GithubApi, fakeGithubApiBy(() => undefined).service),
        Effect.provideService(GithubAuthority, fakeGithubAuthority().service),
        Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({
          open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ drive }) }),
        })),
      ),
    );
    await expect(run(() => Effect.fail(new PloyzProviderError({ operation: "drive", cause: { code: "invalid_argument", message: "rules[0]: missing field `rule`" } }))))
      .rejects.toThrow("This drive can't run: rules[0]: missing field `rule`");

    const missed = Array.from({ length: 1000 }, (_, index) => ({ machine: machineId(index.toString(16).padStart(32, "0")), message: "The Cluster doesn't list this Server." }));
    await run(() => Effect.succeed({ rules: [{ rule: "r1", generation: 1, held: [], missed }], deploys: [] }));
    const entry = log.mock.calls.map((args) => inspect(args, { depth: null, maxArrayLength: null })).find((line) => line.includes("don't hold a signed rule")) ?? "";
    expect(entry).toContain("missed: 1000");
    expect(entry.length).toBeLessThan(2000);
  } finally {
    log.mockRestore();
    await harness.stop();
  }
});

it("keeps why a signed Deploy left its changes staged until one is tried again, ships, or the change is discarded", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, ada] = [randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com')", [ada]);
    await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'owner')", [ada, shop]);
    // SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
    const web = "1".repeat(32) as ServiceId;
    const staged: Patch = { namespace: "shop", services: { [web]: { edit: { name: "web", edits: [{ image: { from: "nginx:1.27", to: "nginx:1.29" } }] } } } };
    const ask = { kind: "signed", namespace: "shop", specs: [{}], versions: [], shipped: JSON.stringify(staged) } as const;
    const problem = async () => (await harness.runEffect(readStaging(shop, "shop"))).problem;
    type Run = DriveReport["deploys"][number];
    const answering = (drive: ConnectedRuntimeClient["drive"]) => harness.runEffect(runDrive(shop, ask, "k").pipe(
      Effect.provideService(GithubApi, fakeGithubApiBy(() => undefined).service),
      Effect.provideService(GithubAuthority, fakeGithubAuthority().service),
      Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ drive }) }),
      })),
    ));
    const drive = (ended: Run["ended"]) => answering(() => Effect.succeed({ rules: [], deploys: [asTestDouble<Run>()({ ended })] }));
    type Deployed = Extract<Run["ended"], { status: "deployed" }>;
    const deployed = (type: Deployed["outcome"]["type"], rest: Partial<Deployed> = {}) =>
      asTestDouble<Deployed>()({ status: "deployed", outcome: asTestDouble<Deployed["outcome"]>()({ type }), partial: [], unreached: [], left_behind: [], ...rest });
    const refused = asTestDouble<Extract<Run["ended"], { status: "refused" }>>()({ status: "refused", message: "machine-2 can't be reached." });
    await harness.runEffect(saveStaging(shop, "shop", staged, 0, { kind: "person", userId: ada }));

    const asked: Drive[] = [];
    await answering((plan) => { asked.push(plan); return Effect.succeed({ rules: [], deploys: [asTestDouble<Run>()({ ended: refused })] }); });
    // Without the change, the driver can't tell that another Deploy landed since the person signed.
    expect(asked).toMatchObject([{ kind: "signed", patch: ask.shipped }]);
    expect(await problem()).toContain("machine-2 can't be reached.");
    await harness.runEffect(handOffSignedPlan({ userId: ada }, { organizationId: shop, key: "k".repeat(16), namespace: "shop", specs: [{}], versions: [], shipped: ask.shipped })
      .pipe(Effect.provideService(InngestClient, asTestDouble<Inngest>()({ send: vi.fn().mockResolvedValue({ ids: [] }) }))));
    expect(await problem()).toBeNull();

    await drive(deployed("failed", { stopped_by: `web: container ${"c".repeat(64)} failed health monitoring` }));
    expect(await problem()).toContain(`web: container ${"c".repeat(12)} failed health monitoring`);
    await drive(deployed("success", { unreached: [machineId("a".repeat(32))] }));
    expect(await problem()).toContain("didn't answer");
    await drive(deployed("success", { partial: [machineId("a".repeat(32))] }));
    expect(await problem()).toContain("Another deploy ran at the same time");
    await harness.runEffect(closeLostPlan(shop, "k", ask));
    expect(await problem()).toContain("may or may not be live");

    // The run ended without failing, so nothing calls it lost over the real reason.
    await answering(() => Effect.fail(new PloyzProviderError({ operation: "drive", cause: { code: "invalid_argument", message: "specs[0]: missing field `name`" } })));
    expect(await problem()).toBe("The last deploy was refused: specs[0]: missing field `name`");

    type Failed = Extract<Deployed["outcome"], { type: "failed" }>["failed"]["error"];
    const stopped = async (error: Failed, stopped_by: string) => {
      await drive(deployed("failed", { stopped_by, outcome: asTestDouble<Deployed["outcome"]>()({ type: "failed", failed: { type: "operation", error } }) }));
      return problem();
    };
    const docker = { code: "internal", message: "image pull failed", details: null, cause: ["Docker responded with status code 500: toomanyrequests"] };
    expect(await stopped({ type: "machine", action: "PullImage", error: docker }, "web: pull image failed: image pull failed: Docker responded with status code 500: toomanyrequests"))
      .toBe("The last deploy stopped: Couldn't pull web's image.");
    expect(await stopped({ type: "machine", action: "CreateContainer", error: { ...docker, message: "container create failed" } }, "web: create Container failed: container create failed: Docker responded with status code 500"))
      .toBe("The last deploy stopped: web: container create failed");
    expect(await stopped(asTestDouble<Failed>()({ type: "health", failure: { type: "runtime", observation: { state: "restarting" } } }), "web: container c failed health monitoring: restarting"))
      .toBe("The last deploy stopped: web didn't start: it keeps restarting. Check its logs.");

    // One more edit on the Service leaves the refused one staged. Discarding it, or shipping it any other way, is for good.
    let revision = 1;
    const save = async (patch: Patch) => { await harness.runEffect(saveStaging(shop, "shop", patch, revision, { kind: "person", userId: ada })); revision += 1; };
    const image = { image: { from: "nginx:1.27", to: "nginx:1.29" } };
    await save({ namespace: "shop", services: { [web]: { edit: { name: "web", edits: [image, { var: { key: "A", from: null, to: "b" } }] } } } });
    expect(await problem()).not.toBeNull();
    await save({ namespace: "shop", services: { ["2".repeat(32)]: { remove: { name: "old" } } } });
    expect(await problem()).toBeNull();
    await save(staged);
    expect(await problem()).toBeNull();
    await drive(refused);
    await harness.runEffect(dropShippedStaging(shop, "shop", ask.shipped));
    revision += 1;
    // A run that ends after its change left staging says nothing of it later either.
    await drive(refused);
    await save(staged);
    expect(await problem()).toBeNull();
    await drive(deployed("success"));
    expect(await harness.runEffect(readStaging(shop, "shop"))).toMatchObject({ patch: { namespace: "shop" }, problem: null });
  } finally { await harness.stop(); }
});

it("tells the driver which earlier deploys set the same field, and stages it from the value that landed", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, ada] = [randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com')", [ada]);
    await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'owner')", [ada, shop]);
    const inngest = new Inngest({ id: "driver-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const web = "1".repeat(32);
    const image = (from: string, to: string) => ({ image: { from: `nginx:${from}`, to: `nginx:${to}` } });
    const grace = { stop_timeout: { from: null, to: 20 } };
    const patch = (...edits: PatchEdit[]): Patch => ({ namespace: "shop", services: { [web]: { edit: { name: "web", edits } } } });
    const stage = (edit: PatchEdit) => harness.runEffect(editStaging(shop, "shop", [{ stage: { service_id: web, name: "web", edit } }], { kind: "person", userId: ada }));
    let taps = 0;
    const deploy = async () => {
      taps += 1;
      const { patch: staged } = await harness.runEffect(readStaging(shop, "shop"));
      await harness.runEffect(handOffSignedPlan({ userId: ada }, {
        organizationId: shop, key: String(taps).repeat(16), namespace: "shop", specs: [{ name: "web" }], versions: [], shipped: JSON.stringify(staged),
      }).pipe(Effect.provideService(InngestClient, inngest)));
      const event = send.mock.lastCall?.[0] as ReturnType<typeof driveRequested.create> | undefined;
      if (event?.data.ask.kind !== "signed") throw new Error("no signed drive");
      return { shipped: JSON.stringify(staged), after: event.data.ask.after?.map((one): Patch => JSON.parse(one)) };
    };
    await stage(image("1", "2"));
    const first = await deploy();
    expect(first.after).toBeUndefined();
    await stage(image("1", "3"));
    await stage(grace);
    const second = await deploy();
    expect(second.after).toMatchObject([patch(image("1", "2"))]);

    await harness.runEffect(dropShippedStaging(shop, "shop", first.shipped));
    expect((await harness.runEffect(readStaging(shop, "shop"))).patch).toEqual(patch(image("2", "3"), grace));
    await harness.runEffect(dropShippedStaging(shop, "shop", second.shipped));
    expect(await harness.runEffect(readStaging(shop, "shop"))).toMatchObject({ patch: { namespace: "shop" }, handed: [] });

    // Staged again later, it counts from what runs: anyone may have changed it since.
    await stage(image("3", "4"));
    expect((await deploy()).after).toBeUndefined();
  } finally { await harness.stop(); }
});

it("keeps a value set back while the Deploy that changed it runs, until that Deploy ended or it is deployed itself", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, ada] = [randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com')", [ada]);
    await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'owner')", [ada, shop]);
    const inngest = new Inngest({ id: "driver-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const web = "1".repeat(32);
    const grace = (from: number, to: number): PatchEdit => ({ stop_timeout: { from, to } });
    const patch = (...edits: PatchEdit[]): Patch => ({ namespace: "shop", services: { [web]: { edit: { name: "web", edits } } } });
    const nothing: Patch = { namespace: "shop" };
    const stage = (from: number, to: number) => harness.runEffect(editStaging(shop, "shop", [{ stage: { service_id: web, name: "web", edit: grace(from, to) } }], { kind: "person", userId: ada }));
    const staging = () => harness.runEffect(readStaging(shop, "shop"));
    const lanes: string[] = [];
    const deploy = async () => {
      await harness.runEffect(handOffSignedPlan({ userId: ada }, {
        organizationId: shop, key: randomUUID(), namespace: "shop", specs: [{ name: "web" }], versions: [], shipped: JSON.stringify((await staging()).patch),
      }).pipe(Effect.provideService(InngestClient, inngest)));
      const event = send.mock.lastCall?.[0] as ReturnType<typeof driveRequested.create> | undefined;
      if (event?.data.ask.kind !== "signed") throw new Error("no signed drive");
      lanes.push(event.data.lane);
      return event.data.ask;
    };
    type Run = DriveReport["deploys"][number];
    const asked: Drive[] = [];
    const end = (ask: Awaited<ReturnType<typeof deploy>>, ended: Run["ended"]) => harness.runEffect(runDrive(shop, ask, "k").pipe(
      Effect.provideService(GithubApi, fakeGithubApiBy(() => undefined).service),
      Effect.provideService(GithubAuthority, fakeGithubAuthority().service),
      Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({
          drive: (drive: Drive) => Effect.sync(() => { asked.push(drive); return { rules: [], deploys: [asTestDouble<Run>()({ ended })] }; }),
        }) }),
      })),
    ));
    const landed = asTestDouble<Run["ended"]>()({ status: "unchanged", left_behind: [] });
    const refused = asTestDouble<Run["ended"]>()({ status: "refused", message: "machine-2 can't be reached." });

    // Nothing deploys: setting it back is a change undone.
    await stage(30, 40);
    expect((await stage(30, 30)).patch).toEqual(nothing);

    await stage(30, 40);
    const first = await deploy();
    expect((await stage(30, 30)).patch).toEqual(patch(grace(40, 30)));
    // Again and again, the last value is what stays staged.
    expect((await stage(40, 40)).patch).toEqual(patch(grace(30, 40)));
    expect((await stage(30, 30)).patch).toEqual(patch(grace(40, 30)));
    const second = await deploy();
    await end(first, landed);
    expect(await staging()).toMatchObject({ patch: patch(grace(40, 30)), landing: [patch(grace(40, 30))] });
    await end(second, landed);
    // Without the first, the driver would take its value for someone else's.
    const drive = asked.at(-1);
    expect(drive?.kind === "signed" ? drive.after?.map((one): Patch => JSON.parse(one)) : drive).toMatchObject([patch(grace(30, 40))]);
    expect(await staging()).toMatchObject({ patch: nothing, landing: [] });

    // 30, 41, 62, 41: the last one equals what the first of them runs, while the second is still on its way.
    await stage(30, 41);
    const a = await deploy();
    await stage(30, 62);
    const b = await deploy();
    await stage(30, 41);
    await end(a, landed);
    expect((await staging()).patch).toEqual(patch(grace(30, 41)));
    await end(b, landed);
    expect((await staging()).patch).toEqual(patch(grace(62, 41)));
    // One lane, or the first could land last.
    expect(new Set(lanes.slice(-2)).size).toBe(1);

    // A refused one is over too, so what it would have set no longer holds the change in staging.
    await end(await deploy(), landed);
    await stage(41, 50);
    const never = await deploy();
    await stage(41, 41);
    await end(never, refused);
    expect(await staging()).toMatchObject({ patch: patch(grace(50, 41)), landing: [], problem: null });
    await harness.runEffect(dropShippedStaging(shop, "shop", JSON.stringify(patch(grace(50, 41)))));
    await stage(41, 50);
    const lost = await deploy();
    await harness.runEffect(closeLostPlan(shop, "k", lost));
    expect((await staging()).landing).toEqual([]);
  } finally { await harness.stop(); }
});

it("has a Deploy wait only for an unfinished one that leaves a Service of its with other settings", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const shop = randomUUID();
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.runEffect(editStaging(shop, "shop", [], { kind: "import" }));
    const sets = (services: Record<string, number>): Patch => ({ namespace: "shop", services: Object.fromEntries(
      Object.entries(services).map(([name, to]) => [(name === "web" ? "1" : "2").repeat(32), { edit: { name, edits: [{ stop_timeout: { from: 30, to } }] } }]),
    ) });
    const laneOf = (patch: Patch, own: string) => harness.runEffect(Effect.map(handOffStaging(shop, "shop", JSON.stringify(patch), own), ({ lane }) => lane));
    const end = (patch: Patch) => harness.runEffect(endHandOff(shop, "shop", JSON.stringify(patch)));

    expect(await laneOf(sets({ web: 40 }), "a")).toBe("a");
    expect(await laneOf(sets({ db: 40 }), "b")).toBe("b");
    // The first one's change is still staged, so it goes along with the next Service's.
    expect(await laneOf(sets({ web: 40, db: 40 }), "c")).toBe("c");
    await end(sets({ web: 40, db: 40 }));
    expect(await laneOf(sets({ web: 41 }), "d")).toBe("a");
    expect(await laneOf({ namespace: "shop", services: { ["2".repeat(32)]: { remove: { name: "db" } } } }, "e")).toBe("b");
    // Over two of them, it waits for the newest.
    expect(await laneOf(sets({ web: 42, db: 42 }), "f")).toBe("b");

    // Its end also ends what ran before it in its lane, though nobody noted that.
    await end(sets({ web: 42, db: 42 }));
    expect(await laneOf(sets({ db: 43 }), "g")).toBe("g");
    expect(await laneOf(sets({ web: 43 }), "h")).toBe("a");
  } finally { await harness.stop(); }
});

it("shows a first build waiting from the moment it is signed, and why one that never started didn't run", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, ada] = [randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    await harness.pool.query("insert into \"user\"(id,name,email) values($1,'Ada','ada@example.com')", [ada]);
    await harness.pool.query("insert into member(user_id,organization_id,role) values($1,$2,'owner')", [ada, shop]);
    const inngest = new Inngest({ id: "driver-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    type Requested = ReturnType<typeof driveRequested.create>;
    const taps = { count: 0 };
    const tap = async (services: string[], specs: unknown[] = []): Promise<Requested> => {
      taps.count += 1;
      await harness.runEffect(handOffSignedPlan({ userId: ada }, {
        organizationId: shop, key: String(taps.count).repeat(16), namespace: "shop", specs, versions: [], rules: [{}],
        builds: [{ repositoryId: REPOSITORY, branch: "main", services }],
      }).pipe(Effect.provideService(InngestClient, inngest)));
      return send.mock.lastCall?.[0] as Requested;
    };
    const ship = (service: string) => harness.runEffect(readServiceShip(shop, { namespace: "shop", service }));
    const run = async (event: Requested, result: DriveResult) => {
      const queued: Requested[] = [];
      await executeDriveDeploy({ event, step: asTestDouble<Parameters<typeof executeDriveDeploy>[0]["step"]>()({
        run: async <T,>(id: string, work: () => T) => id === "drive" || id === "hand-out-rules" ? result : work(),
        sendEvent: async (_id: string, events: Requested | Requested[]) => { queued.push(...[events].flat()); },
      }) }, (effect) => harness.runEffect((effect as Effect.Effect<never, unknown, OrganizationRuntime>).pipe(
        Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({ open: () => Effect.succeed({
          status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ installedSpecs: () => Effect.succeed({ specs: [], complete: true }) }),
        }) })),
      )));
      return queued;
    };
    const m1 = machineId("a".repeat(32));
    const rules = (held: boolean): DriveResult => ({ report: { deploys: [], rules: [{
      rule: "r1", generation: 1, branch: { repository_id: REPOSITORY, branch: "main" }, held: held ? [m1] : [], missed: held ? [] : [{ machine: m1, message: "web-1 is full." }],
    }] } });

    await run(await tap(["web"]), rules(false));
    expect(await ship("web")).toMatchObject({ state: "failed", reason: expect.stringContaining("web-1 is full.") });

    // A second try waits again, and the drive it queues is the one that answers it.
    const [head] = await run(await tap(["web"]), rules(true));
    expect(await ship("web")).toMatchObject({ state: "waiting" });
    await harness.runEffect(driveStarted({ organizationId: shop, key: head?.data.key ?? "", repositoryId: REPOSITORY, branch: "main" }, HEAD, [{ namespace: "shop", service: "web" }]));
    expect(await ship("web")).toMatchObject({ state: "building", commit: HEAD });

    // Another Service of the branch waits for the plan signed beside it, which stops. Its neighbour doesn't wait with it.
    const [plan] = await run(await tap(["api"], [{ name: "db" }]), rules(true));
    expect([(await ship("api"))?.state, (await ship("web"))?.state]).toEqual(["waiting", "building"]);
    await run(plan as Requested, { report: { rules: [], deploys: [{ namespace: "shop", ended: { status: "refused", message: "no" } }] } });
    expect(await ship("api")).toMatchObject({ state: "failed", reason: expect.stringContaining("stopped first") });

    for (const specs of [[], [{ name: "db" }]]) {
      const lost = await tap(["web"], specs);
      if (lost.data.ask.kind !== "signed_rules") throw new Error(lost.data.ask.kind);
      await harness.runEffect(closeLostPlan(shop, lost.data.key, lost.data.ask));
      expect(await ship("web")).toMatchObject({ state: "failed", reason: expect.stringContaining("Nothing shipped") });
    }
  } finally { await harness.stop(); }
});

it("ships a branch again when a push landed on it while a person signed settings with the image from before", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const shop = randomUUID();
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop')", [shop]);
    const inngest = new Inngest({ id: "driver-test" });
    const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const branch = (name: string) => ({ repositoryId: REPOSITORY, branch: name });
    const landed = async (name: string, services = [{ namespace: "shop", service: name }], ends = true) => {
      const drive = { organizationId: shop, key: `push:${randomUUID()}`, ...branch(name) };
      await harness.runEffect(driveStarted(drive, HEAD, services));
      if (ends) await harness.runEffect(driveEnded(drive, services.map((service) => ({ ...service, state: "live", reason: null }))));
    };
    const servers = (image: string) => asTestDouble<ConnectedRuntimeClient>()({
      installedSpecs: () => Effect.succeed(asTestDouble<InstalledSpecs>()({ specs: [asTestDouble<InstalledSpecs["specs"][number]>()({ name: "main", container: asTestDouble<InstalledSpecs["specs"][number]["container"]>()({ image }) })], complete: true })),
    });
    type Requested = ReturnType<typeof driveRequested.create>;
    /**
     * The branches asked for once a plan that carries `a` for `main` is done, whose rules cover each of `branches`. The
     * Servers ran `runs` before it. `picked` names a Service whose image the person picked in it.
     */
    const overtook = async (branches: string[], runs: string, { picked, meanwhile }: { picked?: string; meanwhile?: () => Promise<void> } = {}) => {
      await harness.pool.query("update branch_ship set asked_key=null, asked_at=null");
      send.mockClear();
      const services = picked === undefined ? undefined : { ["a".repeat(32)]: { edit: { name: picked, edits: [{ image: { from: "nginx:1", to: "nginx:2" } }] } } };
      const shipped = JSON.stringify({ namespace: "shop", services });
      const queued: Requested[] = [];
      const job = (event: Requested, result: DriveResult) => executeDriveDeploy({ event, step: asTestDouble<Parameters<typeof executeDriveDeploy>[0]["step"]>()({
        run: async <T,>(id: string, work: () => T) => {
          if (id !== "drive" && id !== "hand-out-rules") return work();
          if (id === "drive") await meanwhile?.();
          return result;
        },
        sendEvent: async (_id: string, events: Requested | Requested[]) => { queued.push(...[events].flat()); },
      }) }, (effect) => harness.runEffect((effect as Effect.Effect<never, unknown, InngestClient | OrganizationRuntime>).pipe(
        Effect.provideService(InngestClient, inngest),
        Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({ open: () => Effect.succeed({ status: "connected" as const, connected: servers(runs) }) })),
      )));
      const signed = driveRequested.create({ organizationId: shop, key: `signed:${randomUUID()}`, lane: "one", ask: {
        kind: "signed_rules", builds: [], plan: { namespace: "shop", specs: [{ name: "main", container: { image: "a" } }], versions: [{}], shipped }, rules: [{}],
      } });
      await job(signed, { report: { deploys: [], rules: branches.map((name, index) =>
        ({ rule: `r${index}`, generation: 2, branch: { repository_id: REPOSITORY, branch: name }, held: [machineId("a".repeat(32))], missed: [] })) } });
      await job(queued[0] as Requested, { report: { rules: [], deploys: [{ namespace: "shop", ended: { status: "unchanged", left_behind: [] } }] } });
      const { rows } = await harness.pool.query<{ branch: string }>("select branch from branch_ship where asked_key is not null order by branch");
      return rows.map((row) => row.branch);
    };

    await landed("main");
    await landed("other");
    expect(await overtook(["main"], "b")).toEqual(["main"]);
    expect(await overtook(["main"], "b", { picked: "main" })).toEqual([]);
    // A setting signed after a rollback, however soon and by whatever clock, leaves the image the person went back to.
    expect(await overtook(["main"], "a")).toEqual([]);
    expect(await overtook(["main"], "a", { meanwhile: () => landed("main") })).toEqual(["main"]);

    // A push still building lands after the plan by itself, unless it is past this Environment and at the next one. It
    // takes an image the plan replaced for the person's pick, so what it leaves alone ships after it.
    await landed("main", undefined, false);
    expect(await overtook(["main"], "a")).toEqual([]);
    expect(await overtook(["main"], "b", { picked: "main" })).toEqual([]);
    expect(await overtook(["main"], "b")).toEqual(["main"]);
    await landed("main", [{ namespace: "shop", service: "main" }, { namespace: "lab", service: "main" }], false);
    expect(await overtook(["main"], "a")).toEqual(["main"]);
  } finally { await harness.stop(); }
});

it("says why a push left a Service of its branch as it was", () => {
  const ends = endsOf([asTestDouble<PushRule>()({ rule: "r1", namespace: "shop", services: ["web", "api"] })], { rules: [], deploys: [{
    namespace: "shop", rule: "r1", ended: { status: "unchanged", left_behind: [] }, left_out: { api: "stopped" },
  }] });
  expect(ends).toMatchObject([{ service: "web", state: "unchanged" }, { service: "api", state: "unknown", reason: expect.stringContaining("stopped") }]);
});
