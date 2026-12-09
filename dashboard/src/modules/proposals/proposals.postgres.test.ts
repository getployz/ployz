import { generateKeyPairSync, sign as cryptoSign } from "node:crypto";
import { it } from "@effect/vitest";
import type { RuntimeView, TrustedPasskey } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { expect, vi } from "vitest";
import type { JsonObject } from "#/db/tables";
import { asTestDouble } from "#/lib/test-double";
import { type AgentCaller, FULL_GRANT } from "#/modules/identity/actor";
import { runAsAgent } from "#/test/agent-call";
import type { ToolOutcome } from "#/modules/agent/agent";
import { findService } from "#/modules/config-store/store-lookup.server";
import type { Caller } from "#/modules/identity/actor";
import { session, user } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";
import { refusalFor } from "#/modules/organization/permissions";
import {
  advanceProposal,
  fillDeploy,
  createProposal,
  decideProposal,
  askedStanding,
  getProposal,
  MISMATCHED_APPROVAL,
  MISMATCHED_DEVICE,
  MOVED_APPROVAL,
  UNSIGNED_APPROVAL,
  pendingProposals,
  presentProposal,
  proposalStatus,
  stageStep,
  sweepProposals,
} from "#/modules/proposals/proposals.server";
import { DEPLOY_MOVED, type ProposalStep } from "#/modules/proposals/proposal";
import type { CliCall } from "#/modules/commands/cli-call.server";
import { proposalsCliRoutes } from "#/modules/proposals/proposals.cli.server";
import { approvalShow } from "#/modules/proposals/proposals.commands.server";
import { proposeServiceAct, proposeStoreWrite } from "#/modules/proposals/proposal-link.server";
import { operationProposals } from "#/modules/proposals/tables";
import type { Change, ConfigCommand, ConfigQuery, ConfigStore, ConfigTrusted, DiffView, MachineId } from "@ployz/sdk";
import { RpcError } from "#/modules/runtime/ployz.server";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { readStore } from "#/modules/config-store/config-store.server";
import { RunningObserver } from "#/modules/config-store/running-evidence.server";
import { envPath } from "#/modules/config-store/setting-paths";
import { type DeployLink, linkDeploy } from "#/modules/deploy-approval/deploy-link.server";
import { createOrganizationToken, revokeCredential } from "#/modules/identity/organization-token.server";
import { OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { serviceAct } from "#/modules/service-act/tables";
import { AuthLive } from "#/modules/identity/auth.server";
import { Database } from "#/server/database.server";
import { acmeWeb, enrollStoreServer, seedStoreGitService, seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";
import { answer, approveSigned, passkeyOf, sessionApproval, signedApproval, trusting } from "#/test/passkey-approval";
import { NOT_YOUR_PASSKEY, PasskeyTrust, SESSION_OVER, UNREACHED_PASSKEY, UNTRUSTED_DEVICE, UNTRUSTED_PASSKEY } from "#/modules/passkeys/passkey-check.server";
import { signingInput } from "#/modules/passkeys/passkey-statement";
import { proposalStatement, statementOperation } from "#/modules/proposals/proposal-statement";
import { withRows } from "#/test/organization-runtime";

const ORGANIZATION = "00000000-0000-4000-8000-00000000b301";
const PROJECT = "00000000-0000-4000-8000-00000000b303";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000b304";
const SERVICE = "00000000-0000-4000-8000-00000000b305";
const BROWSER = "00000000-0000-4000-8000-00000000b3a0";
/** The agent login's token the CLI asks with. */
const AGENT_TOKEN = "00000000-0000-4000-8000-00000000b3a2";
const ASKED = "00000000-0000-4000-8000-00000000b3b0";
const ASKED_AGAIN = "00000000-0000-4000-8000-00000000b3b1";
const DEPLOYMENT = "00000000-0000-4000-8000-00000000b306";
const CONTAINER = "c".repeat(64);
const MACHINE = "b".repeat(32);
const production = { project: "shop", environment: "production" };
const page = { at: "here", ...production } as const;

const LinkRefusal = Schema.Struct({ details: Schema.Struct({ proposal_id: Schema.String }) });
const Created = Schema.Struct({ ok: Schema.Literal(true), value: Schema.Struct({ proposal_id: Schema.String }) });
const idOf = (result: ToolOutcome) =>
  Schema.decodeUnknownOption(Created)(result).pipe(Option.map((created) => created.value.proposal_id), Option.getOrElse(() => expect.fail("no proposal")));

/** Shop with `web`, an agent acting for its owner, and a member who can approve from the dashboard. */
const shop = Effect.fn(function* () {
  const services = yield* storeTestCloudWith(AuthLive);
  const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
  const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
  // `web` deployed, its Applied State written as a finished Deployment would, so the Servers know it by name.
  yield* Effect.promise(() => store.write(ORGANIZATION, {
    command: "admit", admit: "deploy", id: DEPLOYMENT, environment: { project: null, environment: null }, services: [], version: null, accept_volume_loss: [],
  }, acmeWeb()));
  yield* provided(Effect.flatMap(Database, ({ drizzle }) => Effect.gen(function* () {
    yield* drizzle.execute(sql`update config_deployment set status = 'applied' where id = ${DEPLOYMENT}`);
    yield* drizzle.execute(sql`insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
      select environment_id, service->>'id', organization_id, ${DEPLOYMENT}, 'service', service::text
      from config_saved, lateral jsonb_array_elements(intent::jsonb->'services') service where environment_id = ${ENVIRONMENT}`);
  })));
  const found = (yield* provided(findService(ORGANIZATION, ENVIRONMENT, "web"))) ?? expect.fail("no web");
  const agent: AgentCaller = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: BROWSER }, role: "owner", support: null, via: "agent" };
  const owner: Caller = { ...agent, via: "dashboard" };
  const capabilities: string[] = [];
  let readable = true;
  let enforcing = true;
  let running: string[] = [];
  const frame = () => asTestDouble<RuntimeView>()({
    services: [{ identity: `${found.namespace}/${found.runtime}`, containers: [{ container_id: CONTAINER, machine_id: MACHINE }], hook_containers: [] }],
    machines: [{ machine: { id: MACHINE, name: "machine-2", runtime: { device_enforcement: enforcing, capabilities } } }],
    containers: [],
    incomplete: [],
  });
  const cluster = <A, E, R>(effect: Effect.Effect<A, E, R>) => provided(effect.pipe(Effect.provideService(
    OrganizationRuntime,
    withRows(asTestDouble<OrganizationRuntimeService>()({
      open: () => readable
        ? Effect.succeed({ status: "connected" as const, connected: asTestDouble<PloyzSession>()({ runtimeRows: () => Effect.succeed(frame()) }) })
        : Effect.succeed({ status: "unreachable" as const }),
    })),
  ), Effect.provideService(RunningObserver, { observe: async () => ({ services: running, unanswered: [] }) })));
  const acts = provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.select({ id: serviceAct.id, verb: serviceAct.verb, step: serviceAct.proposalStep, proposal: serviceAct.proposalId, key: serviceAct.state })
      .from(serviceAct).orderBy(serviceAct.requestedAt);
  }));
  const ended = (actId: string, state: "done" | "failed") => provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.update(serviceAct).set({ state, endedAt: new Date() }).where(eq(serviceAct.id, actId));
  }));
  const call = (tool: string, input: JsonObject, key = `call-${Math.random()}`) =>
    cluster(runAsAgent(agent, { tool, input, key, page })).pipe(Effect.map((result) => result.outcome));
  const staged = Effect.gen(function* () {
    const id = idOf(yield* call("proposal_create", {}));
    expect(yield* call("service_action", { service: "web", action: "stop", proposal: id })).toMatchObject({ ok: true, value: { step: 1 } });
    expect(yield* call("service_action", { service: "web", action: "start", proposal: id })).toMatchObject({ ok: true, value: { step: 2 } });
    return id;
  });
  /** Servers that don't enforce device approval: what a Deploy needs is only the agent gate's person. */
  const enforce = (on: boolean) => { enforcing = on; };
  /** The Services the Servers run in shop/production besides what it holds, as a full Deploy's prune sees them. */
  const runs = (names: readonly string[]) => { running = names.map((name) => `${found.namespace}/${name}`); };
  /** How many Deployments the Store holds with the id the proposal's Deploy admits. */
  const admitted = (proposal: string) => provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle.select({ steps: operationProposals.steps }).from(operationProposals).where(eq(operationProposals.id, proposal));
    const [step] = row?.steps ?? [];
    const id = step !== undefined && "deploy" in step ? step.deploy.command.id : expect.fail("not a deploy");
    return (yield* drizzle.execute(sql`select id from config_deployment where id = ${id}`, "objects")).length;
  }));
  const write = (command: ConfigCommand) => Effect.promise(() => store.write(ORGANIZATION, command, acmeWeb()));
  return { provided, cluster, agent, owner, found, acts, ended, call, staged, enforce, runs, write, admitted, store };
});

it.live("an agent stages steps without running any, presents them, and the person sees them in order", () =>
  Effect.gen(function* () {
    const { call, staged, acts, provided, agent } = yield* shop();
    const id = yield* staged;
    expect(yield* acts).toEqual([]);
    expect(yield* call("deploy", { proposal: id })).toMatchObject({ ok: false, refusal: { code: "invalid_argument", message: "Only service_action can be staged into a proposal. Call deploy without proposal." } });
    expect(yield* provided(stageStep(agent, id, { environment: "00000000-0000-4000-8000-00000000b3ee", service: "web", verb: "stop", only: null })))
      .toMatchObject({ ok: false, refusal: { code: "invalid_argument", message: "This proposal runs in shop/production. Stage steps for that environment, or create a proposal for this one." } });
    expect(yield* call("service_action", { service: "api", action: "stop", proposal: id })).toMatchObject({ ok: false, refusal: { code: "not_found" } });
    expect(yield* call("service_action", { service: "web", action: "stop", proposal: "00000000-0000-4000-8000-00000000b3ff" })).toMatchObject({ ok: false, refusal: { code: "not_found" } });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
    expect(yield* call("approvals", { proposal: id })).toMatchObject({ ok: true, value: { status: "draft", steps: [{ index: 1, verb: "stop", state: "not_run" }, { index: 2, verb: "start", state: "not_run" }] } });
    expect(yield* call("proposal_present", { proposal: id })).toMatchObject({ ok: true, value: { steps: 2 } });
    expect(yield* call("service_action", { service: "web", action: "restart", proposal: id })).toMatchObject({ ok: false, refusal: { code: "conflict" } });
    expect(yield* call("proposal_present", { proposal: id })).toMatchObject({ ok: false, refusal: { code: "conflict" } });
    const [pending] = yield* provided(pendingProposals(ORGANIZATION));
    expect(pending).toMatchObject({ id, status: "presented", project: "shop", environment: "production", requested_by: agent.userId, steps: [
      { verb: "stop", service: "web", only: null, namespace: expect.any(String), runtime: "web" },
      { verb: "start", service: "web", only: null },
    ] });
    // Someone else's draft can't be added to.
    const other = yield* provided(createProposal({ ...agent, credential: { kind: "oauth", id: "cli-oauth", client: null } }, production));
    const otherId = other.ok && "value" in other ? other.value.proposal_id : expect.fail("no proposal");
    expect(yield* provided(stageStep(agent, otherId, { environment: ENVIRONMENT, service: "web", verb: "stop", only: null }))).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(yield* provided(presentProposal(agent, otherId))).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
  }));

it.live("an approval runs the first step, each done step starts the next, and a failed one stops the rest", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, ended } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    let rows = yield* acts;
    expect(rows).toMatchObject([{ verb: "stop", step: 0, proposal: id }]);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { status: "approved", steps: [{ state: "accepted" }, { state: "waiting" }] } });
    // Approving again, or denying, answers that it was decided and runs nothing more.
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: "This proposal was already decided elsewhere (approved)." });
    expect(yield* cluster(decideProposal(owner, id, { reject: {} }))).toMatchObject({ ok: false, message: expect.stringContaining("already decided") });
    expect(yield* acts).toHaveLength(1);
    // The run's end is what starts the next step; a replay of that end admits the same step once.
    const first = rows[0]?.id ?? expect.fail("no act");
    yield* ended(first, "done");
    yield* cluster(advanceProposal({ actId: first, organizationId: ORGANIZATION }));
    yield* cluster(advanceProposal({ actId: first, organizationId: ORGANIZATION }));
    rows = yield* acts;
    expect(rows).toMatchObject([{ verb: "stop", step: 0 }, { verb: "start", step: 1, proposal: id }]);
    const second = rows[1]?.id ?? expect.fail("no second act");
    yield* ended(second, "done");
    yield* cluster(advanceProposal({ actId: second, organizationId: ORGANIZATION }));
    expect(yield* acts).toHaveLength(2);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: "done" }, { state: "done" }] } });
  }));

it.live("an approval that doesn't answer this proposal as it stands runs nothing", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, agent } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    const other = yield* staged;
    yield* call("proposal_present", { proposal: other });
    const bo = yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [person] = yield* drizzle.insert(user).values({ email: "bo.signer@example.test", name: "Bo" }).returning();
      yield* drizzle.insert(member).values({ userId: person?.id ?? "", organizationId: ORGANIZATION, role: "member" });
      return { ...owner, userId: person?.id ?? expect.fail("no person"), role: "member" } satisfies Caller;
    }));
    const refused = (decision: Parameters<typeof decideProposal>[2]) => cluster(decideProposal(owner, id, decision));
    expect(yield* refused({ approve: {} })).toEqual({ ok: false, message: MOVED_APPROVAL });
    // Another member's passkey, the owner's passkey over another proposal, and an answer made for another origin.
    expect(yield* refused(yield* provided(signedApproval(bo, id)))).toEqual({ ok: false, message: NOT_YOUR_PASSKEY, passkey: "untrusted" });
    const otherSigned = yield* provided(signedApproval(owner, other));
    expect(yield* refused(otherSigned)).toEqual({ ok: false, message: MISMATCHED_APPROVAL });
    const passkey = yield* provided(passkeyOf(owner.userId));
    expect(yield* refused({ approve: { passkey: answer(passkey, new Uint8Array(32), { id: "localhost", origin: "http://localhost:3000" }) } })).toEqual({ ok: false, message: MISMATCHED_APPROVAL });
    // A step swapped in the database after the card drew is not what the passkey signed.
    const signed = yield* provided(signedApproval(owner, id));
    const swap = (steps: ProposalStep[]) => provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.update(operationProposals).set({ steps }).where(eq(operationProposals.id, id))));
    const [row] = yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.select({ steps: operationProposals.steps }).from(operationProposals).where(eq(operationProposals.id, id))));
    const steps = row?.steps ?? expect.fail("no steps");
    const seen = yield* Effect.promise(async () => statementOperation(await proposalStatement({ id, steps })));
    yield* swap([...steps].reverse());
    expect(yield* refused(signed)).toEqual({ ok: false, message: MISMATCHED_APPROVAL });
    expect(yield* refused({ approve: { seen } })).toEqual({ ok: false, message: MOVED_APPROVAL });
    yield* swap(steps);
    // A passkey no Server trusts, while the Servers answer.
    const untrusted = { entry: () => Effect.succeed(null), trusted: () => Effect.succeed([{ id: MACHINE, server: "machine-2", passkeys: [], keys: null }]) };
    expect(yield* refused(signed).pipe(Effect.provideService(PasskeyTrust, untrusted))).toEqual({ ok: false, message: UNTRUSTED_PASSKEY, passkey: "untrusted" });
    expect(yield* acts).toEqual([]);
    expect(yield* provided(proposalStatus(agent, id))).toMatchObject({ ok: true, value: { status: "presented" } });
    // The same answer from the owner's own passkey, trusted by a Server, approves it and starts the first step.
    expect(yield* refused(signed).pipe(Effect.provideService(PasskeyTrust, trusting(passkey)))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* acts).toMatchObject([{ verb: "stop", step: 0, proposal: id }]);
  }));

it.live("a browser session's answer approves only for this Cluster, while it is live, signed by its own key", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    const passkey = yield* provided(passkeyOf(owner.userId));
    const ours = Buffer.alloc(32, 9).toString("base64");
    const now = Date.now();
    const live = { issued_at: now - 60_000, expires_at: now + 14 * 60_000 };
    const decide = (decision: Parameters<typeof decideProposal>[2]) =>
      cluster(decideProposal(owner, id, decision)).pipe(Effect.provideService(PasskeyTrust, trusting(passkey)));

    const elsewhere = yield* provided(sessionApproval(owner, id, ours, live));
    const other = yield* provided(sessionApproval(owner, id, Buffer.alloc(32, 8).toString("base64"), live));
    expect(yield* decide(other)).toEqual({ ok: false, message: MISMATCHED_APPROVAL });
    expect(yield* decide(yield* provided(sessionApproval(owner, id, ours, { issued_at: now - 20 * 60_000, expires_at: now - 5 * 60_000 })))).toEqual({ ok: false, message: SESSION_OVER });
    const forged = yield* provided(sessionApproval(owner, id, ours, live, generateKeyPairSync("ed25519").privateKey));
    expect(yield* decide(forged)).toEqual({ ok: false, message: MISMATCHED_APPROVAL });
    expect(yield* acts).toEqual([]);

    expect(yield* decide(elsewhere)).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* acts).toMatchObject([{ verb: "stop", step: 0, proposal: id }]);
  }));

it.live("a plan no Server checks a passkey for approves on the operation the person saw", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    const [pending] = yield* provided(pendingProposals(ORGANIZATION));
    const seen = yield* Effect.promise(async () => statementOperation(await proposalStatement(pending ?? expect.fail("no proposal"))));
    expect(yield* cluster(decideProposal(owner, id, { approve: { seen } }))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* acts).toMatchObject([{ verb: "stop", step: 0, proposal: id }]);
  }));

it.live("an agent lists what waits, and a Device a Server trusts approves with its signature of the proposal as it stands", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    expect(yield* call("approvals", {})).toMatchObject({ ok: true, value: [{ id, at: "shop/production", yours: true }] });
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    const key = Buffer.from(publicKey.export({ format: "jwk" }).x ?? expect.fail("no key"), "base64url").toString("hex");
    const proposal = yield* provided(getProposal(ORGANIZATION, id));
    const statement = yield* Effect.promise(() => proposalStatement(proposal));
    const sign = (body: string) => cryptoSign(null, signingInput(body, "proposal"), privateKey).toString("hex");
    const servers = (devices: string[]) => ({ entry: () => Effect.succeed(null), trusted: () => Effect.succeed([{ id: MACHINE, server: "machine-2", passkeys: [], keys: { devices, grants: [], passkeys: [] } }]) });
    const decide = (signature: string, trust: ReturnType<typeof servers>) =>
      cluster(decideProposal(owner, id, { approve: { device: { key, signature } } })).pipe(Effect.provideService(PasskeyTrust, trust));
    expect(yield* decide(sign(`${statement}\n`), servers([key]))).toEqual({ ok: false, message: MISMATCHED_DEVICE });
    expect(yield* decide(sign(statement), servers(["0".repeat(64)]))).toEqual({ ok: false, message: UNTRUSTED_DEVICE });
    expect(yield* acts).toEqual([]);
    expect(yield* decide(sign(statement), servers([key]))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* acts).toMatchObject([{ verb: "stop", step: 0, proposal: id }]);
  }));

it.live("the entry trusting the passkey approves without asking every Server, and the rest are asked only when it doesn't", () =>
  Effect.gen(function* () {
    const { call, staged, acts, ended, cluster, provided, owner } = yield* shop();
    const passkey = yield* provided(passkeyOf(owner.userId));
    type Answer = { id: string; server: string; keys: null; passkeys: { code: string; trusted: TrustedPasskey }[] | null };
    const servers = Array.from({ length: 250 }, (_, index): Answer => ({
      id: index.toString(16).padStart(32, "0"), server: `machine-${index}`, keys: null,
      passkeys: index === 249 ? [{ code: passkey.code, trusted: asTestDouble<TrustedPasskey>()({}) }] : [],
    }));
    let fannedOut = 0;
    const trust = (entry: string[] | null, answering = servers) => ({
      entry: () => Effect.succeed(entry === null ? null : { passkeys: entry, devices: [] as string[], deviceKeys: [] as string[] }),
      trusted: () => Effect.sync(() => { fannedOut += 1; return answering; }),
    });
    const endEveryAct = Effect.gen(function* () {
      for (const act of yield* acts) yield* ended(act.id, "done");
    });
    const decide = (trusts: ReturnType<typeof trust>) => Effect.gen(function* () {
      const id = yield* staged;
      yield* call("proposal_present", { proposal: id });
      const signed = yield* provided(signedApproval(owner, id));
      const decided = yield* cluster(decideProposal(owner, id, signed)).pipe(Effect.provideService(PasskeyTrust, trusts));
      yield* endEveryAct;
      return decided;
    });
    expect(yield* decide(trust([passkey.code]))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(fannedOut).toBe(0);
    expect(yield* decide(trust(["aaaaaaaaaa"]))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(fannedOut).toBe(1);
    expect(yield* decide(trust(null))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(fannedOut).toBe(2);
    expect(yield* decide(trust(null, servers.slice(0, 249)))).toEqual({ ok: false, message: UNTRUSTED_PASSKEY, passkey: "untrusted" });
    expect(yield* decide(trust([], servers.map((server) => ({ ...server, passkeys: null }))))).toEqual({ ok: false, message: UNREACHED_PASSKEY });
    expect(fannedOut).toBe(4);
  }));

it.live("a step with more than one run reads as its newest", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, ended } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true });
    const [first] = yield* acts;
    yield* ended(first?.id ?? expect.fail("no act"), "failed");
    const again = (id: string, state: "done" | "failed", later: number) => provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [run] = yield* drizzle.select().from(serviceAct).where(eq(serviceAct.id, first?.id ?? ""));
      if (run === undefined) return expect.fail("no run");
      yield* drizzle.insert(serviceAct).values({ ...run, id, state, reason: null, inngestRunId: null, endedAt: new Date(), requestedAt: new Date(run.requestedAt.getTime() + later) });
    }));
    yield* again("00000000-0000-4000-8000-00000000b3a1", "done", 1_000);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: "done" }, { state: "waiting" }] } });
    yield* again("00000000-0000-4000-8000-00000000b3a2", "failed", 2_000);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: "failed" }, { state: "not_run" }] } });
  }));

it.live("a step that fails leaves the ones after it unrun", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, ended } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true });
    const [first] = yield* acts;
    yield* ended(first?.id ?? expect.fail("no act"), "failed");
    yield* cluster(advanceProposal({ actId: first?.id ?? "", organizationId: ORGANIZATION }));
    expect(yield* acts).toHaveLength(1);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: "failed" }, { state: "not_run" }] } });
  }));

it.live("a first step that can't start hands the proposal back to waiting", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, agent } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    // The asker leaves; another owner approves.
    const bob = yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [person] = yield* drizzle.insert(user).values({ email: "bob@example.test", name: "Bob" }).returning();
      yield* drizzle.insert(member).values({ userId: person?.id ?? "", organizationId: ORGANIZATION, role: "owner" });
      yield* drizzle.delete(member).where(eq(member.userId, agent.userId));
      return person?.id ?? expect.fail("no person");
    }));
    expect(yield* cluster(approveSigned({ ...owner, userId: bob }, id))).toMatchObject({ ok: false, message: expect.stringMatching(/^It didn't run: .* It's still waiting for approval\.$/) });
    expect(yield* acts).toEqual([]);
    expect(yield* provided(pendingProposals(ORGANIZATION))).toMatchObject([{ id, status: "presented" }]);
    const [row] = yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.select({ halt: operationProposals.halt }).from(operationProposals).where(eq(operationProposals.id, id))));
    expect(row).toEqual({ halt: null });
  }));

it.live("the member who asked withdraws their own stop, and it runs nothing", () =>
  Effect.gen(function* () {
    const { provided, cluster, agent, owner } = yield* shop();
    const [person] = yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.insert(user).values({ email: "ada.member@example.test", name: "Ada Member" }).returning()));
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.insert(member).values({ userId: person?.id ?? "", organizationId: ORGANIZATION, role: "member" })));
    const ada: AgentCaller = { ...agent, userId: person?.id ?? "", credential: { kind: "session", id: "ada-session" }, role: "member" };
    const created = yield* provided(createProposal(ada, production));
    const id = created.ok && "value" in created ? created.value.proposal_id : expect.fail("no proposal");
    expect(yield* provided(stageStep(ada, id, { environment: ENVIRONMENT, service: "web", verb: "stop", only: null }))).toMatchObject({ ok: true });
    expect(yield* provided(presentProposal(ada, id))).toMatchObject({ ok: true });

    expect(yield* cluster(decideProposal(ada, id, { reject: {} }))).toMatchObject({ ok: true, proposal: { status: "denied", withdrawn: true } });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: expect.stringContaining("already decided") });
  }));

it.live("steps staged at once all land, each at its own index, and the plan holds ten at most", () =>
  Effect.gen(function* () {
    const { provided, call, agent } = yield* shop();
    const id = idOf(yield* call("proposal_create", {}));
    const stage = (verb: "stop" | "start" | "restart") => provided(stageStep(agent, id, { environment: ENVIRONMENT, service: "web", verb, only: null }));
    const landed = yield* Effect.all([stage("stop"), stage("start"), stage("restart")], { concurrency: "unbounded" });
    expect(landed.map((result) => result.ok && "value" in result ? result.value.step : expect.fail("not staged")).sort((left, right) => left - right)).toEqual([1, 2, 3]);
    expect(yield* call("approvals", { proposal: id })).toMatchObject({ ok: true, value: { steps: [{ index: 1 }, { index: 2 }, { index: 3 }] } });
    yield* Effect.all(Array.from({ length: 7 }, () => stage("restart")), { concurrency: "unbounded" });
    expect(yield* stage("restart")).toMatchObject({ ok: false, refusal: { code: "invalid_argument", message: "A proposal holds at most 10 steps." } });
    expect(yield* call("approvals", { proposal: id })).toMatchObject({ ok: true, value: { steps: expect.arrayContaining([{ index: 10, verb: "restart", service: "web", state: "not_run", reason: null }]) } });
  }));

it.live("a token limited to other Environments can't open or add to a proposal here, and a step rechecks that before it runs", () =>
  Effect.gen(function* () {
    const { provided, cluster, call, agent, owner, acts, staged } = yield* shop();
    const elsewhere: AgentCaller = { ...agent, credential: { kind: "token", id: "token-staging", grant: { permissions: null, environment: "00000000-0000-4000-8000-00000000b3ff" }, made: "cli" } };
    expect(yield* provided(createProposal(elsewhere, production))).toMatchObject({ ok: false, refusal: { code: "forbidden", details: { environment: "00000000-0000-4000-8000-00000000b3ff" } } });
    const here: AgentCaller = { ...agent, credential: { kind: "token", id: "token-production", grant: { permissions: null, environment: ENVIRONMENT }, made: "cli" } };
    const opened = yield* provided(createProposal(here, production));
    const hereId = opened.ok && "value" in opened ? opened.value.proposal_id : expect.fail("no proposal");
    expect(yield* provided(stageStep(here, hereId, { environment: ENVIRONMENT, service: "web", verb: "stop", only: null }))).toMatchObject({ ok: true });
    // The token's Environments were narrowed after the plan was presented: the step stops rather than run as the member.
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.update(operationProposals).set({ callerEnvironments: ["00000000-0000-4000-8000-00000000b3ff"] }).where(eq(operationProposals.id, id))));
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: expect.stringMatching(/^It didn't run: .*Environment it was made for.* It's still waiting for approval\.$/) });
    expect(yield* acts).toEqual([]);
  }));

it.live("the sweep starts a step whose kickoff was lost, once, and never a step whose turn hasn't come", () =>
  Effect.gen(function* () {
    const { call, staged, acts, cluster, provided, owner, ended } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    // Approved in the database but never kicked off: Cloud fell over between the two.
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.update(operationProposals)
      .set({ status: "approved", decidedByUserId: owner.userId, decidedAt: new Date() }).where(eq(operationProposals.id, id))));
    expect(yield* cluster(sweepProposals())).toEqual([id]);
    let rows = yield* acts;
    expect(rows).toMatchObject([{ verb: "stop", step: 0 }]);
    // Step 0 still running: another sweep starts nothing. Done and its advance lost: the sweep starts step 1, once.
    yield* cluster(sweepProposals());
    expect(yield* acts).toHaveLength(1);
    yield* ended(rows[0]?.id ?? expect.fail("no act"), "done");
    yield* cluster(sweepProposals());
    yield* cluster(sweepProposals());
    rows = yield* acts;
    expect(rows).toMatchObject([{ verb: "stop", step: 0 }, { verb: "start", step: 1 }]);
    // A plan approved over an hour ago is past every step's window and is left alone.
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.update(operationProposals).set({ decidedAt: new Date(Date.now() - 2 * 60 * 60_000) }).where(eq(operationProposals.id, id))));
    expect(yield* cluster(sweepProposals())).toEqual([]);
  }));

it.live("a denial with a blank reason is a denial with none", () =>
  Effect.gen(function* () {
    const { call, staged, cluster, owner } = yield* shop();
    const id = yield* staged;
    yield* call("proposal_present", { proposal: id });
    expect(yield* cluster(decideProposal(owner, id, { reject: { reason: "  " } }))).toMatchObject({ ok: true, proposal: { status: "denied", reason: null } });
  }));

/** The tab the agent's session stands for, signed in, and a Server the Store can deploy to. */
const deployable = Effect.fn(function* () {
  const shopped = yield* shop();
  shopped.enforce(false);
  yield* shopped.provided(enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE as MachineId }));
  yield* shopped.provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.insert(session).values({
    id: BROWSER, userId: shopped.agent.userId, token: "owner-browser-token", expiresAt: new Date(Date.now() + 86_400_000),
  })));
  return shopped;
});

const Linked = Schema.Struct({ ok: Schema.Literal(true), value: Schema.Struct({ proposal_id: Schema.String, status: Schema.Literal("presented"), url: Schema.String }) });

/** The agent's `deploy`, answered with the one link a person opens. */
const linkOf = (answer: ToolOutcome) =>
  Schema.decodeUnknownOption(Linked)(answer).pipe(Option.map(({ value }) => value), Option.getOrElse(() => expect.fail(`no link: ${JSON.stringify(answer)}`)));

it.live("an agent's Deploy becomes one proposal with one link, and one person's approval admits it once", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, admitted } = yield* deployable();
    const { proposal_id: id, url } = linkOf(yield* call("deploy", {}));
    expect(url).toBe(`http://localhost:3000/cloud/shop/approve/${id}`);
    expect(yield* provided(pendingProposals(ORGANIZATION))).toMatchObject([{ id, status: "presented", steps: [{ verb: "deploy" }] }]);
    expect(yield* admitted(id)).toBe(0);
    const [pending] = yield* provided(pendingProposals(ORGANIZATION));
    const seen = yield* Effect.promise(async () => statementOperation(await proposalStatement(pending ?? expect.fail("no proposal"))));
    expect(yield* cluster(decideProposal(owner, id, { approve: { seen } }))).toEqual({ ok: false, message: UNSIGNED_APPROVAL });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* admitted(id)).toBe(1);
    // A second answer, and the sweep that runs the step again, admit nothing more.
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: expect.stringContaining("already decided") });
    yield* cluster(sweepProposals());
    expect(yield* admitted(id)).toBe(1);
    // The proposal reads as its Deployment: not done until it lands.
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: expect.stringMatching(/^(accepted|running)$/) }], deployment: expect.any(Number) } });
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.execute(sql`update config_deployment set status = 'applied' where organization_id = ${ORGANIZATION} and id <> ${DEPLOYMENT}`)));
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { steps: [{ state: "done" }] } });
  }));

it.live("a Deploy overtaken by another reads as denied to the one who asked and leaves the list before anyone opens it", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, agent, write, admitted } = yield* deployable();
    const { proposal_id: first } = linkOf(yield* call("deploy", {}));
    const { proposal_id: overtaken } = linkOf(yield* call("deploy", {}));
    expect(yield* cluster(approveSigned(owner, first))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* provided(askedStanding(agent, overtaken))).toMatchObject({ status: "denied", reason: DEPLOY_MOVED });
    expect(yield* provided(proposalStatus(owner, overtaken))).toMatchObject({ ok: true, value: { status: "denied", withdrawn: false } });
    yield* write({ command: "edit", environment: production, expect: null, changes: [{ op: "set", path: "web.replicas", value: 3 }] });
    const { proposal_id: edited } = linkOf(yield* call("deploy", {}));
    expect(yield* provided(askedStanding(agent, edited))).toMatchObject({ status: "presented" });
    yield* write({ command: "edit", environment: production, expect: null, changes: [{ op: "set", path: "web.replicas", value: 2 }] });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
    expect(yield* provided(askedStanding(agent, edited))).toMatchObject({ status: "denied", reason: DEPLOY_MOVED });
    expect(yield* admitted(overtaken)).toBe(0);
    expect(yield* admitted(edited)).toBe(0);
  }));

it.live("an Environment edited after the link was made is denied at the tap and admits nothing", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, write, admitted } = yield* deployable();
    const { proposal_id: id } = linkOf(yield* call("deploy", {}));
    yield* write({ command: "edit", environment: production, expect: null, changes: [{ op: "set", path: "web.replicas", value: 2 }] });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: DEPLOY_MOVED });
    // The one who asked said yes: a plan that moved under them is denied, not withdrawn.
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { status: "denied", withdrawn: false } });
    expect(yield* admitted(id)).toBe(0);
  }));

it.live("a session that signed out before the tap leaves the Deploy unrun, though its owner is still a member", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, admitted } = yield* deployable();
    const { proposal_id: id } = linkOf(yield* call("deploy", {}));
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.delete(session).where(eq(session.id, BROWSER))));
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: expect.stringContaining("is gone") });
    expect(yield* admitted(id)).toBe(0);
    expect(yield* provided(proposalStatus(owner, id))).toMatchObject({ ok: true, value: { status: "denied", withdrawn: false } });
  }));

it.live("a Deploy asked with no_prune is admitted with no_prune, not as a Deploy that removes what else runs", () =>
  Effect.gen(function* () {
    const { call, cluster, owner, store } = yield* deployable();
    const { proposal_id: id } = linkOf(yield* call("deploy", { no_prune: true }));
    const writes = vi.spyOn(store, "write");
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true });
    expect(writes.mock.calls.map(([, command]) => command)).toMatchObject([{ command: "admit", admit: "deploy", no_prune: true }]);
  }));

const linkedId = (link: DeployLink) => link !== null && "linked" in link ? link.linked.proposal_id : expect.fail(`no link: ${JSON.stringify(link)}`);

/** The Deploy step proposal `id` holds now. */
const deployStep = (id: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ status: operationProposals.status, steps: operationProposals.steps }).from(operationProposals).where(eq(operationProposals.id, id));
  const [step] = row?.steps ?? [];
  return step !== undefined && "deploy" in step ? { status: row?.status, ...step.deploy } : expect.fail("not a deploy");
});

/** `cache`, an image Service with a Volume: a Server that enforces device approval runs it only signed. */
const withCache = ({ write }: { readonly write: (command: ConfigCommand) => Effect.Effect<unknown> }) => Effect.gen(function* () {
  const here = { project: null, environment: null };
  yield* write({ command: "create_service", id: "00000000-0000-4000-8000-00000000b3c0", environment: here, name: "cache", image: "redis:7" });
  yield* write({ command: "create_volume", id: "00000000-0000-4000-8000-00000000b3c1", environment: here, name: "data", storage: { kind: "docker" }, mounts: [{ service: "cache", path: "/data" }] });
});

const madePassword: Change[] = [{ op: "set", path: envPath("web", "PASSWORD"), value: "made" }];

/** An approval page's fill of `changes`, sent at `seen`, the version the page loaded: by default the one the proposal holds now. */
const filledBy = (decider: Caller, id: string, seen?: string | null, changes = madePassword) => Effect.gen(function* () {
  return yield* fillDeploy(decider, id, seen === undefined ? (yield* deployStep(id)).command.version ?? null : seen, changes);
});

/** The revision a review version names. */
const revisionOf = (version: string | null | undefined) => Number(/^(\d+):/u.exec(version ?? "")?.[1]);

/**
 * The Store as it answers a copy whose password has no value yet: it refuses to plan until an edit sets it. With `loss`,
 * a Deploy then deletes the data in `data`, which it asks to accept by name and a person to approve, and admits once both
 * are redeemed. Every other answer is the Store's own.
 */
const pendingCopy = (store: ConfigStore, diff: DiffView) => {
  const answers = { pending: true, loss: false, effect: true, afterEdit: undefined as (() => Promise<void>) | undefined, beforeDiff: undefined as (() => Promise<void>) | undefined };
  const read = store.read.bind(store);
  const write = store.write.bind(store);
  vi.spyOn(store, "read").mockImplementation(async (organization: string, query: ConfigQuery, trusted?: ConfigTrusted) => {
    if (query.query === "diff") await answers.beforeDiff?.();
    if (!answers.pending || query.query !== "plan") return read(organization, query, trusted);
    return Promise.reject(new RpcError({ code: "invalid_argument", message: "web.PASSWORD has no value yet.", details: {
      variable: "web.PASSWORD", environment: ENVIRONMENT, pending: [{ service: "web", id: SERVICE, key: "PASSWORD", generated: "password" }],
    } }));
  });
  vi.spyOn(store, "write").mockImplementation(async (organization, command, trusted, principal) => {
    if (command.command === "edit") {
      const written = await write(organization, command, trusted, principal);
      if (command.changes.some((change) => "path" in change && change.path === madePassword[0]?.path)) answers.pending = false;
      await answers.afterEdit?.();
      return written;
    }
    if (!answers.loss || command.command !== "admit" || command.admit !== "deploy") return write(organization, command, trusted, principal);
    const [version = ""] = (command.version ?? "").split("#loss-");
    const approval = `${version}:loss`;
    if (!(command.accept_volume_loss ?? []).includes("data")) {
      throw new RpcError({ code: "confirmation_required", message: "Deploying loses data of data. Accept each by name", details: { accept: ["data"], version: `${version}#loss-0` } });
    }
    if (trusted?.approval === "required" || JSON.stringify(trusted?.approval) !== JSON.stringify({ approved: approval })) {
      throw new RpcError({ code: "approval_required", message: "A human must approve this first: deletes data", details: {
        approval, effects: answers.effect ? [{ kind: "deletes_volume", name: "data", node: "data", path: "data" }] : [], diff: { ...diff, version },
      } });
    }
    return write(organization, { ...command, version: null, accept_volume_loss: [] }, trusted && { ...trusted, approval: "not_required" }, principal);
  });
  return answers;
};

it.live("a keyless CLI Deploy queues as before when Cloud can't read every Server; an agent's is refused", () =>
  Effect.gen(function* () {
    const shopped = yield* deployable();
    const { provided, agent } = shopped;
    yield* withCache(shopped);
    // No Server answers Cloud, so nothing says whether one would refuse `cache` unsigned. Each Server still checks it.
    const command = admitDeploy(production, ASKED);
    expect(yield* provided(linkDeploy({ ...agent, via: "cli" }, command))).toBeNull();
    expect(yield* provided(linkDeploy(agent, command))).toMatchObject({ refused: { message: expect.stringContaining("Couldn't reach your servers") } });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
  }));

it.live("a full Deploy's prune is on the approval page, and a Service running there since is refused, not pruned", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, admitted, runs } = yield* deployable();
    runs(["old"]);
    const { proposal_id: id } = linkOf(yield* call("deploy", {}));
    expect(yield* provided(deployStep(id))).toMatchObject({ review: { review: { effects: [{ kind: "removes_service", name: "old" }] } } });
    expect(yield* provided(approvalShow.invoke(owner, { proposal: id }, { approved: null, key: null }))).toMatchObject({ ok: true, output: { steps: [{ destroys: expect.arrayContaining(["Removes service old"]) }] } });
    runs(["old", "other"]);
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false });
    expect(yield* admitted(id)).toBe(0);
    expect(yield* provided(deployStep(id))).toMatchObject({ status: "denied" });
  }));

it.live("the same Deploy asked twice at once is one proposal, and its Deployment id asked with another body is refused", () =>
  Effect.gen(function* () {
    const { cluster, provided, agent } = yield* deployable();
    const command = admitDeploy(production, ASKED);
    const [first, second] = yield* Effect.all([cluster(linkDeploy(agent, command)), cluster(linkDeploy(agent, command))], { concurrency: 2 });
    expect(linkedId(second)).toBe(linkedId(first));
    expect(yield* provided(pendingProposals(ORGANIZATION))).toHaveLength(1);
    expect(yield* cluster(linkDeploy(agent, { ...command, no_prune: true }))).toMatchObject({ refused: { code: "conflict" } });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toHaveLength(1);
  }));

it.live("a copy whose password has no value yet and whose Deploy loses data takes one fill and one tap, the loss bound first", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, agent, admitted, store } = yield* deployable();
    const answers = pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));
    answers.loss = true;
    const id = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED))));
    expect((yield* provided(deployStep(id))).review).toBeUndefined();
    expect(yield* cluster(filledBy(owner, id))).toMatchObject({ ok: true });
    expect(yield* provided(deployStep(id))).toMatchObject({
      command: { accept_volume_loss: ["data"], version: expect.stringMatching(/#loss-0$/) },
      review: { review: { effects: [{ kind: "deletes_volume", name: "data" }] } },
    });
    expect(yield* provided(approvalShow.invoke(owner, { proposal: id }, { approved: null, key: null })))
      .toMatchObject({ ok: true, output: { steps: [{ destroys: ["Deletes volume data. Not recoverable."] }], deploy: { version: expect.not.stringContaining("#loss-") } } });
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* admitted(id)).toBe(1);
  }));

it.live("a Volume loss the Deploy accepted that the review doesn't name still shows on the CLI's approval", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, agent, store } = yield* deployable();
    const answers = pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));
    answers.loss = true;
    answers.effect = false;
    const id = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED))));
    expect(yield* cluster(filledBy(owner, id))).toMatchObject({ ok: true });
    expect(yield* provided(approvalShow.invoke(owner, { proposal: id }, { approved: null, key: null })))
      .toMatchObject({ ok: true, output: { steps: [{ destroys: ["Loses data on volume data. Not recoverable."] }] } });
  }));

it.live("a fill another edit beat denies the proposal, even an edit that made the same password", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, agent, store, write } = yield* deployable();
    const answers = pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));

    const id = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED))));
    // One edit made the password and changed the replicas. No fill of this proposal wrote it.
    yield* write({ command: "edit", environment: production, expect: revisionOf((yield* provided(deployStep(id))).command.version), changes: [...madePassword, { op: "set", path: "web.replicas", value: 2 }] });
    expect(yield* cluster(filledBy(owner, id))).toMatchObject({ ok: false, message: DEPLOY_MOVED });
    expect(yield* provided(deployStep(id))).toMatchObject({ status: "denied" });

    answers.pending = true;
    const stale = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED_AGAIN))));
    yield* write({ command: "edit", environment: production, expect: null, changes: [{ op: "set", path: "web.replicas", value: 3 }] });
    expect(yield* cluster(filledBy(owner, stale))).toMatchObject({ ok: false, message: DEPLOY_MOVED });
    expect(yield* provided(deployStep(stale))).toMatchObject({ status: "denied" });
  }));

it.live("a Deploy waiting on a Pending value reads as denied once another edit lands, and as waiting through its own fill", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, agent, store, write } = yield* deployable();
    const answers = pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));
    const beaten = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED))));
    yield* write({ command: "edit", environment: production, expect: revisionOf((yield* provided(deployStep(beaten))).command.version), changes: [{ op: "set", path: "web.replicas", value: 2 }] });
    expect(yield* provided(askedStanding(agent, beaten))).toMatchObject({ status: "denied", reason: DEPLOY_MOVED });

    const filled = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED_AGAIN))));
    let midFill: unknown;
    answers.afterEdit = async () => { midFill = await Effect.runPromise(provided(askedStanding(agent, filled))); };
    expect(yield* cluster(filledBy(owner, filled))).toMatchObject({ ok: true });
    expect(midFill).toMatchObject({ status: "presented" });
    expect(yield* provided(askedStanding(agent, filled))).toMatchObject({ status: "presented" });

    answers.pending = true;
    const raced = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, "00000000-0000-4000-8000-00000000b3b2"))));
    let reached = () => {};
    const atDiff = new Promise<void>((resolve) => { reached = resolve; });
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    answers.beforeDiff = async () => { answers.beforeDiff = undefined; reached(); await held; };
    const reader = Effect.runPromise(provided(askedStanding(agent, raced)));
    yield* Effect.promise(() => atDiff);
    let raceRead: unknown;
    answers.afterEdit = async () => { answers.afterEdit = undefined; release(); raceRead = await reader; };
    expect(yield* cluster(filledBy(owner, raced, undefined, [{ op: "set", path: envPath("web", "PASSWORD"), value: "made while read" }]))).toMatchObject({ ok: true });
    expect(raceRead).toMatchObject({ status: "presented" });
  }));

it.live("a second approval page that loaded before the first page's fill resumes that fill and makes no password of its own", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, agent, admitted, store } = yield* deployable();
    pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));
    const id = linkedId(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED))));
    const loaded = (yield* provided(deployStep(id))).command.version ?? null;
    const first = yield* cluster(filledBy(owner, id, loaded));
    expect(first).toMatchObject({ ok: true });
    const bound = (yield* provided(deployStep(id))).command.version;
    expect(yield* cluster(filledBy(owner, id, loaded, [{ op: "set", path: envPath("web", "PASSWORD"), value: "made again" }]))).toEqual(first);
    expect((yield* provided(deployStep(id))).command.version).toBe(bound);
    expect(revisionOf((yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production }))).version)).toBe(revisionOf(bound));
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* admitted(id)).toBe(1);
  }));

it.live("the same Deploy asked again after its approval finds that proposal; another body under its id is refused", () =>
  Effect.gen(function* () {
    const { cluster, owner, agent, admitted } = yield* deployable();
    const command = admitDeploy(production, ASKED);
    const id = linkedId(yield* cluster(linkDeploy(agent, command)));
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    expect(yield* cluster(linkDeploy(agent, command))).toMatchObject({ linked: { proposal_id: id, status: "approved" } });
    expect(yield* cluster(linkDeploy(agent, { ...command, no_prune: true }))).toMatchObject({ refused: { code: "conflict" } });
    expect(yield* admitted(id)).toBe(1);
  }));

it.live("a full Deploy whose only reviewed prune target is gone by the tap is refused, not run", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner, admitted, runs } = yield* deployable();
    runs(["old"]);
    const { proposal_id: id } = linkOf(yield* call("deploy", {}));
    expect(yield* provided(deployStep(id))).toMatchObject({ review: { review: { effects: [{ kind: "removes_service", name: "old" }] } } });
    runs([]);
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false });
    expect(yield* admitted(id)).toBe(0);
  }));

it.live("a CLI that signs with its device key gets no link for a Pending value or a Volume loss", () =>
  Effect.gen(function* () {
    const { cluster, provided, agent, store } = yield* deployable();
    const answers = pendingCopy(store, yield* provided(readStore(ORGANIZATION, { query: "diff", environment: production })));
    const device: Caller = { ...agent, via: "cli" };
    const signed = { ...admitDeploy(production, ASKED), versions: [{ statement: { body: JSON.stringify({ service: "web" }), signatures: [] } }] };
    expect(yield* cluster(linkDeploy(device, signed))).toBeNull();
    answers.pending = false;
    answers.loss = true;
    expect(yield* cluster(linkDeploy(device, signed))).toBeNull();
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
  }));

it.live("a Deploy a Server on Ployz 0.3 would refuse unsigned gets no link, and nothing waits for approval", () =>
  Effect.gen(function* () {
    const shopped = yield* deployable();
    const { cluster, provided, agent } = shopped;
    yield* withCache(shopped);
    expect(yield* cluster(linkDeploy(agent, admitDeploy(production, ASKED)))).toMatchObject({
      refused: { code: "conflict", message: expect.stringContaining("Upgrade machine-2 first.") },
    });
    expect(yield* provided(pendingProposals(ORGANIZATION))).toEqual([]);
  }));

it.live("an agent token revoked before the tap gets nothing run, though its owner is still a member", () =>
  Effect.gen(function* () {
    const { cluster, provided, owner, admitted } = yield* deployable();
    const minted = yield* provided(createOrganizationToken({ ...owner, via: "agent" }, { name: "agent", expiresInDays: 1, kind: "agent" }));
    const id = linkedId(yield* cluster(linkDeploy({ ...owner, via: "agent", credential: { kind: "token", id: minted.id, grant: FULL_GRANT, made: "agent" } }, admitDeploy(production, ASKED))));
    yield* provided(revokeCredential(owner, minted.id));
    expect(yield* cluster(approveSigned(owner, id))).toMatchObject({ ok: false, message: expect.stringContaining("is gone") });
    expect(yield* admitted(id)).toBe(0);
    expect(yield* provided(deployStep(id))).toMatchObject({ status: "denied" });
  }));

it.live("the CLI follows an agent's redeploy to the Deployment it admits, and stops when it can't start", () =>
  Effect.gen(function* () {
    const { provided, agent } = yield* shop();
    const retry: ConfigCommand = { command: "admit", admit: "retry", id: ASKED, deployment: DEPLOYMENT };
    const review = { approval: "v1:digest", effects: [], diff: { version: "v1", environment: { id: ENVIRONMENT, project: "shop", name: "production" } } };
    const asker = { userId: agent.userId, organization: agent.organization, role: "owner", support: null, via: "agent", credential: { kind: "token", id: AGENT_TOKEN, grant: { permissions: null, environment: null }, made: "agent" } } satisfies CliCall["caller"];
    const linked = yield* provided(proposeStoreWrite(asker, retry, { code: "approval_required", message: "A human must approve this redeploy first.", details: review }));
    const id = Schema.decodeUnknownOption(LinkRefusal)(linked).pipe(Option.map((link) => link.details.proposal_id), Option.getOrElse(() => expect.fail(`no link: ${JSON.stringify(linked)}`)));
    const read = provided(proposalsCliRoutes["GET proposals/:id"]({ caller: asker, id, request: new Request("http://cloud.test") }));
    expect(yield* read).toMatchObject({ proposal: { status: "presented", deployment_id: ASKED } });
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.update(operationProposals)
      .set({ status: "approved", decidedAt: new Date(), halt: { index: 0, reason: "production changed since it was approved." } }).where(eq(operationProposals.id, id))));
    expect(yield* read).toMatchObject({ proposal: { status: "denied", reason: "production changed since it was approved.", deployment_id: ASKED } });
  }));

it.live("the CLI follows an agent's shut down to the Deployment it admits", () =>
  Effect.gen(function* () {
    const { provided, agent } = yield* shop();
    const shutDown: ConfigCommand = { command: "admit", admit: "shut_down", id: ASKED, environment: { project: "shop", environment: "production" }, version: null, accept_volume_loss: [] };
    const review = { approval: "v1:digest", effects: [], diff: { version: "v1", environment: { id: ENVIRONMENT, project: "shop", name: "production" } } };
    const asker = { userId: agent.userId, organization: agent.organization, role: "owner", support: null, via: "agent", credential: { kind: "token", id: AGENT_TOKEN, grant: { permissions: null, environment: null }, made: "agent" } } satisfies CliCall["caller"];
    const linked = yield* provided(proposeStoreWrite(asker, shutDown, { code: "approval_required", message: "A human must approve this shut down first.", details: review }));
    const id = Schema.decodeUnknownOption(LinkRefusal)(linked).pipe(Option.map((link) => link.details.proposal_id), Option.getOrElse(() => expect.fail(`no link: ${JSON.stringify(linked)}`)));
    expect(yield* provided(proposalsCliRoutes["GET proposals/:id"]({ caller: asker, id, request: new Request("http://cloud.test") }))).toMatchObject({ proposal: { status: "presented", deployment_id: ASKED } });
  }));

it.live("an agent's held restart reads back through the CLI credential that asked, until a person denies it with why", () =>
  Effect.gen(function* () {
    const { cluster, provided, agent, owner, found } = yield* shop();
    const asker: CliCall["caller"] = { userId: agent.userId, organization: agent.organization, role: "owner", support: null, via: "agent", credential: { kind: "token", id: AGENT_TOKEN, grant: { permissions: null, environment: null }, made: "agent" } };
    const held = yield* provided(proposeServiceAct(asker, { environmentId: ENVIRONMENT, project: "shop", environment: "production", namespace: found.namespace },
      { verb: "restart", service: "web", only: null, namespace: found.namespace, runtime: found.runtime }));
    const id = Schema.decodeUnknownOption(LinkRefusal)(held).pipe(Option.map((link) => link.details.proposal_id), Option.getOrElse(() => expect.fail(`no link: ${JSON.stringify(held)}`)));
    const read = (caller: CliCall["caller"]) => provided(proposalsCliRoutes["GET proposals/:id"]({ caller, id, request: new Request("http://cloud.test") }));
    expect(yield* read(asker)).toEqual({ proposal: { status: "presented", reason: null, url: expect.stringContaining(`/cloud/shop/approve/${id}`) } });
    expect(yield* cluster(decideProposal(owner, id, { reject: { reason: "not during the sale" } }))).toMatchObject({ ok: true });
    expect(yield* read(asker)).toEqual({ proposal: { status: "denied", reason: "not during the sale", url: expect.any(String) } });
    const refused = yield* read({ ...asker, credential: { ...asker.credential, id: "another-token" } });
    if (!(refused instanceof Response)) return expect.fail(`read: ${JSON.stringify(refused)}`);
    expect(yield* Effect.promise(() => refused.json())).toMatchObject({ error: { code: "not_found" } });
  }));

it.live("the CLI follows a Deploy's proposal only through the credential that asked, and reads only its status", () =>
  Effect.gen(function* () {
    const { cluster, provided, agent } = yield* deployable();
    const asker: CliCall["caller"] = { userId: agent.userId, organization: agent.organization, role: "owner", support: null, via: "agent", credential: { kind: "token", id: AGENT_TOKEN, grant: { permissions: null, environment: null }, made: "agent" } };
    const id = linkedId(yield* cluster(linkDeploy(asker, admitDeploy(production, ASKED))));
    const read = (caller: CliCall["caller"]) => provided(proposalsCliRoutes["GET proposals/:id"]({ caller, id, request: new Request("http://cloud.test") }));
    expect(yield* read(asker)).toEqual({ proposal: { status: "presented", reason: null, deployment_id: ASKED, url: expect.stringContaining(`/cloud/shop/approve/${id}`) } });
    // The same person's staging token can't read the production proposal its maker's sign-in asked for.
    const staging: CliCall["caller"] = { ...asker, via: "cli", credential: { kind: "token", id: "token-staging", grant: { permissions: null, environment: "00000000-0000-4000-8000-00000000b3ff" }, made: "cli" } };
    const refused = yield* read(staging);
    if (!(refused instanceof Response)) return expect.fail(`read: ${JSON.stringify(refused)}`);
    expect(yield* Effect.promise(() => refused.json())).toMatchObject({ error: { code: "not_found" } });
  }));

it.live("an agent's role change or removal of a member waits for a person who manages members, and their approval makes it", () =>
  Effect.gen(function* () {
    const { call, cluster, provided, owner } = yield* deployable();
    const plain: Caller = { ...owner, role: "member", userId: yield* provided(Effect.flatMap(Database, ({ drizzle }) => Effect.gen(function* () {
      const [person] = yield* drizzle.insert(user).values({ email: "mo@example.test", name: "Mo" }).returning();
      const id = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role: "member" });
      return id;
    }))) };
    const roleOf = (email: string) => provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.execute(
      sql`select m.role from member m join "user" u on u.id = m.user_id where u.email = ${email} and m.organization_id = ${ORGANIZATION}`, "objects",
    ).pipe(Effect.map((rows) => (rows[0] as { role?: string } | undefined)?.role ?? null))));
    yield* provided(Effect.flatMap(Database, ({ drizzle }) => Effect.gen(function* () {
      const [person] = yield* drizzle.insert(user).values({ email: "bob@example.test", name: "Bob" }).returning();
      yield* drizzle.insert(member).values({ userId: person?.id ?? "", organizationId: ORGANIZATION, role: "member" });
    })));
    for (const [tool, input, after] of [
      ["org_member_role", { member: "bob@example.test", role: "admin" }, "admin"],
      ["org_member_remove", { member: "bob@example.test" }, null],
    ] as const) {
      const asked = yield* call(tool, input);
      const id = idOf(asked);
      expect(yield* roleOf("bob@example.test"), tool).toBe(tool === "org_member_role" ? "member" : "admin");
      expect(yield* cluster(approveSigned(plain, id)), tool).toMatchObject({ ok: false, message: refusalFor("members:manage") });
      expect(yield* roleOf("bob@example.test"), tool).toBe(tool === "org_member_role" ? "member" : "admin");
      expect(yield* cluster(approveSigned(owner, id)), tool).toMatchObject({ ok: true, proposal: { status: "approved" } });
      expect(yield* roleOf("bob@example.test"), tool).toBe(after);
    }
  }));
