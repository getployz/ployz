import { createServerFn } from "@tanstack/react-start";
import type { Change } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { requireAccess } from "#/modules/organization/access.server";
import { askerConnections, askerNames, decideProposal, fillDeploy, getProposal, pendingProposals, type ProposalView } from "#/modules/proposals/proposals.server";
import { rolledBack } from "#/modules/proposals/proposal";
import { Decision } from "#/modules/proposals/proposal-decision";
import { planRollback, rollbackVolumeId, stageRollback, unstageRollback } from "#/modules/volumes/volumes.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

const withAsker = (access: { readonly userId: string; readonly organization: { readonly id: string } }, proposals: readonly ProposalView[]) =>
  Effect.gen(function* () {
    const names = yield* askerNames(proposals);
    const connections = yield* askerConnections(access.organization.id, proposals.map((proposal) => proposal.id));
    return proposals.map((proposal) => ({
      ...proposal,
      asker: proposal.requested_by === null ? null : names.get(proposal.requested_by) ?? null,
      connection: connections.get(proposal.id) ?? null,
    }));
  });

export const listPendingProposalsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "org:read");
    return yield* withAsker(access, yield* pendingProposals(access.organization.id));
  })));

export const getProposalServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "org:read");
    const [proposal] = yield* withAsker(access, [yield* getProposal(access.organization.id, data.id)]);
    return proposal ?? null;
  })));

/** The sidebar's answer to one proposal. A refusal, such as a Server that can't take it, comes back as its message. */
export const decideProposalServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String, decision: Decision })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "approvals:answer");
    const decided = yield* decideProposal(access, data.id, data.decision).pipe(
      Effect.catchTag("NotFound", (missing) => Effect.succeed({ ok: false as const, message: missing.message })),
    );
    if (!decided.ok) return decided;
    const [proposal] = yield* withAsker(access, [decided.proposal]);
    return proposal === undefined ? { ok: false as const, message: "No such proposal." } : { ok: true as const, proposal };
  })));

export const stageRollbackServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    yield* requireAccess(context.actor, data.organizationSlug, "approvals:answer");
    const access = yield* requireAccess(context.actor, data.organizationSlug, "servers:operate");
    const proposal = yield* getProposal(access.organization.id, data.id);
    const rolls = proposal.status === "presented" ? rolledBack(proposal.steps) : null;
    if (rolls === null) return { ok: false as const, message: "This proposal isn't a rollback waiting for approval." };
    const environment = { project: proposal.project, environment: proposal.environment };
    return yield* planRollback(access.organization.id, environment, rolls.volume, rolls.snapshot).pipe(
      Effect.flatMap((plan) => stageRollback(access, environment, plan, rollbackVolumeId(proposal.id))),
      Effect.map((terms) => ({ ok: true as const, terms })),
      Effect.catchTags({
        Validation: (refused) => Effect.succeed({ ok: false as const, message: refused.message }),
        NotFound: (missing) => Effect.succeed({ ok: false as const, message: missing.message }),
      }),
    );
  })));

export const unstageRollbackServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "servers:operate");
    const proposal = yield* getProposal(access.organization.id, data.id);
    if (proposal.status !== "presented" || rolledBack(proposal.steps) === null) return;
    yield* unstageRollback(access, { project: proposal.project, environment: proposal.environment }, rollbackVolumeId(proposal.id));
  })));

/** A Pending value the approval page made and sealed: set to a sealed secret, and nothing else. */
const isMade = Schema.is(Schema.Struct({ op: Schema.Literal("set"), path: Schema.String, value: Schema.Struct({ secret: Schema.Struct({}) }) }));
const Made = Schema.declare<Change>((value): value is Change => isMade(value));

/** The approval page's one edit: each Pending value its Deploy needs, made and sealed in this browser, at the version the page loaded. */
export const fillDeployServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, id: Schema.String, version: Schema.NullOr(Schema.String), changes: Schema.Array(Made).check(Schema.isMaxLength(256)) })))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const access = yield* requireAccess(context.actor, data.organizationSlug, "changes:deploy");
    return yield* fillDeploy({ ...access, credential: context.actor.credential }, data.id, data.version, data.changes);
  })));
