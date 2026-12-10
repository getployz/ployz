import "@tanstack/react-start/server-only";
import type { ConfigCommand, ConfigTrusted, EnvironmentRef, PasskeyAssertion, ServerRef, ServiceVerb, Signed } from "@ployz/sdk";
import { and, desc, eq, gt, inArray, isNull, sql } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { type AgentCaller, type Actor, type Caller, type Credential, callerEnvironment, heldTo } from "#/modules/identity/actor";
import { callStore, readStore } from "#/modules/config-store/config-store.server";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { callCloud } from "#/modules/agent/call-cloud.server";
import type { Called } from "#/modules/commands/define";
import { findCommand, runCommand } from "#/modules/commands/commands.server";
import { OPERATION_MOVED } from "#/modules/operations/gate.server";
import { findService } from "#/modules/config-store/store-lookup.server";
import { refused, type StoreRefusal } from "#/lib/refusal";
import { oauthCaller } from "#/modules/identity/caller.server";
import { oauthClient, oauthConsent } from "#/modules/identity/oauth-tables";
import { organizationToken, session, user } from "#/modules/identity/tables";
import { bodyDigest } from "#/modules/operations/keyed.server";
import { OPERATIONS } from "#/modules/operations/operations";
import { actService, refusedFor } from "#/modules/operations/operations.server";
import { type Access, requireAccessById } from "#/modules/organization/access.server";
import { beyondEnvironment, decide, denied, landsIn } from "#/modules/policy/decide";
import type { Permission } from "#/modules/organization/permissions";
import { member } from "#/modules/organization/tables";
import {
  type CallStep,
  isCall,
  PROPOSAL_STEP_LIMIT,
  type ProposalHalt,
  type ProposalStep,
  removedServer,
  rolledBack,
  asksPasskey,
  type ServiceStep,
  type StepProgress,
  stepService,
  stepTitle,
} from "#/modules/proposals/proposal";
import { approvalUrl } from "#/modules/proposals/proposal-link.server";
import { proposalStatement, statementOperation } from "#/modules/proposals/proposal-statement";
import { deviceAnswers, deviceRefusal, passkeyRefusal, sessionRefusal } from "#/modules/passkeys/passkey-check.server";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { signingInput, statementChallenge } from "#/modules/passkeys/passkey-statement";
import { operationProposals } from "#/modules/proposals/tables";
import { tokenRuns } from "#/modules/sandbox/claim-required.server";
import type { ServiceActLeg, ServiceActState } from "#/modules/service-act/service-act";
import { serviceAct } from "#/modules/service-act/tables";
import { AppConfig } from "#/server/config.server";
import { askStanding, askView, ownAskView, waitingAskList } from "#/modules/deploy-asks/deploy-asks.server";
import { Database } from "#/server/database.server";
import { Forbidden, NotFound } from "#/server/public-error";
import { RollbackCopy, type DeviceAnswer, Removal } from "#/modules/proposals/proposal-decision";
import { checkedNow } from "#/db/tables";

type ProposalRow = typeof operationProposals.$inferSelect;

/** The member who asked, acting from the dashboard with what they hold now, through the credential that asked. */
export const askerCaller = (access: Access, credentialId: string): Caller => ({
  userId: access.userId,
  organization: access.organization,
  credential: { kind: "session", id: credentialId },
  role: access.kind === "member" ? access.role : null,
  support: access.kind === "support" ? access.shows : null,
  via: "dashboard",
});

/** The names of the people who asked, keyed by their user id, so a card says whom it waits for. */
export const askerNames = Effect.fn("Proposals.askerNames")(function* (asked: readonly { readonly requested_by: string | null }[]) {
  const ids = [...new Set(asked.flatMap((row) => row.requested_by ?? []))];
  if (ids.length === 0) return new Map<string, string>();
  const { drizzle } = yield* Database;
  const people = yield* drizzle.select({ id: user.id, name: user.name }).from(user).where(inArray(user.id, ids));
  return new Map(people.map((person) => [person.id, person.name]));
});

type Refused = { readonly ok: false; readonly refusal: StoreRefusal };

type StepAct = {
  readonly proposalStep: number | null;
  readonly state: ServiceActState | "started";
  readonly reason: string | null;
  readonly legs: readonly ServiceActLeg[];
  readonly requestedAt: Date;
};

/** A proposal as the agent and the card read it, with where each step stands given its runs so far. */
function proposalView(row: ProposalRow, acts: readonly StepAct[] = []) {
  return {
    id: row.id,
    status: row.status,
    project: row.project,
    environment: row.environment,
    environment_id: row.environmentId,
    steps: row.steps,
    progress: stepStates(row, acts),
    halt: row.halt,
    reason: row.reason,
    requested_by: row.requestedByUserId,
    withdrawn: row.withdrawn,
    created_at: row.createdAt.toISOString(),
    decided_at: row.decidedAt?.toISOString() ?? null,
  };
}
export type ProposalView = ReturnType<typeof proposalView>;

const readRow = Effect.fn("Proposals.readRow")(function* (organizationId: string, id: string) {
  if (!Schema.is(Uuid)(id)) return undefined;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(operationProposals)
    .where(and(eq(operationProposals.id, id), eq(operationProposals.organizationId, organizationId)));
  return row;
});

const placeOf = (row: Pick<ProposalRow, "project" | "environment">) => row.project === null ? "the Organization" : `${row.project}/${row.environment}`;

/** The asker's own draft, or why `caller` may not add to `id`. */
const ownDraft = Effect.fn("Proposals.ownDraft")(function* (caller: AgentCaller, id: string) {
  const row = yield* readRow(caller.organization.id, id);
  if (row === undefined) return refused("not_found", `No proposal is named ${id}.`);
  const theirs = row.requestedByUserId === caller.userId && row.credentialKind === caller.credential.kind && row.credentialId === caller.credential.id;
  if (!theirs) return refused("forbidden", "This proposal was staged by someone else. Create your own.");
  if (row.status !== "draft") return refused("conflict", `This proposal was already ${row.status}. Create a new one to stage more steps.`);
  return { ok: true as const, row };
});

/** Start an empty proposal in the Environment `place` names, defaulting to the Organization's. */
export const createProposal = Effect.fn("Proposals.create")(function* (caller: AgentCaller, place: EnvironmentRef) {
  const view = yield* readStore(caller.organization.id, { query: "namespace", environment: place }).pipe(
    Effect.catchTag("StoreRefused", (error) => Effect.succeed(error.refusal)),
  );
  if ("code" in view) return { ok: false, refusal: view } satisfies Refused;
  const held = refusedFor(caller, OPERATIONS["service.restart"].requires, landsIn(view.environment.id));
  if (held !== null) return held;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(operationProposals).values({
    organizationId: caller.organization.id,
    environmentId: view.environment.id,
    project: view.environment.project,
    environment: view.environment.name,
    namespace: view.namespace,
    requestedByUserId: caller.userId,
    credentialKind: caller.credential.kind,
    credentialId: caller.credential.id,
    via: caller.via,
    callerEnvironments: heldTo(caller),
  }).returning();
  if (row === undefined) return yield* Effect.die("an insert returned no row");
  return {
    ok: true as const,
    value: {
      proposal_id: row.id,
      environment: placeOf(row),
      message: `Proposal ${row.id} is open in ${placeOf(row)}. Stage each step with proposal set to it, in the order to run, then call proposal_present.`,
    },
  };
});

/** Add a restart, stop or start to the asker's draft, as the Servers know the Service now. */
export const stageStep = Effect.fn("Proposals.stage")(function* (
  caller: AgentCaller,
  id: string,
  action: { readonly environment: string; readonly service: string; readonly verb: ServiceVerb; readonly only: ServerRef | null },
) {
  const draft = yield* ownDraft(caller, id);
  if (!draft.ok) return draft;
  const { row } = draft;
  const held = refusedFor(caller, OPERATIONS[`service.${action.verb}`].requires, landsIn(row.environmentId));
  if (held !== null) return held;
  if (row.environmentId !== action.environment) return refused("invalid_argument", `This proposal runs in ${placeOf(row)}. Stage steps for that environment, or create a proposal for this one.`);
  if (row.steps.length >= PROPOSAL_STEP_LIMIT) return refused("invalid_argument", `A proposal holds at most ${PROPOSAL_STEP_LIMIT} steps.`);
  const found = yield* findService(caller.organization.id, action.environment, action.service).pipe(
    Effect.catchTag("StoreRefused", (error) => Effect.succeed(error.refusal)),
  );
  if (found === null) return refused("not_found", `No service is named ${action.service} in ${placeOf(row)}.`);
  if ("code" in found) return { ok: false, refusal: found } satisfies Refused;
  const step: ProposalStep = { verb: action.verb, service: action.service, only: action.only, namespace: found.namespace, runtime: found.runtime };
  const { drizzle } = yield* Database;
  // Appended in the database, so steps staged at once all land, each at its own index.
  const [staged] = yield* drizzle.update(operationProposals)
    .set({ steps: sql`${operationProposals.steps} || ${JSON.stringify(step)}::jsonb`, updatedAt: sql`now()` })
    .where(and(eq(operationProposals.id, row.id), eq(operationProposals.status, "draft"), sql`jsonb_array_length(${operationProposals.steps}) < ${PROPOSAL_STEP_LIMIT}`))
    .returning({ count: sql<number>`jsonb_array_length(${operationProposals.steps})` });
  if (staged === undefined) {
    const now = yield* readRow(caller.organization.id, id);
    return now?.status === "draft"
      ? refused("invalid_argument", `A proposal holds at most ${PROPOSAL_STEP_LIMIT} steps.`)
      : refused("conflict", "This proposal was already presented. Create a new one to stage more steps.");
  }
  return {
    ok: true as const,
    value: {
      proposal_id: row.id,
      step: staged.count,
      message: `Staged as step ${staged.count}. Nothing ran. Call proposal_present when the plan is complete.`,
    },
  };
});

/** Hand the asker's draft to the people who can approve it. */
export const presentProposal = Effect.fn("Proposals.present")(function* (caller: AgentCaller, id: string) {
  const draft = yield* ownDraft(caller, id);
  if (!draft.ok) return draft;
  const { row } = draft;
  if (row.steps.length === 0) return refused("invalid_argument", "This proposal has no steps. Stage one first.");
  const { drizzle } = yield* Database;
  const [presented] = yield* drizzle.update(operationProposals).set({ status: "presented", updatedAt: sql`now()` })
    .where(and(eq(operationProposals.id, row.id), eq(operationProposals.status, "draft"))).returning({ id: operationProposals.id });
  if (presented === undefined) return refused("conflict", "This proposal was already presented.");
  return {
    ok: true as const,
    value: {
      proposal_id: row.id,
      steps: row.steps.length,
      message: "Presented. Waiting on a human. Call approvals with this proposal to follow it.",
    },
  };
});

export type AskerGate = Pick<ConfigTrusted, "permissions" | "environment">;

/** Where each step stands: its run's state, waiting for an earlier step, or never run because an earlier one failed. */
const stepStates = (row: ProposalRow, acts: readonly StepAct[]) => {
  const runs = latestRuns(acts);
  let halted = false;
  return row.steps.map((step, index) => {
    const run = runs.get(index);
    const halt = row.halt?.index === index ? row.halt : null;
    const state: StepProgress = run !== undefined ? run.state : halt !== null ? "failed" : halted || row.status !== "approved" ? "not_run" : "waiting";
    const reason = run === undefined ? halt?.reason ?? null : run.reason;
    if (state === "failed" || state === "unknown") halted = true;
    return { index: index + 1, verb: step.verb, service: stepService(step), state, reason };
  });
};

/** Each step's newest run: a step admitted twice, which its request key stops, would still read as its last run. */
const latestRuns = (acts: readonly StepAct[]) =>
  new Map([...acts].sort((left, right) => left.requestedAt.getTime() - right.requestedAt.getTime()).map((act) => [act.proposalStep, act]));

/** A call step's run is Cloud taking it: a Store write or command is done then, and an operation goes on as its own run. */
const callActs = (row: ProposalRow): StepAct[] => row.steps.flatMap((step, index) =>
  isCall(step) && step.started === true
    ? [{ proposalStep: index, state: "act" in step.call ? "started" : "done", reason: null, legs: [], requestedAt: row.decidedAt ?? row.updatedAt }]
    : []);

const actsOf = Effect.fn("Proposals.acts")(function* (row: ProposalRow) {
  const { drizzle } = yield* Database;
  const acts = yield* drizzle.select({ proposalStep: serviceAct.proposalStep, state: serviceAct.state, reason: serviceAct.reason, legs: serviceAct.legs, requestedAt: serviceAct.requestedAt })
    .from(serviceAct).where(and(eq(serviceAct.organizationId, row.organizationId), eq(serviceAct.proposalId, row.id)));
  return [...acts, ...callActs(row)];
});

/** A proposal and where each of its steps stands, for whoever asks in the Organization. */
export const proposalStatus = Effect.fn("Proposals.status")(function* (caller: Pick<AgentCaller, "organization">, id: string) {
  const ask = Schema.is(Uuid)(id) ? yield* askView(caller.organization.id, id) : undefined;
  if (ask !== undefined) return { ok: true as const, value: ask };
  const row = yield* readRow(caller.organization.id, id);
  if (row === undefined) return refused("not_found", `No proposal is named ${id}.`);
  const { steps: _steps, halt: _halt, progress, ...view } = proposalView(row, yield* actsOf(row));
  return { ok: true as const, value: { ...view, steps: progress, deployment: yield* shippedNumber(row) } };
});

const shippedNumber = Effect.fn("Proposals.shippedNumber")(function* (row: ProposalRow) {
  const id = row.status === "approved" ? row.steps.map(shipsDeployment).find((shipped) => shipped !== undefined) : undefined;
  if (id === undefined) return null;
  const deployment = yield* readStore(row.organizationId, { query: "deployment", id }).pipe(Effect.catchTag("StoreRefused", () => Effect.succeed(null)));
  return deployment?.number ?? null;
});

export const waitingProposals = Effect.fn("Proposals.waiting")(function* (caller: Pick<Caller, "organization" | "userId">) {
  const waiting = yield* pendingProposals(caller.organization.id);
  const asks = yield* waitingAskList(caller);
  return [...asks, ...waiting.map((proposal) => ({
    id: proposal.id,
    at: proposal.project === null ? null : `${proposal.project}/${proposal.environment}`,
    steps: proposal.steps.map(stepTitle),
    yours: proposal.requested_by === caller.userId,
    asked_at: proposal.created_at,
  }))];
});

export const askedStanding = Effect.fn("Proposals.askedStanding")(function* (caller: Caller, id: string) {
  if (!Schema.is(Uuid)(id)) return undefined;
  const ask = yield* askStanding(caller, id);
  if (ask !== undefined) return ask;
  const { drizzle } = yield* Database;
  const [asked] = yield* drizzle.select().from(operationProposals)
    .where(and(
      eq(operationProposals.id, id),
      eq(operationProposals.organizationId, caller.organization.id),
      eq(operationProposals.requestedByUserId, caller.userId),
      eq(operationProposals.credentialKind, caller.credential.kind),
      eq(operationProposals.credentialId, caller.credential.id),
    ));
  if (asked === undefined) return undefined;
  const row = asked;
  const deployment = row.steps.map(shipsDeployment).find((shipped) => shipped !== undefined);
  const standing = row.halt === null ? { status: row.status, reason: row.reason } : { status: "denied" as const, reason: row.halt.reason };
  return deployment === undefined ? standing : { ...standing, deployment_id: deployment };
});

export const askedProposal = Effect.fn("Proposals.askedProposal")(function* (caller: Caller, id: string) {
  const ask = Schema.is(Uuid)(id) ? yield* ownAskView(caller, id) : undefined;
  if (ask !== undefined) return { id: ask.id, status: ask.status, url: ask.url, title: ask.title, place: ask.place, deploys: true };
  const row = yield* readRow(caller.organization.id, id);
  if (row === undefined || row.requestedByUserId !== caller.userId || row.credentialKind !== caller.credential.kind || row.credentialId !== caller.credential.id) return undefined;
  const [step] = row.steps;
  const { app } = yield* AppConfig;
  return {
    id: row.id,
    status: row.status,
    url: approvalUrl(app.url, caller.organization.slug, row.id),
    title: row.steps.length === 1 && step !== undefined ? stepTitle(step) : `${row.steps.length} steps`,
    place: row.project === null ? null : `${row.project}/${row.environment}`,
  };
});

export const askerConnections = Effect.fn("Proposals.askerConnections")(function* (organizationId: string, ids: readonly string[]) {
  if (ids.length === 0) return new Map<string, string>();
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ id: operationProposals.id, client: oauthClient.name }).from(operationProposals)
    .innerJoin(oauthConsent, sql`${oauthConsent.id}::text = ${operationProposals.credentialId}`)
    .innerJoin(oauthClient, eq(oauthClient.clientId, oauthConsent.clientId))
    .where(and(eq(operationProposals.organizationId, organizationId), eq(operationProposals.credentialKind, "oauth"), inArray(operationProposals.id, [...ids])));
  const dashboard = yield* drizzle.select({ id: operationProposals.id }).from(operationProposals)
    .where(and(eq(operationProposals.organizationId, organizationId), eq(operationProposals.via, "dashboard"), inArray(operationProposals.id, [...ids])));
  return new Map([
    ...rows.flatMap((row) => row.client === null ? [] : [[row.id, row.client] as const]),
    ...dashboard.map((row) => [row.id, "the dashboard"] as const),
  ]);
});

/** The Deployment a step admits once approved: a Deploy's, or a redeploy an agent asked for. */
const shipsDeployment = (step: ProposalStep) => {
  if (!isCall(step) || !("write" in step.call)) return undefined;
  const { write } = step.call;
  return write.command === "admit" && (write.admit === "retry" || write.admit === "latest" || write.admit === "shut_down") ? write.id : undefined;
};

/** Every proposal waiting on a person in the Organization, newest first. */
export const pendingProposals = Effect.fn("Proposals.pending")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(operationProposals)
    .where(and(eq(operationProposals.organizationId, organizationId), eq(operationProposals.status, "presented")))
    .orderBy(desc(operationProposals.createdAt), desc(operationProposals.id));
  return rows.map((row) => proposalView(row));
});

export const getProposal = Effect.fn("Proposals.get")(function* (organizationId: string, id: string) {
  const row = yield* readRow(organizationId, id);
  if (row === undefined) return yield* new NotFound({ message: "No such proposal." });
  return proposalView(row, yield* actsOf(row));
});

const halted = Effect.fn("Proposals.halted")(function* (row: ProposalRow, index: number, reason: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(operationProposals).set({ halt: { index, reason }, updatedAt: sql`now()` }).where(eq(operationProposals.id, row.id));
  return { index, reason } satisfies ProposalHalt;
});

/** The request key that admits step `index` once: a second run of the same step replays the first. */
const stepKey = (row: Pick<ProposalRow, "id">, index: number) => `proposal-${row.id}-${index}`;

/** The credential that asked, if it still stands: a token its maker still holds, a grant still usable, a session still signed in. */
const liveCredential = Effect.fn("Proposals.liveCredential")(function* (row: ProposalRow, asker: string) {
  const { drizzle } = yield* Database;
  if (row.credentialKind === "token") {
    const [token] = yield* drizzle.select({ permissions: organizationToken.permissions, environmentId: organizationToken.environmentId, kind: organizationToken.kind })
      .from(organizationToken)
      .innerJoin(member, and(eq(member.organizationId, organizationToken.organizationId), eq(member.userId, organizationToken.userId)))
      .where(and(eq(organizationToken.id, row.credentialId), eq(organizationToken.organizationId, row.organizationId), eq(organizationToken.userId, asker), tokenRuns))
      .limit(1);
    return token === undefined ? null : { kind: "token", id: row.credentialId, grant: { permissions: token.permissions, environment: token.environmentId }, made: token.kind } satisfies Credential;
  }
  if (row.credentialKind === "oauth") {
    const [consent] = yield* drizzle.select({ clientId: oauthConsent.clientId }).from(oauthConsent)
      .where(and(eq(oauthConsent.id, row.credentialId), eq(oauthConsent.userId, asker))).limit(1);
    if (consent === undefined) return null;
    const live = yield* oauthCaller({ sub: asker, org: row.organizationId, grant: row.credentialId, azp: consent.clientId }).pipe(
      Effect.catchTag("Unauthorized", () => Effect.succeed(null)),
    );
    return live?.credential ?? null;
  }
  const [live] = yield* drizzle.select({ id: session.id }).from(session)
    .where(and(eq(session.id, row.credentialId), eq(session.userId, asker), gt(session.expiresAt, checkedNow()))).limit(1);
  return live === undefined ? null : { kind: "session", id: live.id } satisfies Credential;
});

/** The asker as the Store weighs them now, through the credential they asked with, or why they can't ask any more. */
const askerNow = Effect.fn("Proposals.askerNow")(function* (row: ProposalRow, asker: string) {
  const credential = yield* liveCredential(row, asker);
  if (credential === null) return { refusal: "The sign-in or token that asked for it is gone." };
  const access = yield* requireAccessById({ userId: asker, credential }, row.organizationId, "changes:deploy", "store");
  const beyond = beyondEnvironment(callerEnvironment({ credential }), row.environmentId === null ? "organization" : { environment: row.environmentId });
  if (beyond !== null) return { refusal: beyond };
  const caller = askerCaller(access, row.credentialId);
  return { caller, credential, gate: { permissions: access.permissions, environment: access.environment } satisfies AskerGate };
});

const deciderNow = Effect.fn("Proposals.deciderNow")(function* (row: ProposalRow, lacks: Permission) {
  if (row.decidedByUserId === null) return { refusal: "Nobody approved it." };
  const access = yield* requireAccessById({ userId: row.decidedByUserId }, row.organizationId, lacks);
  return { caller: askerCaller(access, row.credentialId), gate: { permissions: access.permissions, environment: access.environment } satisfies AskerGate };
});

/**
 * Run a call step as the asker, from the dashboard, with what they hold now, through the credential they asked with,
 * carrying the digest the person approved: an operation or command runs only while its plan has that digest, and the
 * Store admits a write only against that review. The step key admits an operation once. Once Cloud took it, the step
 * records so, and a rerun finds it started.
 */
const runCall = Effect.fn("Proposals.runCall")(function* (row: ProposalRow, index: number, step: CallStep, asker: string) {
  const now = step.lacks === undefined ? yield* askerNow(row, asker) : yield* deciderNow(row, step.lacks);
  if (now.refusal !== undefined) return { refusal: now.refusal };
  const { call, digest } = step;
  const key = stepKey(row, index);
  const sent: StoreResult<unknown> | Called<unknown> = "act" in call ? yield* callCloud(now.caller, { act: { ...call.act, attempt: key } }, digest, { removal: removalOf(row), copy: copyOf(row) })
    : "command" in call ? yield* runCommand(now.caller, call.command, call.input, { approved: digest, key })
    : yield* writeCall(row, asker, now.gate, call.write, digest);
  if (!sent.ok) return { refusal: sent.refusal.code === "approval_required" ? OPERATION_MOVED : sent.refusal.message };
  const { drizzle } = yield* Database;
  yield* drizzle.update(operationProposals).set({ steps: sql`jsonb_set(${operationProposals.steps}, ${`{${index},started}`}::text[], 'true'::jsonb)`, updatedAt: sql`now()` })
    .where(eq(operationProposals.id, row.id));
  return started;
});

const CarriedRemoval = Schema.decodeUnknownOption(Schema.Struct({ removal: Removal }));

const removalOf = (row: ProposalRow): Signed | undefined =>
  removedServer(row.steps) === null ? undefined : Option.getOrUndefined(CarriedRemoval(row.bundle))?.removal;

const CarriedCopy = Schema.decodeUnknownOption(Schema.Struct({ copy: RollbackCopy }));

const copyOf = (row: ProposalRow): Signed | undefined =>
  rolledBack(row.steps) === null ? undefined : Option.getOrUndefined(CarriedCopy(row.bundle))?.copy;

const writeCall = Effect.fn("Proposals.writeCall")(function* (row: ProposalRow, asker: string, gate: AskerGate, command: ConfigCommand, digest: string) {
  return yield* callStore(row.organizationId, asker, { operation: "write", command }, { ...gate, approval: { approved: digest }, asks: "every_deploy" });
});

/** The Service step `index` acts on, or why it can't go to the Servers now, checked before anything is sent. */
const checkedService = Effect.fn("Proposals.checkedService")(function* (row: ProposalRow, step: ServiceStep) {
  if (row.environmentId === null || row.environment === null) return { refusal: "The service is gone." };
  const held = row.callerEnvironments === null ? undefined : row.callerEnvironments[0] ?? "";
  const beyond = beyondEnvironment(held, { environment: row.environmentId });
  if (beyond !== null) return { refusal: beyond };
  const found = yield* findService(row.organizationId, row.environmentId, step.service);
  if (found === null) return { refusal: "The service is gone." };
  if (found.namespace !== step.namespace || found.runtime !== step.runtime) return { refusal: `${step.service} changed since it was approved.` };
  return { found, environmentId: row.environmentId };
});

type StepStart = { readonly started: true } | { readonly later: true } | { readonly halt: ProposalHalt };
const started: StepStart = { started: true };
const later: StepStart = { later: true };

/**
 * Start step `index` as the asker. Started once it is admitted,
 * which a rerun replays; halted, recorded on the proposal, when it can't go, which stops the steps after it; later
 * when something failed on Cloud's side, so the sweep tries again rather than give the plan up.
 */
const runStep = Effect.fn("Proposals.runStep")(function* (row: ProposalRow, index: number) {
  const step = row.steps[index];
  if (step === undefined) return started;
  const asker = row.requestedByUserId;
  const halt = (reason: string) => Effect.map(halted(row, index, reason), (halt): StepStart => ({ halt }));
  if (asker === null) return yield* halt("Whoever asked is no longer in the Organization.");
  return yield* Effect.gen(function* () {
    if (isCall(step)) {
      if (step.started === true) return started;
      const ran = yield* runCall(row, index, step, asker);
      return "refusal" in ran ? yield* halt(ran.refusal) : ran;
    }
    const checked = yield* checkedService(row, step);
    if (checked.found === undefined) return yield* halt(checked.refusal);
    const { found, environmentId } = checked;
    const access = yield* requireAccessById({ userId: asker }, row.organizationId, OPERATIONS[`service.${step.verb}`].requires);
    const body = { environmentId, service: step.service, only: step.only };
    const admission = yield* actService(
      askerCaller(access, row.credentialId),
      { ...body, ...found, verb: step.verb, digest: bodyDigest(`service_${step.verb}`, body), proposal: { id: row.id, step: index } },
      { key: stepKey(row, index), approved: null },
    );
    return admission.ok ? started : yield* halt(admission.refusal.message);
  }).pipe(
    // The asker lost the Organization or the permission: the plan stops. Anything else is Cloud's to retry.
    Effect.catchIf((error) => error instanceof NotFound || error instanceof Forbidden, (error) => halt(error.message)),
    Effect.catchCause(() => Effect.succeed(later)),
  );
});

/**
 * Run the next step of an approved plan that is due: the first step with no run, once every one before it ended done.
 * A step whose run failed or vanished leaves the rest unrun. Safe to call again at any time, from a step's end or the
 * sweep: the step key admits each step once.
 */
const continueProposal = Effect.fn("Proposals.continue")(function* (row: ProposalRow) {
  if (row.status !== "approved" || row.halt !== null) return;
  const runs = latestRuns(yield* actsOf(row));
  const next = row.steps.findIndex((_, index) => !runs.has(index));
  if (next === -1) return;
  const before = next === 0 ? "done" : runs.get(next - 1)?.state;
  if (before === "done") yield* runStep(row, next);
});

/** Once a step's run ends done, start the next; a step that ended any other way leaves the rest unrun. */
export const advanceProposal = Effect.fn("Proposals.advance")(function* (request: { readonly actId: string; readonly organizationId: string }) {
  const { drizzle } = yield* Database;
  const [act] = yield* drizzle.select({ proposalId: serviceAct.proposalId, state: serviceAct.state }).from(serviceAct)
    .where(and(eq(serviceAct.id, request.actId), eq(serviceAct.organizationId, request.organizationId)));
  if (act === undefined || act.proposalId === null || act.state !== "done") return;
  const row = yield* readRow(request.organizationId, act.proposalId);
  if (row !== undefined) yield* continueProposal(row);
});

/** How long after its approval a plan can still have a step to start. */
const SWEEP_WINDOW_MS = 60 * 60_000;

/**
 * Every minute: each approved plan whose next step is due gets it started, so a step lost between its approval and
 * its start, or between one step's end and the next's, still runs.
 */
export const sweepProposals = Effect.fn("Proposals.sweep")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(operationProposals)
    .where(and(eq(operationProposals.status, "approved"), isNull(operationProposals.halt), gt(operationProposals.decidedAt, sql`${checkedNow()} - make_interval(secs => ${SWEEP_WINDOW_MS / 1000})`)));
  yield* Effect.forEach(rows, continueProposal, { discard: true });
  return rows.map((row) => row.id);
});

export type ProposalDecision =
  | { readonly approve: { readonly removal?: Signed; readonly copy?: Signed } & (
    | { readonly passkey?: PasskeyAssertion; readonly session?: Signed; readonly seen?: string; readonly device?: never }
    | { readonly device: DeviceAnswer; readonly passkey?: never; readonly session?: never }) }
  | { readonly reject: { readonly reason?: string } };

const UNSIGNED_APPROVAL = "Approve this with your passkey. Nothing was approved.";
export const MOVED_APPROVAL = "This proposal changed since you opened it. Nothing was approved. Check it again.";
export const MISMATCHED_DEVICE = "This device didn't sign this proposal as it stands now. Nothing was approved. Check it again.";
export const MISMATCHED_APPROVAL = "Your passkey didn't sign this proposal as it stands now. Nothing was approved. Check it again.";
export const ROLLBACK_UNSIGNED = "A rollback is approved in Ployz Cloud, where your passkey signs it for the server. Nothing was approved.";

const BundleOperation = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ operation: Schema.String, machine: Schema.optional(Schema.String) })));

const approvalSigned = Effect.fn("Proposals.approvalSigned")(function* (decider: Decider, row: ProposalRow, approve: Extract<ProposalDecision, { approve: unknown }>["approve"]) {
  const statement = yield* Effect.promise(() => proposalStatement(row));
  const removes = removedServer(row.steps);
  const { removal } = approve;
  if (removes === null && removal !== undefined) return { ok: false as const, refusal: { message: MISMATCHED_APPROVAL } };
  const operation = yield* Effect.promise(() => statementOperation(statement));
  if (removal !== undefined) {
    const signedFor = Option.getOrUndefined(BundleOperation(removal.body));
    if (signedFor?.operation !== operation || signedFor.machine !== removes) return { ok: false as const, refusal: { message: approve.device === undefined ? MISMATCHED_APPROVAL : MISMATCHED_DEVICE } };
  }
  const { copy } = approve;
  const rolls = rolledBack(row.steps);
  if (rolls !== null && copy === undefined) return { ok: false as const, refusal: { message: ROLLBACK_UNSIGNED } };
  if (copy !== undefined && (rolls === null || Option.getOrUndefined(BundleOperation(copy.proposal?.body ?? ""))?.operation !== operation)) {
    return { ok: false as const, refusal: { message: MISMATCHED_APPROVAL } };
  }
  if (approve.device === undefined && approve.passkey === undefined && approve.session === undefined && removal === undefined && copy === undefined && !asksPasskey(row.steps)) {
    return approve.seen === operation ? { ok: true as const, bundle: null } : { ok: false as const, refusal: { message: MOVED_APPROVAL } };
  }
  if (approve.device !== undefined) return yield* deviceSigned(row.organizationId, statement, approve.device, removal);
  const bundle = removal ?? copy?.proposal;
  const inSession = bundle === undefined ? approve.session : bundle.session === undefined ? undefined : bundle;
  if (inSession !== undefined) {
    const purpose = bundle === undefined ? "proposal" as const : "workflow" as const;
    if (bundle === undefined && inSession.body !== statement) return { ok: false as const, refusal: { message: MISMATCHED_APPROVAL } };
    const refusal = yield* sessionRefusal(row.organizationId, decider.userId, inSession, purpose, MISMATCHED_APPROVAL);
    return refusal === null
      ? { ok: true as const, bundle: { statement, body: inSession.body, purpose, session: inSession, removal, copy } }
      : { ok: false as const, refusal };
  }
  const signed = bundle === undefined
    ? { body: statement, purpose: "proposal" as const, assertion: approve.passkey }
    : { body: bundle.body, purpose: "workflow" as const, assertion: bundle.assertions?.[0] };
  const { assertion } = signed;
  if (assertion === undefined) return { ok: false as const, refusal: { message: UNSIGNED_APPROVAL } };
  const challenge = yield* Effect.promise(() => statementChallenge(signed.body, signed.purpose));
  const refusal = yield* passkeyRefusal(row.organizationId, decider.userId, assertion, challenge, MISMATCHED_APPROVAL);
  return refusal === null ? { ok: true as const, bundle: { statement, ...signed, removal, copy } } : { ok: false as const, refusal };
});

const deviceSigned = Effect.fn("Proposals.deviceSigned")(function* (
  organizationId: string, statement: string, device: DeviceAnswer, removal: Signed | undefined,
) {
  if (!deviceAnswers(device, signingInput(statement, "proposal"))) return { ok: false as const, refusal: { message: MISMATCHED_DEVICE } };
  const refusal = yield* deviceRefusal(organizationId, device.key);
  return refusal === null ? { ok: true as const, bundle: { statement, purpose: "proposal" as const, device, removal } } : { ok: false as const, refusal: { message: refusal } };
});

type Decider = Actor & { readonly organization: { readonly id: string; readonly slug: string } };

type Decided = { readonly ok: true; readonly proposal: ProposalView } | ({ readonly ok: false } & Problem);

const settled = (row: ProposalRow): Decided =>
  ({ ok: false, message: row.status === "draft" ? "The agent hasn't presented this proposal yet." : `This proposal was already decided elsewhere (${row.status}).` });

export const decideProposal = Effect.fn("Proposals.decide")(function* (decider: Decider, id: string, decision: ProposalDecision) {
  const row = yield* readRow(decider.organization.id, id);
  if (row === undefined) return yield* new NotFound({ message: "No such proposal." });
  if (row.status !== "presented") return settled(row);
  const { drizzle } = yield* Database;
  const decided = { decidedByUserId: decider.userId, decidedAt: sql`now()`, updatedAt: sql`now()` };
  const deny = (reason: string | null, withdrawn = false) => drizzle.update(operationProposals).set({ status: "denied", reason, withdrawn, ...decided })
    .where(and(eq(operationProposals.id, row.id), eq(operationProposals.status, "presented"))).returning();
  const withdraws = "reject" in decision && row.requestedByUserId !== null && row.requestedByUserId === decider.userId;
  if ("reject" in decision) {
    const [denied] = yield* deny(decision.reject.reason?.trim() || null, withdraws);
    return denied === undefined ? settled((yield* readRow(decider.organization.id, id)) ?? row) : { ok: true, proposal: proposalView(denied) } satisfies Decided;
  }
  const signature = yield* approvalSigned(decider, row, decision.approve);
  if (!signature.ok) return { ok: false, ...signature.refusal } satisfies Decided;
  const held = row.steps.flatMap((step) => !isCall(step) ? []
    : step.lacks !== undefined ? [step.lacks]
    : "command" in step.call ? findCommand(step.call.command)?.approverMustHold ?? [] : []);
  if (held.length > 0) {
    const access = yield* requireAccessById({ userId: decider.userId }, row.organizationId, "approvals:answer");
    const lacking = held.map((permission) => denied(decide({ role: access.kind === "member" ? access.role : null, support: null }, permission))).find((reason) => reason !== null);
    if (lacking !== undefined) return { ok: false, message: lacking } satisfies Decided;
  }
  const [first] = row.steps;
  const [approved] = yield* drizzle.update(operationProposals).set({ status: "approved", bundle: signature.bundle, ...decided })
    .where(and(eq(operationProposals.id, row.id), eq(operationProposals.status, "presented"))).returning();
  if (approved === undefined) return settled((yield* readRow(decider.organization.id, id)) ?? row);
  const start = yield* runStep(approved, 0);
  if (!("halt" in start)) {
    // A call records that it started on the row, so the answer reads the row as the step left it.
    const now = (yield* readRow(decider.organization.id, id)) ?? approved;
    return { ok: true, proposal: proposalView(now, yield* actsOf(now)) } satisfies Decided;
  }
  if (first !== undefined && isCall(first)) return { ok: false, message: `It didn't run: ${start.halt.reason}` } satisfies Decided;
  yield* drizzle.update(operationProposals)
    .set({ status: "presented", halt: null, bundle: null, decidedByUserId: null, decidedAt: null, updatedAt: sql`now()` })
    .where(and(eq(operationProposals.id, row.id), eq(operationProposals.status, "approved")));
  return { ok: false, message: `It didn't run: ${start.halt.reason} It's still waiting for approval.` } satisfies Decided;
});
