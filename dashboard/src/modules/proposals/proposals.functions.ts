import { createServerFn } from "@tanstack/react-start";
import type { Change, PostedVersion, SavedRule, Signed } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { requireAccess } from "#/modules/organization/access.server";
import { askerConnections, askerNames, decideProposal, fillDeploy, getProposal, pendingProposals, type ProposalView } from "#/modules/proposals/proposals.server";
import type { SignedPick } from "#/modules/deploy-approval/deploy-tap";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

const isStatement = Schema.is(Schema.Struct({ body: Schema.String }));
/** A version the passkey signed. The Store checks the rest of it: this only keeps what is not one out. */
const signed = Schema.is(Schema.Struct({ statement: Schema.Struct({ body: Schema.String }) }));
const Posted = Schema.declare<PostedVersion>((value): value is PostedVersion => signed(value));
/** The rule the same tap signed. The decision checks it is that bundle's Source step, and the Store the rest. */
const isSaved = Schema.is(Schema.Struct({ rule: Schema.Struct({ body: Schema.String }), prior: Schema.NullOr(Schema.Struct({ rule: Schema.String, generation: Schema.Number })) }));
const Saved = Schema.declare<SavedRule>((value): value is SavedRule => isSaved(value));
const Picked = Schema.declare<SignedPick>((value): value is SignedPick => isStatement(value));

/** A passkey's answer, every part unpadded base64url. The decision checks it against the decider's passkey. */
const Base64url = Schema.String.check(Schema.isMaxLength(16_384), Schema.isPattern(/^[A-Za-z0-9_-]*$/u));
const Assertion = Schema.Struct({ credential_id: Base64url, authenticator_data: Base64url, client_data_json: Base64url, signature: Base64url });

/** A Server's removal the passkey answered. The decision checks it names the proposal's Server, and the Servers the rest. */
const isRemoval = Schema.is(Schema.Struct({ body: Schema.String.check(Schema.isMaxLength(4096)), assertions: Schema.Tuple([Assertion]) }));
const Removal = Schema.declare<Signed>((value): value is Signed => isRemoval(value));

const Decision = Schema.Union([
  Schema.Struct({ approve: Schema.Struct({
    passkey: Schema.optional(Assertion), versions: Schema.optional(Schema.Array(Posted).check(Schema.isMaxLength(256))), rule: Schema.optional(Saved),
    selected: Schema.optional(Schema.Array(Picked).check(Schema.isMaxLength(256))),
    removal: Schema.optional(Removal),
  }) }),
  Schema.Struct({ reject: Schema.Struct({ reason: Schema.optional(Schema.String.check(Schema.isMaxLength(1024))) }) }),
]);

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
