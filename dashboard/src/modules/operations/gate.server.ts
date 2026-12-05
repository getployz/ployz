import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import type { ConfigCommand } from "@ployz/sdk";
import { Effect } from "effect";
import { canonicalJson } from "#/lib/json";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { environmentAsks } from "#/modules/config-store/store-lookup.server";
import type { Caller } from "#/modules/identity/actor";
import { type Asks, decide, destroys, inEnvironment, kindOf, type Lands } from "#/modules/policy/decide";
import { serverRemovals } from "#/modules/policy/asks.server";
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

/** What an agent's Store write is called when it needs a person. */
const storeWriteWord = (command: ConfigCommand) => {
  switch (command.command) {
    case "admit":
      return command.admit === "shut_down" ? "shutdown" : command.admit;
    case "publish":
      return "save";
    case "remove":
      return "removal";
    case "cancel":
    case "sync":
      return command.command;
    default:
      return "change";
  }
};

/** An agent's Store write that needs a person and that no proposal could hold, refused with where a person does it. */
export const needsPerson = (command: ConfigCommand): StoreRefusal =>
  refusal("forbidden", `This ${storeWriteWord(command)} needs a person. Do it in Ployz Cloud (or with ployz).`);

/**
 * Whether an operation runs now. `asksPerson`: an agent asked for it and a person must decide it, so a surface that can
 * hold the call presents it as a proposal instead of refusing it.
 */
type Gated = { readonly ok: true } | { readonly ok: false; readonly refusal: StoreRefusal; readonly asksPerson?: true };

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

/** Why an approved proposal's operation didn't run: what it would do now is not what the person approved. */
export const OPERATION_MOVED = "What this would do changed since it was approved, so it didn't run. Ask again.";

/** The settings that decide whether an agent's `action` asks a person first where it `lands`. */
const asksAt = Effect.fn("Operations.asksAt")(function* (organizationId: string, lands: Lands) {
  if (inEnvironment(lands)) return (yield* environmentAsks(organizationId, lands.environment)) ?? {};
  return { server_removals: yield* serverRemovals(organizationId) } satisfies Asks;
}, Effect.orDie);

/**
 * Whether `asked` runs now for `caller`, where it `lands`. A dashboard caller that carries `approved`, a digest, is an
 * approved proposal's step: it runs only the plan the person approved. Otherwise `decide` says: an agent's change that
 * destroys something asks a person unless the setting where it lands allows it; whoever runs a destructive one outside
 * the dashboard runs it only carrying the digest of exactly this plan, their yes; the dashboard confirms in its own dialog.
 */
export const gateOperation = Effect.fn("Operations.gate")(function* (caller: Caller, approved: string | null, asked: OperationAsked, lands: Lands = "organization") {
  if (caller.via === "dashboard" && approved !== null) {
    return approved === operationDigest(asked) ? { ok: true } satisfies Gated : { ok: false, refusal: refusal("conflict", OPERATION_MOVED) } satisfies Gated;
  }
  const destroying = destroys(asked);
  const approver = kindOf(caller) === "agent" && destroying && (yield* hasApprover(caller.organization.id));
  const asks = approver ? yield* asksAt(caller.organization.id, lands) : undefined;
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
      return { ok: false, refusal: agentRefusal(asked), asksPerson: true } satisfies Gated;
    }
    case "deny":
      return { ok: false, refusal: refusal("forbidden", decision.reason) } satisfies Gated;
  }
});
