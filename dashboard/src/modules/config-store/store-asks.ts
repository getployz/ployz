import type { Asks, ConfigTrusted, DestructiveEffect } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { type Decision, destroys } from "#/modules/policy/decide";

/** Which Deploys need a yes: every one when the decision asks whatever it destroys, else only one that destroys something. */
export const approvalAsks = (decision: Decision | null): Asks =>
  decision?.effect === "ask" && decision.destroys !== true ? "every_deploy" : "destroys";

const StoreAsked = Schema.Struct({
  approval: Schema.String,
  effects: Schema.Array(Schema.Struct({ kind: Schema.String })),
  prunes: Schema.optionalKey(Schema.Boolean),
});

/**
 * A Store write under `decision`. The Store asks about every write that has a Destructive Effect; when the decision asks
 * only if the write destroys something and what the Store names destroys nothing, Cloud says yes to exactly that plan
 * itself, so a plan that moves since asks again. A prune that may remove Services no Server named destroys.
 * `confirmed`: Cloud said that yes, so the write may have removed what destroys nothing.
 */
export const writeDecided = <A, E, R>(
  decision: Decision | null,
  write: (approval: ConfigTrusted["approval"]) => Effect.Effect<StoreResult<A>, E, R>,
  required = decision?.effect === "ask",
) =>
  Effect.gen(function* () {
    const first = yield* write(required ? "required" : "not_required");
    const asIs = { result: first, confirmed: false };
    if (first.ok || first.refusal.code !== "approval_required" || decision?.effect !== "ask" || decision.destroys !== true) return asIs;
    const plan = first.refusal.details;
    if (!Schema.is(StoreAsked)(plan) || plan.prunes === true) return asIs;
    // SAFETY: the Store names each effect by its DestructiveKind.
    if (destroys({ effects: plan.effects as ReadonlyArray<DestructiveEffect> })) return asIs;
    return { result: yield* write({ approved: plan.approval }), confirmed: true };
  });
