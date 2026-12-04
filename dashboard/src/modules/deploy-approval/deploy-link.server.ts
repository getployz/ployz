import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { hasApprover } from "#/modules/operations/gate.server";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { readStore } from "#/modules/config-store/config-store.server";
import { protector, protectorOnly } from "#/modules/config-store/protected.server";
import { environmentProtected } from "#/modules/config-store/store-lookup.server";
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
import { organizationRules } from "#/modules/policy/rules.server";

/** What a Deploy that became a proposal answers: the link a person opens. */
export type DeployLinked = { readonly proposal_id: string; readonly status: "presented" | "approved"; readonly url: string; readonly message: string };

/** `null`: the Deploy goes on as it always did. A refusal: why it can't ask a person. Linked: it waits for one. */
export type DeployLink = null | { readonly refused: StoreRefusal } | { readonly linked: DeployLinked };

/**
 * The one place a Deploy becomes a proposal: an agent's, one an Organization rule asks about, one from a caller without
 * a key, and a member's in a Protected Environment they can't protect, from the dashboard too. A caller that can sign, an agent's or keyless caller's Deploy
 * that nothing holds, and a Deploy the Store or this plan can't take all go on as they were. Everything else waits on
 * one person: unsigned Services the Servers need a passkey for, the agent gate, a Volume-loss review, a Pending value,
 * a protector's say. Its command is bound to the review it was asked against.
 */
export const linkDeploy = Effect.fn("DeployLink.link")(function* (caller: Caller, command: AdmitDeploy) {
  if (caller.role === null) return null;
  const inSandbox = !(yield* hasApprover(caller.organization.id));
  // Only someone who can't protect the Environment may need a protector's say; anyone else's dashboard Deploy just runs.
  // Its Environment's ID is read below; a token held to one may be outside it, so it may need a protector too.
  const mayGuard = protectorOnly(caller, "") !== null;
  if (caller.via === "dashboard" && !mayGuard) return null;
  // A retry of a request already asked finds its proposal before anything is planned: once approved, its Deployment
  // holds this id, and a plan or a probe would read the retry as another Deploy.
  const again = yield* askedDeployProposal(caller, command);
  if (again !== null) return again.refused === undefined ? yield* linked(caller, again) : { refused: again.refused };
  const place = yield* readStore(caller.organization.id, { query: "namespace", environment: command.environment }).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  if (place === null) return null;
  const read = yield* environmentProtected(caller.organization.id, place.environment.project, place.environment.id).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  const isProtected = read ?? true;
  // An agent's Deploy, and one an Organization rule asks about here, waits on a person.
  const rules = yield* organizationRules(caller.organization.id);
  const decision = decide(caller, "deploy", { lands: { environment: place.environment.id }, protected: isProtected, approver: true, rules });
  const asks = decision.effect === "ask";
  const guarded = protectorOnly(caller, place.environment.id) !== null && isProtected && decision.effect !== "allow";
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
  if (admits.kind === "refused" && admits.unreached) return asks ? { refused: refusal("conflict", `${admits.reason} Nothing deployed.`) } : null;
  if (admits.kind === "refused") return { refused: refusal("conflict", admits.reason) };
  // A Git build no rule covers needs one even when it reaches no data, so the approver's tap signs the rule with it.
  const signs = admits.kind === "ask" || admits.source;
  const makes = pending && covered.size === 0;
  if (!asks && !signs && !makes && !guarded) return null;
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
    const gate = { permissions: callerPermissions(caller), environment: callerEnvironment(caller), protector: protector(caller) };
    const reviewed = yield* reviewDeploy(caller.organization.id, caller.userId, gate, bound);
    if (reviewed === null) return null;
    if (reviewed.refused !== undefined) return { refused: reviewed.refused };
    ({ command: bound, review } = reviewed);
  }
  const presented = yield* presentDeployProposal(caller, { ...place.environment, namespace: place.namespace }, { asked: command, bound, review });
  const prefix = guarded && read === true ? protectedPrefix(caller, `${place.environment.project}/${place.environment.name}`) : undefined;
  return presented.refused === undefined ? yield* linked(caller, presented, prefix) : { refused: presented.refused };
});

const UNSIGNED_IN_SANDBOX = refusal("conflict", "This deploy needs a signature, and in an Agent sandbox only the computer that added your servers signs. Deploy from there.");

const protectedPrefix = (caller: Caller, environment: string) => {
  const fromCiKey = caller.credential.kind === "token" && caller.credential.made === "cli";
  return fromCiKey
    ? `${environment} is Protected, so this CI key's deploys there wait for an owner or admin to approve them. Approve this one`
    : `${environment} is Protected, so this deploy waits for an owner or admin to approve it`;
};

const linked = Effect.fn("DeployLink.linked")(function* (caller: Caller, proposal: { readonly id: string; readonly status: DeployLinked["status"] }, prefix = "Waiting for approval") {
  const { app } = yield* AppConfig;
  const url = approvalUrl(app.url, caller.organization.slug, proposal.id);
  const message = proposal.status === "approved" ? `Approved at ${url}. Follow proposal ${proposal.id} for the deploy.` : `${prefix} at ${url}. Nothing deployed yet.`;
  return { linked: { proposal_id: proposal.id, status: proposal.status, url, message } } satisfies DeployLink;
});
