import { Effect, Schema } from "effect";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { type Decision, destroys } from "#/modules/policy/decide";
import { type Asks, type ConfigTrusted } from "#/modules/config-store/store-view-types";

export const approvalAsks = (decision: Decision | null): Asks =>
  decision?.effect === "ask" && decision.destroys !== true ? "every_deploy" : "destroys";

const StoreAsked = Schema.Struct({
  approval: Schema.String,
  effects: Schema.Array(Schema.Struct({ kind: Schema.String, lost_after: Schema.optionalKey(Schema.Unknown) })),
  prunes: Schema.optionalKey(Schema.Boolean),
});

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
    if (destroys(plan)) return asIs;
    return { result: yield* write({ approved: plan.approval }), confirmed: true };
  });
