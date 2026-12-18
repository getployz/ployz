import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { hasApprover } from "#/modules/operations/gate.server";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { readStore } from "#/modules/config-store/config-store.server";
import { volumeLoss } from "#/modules/config-store/store-volumes";
import { environmentAsks } from "#/modules/config-store/store-lookup.server";
import { admission, isPending, namesReview, pickedService, versionService } from "#/modules/deploy-approval/deploy-tap";
import { prepareDeployTap } from "#/modules/deploy-approval/deploy-tap.server";
import { deviceRuleCovers } from "#/modules/deploy-approval/signed-source.server";
import { askDeploy, askedAgain, type DeployLinked } from "#/modules/deploy-asks/deploy-asks.server";
import type { Caller } from "#/modules/identity/actor";
import { Forbidden, NotFound } from "#/server/public-error";
import { decide } from "#/modules/policy/decide";

export type { DeployLinked };

/** `null`: the Deploy goes on as it always did. A refusal: why it can't ask a person. Linked: it waits for one. */
export type DeployLink = null | { readonly refused: StoreRefusal } | { readonly linked: DeployLinked };

export const linkDeploy = Effect.fn("DeployLink.link")(function* (caller: Caller, command: AdmitDeploy) {
  if (caller.role === null) return null;
  const inSandbox = !(yield* hasApprover(caller.organization.id));
  if (caller.via === "dashboard") return null;
  const again = yield* askedAgain(caller, command);
  if (again !== null) return again;
  const place = yield* readStore(caller.organization.id, { query: "namespace", environment: command.environment }).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  if (place === null) return null;
  const asks = decide(caller, "deploy", {
    lands: { environment: place.environment.id }, approver: true, asks: (yield* environmentAsks(caller.organization.id, place.environment.project, place.environment.id)) ?? {},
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
  if (plan !== null && command.version != null && !namesReview(plan.version, command.version)) {
    return { refused: refusal("conflict", "Your changes moved since you looked. Check them, then deploy again.") };
  }
  const reason = asked ? "ask_first" : caller.credential.kind === "oauth" ? "remote" : "signature";
  return yield* askDeploy(caller, command, place.environment, reason);
});

export const askDestructive = Effect.fn("DeployLink.askDestructive")(function* (caller: Caller, command: AdmitDeploy) {
  const again = yield* askedAgain(caller, command);
  if (again !== null) return again;
  const place = yield* readStore(caller.organization.id, { query: "namespace", environment: command.environment }).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  return place === null ? null : yield* askDeploy(caller, command, place.environment, "destructive");
});

export const askOnVolumeLoss = Effect.fn("DeployLink.askOnVolumeLoss")(function* (
  caller: Caller, command: AdmitDeploy, refused: { readonly code: string; readonly details?: unknown },
) {
  if (volumeLoss({ code: refused.code, details: refused.details }) === null || !(yield* hasApprover(caller.organization.id))) return null;
  const place = yield* readStore(caller.organization.id, { query: "namespace", environment: command.environment }).pipe(
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  if (place === null) return null;
  const asks = decide(caller, "deploy", {
    lands: { environment: place.environment.id }, approver: true, destroys: true,
    asks: (yield* environmentAsks(caller.organization.id, place.environment.project, place.environment.id)) ?? {},
  });
  return asks.effect === "ask" ? yield* askDeploy(caller, command, place.environment, "destructive") : null;
});

const UNSIGNED_IN_SANDBOX = refusal("conflict", "In an Agent sandbox, only the computer that added your servers can approve this deploy. Deploy from there.");
