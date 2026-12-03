import crypto from "node:crypto";
import { Inngest } from "inngest";
import { it } from "@effect/vitest";
import type { ConfigCommand } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { Effect, Redacted } from "effect";
import type { StoreCall } from "./store.contract";
import { expect, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { callStore, gatherTrusted } from "#/modules/config-store/config-store.server";
import { permissionsOf } from "#/modules/organization/permissions";
import {
  START_WITHIN_MINUTES, cancelStoreGithubBuilds, checkInRuleBuild, recordGithubStarts, checkInStoreGithubBuild, checkStoreGithubBuild, grantRuleBuild, planStoreGithubBuilds, recordStoreGithubBuildSteps, startStoreGithubBuilds, type StoreGithubTarget,
  stopGithubInstallationBuilds, storeGithubBuildOpen,
} from "#/modules/config-store/store-github-builds.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { walkGithub } from "#/modules/config-store/store-deployment.inngest";
import { failStoreDeploymentUnrun, recordStoreDeploymentRun } from "#/modules/config-store/store-deployment.server";
import { GithubOidcKeys } from "#/modules/github/github-oidc.server";
import { GITHUB_BUILD_WORKFLOW_PATH } from "#/modules/github/github-build-workflow";
import { handleGithubWebhookRequest } from "#/routes/api/github/-webhook.handler";
import { AppConfig } from "#/server/config.server";
import { unlinkGithubInstallation } from "#/modules/github/github.repository";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { RpcError } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { fakeGithubApi, fakeGithubAuthority } from "#/test/fake-github";
import type { GithubBuildWorkflowFile, GithubDispatchedBuild } from "#/modules/github/github-authority.server";
import { machineId } from "#/test/ids";
import { logged } from "#/test/logged";
import {
  acmeWeb, enrollStoreServer, recordStoreSealingKey, seedStoreGitService, seedStoreOrganization, storeTestCloud,
} from "#/test/store-cloud";
import { withRows } from "#/test/organization-runtime";

const ORGANIZATION = "00000000-0000-4000-8000-00000000b001";
/** The worker run that starts and follows the builds. */
const ATTEMPT = "cloud-1";
const PROJECT = "00000000-0000-4000-8000-00000000b002";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000b003";
const SERVICE = "00000000-0000-4000-8000-00000000b004";
const DEPLOYMENT = "00000000-0000-4000-8000-00000000b101";
const BUILD = `${DEPLOYMENT}.web`;
const HEAD = "c".repeat(40);
const RUN = 9001;
const WORKFLOW = "acme/web/.github/workflows/ployz-build.yml@refs/heads/main";
const here = { project: null, environment: null };
const ISSUER = "https://token.actions.githubusercontent.com";

const signing = crypto.generateKeyPairSync("rsa", { modulusLength: 2048 });
const jwk = { ...signing.publicKey.export({ format: "jwk" }), kid: "key-1" };
type RunnerClaims = { repository_id: string; job_workflow_ref: string; run_id: string; event_name: string };
/** A GitHub Actions OIDC token for the dispatched run, with `claims` overriding any claim. */
function oidcToken(claims: Partial<RunnerClaims> = {}, key: crypto.KeyObject = signing.privateKey) {
  const part = (json: string) => Buffer.from(json).toString("base64url");
  const body = `${part(JSON.stringify({ alg: "RS256", kid: "key-1" }))}.${part(JSON.stringify({
    iss: ISSUER, aud: "http://localhost:3000", exp: Math.floor(Date.now() / 1000) + 300,
    repository_id: "42", job_workflow_ref: WORKFLOW, run_id: String(RUN), event_name: "workflow_dispatch", ...claims,
  }))}`;
  return `${body}.${crypto.sign("RSA-SHA256", Buffer.from(body), key).toString("base64url")}`;
}

const activeWorkflow: GithubBuildWorkflowFile = { fullName: "acme/web", defaultBranch: "main", state: "active", template: "build", dispatchable: true };
const noWorkflow: GithubBuildWorkflowFile = { fullName: "acme/web", defaultBranch: "main", state: null, template: null, dispatchable: false };
const dispatchedRun = (runId: number): GithubDispatchedBuild =>
  ({ runId, runUrl: `https://github.com/acme/web/actions/runs/${runId}`, headSha: HEAD, workflowRef: WORKFLOW });

/**
 * GitHub with `acme/web` (42) through installation 7: its build workflow as `workflow` says on each look, and each
 * dispatch starting the run `dispatch` names. Every run is in progress until `completed` says it completed, and takes a cancel.
 */
function acmeGithub(answers: { workflow: () => GithubBuildWorkflowFile; dispatch?: () => number; completed?: () => boolean }) {
  const { dispatch } = answers;
  const api = fakeGithubApi({ "/repos/acme/web": { id: 42, full_name: "acme/web" } });
  const authority = fakeGithubAuthority({
    buildWorkflow: () => Effect.sync(answers.workflow),
    dispatchBuild: () => dispatch === undefined ? Effect.die("no dispatch in this test") : Effect.sync(() => dispatchedRun(dispatch())),
    buildRun: ({ runId }) => Effect.succeed({ id: runId, url: dispatchedRun(runId).runUrl, headSha: HEAD, event: "workflow_dispatch", ...(answers.completed?.() ? { status: "completed", conclusion: "success" } : { status: "in_progress", conclusion: null }) }),
    cancelBuild: () => Effect.void,
  });
  const cancelsOf = (runId: number) => authority.calls.filter((call) => call.operation === "cancelBuild" && call.input.runId === runId).length;
  return { cancelsOf, services: { github: api.service, authority: authority.service } };
}

/** `acme/web`, whose build workflow is missing, edited away from Ployz's, the rule template, or the build template, as `workflowNow` says. */
let workflowNow: "missing" | "edited" | "rule" | "ready" = "missing";
const github = acmeGithub({
  workflow: () => workflowNow === "ready" ? activeWorkflow
    : workflowNow === "edited" ? { ...activeWorkflow, template: null, dispatchable: false }
    : workflowNow === "rule" ? { ...activeWorkflow, template: "rule" }
    : noWorkflow,
});


/** How each of a Deployment's builds started, when the Store records each. */
const startAll = (organizationId: string, deploymentId: string, targets: ReadonlyArray<StoreGithubTarget>) =>
  startStoreGithubBuilds(organizationId, deploymentId, targets, ATTEMPT).pipe(Effect.map(({ started }) => started));
const startStoreGithubBuild = (organizationId: string, target: StoreGithubTarget) =>
  startAll(organizationId, target.build.slice(0, target.build.lastIndexOf(".")), [target]).pipe(Effect.map(([started]) => started));

it.live(
  "a Store build goes to GitHub first; its check-in must come from the dispatched repository, workflow and run; a cancel ends it",
  () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud(github.services);
      const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
        Effect.provide(services),
        Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
      );
      yield* provided(seedStoreOrganization(ORGANIZATION));
      const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
      const write = (command: ConfigCommand) => Effect.promise(() => store.write(ORGANIZATION, command, acmeWeb()));
      // web reaches data, so it builds on the full route, GitHub first.
      yield* write({ command: "create_volume", id: "00000000-0000-4000-8000-00000000b1f1", environment: here, name: "data", storage: { kind: "docker" }, mounts: [{ service: "web", path: "/data" }] });
      yield* write({ command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [] });
      const view = () => Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: DEPLOYMENT }));

      // Auto tries GitHub first: GitHub gets the pinned build.
      yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
      const data = { organizationId: ORGANIZATION, environmentId: ENVIRONMENT, deploymentId: DEPLOYMENT, trigger: "user" as const };
      const [target] = yield* provided(planStoreGithubBuilds(data, ATTEMPT));
      if (target === undefined) return expect.unreachable("GitHub gets the build");
      expect(target).toEqual({
        build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true,
      });

      // Without the build workflow GitHub is skipped at once, with why, and the servers take it.
      expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target))).toEqual({ kind: "done" });
      expect(yield* view()).toMatchObject({
        builds: [{ service: "web", commit: HEAD, status: "pending", message: "acme/web has no .github/workflows/ployz-build.yml on its default branch" }],
      });
      // A skipped build is no longer GitHub's to plan.
      expect(yield* provided(planStoreGithubBuilds(data, ATTEMPT))).toEqual([]);


      // A build GitHub holds: only its dispatched run's token checks in.
      yield* write({ command: "admit", admit: "deploy", id: "00000000-0000-4000-8000-00000000b102", environment: here, services: [], version: null, accept_volume_loss: [] });
      const next = `00000000-0000-4000-8000-00000000b102.web`;
      yield* Effect.promise(() => store.githubBegin("00000000-0000-4000-8000-00000000b102", ATTEMPT));
      yield* Effect.promise(() => store.pinSources("00000000-0000-4000-8000-00000000b102", { web: HEAD }, ATTEMPT));
      yield* Effect.promise(() => store.githubDispatched(next, {
        run_id: RUN, run_url: "https://github.com/acme/web/actions/runs/9001", workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
      }));
      const request = (token: string) =>
        new Request(`http://localhost:3000/api/builds/${next}/check-in`, { method: "POST", headers: { authorization: `Bearer ${token}` } });
      const rejection = (token: string) => provided(Effect.flip(checkInStoreGithubBuild(request(token), next, "")));
      expect(yield* rejection(oidcToken({}, crypto.generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey))).toMatchObject({ _tag: "Unauthorized" });
      expect(yield* rejection(oidcToken({ repository_id: "43" }))).toMatchObject({ _tag: "Forbidden", message: "The token is for another repository" });
      expect(yield* rejection(oidcToken({ job_workflow_ref: WORKFLOW.replace("main", "evil") })))
        .toMatchObject({ _tag: "Forbidden", message: "The token is for another workflow or branch" });
      expect(yield* rejection(oidcToken({ run_id: "9002" }))).toMatchObject({ _tag: "Forbidden", message: "The token is for another run" });
      expect(yield* rejection(oidcToken({ event_name: "push" }))).toMatchObject({ _tag: "Forbidden", message: "The run was not dispatched by Ployz" });
      // The right run with no Server to mint a grant: the runner retries its check-in.
      expect(yield* rejection(oidcToken())).toMatchObject({ _tag: "BuildGrantUnavailable" });
      const holding = (body: string) => provided(Effect.flip(checkInStoreGithubBuild(new Request(
        `http://localhost:3000/api/builds/${next}/check-in`,
        { method: "POST", headers: { authorization: `Bearer ${oidcToken()}`, "content-type": "application/json" } },
      ), next, body)));
      expect(yield* holding(JSON.stringify({ holder: "d".repeat(64) }))).toMatchObject({ _tag: "BuildGrantUnavailable" });
      expect(yield* holding(JSON.stringify({}))).toMatchObject({ _tag: "BuildGrantUnavailable" });
      for (const body of [JSON.stringify({ holder: "D".repeat(64) }), JSON.stringify({ holder: "d".repeat(63) }), "[]", "not json"]) {
        expect(yield* holding(body)).toMatchObject({ _tag: "Validation" });
      }
      // A rule build's check-in names its commit; a build Cloud dispatched has no rule to grant under.
      for (const body of ["", "{}", JSON.stringify({ commit: HEAD.toUpperCase() })]) {
        expect(yield* provided(Effect.flip(checkInRuleBuild(request(oidcToken({ event_name: "push" })), body))))
          .toMatchObject({ _tag: "Validation", message: "The check-in is not a commit." });
      }
      const ruleGrant = yield* provided(Effect.flip(grantRuleBuild(request(oidcToken()), next, "{}")));
      expect(ruleGrant).toMatchObject({ _tag: "Validation" });
      // Build Steps before the check-in are refused.
      const steps = yield* provided(Effect.flip(recordStoreGithubBuildSteps(request(oidcToken()), next, JSON.stringify({ from: 0, events: [] }))));
      expect(steps).toMatchObject({ _tag: "Conflict", message: "This build has not checked in" });

      // Cancelling the Deployment ends the build GitHub holds; a late check-in is refused.
      const cancelledBefore = github.cancelsOf(9001);
      const cancelled = yield* provided(callStore(ORGANIZATION, "00000000-0000-4000-8000-00000000b0ff", {
        operation: "write", command: { command: "cancel", deployment: "00000000-0000-4000-8000-00000000b102" },
      }, { approval: "not_required", permissions: permissionsOf("owner") }));
      expect(cancelled).toMatchObject({ ok: true });
      expect(github.cancelsOf(9001)).toBeGreaterThan(cancelledBefore);
      expect(yield* Effect.promise(() => store.githubBuild(next))).toMatchObject({ held: { status: "failed" } });
      expect(yield* rejection(oidcToken())).toMatchObject({ _tag: "Conflict" });

      // A walk that starts with the Servers leaves the build to them, unless no Server takes builds: then GitHub.
      yield* write({ command: "set_build_order", build_order: "servers-then-github" });
      const serversFirst = "00000000-0000-4000-8000-00000000b103";
      yield* write({ command: "admit", admit: "deploy", id: serversFirst, environment: here, services: [], version: null, accept_volume_loss: [] });
      yield* Effect.promise(() => store.githubBegin(serversFirst, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(serversFirst, { web: HEAD }, ATTEMPT));
      const plan = { ...data, deploymentId: serversFirst };
      expect(yield* provided(planStoreGithubBuilds(plan, ATTEMPT))).toEqual([]);
      const noBuilders = asTestDouble<OrganizationRuntimeService>()(withRows({
        cancel: () => Effect.void,
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({
          runtimeRows: () => Effect.succeed({ machines: [{ machine: { accepts_builds: false } }], incomplete: [] }),
        }) }),
      }));
      expect(yield* provided(planStoreGithubBuilds(plan, ATTEMPT).pipe(Effect.provideService(OrganizationRuntime, noBuilders))))
        .toMatchObject([{ build: `${serversFirst}.web`, hasNext: false }]);

      // Cloud dispatches no workflow file but the one Ployz offers: GitHub would run what the file says.
      workflowNow = "edited";
      const edited = "00000000-0000-4000-8000-00000000b1e0";
      yield* write({ command: "admit", admit: "deploy", id: edited, environment: here, services: [], version: null, accept_volume_loss: [] });
      yield* Effect.promise(() => store.githubBegin(edited, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(edited, { web: HEAD }, ATTEMPT));
      // The Store would hand GitHub the build to dispatch; Cloud refuses to dispatch that file.
      vi.spyOn(yield* provided(cloudStore), "githubStart").mockResolvedValueOnce({ kind: "dispatch", runner: "ubuntu-latest", foreign: [] });
      expect(yield* provided(startStoreGithubBuild(ORGANIZATION, { ...target, build: `${edited}.web` }))).toEqual({ kind: "done" });
      expect(yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: edited }))).toMatchObject({
        builds: [{ service: "web", status: "pending", message: "acme/web's .github/workflows/ployz-build.yml isn't the one Ployz offers" }],
      });

      // The rule template declares no build input: Cloud sends the build to its next Builder rather than dispatch it.
      workflowNow = "rule";
      const ruled = "00000000-0000-4000-8000-00000000b1e2";
      yield* write({ command: "admit", admit: "deploy", id: ruled, environment: here, services: [], version: null, accept_volume_loss: [] });
      yield* Effect.promise(() => store.githubBegin(ruled, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(ruled, { web: HEAD }, ATTEMPT));
      vi.spyOn(yield* provided(cloudStore), "githubStart").mockResolvedValueOnce({ kind: "dispatch", runner: "ubuntu-latest", foreign: [] });
      expect(yield* provided(startStoreGithubBuild(ORGANIZATION, { ...target, build: `${ruled}.web` }))).toEqual({ kind: "done" });
      expect(yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: ruled }))).toMatchObject({
        builds: [{ service: "web", status: "pending", message: "acme/web's .github/workflows/ployz-build.yml builds only under its rules" }],
      });

      // A Server whose record says it can't read a Build Grant back sends the build to its next Builder, by name.
      workflowNow = "ready";
      const oldServer = "00000000-0000-4000-8000-00000000b104";
      yield* write({ command: "admit", admit: "deploy", id: oldServer, environment: here, services: [], version: null, accept_volume_loss: [] });
      yield* Effect.promise(() => store.githubBegin(oldServer, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(oldServer, { web: HEAD }, ATTEMPT));
      const lacking = asTestDouble<OrganizationRuntimeService>()(withRows({
        cancel: () => Effect.void,
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({
          runtimeRows: () => Effect.succeed({ machines: [
            { machine: { name: "fsn-1", runtime: { capabilities: [] } } },
            { machine: { name: "hel-1", runtime: { capabilities: ["ployz.logs.tail.v1"] } } },
          ], incomplete: [] }),
        }) }),
      }));
      const oldTarget = { ...target, build: `${oldServer}.web` };
      expect(yield* provided(startStoreGithubBuild(ORGANIZATION, oldTarget).pipe(Effect.provideService(OrganizationRuntime, lacking))))
        .toEqual({ kind: "done" });
      expect(yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: oldServer }))).toMatchObject({
        builds: [{ service: "web", status: "pending", message: "GitHub builds need a newer Ployz on hel-1" }],
      });

      // An admission carries how many Servers could run it: none here.
      const admission = { operation: "write", command: {
        command: "admit", admit: "deploy", id: crypto.randomUUID(), environment: { project: null, environment: null },
        services: [], version: null, accept_volume_loss: [],
      } } satisfies StoreCall;
      const trusted = yield* provided(gatherTrusted(ORGANIZATION, admission, (query) => store.read(ORGANIZATION, query)));
      expect(trusted.servers).toBe(0);

      const disconnected = "00000000-0000-4000-8000-00000000b105";
      yield* write({ command: "admit", admit: "deploy", id: disconnected, environment: here, services: [], version: null, accept_volume_loss: [] });
      const held = `${disconnected}.web`;
      yield* Effect.promise(() => store.githubBegin(disconnected, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(disconnected, { web: HEAD }, ATTEMPT));
      yield* Effect.promise(() => store.githubDispatched(held, {
        run_id: 9105, run_url: "https://github.com/acme/web/actions/runs/9105", workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
      }));
      expect(yield* provided(unlinkGithubInstallation({ organizationId: ORGANIZATION, installationId: 7 }))).toBe(true);
      expect(yield* provided(Effect.flip(checkInStoreGithubBuild(request(oidcToken({ run_id: "9105" })), held, ""))))
        .toMatchObject({ _tag: "Forbidden", message: "GitHub account `acme` was disconnected" });
      expect(yield* provided(Effect.flip(recordStoreGithubBuildSteps(request(oidcToken({ run_id: "9105" })), held, JSON.stringify({ from: 0, events: [] })))))
        .toMatchObject({ _tag: "Forbidden", message: "GitHub account `acme` was disconnected" });
      expect(yield* Effect.promise(() => store.githubBuild(held))).toMatchObject({ held: { status: "building" } });
      const look = yield* provided(checkStoreGithubBuild(ORGANIZATION, { ...target, build: held }, { startLimit: false }, ATTEMPT, 9105));
      expect(look).toEqual({ failed: "GitHub account `acme` was disconnected" });
      // The walk fails the Deployment with why, and its stop then ends the build GitHub held.
      yield* provided(failStoreDeploymentUnrun(ORGANIZATION, ENVIRONMENT, disconnected, "1", "GitHub account `acme` was disconnected"));
      yield* provided(cancelStoreGithubBuilds(disconnected, ATTEMPT));
      expect(yield* Effect.promise(() => store.githubBuild(held))).toMatchObject({ held: { status: "failed" } });
    }),
  60_000,
);

it.live("a build that checked in reports its steps until its Organization disconnects GitHub, then is refused", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud(github.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    // The runner checked in before the disconnect, so the Store takes its reports.
    const githubReport = vi.spyOn(yield* provided(cloudStore), "githubReport").mockResolvedValue({ received: 1, ended: false });
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));
    const steps = () => recordStoreGithubBuildSteps(
      new Request(`http://localhost:3000/api/builds/${BUILD}/steps`, { method: "POST", headers: { authorization: `Bearer ${oidcToken()}` } }),
      BUILD, JSON.stringify({ from: 0, events: [] }),
    );

    expect(yield* provided(steps())).toEqual({ received: 1 });
    expect(yield* provided(unlinkGithubInstallation({ organizationId: ORGANIZATION, installationId: 7 }))).toBe(true);
    expect(yield* provided(Effect.flip(steps()))).toMatchObject({ _tag: "Forbidden", message: "GitHub account `acme` was disconnected" });
    expect(githubReport).toHaveBeenCalledTimes(1);
  }), 60_000);

it.live("a Store build's start, check-in and finish reach a Server of the pairing's Cluster once its Sealing Key is known, as a Deploy does, and log one they left", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud(acmeGithub({ workflow: () => activeWorkflow, completed: () => true }).services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    const cloud = yield* provided(cloudStore);
    const githubStart = vi.spyOn(cloud, "githubStart").mockResolvedValue({ kind: "reused", foreign: [] });
    const checkIn = {
      grant: "ployzgrant1:fake", commit: HEAD, fingerprint: "fake", ployzVersion: "0.0.0", deployment: { namespace: "shop-production", snapshots: [] },
    };
    const githubCheckIn = vi.spyOn(cloud, "githubCheckIn").mockResolvedValue({ ...checkIn, foreign: [machineId("9")] });
    vi.spyOn(cloud, "githubReport").mockResolvedValue({ received: 1, ended: true });
    const githubFinish = vi.spyOn(cloud, "githubFinish").mockResolvedValue({ ended: { status: "built", owed: false } });
    yield* provided(Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    const servers = [{ machine_id: machineId("0"), management: `ployz1:cloud:${machineId("0")}` }];
    const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: null, hasNext: true };
    const runner = (step: string) => new Request(`http://localhost:3000/api/builds/${BUILD}/${step}`, {
      method: "POST", headers: { authorization: `Bearer ${oidcToken()}` },
    });

    // No Sealing Key recorded yet: any of the pairing's Servers, as before.
    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target))).toEqual({ kind: "done" });
    expect(githubStart).toHaveBeenLastCalledWith(BUILD, servers, null, ATTEMPT);

    const pairingKey = `${"P".repeat(43)}=`;
    const expectation = { sealingPublicKey: pairingKey };
    yield* provided(recordStoreSealingKey(ORGANIZATION, pairingKey));
    githubStart.mockResolvedValueOnce({ kind: "reused", foreign: [machineId("9")] });
    using errors = logged("ERROR", "in another Cluster", machineId("9"));
    yield* provided(startStoreGithubBuild(ORGANIZATION, target));
    expect(githubStart).toHaveBeenLastCalledWith(BUILD, servers, expectation, ATTEMPT);
    expect(errors.count()).toBe(1);
    // GitHub holds the build from here: its runner checks in, reports and is finished.
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));
    // The runner receives only what it pushes and builds with.
    expect(yield* provided(checkInStoreGithubBuild(runner("check-in"), BUILD, ""))).toStrictEqual(checkIn);
    expect(githubCheckIn).toHaveBeenCalledExactlyOnceWith(BUILD, expect.anything(), null, servers, expectation);
    expect(errors.count()).toBe(2);
    expect(yield* provided(recordStoreGithubBuildSteps(runner("steps"), BUILD, JSON.stringify({ from: 0, events: [] }))))
      .toEqual({ received: 1 });
    expect(githubFinish).toHaveBeenLastCalledWith(BUILD, "ended", servers, expectation, ATTEMPT, RUN);
    expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, { ...target, installationId: 7 }, { startLimit: false }, ATTEMPT, RUN)))
      .toBe("done");
    expect(githubFinish).toHaveBeenCalledTimes(2);
    expect(githubFinish).toHaveBeenLastCalledWith(BUILD, "ended", servers, expectation, ATTEMPT, RUN);
  }), 60_000);

it.live("a GitHub run's end wakes the walk once when its runner's report, GitHub's workflow_run and a disconnect's stop race", () =>
  Effect.gen(function* () {
    const inngest = new Inngest({ id: "store-github-run-ended" });
    const sent = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const services = yield* storeTestCloud({ ...github.services, inngest });
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    const cloud = yield* provided(cloudStore);
    vi.spyOn(cloud, "githubReport").mockResolvedValue({ received: 1, ended: true });
    vi.spyOn(cloud, "githubFinish").mockResolvedValue({ ended: { status: "built", owed: false } });
    yield* provided(Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));
    yield* provided(recordStoreDeploymentRun("walk-1", { organizationId: ORGANIZATION, environmentId: ENVIRONMENT, deploymentId: DEPLOYMENT }));

    const secret = Redacted.value((yield* provided(AppConfig)).github.appWebhookSecret);
    const body = JSON.stringify({ action: "completed", workflow_run: { id: RUN, path: GITHUB_BUILD_WORKFLOW_PATH } });
    const [, answered, stopped] = yield* provided(Effect.all([
      recordStoreGithubBuildSteps(new Request(`http://localhost:3000/api/builds/${BUILD}/steps`, {
        method: "POST", headers: { authorization: `Bearer ${oidcToken()}` },
      }), BUILD, JSON.stringify({ from: 0, events: [] })),
      handleGithubWebhookRequest(new Request("http://localhost/api/github/webhook", {
        method: "POST",
        headers: {
          "x-hub-signature-256": `sha256=${crypto.createHmac("sha256", secret).update(body).digest("hex")}`,
          "x-github-event": "workflow_run",
          "x-github-delivery": "delivery-run-ended",
        },
        body,
      })),
      stopGithubInstallationBuilds(7, [ORGANIZATION]),
    ], { concurrency: "unbounded" }));
    expect(answered.status).toBe(200);
    expect(stopped).toEqual([BUILD]);

    const ended = sent.mock.calls.map(([event]) => event).filter((event) => !Array.isArray(event) && event.name === "github/build-run.completed");
    expect(ended).toEqual([{ id: `github-run-${RUN}`, name: "github/build-run.completed", data: { runId: RUN } }]);
  }), 60_000);

it.live("a run that builds two Services wakes their walks once, after the last one's report, and a failure before a grant ends only its own build", () =>
  Effect.gen(function* () {
    const inngest = new Inngest({ id: "store-github-two-builds" });
    const sent = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
    const services = yield* storeTestCloud({ ...github.services, inngest });
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    vi.spyOn(yield* provided(cloudStore), "githubFinish").mockResolvedValue({ ended: { status: "failed", owed: false } });
    yield* provided(Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "create_git_service", id: "00000000-0000-4000-8000-00000000b005", environment: here, name: "api", repository: "acme/web", branch: null,
    }, acmeWeb()));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD, api: HEAD }, ATTEMPT));
    const API = `${DEPLOYMENT}.api`;
    for (const build of [BUILD, API]) {
      yield* Effect.promise(() => store.githubDispatched(build, {
        run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
      }));
    }
    // A run's check-in waits until the Deployment's walk recorded its starts.
    expect(yield* Effect.promise(() => store.githubStartsPending(HEAD))).toBe(true);
    yield* provided(recordGithubStarts(DEPLOYMENT, ATTEMPT));
    expect(yield* Effect.promise(() => store.githubStartsPending(HEAD))).toBe(false);
    expect(yield* Effect.promise(() => store.githubCohortClosed(RUN))).toBe(false);
    const failed = (build: string) => recordStoreGithubBuildSteps(new Request(`http://localhost:3000/api/builds/${build}/steps`, {
      method: "POST", headers: { authorization: `Bearer ${oidcToken()}` },
    }), build, JSON.stringify({ from: 0, events: [{ at: 0, event: { Build: { Output: [104, 105, 10] } } }], platforms: [] }));
    const wakes = () => sent.mock.calls.map(([event]) => event).filter((event) => !Array.isArray(event) && event.name === "github/build-run.completed");

    // api's runner stopped before its grant: api fails, web still builds, and nothing wakes the run's walks.
    yield* provided(failed(API));
    const view = yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: DEPLOYMENT }));
    expect(view.builds.map(({ service, status }) => ({ service, status }))).toEqual(expect.arrayContaining([
      { service: "api", status: "failed" }, { service: "web", status: "building" },
    ]));
    expect(wakes()).toEqual([]);

    yield* provided(failed(BUILD));
    expect(wakes()).toEqual([{ id: `github-run-${RUN}`, name: "github/build-run.completed", data: { runId: RUN } }]);
  }), 60_000);

it.live("a wake for a run GitHub still runs, and the Store hasn't seen end, leaves the build building", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud(github.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(Effect.provide(services));
    const githubFinish = vi.spyOn(yield* provided(cloudStore), "githubFinish");
    yield* provided(Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));

    const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true };
    expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, target, { startLimit: false }, ATTEMPT, RUN))).toBe("waiting");
    expect(githubFinish).not.toHaveBeenCalled();
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toMatchObject({ held: { status: "building" } });
  }), 60_000);

/**
 * A Deployment's walk over a build GitHub holds with no check-in, the next Builder after GitHub, and each look real.
 * `opens` answers the `github-open` steps it names, as Inngest's memo would; every wait is woken by the run's event, and
 * GitHub completes the run at wait `completesAt`.
 */
const walkWoken = (opens: Record<string, number | boolean>, completesAt = 2) => Effect.gen(function* () {
  let completed = false;
  const services = yield* storeTestCloud(acmeGithub({ workflow: () => activeWorkflow, completed: () => completed }).services);
  const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(Effect.provide(services));
  const githubFinish = vi.spyOn(yield* provided(cloudStore), "githubFinish").mockResolvedValue({ ended: { status: "pending", owed: false } });
  yield* provided(Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]));
  const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
  yield* Effect.promise(() => store.write(ORGANIZATION, {
    command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
  }, acmeWeb()));
  yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
  yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
  yield* Effect.promise(() => store.githubDispatched(BUILD, {
    run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
  }));
  const waits: Array<[string, unknown]> = [];
  const step = asTestDouble<Parameters<typeof walkGithub>[4]>()({
    run: async <A>(id: string, fn: () => Promise<A>) => id in opens ? opens[id] : fn(),
    waitForEvent: async (id: string, options: { timeout: unknown }) => {
      waits.push([id, options.timeout]);
      completed = waits.length >= completesAt;
      return { name: "github/build-run.completed", data: { runId: RUN } };
    },
  });
  const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true };
  yield* Effect.promise(() => walkGithub(ORGANIZATION, target, { kind: "dispatched", runId: RUN }, ATTEMPT, step,
    (effect) => Effect.runPromise(provided(effect))));
  return { waits, looks: githubFinish.mock.calls.map(([, look]) => look) };
});
const START_MS = START_WITHIN_MINUTES * 60_000;

it.live("a wake that proves nothing inside the start window waits out the rest of it, and GitHub's end then ends the build", () =>
  Effect.gen(function* () {
    const openedAt = Date.now();
    const { waits, looks } = yield* walkWoken({ "github-open-web-0": openedAt });
    const startBy = new Date(openedAt + START_MS);
    expect(waits).toEqual([["github-wait-web-0", startBy], ["github-wait-web-1", startBy]]);
    expect(looks).toEqual(["ended"]);
  }), 60_000);

it.live("a start window that runs out after a wake that proved nothing gets its look at once, not after the next poll", () =>
  Effect.gen(function* () {
    const openedAt = Date.now() - START_MS + 60_000;
    const { waits, looks } = yield* walkWoken({ "github-open-web-0": openedAt, "github-open-web-1": openedAt + START_MS }, Infinity);
    expect(waits).toEqual([["github-wait-web-0", new Date(openedAt + START_MS)], ["github-wait-web-1", "1s"]]);
    expect(looks).toEqual(["start_limit"]);
  }), 60_000);

it.live("a walk whose first look was memoized before looks returned their time keeps its old start limit", () =>
  Effect.gen(function* () {
    const { waits, looks } = yield* walkWoken({ "github-open-web-0": true });
    expect(waits).toEqual([["github-wait-web-0", `${START_WITHIN_MINUTES}m`]]);
    expect(looks).toEqual(["start_limit"]);
  }), 60_000);

it.live("a build GitHub passed on before its run checked in is no longer GitHub's, even once the next Builder claims it", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud(github.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));
    // The start limit passes it on before any grant, the same Skip a check-in records when only the next Builder can
    // build a sealed value. That one needs a Machine to answer the mint, which no test here runs.
    expect(yield* Effect.promise(() => store.githubFinish(BUILD, "start_limit", [], null, ATTEMPT, RUN))).toEqual({ ended: { status: "pending", owed: true } });
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toEqual({ passed_on: { why: "no runner started the build in time" } });

    const target = {
      build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true,
    };
    const passedOn = { _tag: "Conflict", message: "GitHub passed this build to the next Builder." };
    const runner = () => new Request(`http://localhost:3000/api/builds/${BUILD}/check-in`, {
      method: "POST", headers: { authorization: `Bearer ${oidcToken()}` },
    });
    const late = Effect.gen(function* () {
      expect(yield* provided(Effect.flip(checkInStoreGithubBuild(runner(), BUILD, "")))).toMatchObject(passedOn);
      expect(yield* provided(Effect.flip(recordStoreGithubBuildSteps(runner(), BUILD, JSON.stringify({ from: 0, events: [] })))))
        .toMatchObject(passedOn);
      expect(yield* provided(storeGithubBuildOpen(target))).toBe(false);
      expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, target, { startLimit: false }, ATTEMPT, RUN))).toBe("done");
    });
    yield* late;

    // The next Builder takes it, with why; the run GitHub passed it on from still holds nothing.
    expect(yield* Effect.promise(() => store.claimDeployment(ORGANIZATION, DEPLOYMENT, "cloud-1"))).toMatchObject({ id: DEPLOYMENT });
    expect(yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: DEPLOYMENT }))).toMatchObject({
      builds: [{ service: "web", status: "pending", message: "no runner started the build in time" }],
    });
    yield* late;
  }), 60_000);

it.live("the start limit keeps a run whose check-in commits while it looks, and does not cancel it", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud(github.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    yield* Effect.promise(() => store.githubDispatched(BUILD, {
      run_id: RUN, run_url: `https://github.com/acme/web/actions/runs/${RUN}`, workflow_ref: WORKFLOW, repository: "acme/web", installation_id: 7, push: false, attempt: ATTEMPT,
    }));
    const { drizzle } = yield* provided(Database);
    const grant = { id: "d".repeat(64), machine: machineId("0"), fingerprint: "f".repeat(64) };
    // The run's check-in as the Store's github_check_in commits it: a grant needs a Machine to mint it, which no test
    // here runs.
    const checkIn = drizzle.execute(sql`
      update config_build set github = jsonb_set(
        jsonb_set(github::jsonb, '{grant}', ${JSON.stringify(grant)}::jsonb), '{checked_in_at}', to_jsonb(${Math.floor(Date.now() / 1000)}::bigint)
      )::text where deployment_id = ${DEPLOYMENT} and service = 'web'`);
    const cloud = yield* provided(cloudStore);
    const finish = cloud.githubFinish.bind(cloud);
    // It commits after the start limit's look read the build with no grant, before githubFinish re-reads it.
    vi.spyOn(cloud, "githubFinish").mockImplementationOnce(async (...args) => {
      await Effect.runPromise(provided(checkIn));
      return finish(...args);
    });
    const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true };
    const cancelledBefore = github.cancelsOf(RUN);

    expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, target, { startLimit: true }, ATTEMPT, RUN))).toBe("waiting");
    expect(github.cancelsOf(RUN)).toBe(cancelledBefore);
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toMatchObject({ held: { status: "building", grant } });
  }), 60_000);

it.live("a record whose first try handed the build to the run and lost its answer follows that run, and the start limit passes it on", () =>
  Effect.gen(function* () {
    let dispatches = 0;
    const retryGithub = acmeGithub({ workflow: () => activeWorkflow, dispatch: () => RUN + dispatches++ });
    const services = yield* storeTestCloud(retryGithub.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    const cloud = yield* provided(cloudStore);
    vi.spyOn(cloud, "githubStart").mockResolvedValue({ kind: "dispatch", runner: "ubuntu-latest", foreign: [] });
    // The hand-off to run 9001 commits, and its answer is lost.
    const dispatched = cloud.githubDispatched.bind(cloud);
    vi.spyOn(cloud, "githubDispatched").mockImplementationOnce(async (...args) => {
      await dispatched(...args);
      throw new RpcError({ code: "unavailable", message: "The Config Store did not answer in time; the outcome is unknown", details: null });
    });
    const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true };
    const cancels = () => retryGithub.cancelsOf(RUN);

    // The record is retried, never the dispatch: it finds run 9001 holding the build and follows it.
    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target))).toEqual({ kind: "dispatched", runId: RUN });
    expect([dispatches, cancels()]).toEqual([1, 0]);
    expect(yield* provided(storeGithubBuildOpen(target))).toBe(true);
    // The run never checks in: the start limit passes it on, and the Servers are next.
    expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, target, { startLimit: true }, ATTEMPT, RUN))).toBe("done");
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toEqual({ passed_on: { why: "no runner started the build in time" } });
    expect(yield* Effect.promise(() => store.read(ORGANIZATION, { query: "deployment", id: DEPLOYMENT }))).toMatchObject({
      builds: [{ service: "web", status: "pending", message: "no runner started the build in time" }],
    });
  }), 60_000);

it.live("a record whose first try commits under its retry follows that one run, and cancels nothing", () =>
  Effect.gen(function* () {
    let dispatches = 0;
    const retryGithub = acmeGithub({ workflow: () => activeWorkflow, dispatch: () => RUN + dispatches++ });
    const services = yield* storeTestCloud(retryGithub.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(
      Effect.provide(services),
      Effect.provideService(GithubOidcKeys, { keys: Effect.succeed([jwk]) }),
    );
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD }, ATTEMPT));
    const cloud = yield* provided(cloudStore);
    vi.spyOn(cloud, "githubStart").mockResolvedValue({ kind: "dispatch", runner: "ubuntu-latest", foreign: [] });
    // The hand-off to run 9001 times out before it commits, and its work goes on: it commits just before the record's
    // retry hands the build to the same run.
    const dispatched = cloud.githubDispatched.bind(cloud);
    let delayed: Parameters<typeof dispatched> | undefined;
    vi.spyOn(cloud, "githubDispatched").mockImplementation(async (...args) => {
      if (delayed === undefined) {
        delayed = args;
        throw new RpcError({ code: "unavailable", message: "The Config Store did not answer in time; the outcome is unknown", details: null });
      }
      await dispatched(...delayed);
      return dispatched(...args);
    });
    const target = { build: BUILD, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true };
    const { cancelsOf } = retryGithub;

    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target))).toEqual({ kind: "dispatched", runId: RUN });
    expect(dispatches).toBe(1);
    expect(cancelsOf(RUN)).toBe(0);
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toMatchObject({ held: { status: "building", run: { run_id: RUN } } });
    // Run 9001 never checks in: the start limit passes it on, and the Servers are next.
    expect(yield* provided(checkStoreGithubBuild(ORGANIZATION, target, { startLimit: true }, ATTEMPT, RUN))).toBe("done");
    expect(yield* Effect.promise(() => store.githubBuild(BUILD))).toEqual({ passed_on: { why: "no runner started the build in time" } });
  }), 60_000);

it.live("a rule build follows its push, and an approved build dispatches, under the rule's own workflow file", () =>
  Effect.gen(function* () {
    // The rule's branch holds the rule template, which the minter dispatches with only the commit.
    let dispatched = 0;
    const ruleTemplate = { ...activeWorkflow, defaultBranch: "trunk", template: "rule" as const, dispatchable: true };
    const authority = fakeGithubAuthority({
      buildWorkflow: () => Effect.succeed(ruleTemplate),
      buildRuns: () => Effect.succeed([{ id: RUN, url: dispatchedRun(RUN).runUrl, headSha: HEAD, event: "push", status: "in_progress", conclusion: null }]),
      dispatchApprovedBuild: () => { dispatched += 1; return Effect.succeed({ runId: RUN + dispatched, runUrl: dispatchedRun(RUN + dispatched).runUrl }); },
    });
    const services = yield* storeTestCloud({ github: fakeGithubApi().service, authority: authority.service });
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(Effect.provide(services));
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    const cloud = yield* provided(cloudStore);
    const started = vi.spyOn(cloud, "githubStart");
    const target = (deployment: string) =>
      ({ build: `${deployment}.web`, service: "web", repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true });
    const admitted = (deployment: string) => Effect.gen(function* () {
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "admit", admit: "deploy", id: deployment, environment: here, services: [], version: null, accept_volume_loss: [],
      }, acmeWeb()));
      yield* Effect.promise(() => store.githubBegin(deployment, ATTEMPT));
      yield* Effect.promise(() => store.pinSources(deployment, { web: HEAD }, ATTEMPT));
    });

    yield* admitted(DEPLOYMENT);
    started.mockResolvedValueOnce({ kind: "follow", workflow: ".github/workflows/ployz-build.yml", workflow_ref: WORKFLOW, commit: HEAD, foreign: [] });
    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target(DEPLOYMENT)))).toEqual({ kind: "dispatched", runId: RUN });

    const approved = "00000000-0000-4000-8000-00000000b1e1";
    yield* admitted(approved);
    started.mockResolvedValueOnce({ kind: "approved", workflow: ".github/workflows/ployz-build.yml", workflow_ref: WORKFLOW, branch: "main", commit: HEAD, foreign: [] });
    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target(approved)))).toEqual({ kind: "dispatched", runId: RUN + 1 });
    expect(authority.calls.filter((call) => call.operation === "dispatchApprovedBuild").map((call) => call.input))
      .toEqual([{ installationId: 7, repositoryId: 42, branch: "main", commit: HEAD }]);
    expect(authority.calls.some((call) => call.operation === "dispatchBuild")).toBe(false);

    // A commit a person approved for a preview names no branch: it builds on the repository's default branch.
    const preview = "00000000-0000-4000-8000-00000000b1e2";
    yield* admitted(preview);
    started.mockResolvedValueOnce({ kind: "approved", workflow: ".github/workflows/ployz-build.yml", workflow_ref: WORKFLOW, commit: HEAD, foreign: [] });
    expect(yield* provided(startStoreGithubBuild(ORGANIZATION, target(preview)))).toEqual({ kind: "dispatched", runId: RUN + 2 });
    expect(authority.calls.filter((call) => call.operation === "dispatchApprovedBuild").map((call) => call.input).at(-1))
      .toEqual({ installationId: 7, repositoryId: 42, branch: "trunk", commit: HEAD });
  }), 60_000);

it.live("a Deployment's builds start in one step, read the workflow once per repository, and a run resumed after a Cloud deploy dispatches nothing twice", () =>
  Effect.gen(function* () {
    let dispatches = 0;
    let workflowChecks = 0;
    const batchGithub = acmeGithub({ workflow: () => { workflowChecks += 1; return activeWorkflow; }, dispatch: () => RUN + dispatches++ });
    const services = yield* storeTestCloud(batchGithub.services);
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(Effect.provide(services));
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    for (const [id, name] of [["00000000-0000-4000-8000-00000000b005", "api"], ["00000000-0000-4000-8000-00000000b006", "docs"]] as const) {
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "create_git_service", id, environment: here, name, repository: "acme/web", branch: null,
      }, acmeWeb()));
    }
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD, api: HEAD, docs: HEAD }, ATTEMPT));
    // An older run's own step skipped docs before Cloud deployed this one.
    yield* Effect.promise(() => store.githubSkip(`${DEPLOYMENT}.docs`, "acme/web has no .github/workflows/ployz-build.yml on its default branch", ATTEMPT));
    const cloud = yield* provided(cloudStore);
    vi.spyOn(cloud, "githubStart").mockResolvedValue({ kind: "dispatch", runner: "ubuntu-latest", foreign: [] });
    const targets = ["web", "api", "docs"].map((service) =>
      ({ build: `${DEPLOYMENT}.${service}`, service, repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true }));

    const started = yield* provided(startAll(ORGANIZATION, DEPLOYMENT, targets));
    expect(started.map((answer) => answer.kind)).toEqual(["dispatched", "dispatched", "done"]);
    expect(new Set(started.map((answer) => answer.kind === "dispatched" ? answer.runId : null))).toEqual(new Set([RUN, RUN + 1, null]));
    expect([dispatches, workflowChecks]).toEqual([2, 1]);

    // Run again, as a retried step or a run that started its builds under older step ids: it follows each run it
    // started, leaves the skipped build alone, and dispatches no other.
    expect(yield* provided(startAll(ORGANIZATION, DEPLOYMENT, targets))).toEqual(started);
    expect(dispatches).toBe(2);
  }), 60_000);

it.live("a build whose start fails before GitHub is asked fails the start step before any build is dispatched, so its retry dispatches each once", () =>
  Effect.gen(function* () {
    const dispatched: string[] = [];
    let failing = true;
    const api = fakeGithubApi({ "/repos/acme/web": { id: 42, full_name: "acme/web" } });
    const authority = fakeGithubAuthority({
      buildWorkflow: () => Effect.succeed(activeWorkflow),
      dispatchBuild: ({ inputs: { build } }) => Effect.sync(() => {
        dispatched.push(build);
        return dispatchedRun(RUN + dispatched.length - 1);
      }),
      cancelBuild: () => Effect.void,
    });
    const services = yield* storeTestCloud({ github: api.service, authority: authority.service });
    const provided = <A, E, R>(program: Effect.Effect<A, E, R>) => program.pipe(Effect.provide(services));
    yield* provided(seedStoreOrganization(ORGANIZATION));
    const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
    for (const [id, name] of [["00000000-0000-4000-8000-00000000b005", "api"], ["00000000-0000-4000-8000-00000000b006", "docs"]] as const) {
      yield* Effect.promise(() => store.write(ORGANIZATION, {
        command: "create_git_service", id, environment: here, name, repository: "acme/web", branch: null,
      }, acmeWeb()));
    }
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    yield* Effect.promise(() => store.githubBegin(DEPLOYMENT, ATTEMPT));
    yield* Effect.promise(() => store.pinSources(DEPLOYMENT, { web: HEAD, api: HEAD, docs: HEAD }, ATTEMPT));
    const cloud = yield* provided(cloudStore);
    vi.spyOn(cloud, "githubStart").mockImplementation(async (id) => {
      if (failing && id.endsWith(".docs")) {
        throw new RpcError({ code: "unavailable", message: "The Config Store did not answer in time; the outcome is unknown", details: null });
      }
      return { kind: "dispatch", runner: "ubuntu-latest", foreign: [] };
    });
    const targets = ["web", "api", "docs"].map((service) =>
      ({ build: `${DEPLOYMENT}.${service}`, service, repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: true }));

    expect(yield* Effect.flip(provided(startAll(ORGANIZATION, DEPLOYMENT, targets)))).toMatchObject({ code: "unavailable" });
    expect(dispatched).toEqual([]);
    failing = false;
    expect((yield* provided(startAll(ORGANIZATION, DEPLOYMENT, targets))).map((answer) => answer.kind)).toEqual(["dispatched", "dispatched", "dispatched"]);
    expect([...dispatched].sort()).toEqual(targets.map(({ build }) => build).sort());
  }), 60_000);
