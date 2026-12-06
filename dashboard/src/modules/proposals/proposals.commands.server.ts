import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import type { EffectDrizzleQueryError } from "drizzle-orm/effect-core";
import { refused } from "#/lib/refusal";
import { defineCommand, type Ran } from "#/modules/commands/define";
import type { ConfigStoreOpenFailure } from "#/modules/config-store/store-sdk.server";
import type { CloudServices } from "#/modules/agent/call-cloud.server";
import type { GithubDisconnected } from "#/modules/github/github-access";
import type { GithubAuthority } from "#/modules/github/github-authority.server";
import type { Polar } from "#/modules/billing/polar-provider.server";
import type { Ployz } from "#/modules/runtime/ployz.server";
import type { Caller } from "#/modules/identity/actor";
import { isDeploy, PROPOSAL_STATUSES, type ProposalStep, removedServer, stepLosses, stepTitle } from "#/modules/proposals/proposal";
import { destroyedLine, droppedLine, prunes } from "#/modules/deploy-approval/review";
import { LOSS_MARK } from "#/modules/volume-placement/volume-placement.review";
import { DeviceApproval } from "#/modules/proposals/proposal-decision";
import { proposalStatement, statementOperation } from "#/modules/proposals/proposal-statement";
import { askerNames, decideProposal, getProposal, pendingProposals, type ProposalDecision, type ProposalView } from "#/modules/proposals/proposals.server";
import type { PairingSecretDecryptFailure } from "#/modules/runtime/connections.server";
import type { Forbidden, NotFound } from "#/server/public-error";

const ProposalId = Schema.NonEmptyString.annotate({ description: "The proposal's ID, from ployz approval ls" });

const placeOf = (proposal: Pick<ProposalView, "project" | "environment">) =>
  proposal.project === null ? "organization" : `${proposal.project}/${proposal.environment}`;

const askedBy = (caller: Caller, proposals: readonly ProposalView[]) => Effect.map(askerNames(proposals), (names) => (proposal: ProposalView) =>
  proposal.requested_by === null ? null : proposal.requested_by === caller.userId ? "you" : names.get(proposal.requested_by) ?? null);

const Waiting = Schema.Struct({
  id: Schema.String,
  place: Schema.String,
  asked_by: Schema.NullOr(Schema.String),
  steps: Schema.Array(Schema.String),
  asked_at: Schema.String,
});

export const approvalLs = defineCommand({
  name: "approval_ls",
  requires: "approvals:answer",
  path: ["approval", "ls"],
  about: "List the proposals waiting for a person's approval, newest first",
  title: "List waiting approvals",
  examples: ["ployz approval ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Waiting),
  render: "table",
  run: (caller) => Effect.gen(function* () {
    const waiting = yield* pendingProposals(caller.organization.id);
    const asker = yield* askedBy(caller, waiting);
    return {
      ok: true,
      output: waiting.map((proposal) => ({
        id: proposal.id,
        place: placeOf(proposal),
        asked_by: asker(proposal),
        steps: proposal.steps.map(stepTitle),
        asked_at: proposal.created_at,
      })),
    } as const;
  }),
});

const Step = Schema.Struct({ title: Schema.String, destroys: Schema.Array(Schema.String) });
const Shipped = Schema.Struct({
  project: Schema.NullOr(Schema.String),
  environment: Schema.NullOr(Schema.String),
  services: Schema.Array(Schema.String),
  version: Schema.NullOr(Schema.String),
  at: Schema.Record(Schema.String, Schema.String),
});

const Shown = Schema.Struct({
  id: Schema.String,
  status: Schema.Literals(PROPOSAL_STATUSES),
  place: Schema.String,
  asked_by: Schema.NullOr(Schema.String),
  asked_at: Schema.String,
  steps: Schema.Array(Step),
  reason: Schema.NullOr(Schema.String),
  deploy: Schema.NullOr(Shipped),
  statement: Schema.String,
  removes: Schema.NullOr(Schema.Struct({ machine: Schema.String, operation: Schema.String })),
});

const said = (line: ReturnType<typeof destroyedLine>) => `${line.verb}${line.name === null ? "" : ` ${line.name}`}${line.after}`;

const losses = (step: ProposalStep) => {
  if (!isDeploy(step)) return stepLosses(step).map(said);
  const review = step.deploy.review?.review;
  if (review === undefined) return [];
  const dropped = droppedLine(review);
  const deleted = new Set(review.effects.flatMap((effect) => effect.kind === "deletes_volume" && effect.name !== undefined ? [effect.name] : []));
  return [
    ...review.effects.map((effect) => said(destroyedLine(effect))),
    ...(step.deploy.command.accept_volume_loss ?? []).filter((name) => !deleted.has(name)).map((name) => `Loses data on volume ${name}. Not recoverable.`),
    ...prunes(review) ? [`Also removes any other service running in this environment${dropped === null ? "" : `. ${dropped}`}`] : [],
  ];
};

const shown = (caller: Caller, proposal: ProposalView) => Effect.gen(function* () {
  const asker = yield* askedBy(caller, [proposal]);
  const [first] = proposal.steps;
  const command = first !== undefined && isDeploy(first) ? first.deploy.command : null;
  const statement = yield* Effect.promise(() => proposalStatement(proposal));
  const removes = removedServer(proposal.steps);
  return {
    id: proposal.id,
    status: proposal.status,
    place: placeOf(proposal),
    asked_by: asker(proposal),
    asked_at: proposal.created_at,
    steps: proposal.steps.map((step) => ({
      title: stepTitle(step),
      destroys: losses(step),
    })),
    reason: proposal.reason,
    deploy: command === null ? null : {
      project: command.environment.project,
      environment: command.environment.environment,
      services: [...command.services ?? []],
      version: command.version?.split(LOSS_MARK)[0] ?? null,
      at: { ...command.at },
    },
    statement,
    removes: removes === null ? null : { machine: removes, operation: yield* Effect.promise(() => statementOperation(statement)) },
  };
});

export const approvalShow = defineCommand({
  name: "approval_show",
  requires: "approvals:answer",
  path: ["approval", "show"],
  about: "Show one proposal: who asked, where, each step and what it destroys, and whether it still waits",
  title: "Show a proposal",
  examples: ["ployz approval show 0b6f…"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: ["proposal"],
  input: Schema.Struct({ proposal: ProposalId }),
  output: Shown,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    return { ok: true, output: yield* shown(caller, yield* getProposal(caller.organization.id, input.proposal)) } as const;
  }),
});

const Decided = Schema.Struct({ id: Schema.String, status: Schema.String });

type Deciding = ConfigStoreOpenFailure | EffectDrizzleQueryError | Forbidden | GithubDisconnected | NotFound | PairingSecretDecryptFailure;

const decided = (
  caller: Caller, id: string, decision: ProposalDecision, said: (status: string) => string,
): Effect.Effect<Ran<typeof Decided.Type>, Deciding, GithubAuthority | Ployz | Polar | CloudServices> =>
  Effect.gen(function* () {
    const answer = yield* decideProposal(caller, id, decision);
    if (!answer.ok) return refused("conflict", answer.message);
    return { ok: true, output: { id: answer.proposal.id, status: answer.proposal.status }, message: said(answer.proposal.status) } as const;
  });

export const approvalApprove = defineCommand({
  name: "approval_approve",
  requires: "approvals:answer",
  path: ["approval", "approve"],
  about: "Approve a proposal with this computer's device key, which starts its first step",
  title: "Approve a proposal",
  examples: ["ployz approval approve 0b6f…"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["proposal"],
  input: Schema.Struct({
    proposal: ProposalId,
    approval: Schema.String.check(Schema.isMaxLength(4_000_000)).annotate({ description: "The device's signature of the proposal, and the versions it signed, as JSON" }),
  }),
  output: Decided,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const approval = yield* Schema.decodeUnknownEffect(DeviceApproval)(input.approval).pipe(Effect.result);
    if (approval._tag === "Failure") return refused("invalid_argument", "That approval didn't read. Nothing was approved.");
    const { device, versions, rule, selected, removal } = approval.success;
    return yield* decided(caller, input.proposal, { approve: { device, ...versions && { versions }, ...rule && { rule }, ...selected && { selected }, ...removal && { removal } } }, () => "Approved. It's running.");
  }),
});

export const approvalDeny = defineCommand({
  name: "approval_deny",
  requires: "approvals:answer",
  path: ["approval", "deny"],
  about: "Deny a proposal so nothing in it runs. The agent that asked sees the reason",
  title: "Deny a proposal",
  examples: ["ployz approval deny 0b6f…", "ployz approval deny 0b6f… --reason \"Deploy staging first\""],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["proposal"],
  input: Schema.Struct({
    proposal: ProposalId,
    reason: Schema.optionalKey(Schema.String.check(Schema.isMaxLength(1024)).annotate({ description: "Why, for the agent that asked" })),
  }),
  output: Decided,
  render: "message",
  run: (caller, input) => decided(caller, input.proposal, { reject: input.reason === undefined ? {} : { reason: input.reason } }, () => "Denied. Nothing in it runs."),
});
