import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { hasApprover } from "#/modules/operations/gate.server";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { readStore } from "#/modules/config-store/config-store.server";
import { environmentAsks } from "#/modules/config-store/store-lookup.server";
import { admission, isPending, namesReview, pickedService, versionService } from "#/modules/deploy-approval/deploy-tap";
import { prepareDeployTap } from "#/modules/deploy-approval/deploy-tap.server";
import { deviceRuleCovers } from "#/modules/deploy-approval/signed-source.server";
import { type Caller, callerEnvironment, callerPermissions } from "#/modules/identity/actor";
import type { DeployReview } from "#/modules/proposals/proposal";
import { askedDeployProposal, presentDeployProposal, reviewDeploy } from "#/modules/proposals/proposals.server";
import { approvalUrl } from "#/modules/proposals/proposal-link.server";
import { AppConfig } from "#/server/config.server";
import { Forbidden, NotFound } from "#/server/public-error";
import { decide } from "#/modules/policy/decide";

/** What a Deploy that became a proposal answers: the link a person opens. */
export type DeployLinked = { readonly proposal_id: string; readonly status: "presented" | "approved"; readonly url: string; readonly message: string };

/** `null`: the Deploy goes on as it always did. A refusal: why it can't ask a person. Linked: it waits for one. */
export type DeployLink = null | { readonly refused: StoreRefusal } | { readonly linked: DeployLinked };

/**
 * The one place a Deploy becomes a proposal: an agent's that its Environment's Agent deploys asks a person about, and
 * one from a caller without a key that signs it. A caller that can sign, a Deploy that nothing holds, a dashboard
 * Deploy, and a Deploy the Store or this plan can't take all go on as they were; one that asks only because it destroys
 * something asks when the Store's plan says it does. Everything else waits on one person: unsigned Services the Servers
 * need a passkey for, the agent gate, a Volume-loss review, a Pending value. Its command is bound to the review it was
 * asked against.
 */
export const linkDeploy = Effect.fn("DeployLink.link")(function* (caller: Caller, command: AdmitDeploy) {
  if (caller.role === null) return null;
  const inSandbox = !(yield* hasApprover(caller.organization.id));
  if (caller.via === "dashboard") return null;
  // A retry of a request already asked finds its proposal before anything is planned: once approved, its Deployment
  // holds this id, and a plan or a probe would read the retry as another Deploy.
  const again = yield* askedDeployProposal(caller, command);
  if (again !== null) return again.refused === undefined ? yield* linked(caller, again) : { refused: again.refused };
  const place = yield* readStore(caller.organization.id, { query: "namespace", environment: command.environment }).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  if (place === null) return null;
  // An agent's Deploy waits on a person unless its Environment allows agent deploys.
  const asks = decide(caller, "deploy", {
    lands: { environment: place.environment.id }, approver: true, asks: (yield* environmentAsks(caller.organization.id, place.environment.id)) ?? {},
  });
  const asked = asks.effect === "ask" && asks.destroys !== true;
  const covered = new Set((command.versions ?? []).map(versionService));
  // A Device that signed the rule with this Deploy already signed its Source step, so the rule isn't read for it.
  const keyed = command.rule !== undefined;
  const planned = yield* prepareDeployTap(caller, {
    organizationSlug: caller.organization.slug, environment: command.environment, services: command.services ?? [], classify: true, rule: !keyed,
    at: command.at,
  }).pipe(Effect.catchIf((error) => error instanceof Forbidden || error instanceof NotFound, () => Effect.succeed(null)));
  if (planned === null) return null;
  const pending = planned.kind === "refused" && isPending(planned.details);
  if (planned.kind === "refused" && !pending) return null;
  const plan = planned.kind === "plan" ? planned.plan : null;
  const { rule } = command;
  const ruled = rule === undefined ? [] : yield* readStore(caller.organization.id, { query: "rule", environment: command.environment, staged: true }).pipe(
    Effect.map((view) => [...deviceRuleCovers(rule, view.sources)]),
    Effect.catchTag("StoreRefused", () => Effect.succeed([])),
  );
  // A Pending plan has nothing to sign yet: the approval page makes the value, then plans.
  const admits = planned.kind === "plan" ? admission({
    plan: planned.plan, servers: planned.tap, source: planned.source, rule: { kind: "none" },
    covered: new Set([...covered, ...ruled]),
    carriedPickBuilders: new Set((command.selected ?? []).map(pickedService)),
  })
    : { kind: "admit", source: false } as const;
  if (inSandbox) return admits.kind === "ask" ? { refused: UNSIGNED_IN_SANDBOX } : null;
  // Only a Deploy that may ask waits on a person when Cloud couldn't reach the Servers. Anyone else's queues as it always did,
  // and each Server checks it.
  if (admits.kind === "refused" && admits.unreached) return asked ? { refused: refusal("conflict", `${admits.reason} Nothing deployed.`) } : null;
  if (admits.kind === "refused") return { refused: refusal("conflict", admits.reason) };
  // A Git build no rule covers needs one even when it reaches no data, so the approver's tap signs the rule with it.
  const signs = admits.kind === "ask" || admits.source;
  const makes = pending && covered.size === 0;
  if (!asked && !signs && !makes) return null;
  let version = command.version ?? null;
  if (plan !== null) {
    if (version !== null && !namesReview(plan.version, version)) return { refused: refusal("conflict", "Your changes moved since you looked. Check them, then deploy again.") };
    version ??= plan.version;
  } else if (version === null) {
    const diff = yield* readStore(caller.organization.id, { query: "diff", environment: command.environment }).pipe(
      Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
    );
    if (diff === null) return null;
    version = diff.version;
  }
  const { rule: _rule, selected: _selected, ...withoutRuleOrPicks } = command;
  let bound: AdmitDeploy = {
    ...withoutRuleOrPicks, services: [...command.services ?? []], version,
    environment: { project: place.environment.project, environment: place.environment.name },
  };
  // A Pending value has no review yet: the approval page makes it, and the Store's review is read then.
  let review: DeployReview | undefined;
  if (plan !== null) {
    const gate = { permissions: callerPermissions(caller), environment: callerEnvironment(caller) };
    const reviewed = yield* reviewDeploy(caller.organization.id, caller.userId, gate, bound);
    if (reviewed === null) return null;
    if (reviewed.refused !== undefined) return { refused: reviewed.refused };
    ({ command: bound, review } = reviewed);
  }
  const presented = yield* presentDeployProposal(caller, { ...place.environment, namespace: place.namespace }, { asked: command, bound, review });
  return presented.refused === undefined ? yield* linked(caller, presented) : { refused: presented.refused };
});

const UNSIGNED_IN_SANDBOX = refusal("conflict", "This deploy needs a signature, and in an Agent sandbox only the computer that added your servers signs. Deploy from there.");

const linked = Effect.fn("DeployLink.linked")(function* (caller: Caller, proposal: { readonly id: string; readonly status: DeployLinked["status"] }, prefix = "Waiting for approval") {
  const { app } = yield* AppConfig;
  const url = approvalUrl(app.url, caller.organization.slug, proposal.id);
  const message = proposal.status === "approved" ? `Approved at ${url}. Follow proposal ${proposal.id} for the deploy.` : `${prefix} at ${url}. Nothing deployed yet.`;
  return { linked: { proposal_id: proposal.id, status: proposal.status, url, message } } satisfies DeployLink;
});
