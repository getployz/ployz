import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import { Effect } from "effect";
import { canonicalJson } from "#/lib/json";
import { refusal, refused, type StoreRefusal } from "#/lib/refusal";
import type { Permission } from "#/modules/organization/permissions";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { type Asks, decide, destroys, kindOf, type Lands } from "#/modules/policy/decide";
import { type OperationAsked, operationAsked } from "#/modules/operations/asked";
import { isOwnedOnlyByAgents } from "#/modules/sandbox/claim-required.server";
import type { Database } from "#/server/database.server";

/** Whether a person could say yes in this Organization: an Agent sandbox nobody claimed has only agents. */
export const hasApprover = (organizationId: string) =>
  isOwnedOnlyByAgents(organizationId).pipe(Effect.map((agentsOnly) => !agentsOnly), Effect.orDie);

/** The digest a person says yes to: the verb and what it acts on, so it covers no other command or target. */
export function operationDigest({ subject, verb, preview, effects }: Pick<OperationAsked, "subject" | "verb" | "preview" | "effects">) {
  return `${verb}:${createHash("sha256").update(canonicalJson({ subject, preview, effects })).digest("hex")}`;
}

const sentence = (text: string) => `${text.charAt(0).toUpperCase()}${text.slice(1)}`;

/** An agent's destructive call, refused with where a person does it instead. */
export const agentRefusal = (asked: Pick<OperationAsked, "verb" | "name" | "ployz">): StoreRefusal =>
  refusal("forbidden", `${sentence(operationAsked(asked.verb, asked.name))} needs a person. Do it in Ployz Cloud ${asked.ployz === undefined ? "(or with ployz)" : `(or run \`${asked.ployz}\`)`}.`);

/** Whether an operation runs now. */
type Gated = { readonly ok: true } | { readonly ok: false; readonly refusal: StoreRefusal };

/** Asks a person before `asked` runs, as `gateOperation` does for one Caller and the digest it carries. */
export type Gate = (asked: OperationAsked) => Effect.Effect<Gated, never, Database>;

/** The header a person's own `ployz` resends an operation with, carrying the digest they said yes to. */
export const APPROVAL_HEADER = "x-ployz-approval";

/** The digest `request` carries for a person's yes, or null. */
export const approvalOf = (request: Request) => request.headers.get(APPROVAL_HEADER);

/**
 * Cloud's ask of a person's own `ployz`: what `asked` destroys and the digest to resend it with once they say yes. Cloud
 * keeps nothing, so a plan that moved since asks again.
 */
const yoursToAnswer = (asked: OperationAsked, digest: string): StoreRefusal => {
  const what = operationAsked(asked.verb, asked.name);
  return refusal("approval_required", `${sentence(what)} needs your yes. Nothing ran.`, {
    who: "you",
    approval: digest,
    asked: what,
    effects: asked.effects,
    ...(asked.loses !== undefined && { loses: asked.loses }),
    operation: { verb: asked.verb, name: asked.name, subject: asked.subject },
  });
};

/**
 * Whether `asked` runs now for `caller`, where it `lands`. `decide` says: an agent's change that destroys something asks
 * a person unless the setting where it lands allows it; whoever runs a destructive one outside the dashboard runs it only
 * carrying the digest of exactly this plan, their yes; the dashboard confirms in its own dialog.
 */
export const gateOperation = Effect.fn("Operations.gate")(function* (caller: Caller, approved: string | null, asked: OperationAsked, lands: Lands = "organization", environmentAsks: Asks = {}) {
  const destroying = destroys(asked);
  const approver = kindOf(caller) === "agent" && destroying && (yield* hasApprover(caller.organization.id));
  const asks = approver ? environmentAsks : undefined;
  const confirms = asked.effects.length > 0 || asked.alwaysAsks !== undefined;
  const decision = decide(caller, asked.action, { lands, approver, destroys: destroying, confirms, asks });
  switch (decision.effect) {
    case "allow":
      return { ok: true } satisfies Gated;
    case "ask": {
      if (decision.who === "you") {
        const digest = operationDigest(asked);
        return approved === digest ? { ok: true } satisfies Gated : { ok: false, refusal: yoursToAnswer(asked, digest) } satisfies Gated;
      }
      return { ok: false, refusal: agentRefusal(asked) } satisfies Gated;
    }
    case "deny":
      return { ok: false, refusal: refusal("forbidden", decision.reason) } satisfies Gated;
  }
});

/**
 * Why `caller` may not use `requires` where it `lands`, as an operation's refusal, or null when they may. A token holds
 * only what its grant leaves of its maker's role, and writes only the one Environment it was made for: never a
 * Server-wide operation, which lands in the Organization.
 */
export const refusedFor = (caller: Caller, requires: Permission, lands: Lands) => {
  const decision = decide(caller, requires, { lands });
  if (decision.effect !== "deny") return null;
  return decision.rule.id === "token:environment"
    ? refused("forbidden", decision.reason, { environment: callerEnvironment(caller) ?? null })
    : refused("forbidden", decision.reason, { permission: requires });
};
