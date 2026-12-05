import "@tanstack/react-start/server-only";
import type { ConfigCommand, DestructiveEffect, DiffView } from "@ployz/sdk";
import { and, eq, isNull, sql } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { type Caller, heldTo } from "#/modules/identity/actor";
import { type OperationAsked, operationTitle } from "#/modules/operations/asked";
import { operationDigest } from "#/modules/operations/gate.server";
import type { CallStep, ProposalStep, ServiceStep } from "#/modules/proposals/proposal";
import { operationProposals } from "#/modules/proposals/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

/** Where a person approves a presented proposal. */
export const approvalUrl = (appUrl: URL, organizationSlug: string, proposalId: string) =>
  new URL(`/cloud/${organizationSlug}/approve/${proposalId}`, appUrl).href;

/** The Environment a proposal runs in, or null for a call in none, such as a Server's or a Project's removal. */
export type ProposalPlace = { readonly environmentId: string; readonly project: string; readonly environment: string; readonly namespace: string | null } | null;

const isEffect = Schema.is(Schema.Struct({ kind: Schema.String, node: Schema.String, path: Schema.String }));
const isDiff = Schema.is(Schema.Struct({
  version: Schema.String,
  environment: Schema.Struct({ id: Schema.String, project: Schema.String, name: Schema.String }),
}));

/** The review an `approval_required` refusal carries: the Store's `DestructiveEffect[]` and `DiffView`, by the fields Cloud reads. */
export const RefusedReview = Schema.Struct({
  approval: Schema.String,
  effects: Schema.mutable(Schema.Array(Schema.declare<DestructiveEffect>((value): value is DestructiveEffect => isEffect(value)))),
  diff: Schema.declare<DiffView>((value): value is DiffView => isDiff(value)),
  redeploy: Schema.optional(Schema.Struct({ deployment: Schema.Number, rolls_back: Schema.mutable(Schema.Array(Schema.Number)) })),
  prunes: Schema.optional(Schema.Literal(true)),
  dropped: Schema.optional(Schema.mutable(Schema.Array(Schema.String))),
  services: Schema.optional(Schema.Array(Schema.String)),
});

/** A Project removal's review: each Environment's diff by name, so no one Environment holds the proposal. */
const RefusedProjectReview = Schema.Struct({
  approval: Schema.String,
  effects: RefusedReview.fields.effects,
  diff: Schema.Record(Schema.String, Schema.declare<DiffView>((value): value is DiffView => isDiff(value))),
});

/**
 * Present one step a person decides. The same ask from the same credential finds the one still waiting, under a lock so
 * two at once make one. Answers the refusal that names the link, ending `nothing`: nothing runs until someone approves it there.
 */
const presentStep = Effect.fn("Proposals.presentStep")(function* (caller: Caller, place: ProposalPlace, step: ProposalStep, nothing: string) {
  const database = yield* Database;
  const id = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`select pg_advisory_xact_lock(hashtext(${`step-proposal:${caller.organization.id}:${caller.credential.id}`}))`);
    const [again] = yield* drizzle.select({ id: operationProposals.id }).from(operationProposals).where(and(
      eq(operationProposals.organizationId, caller.organization.id),
      place === null ? isNull(operationProposals.environmentId) : eq(operationProposals.environmentId, place.environmentId),
      eq(operationProposals.status, "presented"),
      eq(operationProposals.credentialKind, caller.credential.kind),
      eq(operationProposals.credentialId, caller.credential.id),
      sql`${operationProposals.steps} = ${JSON.stringify([step])}::jsonb`,
    )).limit(1);
    if (again !== undefined) return again.id;
    const [row] = yield* drizzle.insert(operationProposals).values({
      organizationId: caller.organization.id,
      environmentId: place?.environmentId ?? null,
      project: place?.project ?? null,
      environment: place?.environment ?? null,
      namespace: place?.namespace ?? null,
      requestedByUserId: caller.userId,
      credentialKind: caller.credential.kind,
      credentialId: caller.credential.id,
      via: caller.via,
      callerEnvironments: heldTo(caller),
      steps: [step],
      status: "presented",
    }).returning({ id: operationProposals.id });
    return row?.id ?? (yield* Effect.die("an insert returned no row"));
  }));
  const { app } = yield* AppConfig;
  const url = approvalUrl(app.url, caller.organization.slug, id);
  return refusal("conflict", `Waiting for approval at ${url}. ${nothing}`, { proposal_id: id, status: "presented", url }) satisfies StoreRefusal;
});

const STOPPED = { stop: "stopped", restart: "restarted", start: "started" } as const;

/** Present a stop or restart a person decides: an agent's, or a member's in a Protected Environment they can't protect. */
export const proposeServiceAct = (
  caller: Caller,
  place: { readonly environmentId: string; readonly project: string; readonly environment: string; readonly namespace: string },
  step: ServiceStep,
) => presentStep(caller, place, step, `Nothing ${STOPPED[step.verb]} yet.`);

/** Present an agent's call that needs a person, held whole, so approving it runs that call as it was asked. */
export const proposeCall = (caller: Caller, place: ProposalPlace, step: CallStep) => presentStep(caller, place, step, "Nothing ran yet.");

/** What a Store write is called on its card: `Save shop/production`, or `Remove shop`. */
const storeWriteTitle = (command: ConfigCommand, place: string, shipped: readonly string[] | undefined) => {
  switch (command.command) {
    case "publish":
      return `Save ${place}`;
    case "remove":
      return `Remove ${command.environment === undefined || command.environment === null ? command.project : `${command.project}/${command.environment}`}`;
    case "sync":
      return `Sync changes into ${place}`;
    case "cancel":
      return `Cancel the deploy in ${place}`;
    case "admit":
      return command.admit === "shut_down" ? `Shut down ${place}` : command.admit === "retry" ? `Deploy ${place} again`
        : command.admit === "latest" ? latestTitle(command.at, shipped ?? command.services, place) : `Change ${place}`;
    default:
      return `Change ${place}`;
  }
};

const latestTitle = (at: Readonly<Record<string, string>> | undefined, services: readonly string[], place: string) => {
  const named = services.map((service) => at?.[service] === undefined ? service : `${service} at ${at[service].replace(/^sha256:/, "").slice(0, 7)}`);
  return at === undefined || Object.keys(at).length === 0 ? `Deploy the latest ${named.join(", ")} to ${place}` : `Deploy ${named.join(", ")} to ${place}`;
};

/**
 * Present an agent's Store write the Store asked a person about, bound to the review it asked with: approving it sends
 * the same write with that review's digest, which the Store admits only while the plan is the one shown. Null when the
 * refusal carries no review to bind.
 */
export const proposeStoreWrite = Effect.fn("Proposals.proposeStoreWrite")(function* (caller: Caller, command: ConfigCommand, asked: StoreRefusal) {
  if (command.command === "remove" && (command.environment === undefined || command.environment === null)) {
    const project = Schema.decodeUnknownOption(RefusedProjectReview)(asked.details);
    if (Option.isNone(project)) return null;
    const { approval, effects } = project.value;
    return yield* proposeCall(caller, null, { verb: "call", call: { write: command }, title: storeWriteTitle(command, command.project, undefined), effects, digest: approval });
  }
  const reviewed = Schema.decodeUnknownOption(RefusedReview)(asked.details);
  if (Option.isNone(reviewed)) return null;
  const { approval, effects, diff, services } = reviewed.value;
  const { environment } = diff;
  const step: CallStep = {
    verb: "call",
    call: { write: command },
    title: storeWriteTitle(command, `${environment.project}/${environment.name}`, services),
    effects,
    digest: approval,
  };
  return yield* proposeCall(caller, { environmentId: environment.id, project: environment.project, environment: environment.name, namespace: null }, step);
});

/**
 * Present an agent's unprotect of a Protected Environment, the `command` Cloud decided on, bound to Cloud's digest of
 * `asked`: approving it unprotects only that protection, and only someone who can protect the Environment approves.
 */
export const proposeUnprotect = (caller: Caller, asked: OperationAsked, command: ConfigCommand, place: NonNullable<ProposalPlace>) =>
  proposeCall(caller, place, {
    verb: "call",
    call: { write: command },
    title: operationTitle(asked.verb, asked.name),
    effects: asked.effects,
    digest: operationDigest(asked),
    protected: true,
  });
