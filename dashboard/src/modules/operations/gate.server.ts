import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import type { ConfigCommand, JsonValue, OperationVerb } from "@ployz/sdk";
import { Effect } from "effect";
import { canonicalJson } from "#/lib/json";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { isProtectedAsk } from "#/modules/config-store/store.contract";
import type { Caller } from "#/modules/identity/actor";
import { decide, type Lands, type Operation, OWNER_OR_ADMIN } from "#/modules/policy/decide";
import { type OperationAsked, operationAsked } from "#/modules/operations/asked";
import { isOwnedOnlyByAgents } from "#/modules/sandbox/claim-required.server";
import type { Database } from "#/server/database.server";


/** Whether a person could say yes in this Organization: an Agent sandbox nobody claimed has only agents. */
export const hasApprover = (organizationId: string) =>
  isOwnedOnlyByAgents(organizationId).pipe(Effect.map((agentsOnly) => !agentsOnly), Effect.orDie);

/**
 * The digest a person says yes to: the verb and what it acts on, so it covers no other command or target. Protection is
 * part of it, so a yes doesn't survive the Environment being protected or unprotected.
 */
export function operationDigest({ subject, verb, preview, effects, protected: guarded }: Pick<OperationAsked, "subject" | "verb" | "preview" | "effects" | "protected">) {
  const reviewed: JsonValue = guarded === undefined ? { subject, preview, effects } : { subject, preview, effects, protected: guarded };
  return `${verb}:${createHash("sha256").update(canonicalJson(reviewed)).digest("hex")}`;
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

/**
 * An agent's Store write the Store asked a person about, refused with where a person does it: an owner or admin, in a
 * Protected Environment the agent's member can't protect. No agent says yes.
 */
export const needsPerson = (command: ConfigCommand, asked: StoreRefusal): StoreRefusal => {
  if (isProtectedAsk(asked)) return refusal("forbidden", OWNER_OR_ADMIN, { protected: true });
  return refusal("forbidden", `This ${storeWriteWord(command)} needs a person. Do it in Ployz Cloud (or with ployz).`);
};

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

/** The operation each asked verb is, as `decide` names it. */
const OPERATION_OF = {
  drain: "server.drain",
  set: "server.set",
  clean: "namespace.clean",
  remove: "server.remove",
  forget: "server.forget",
  release: "volume.release",
  mirror: "volume.mirror",
  sync: "volume.sync",
  remove_mirror: "volume.remove_mirror",
  stop: "service.stop",
  restart: "service.restart",
  unprotect: "environment.unprotect",
  move: "volume.move",
  restore: "volume.restore",
  resize: "volume.resize",
  set_cluster_name: "cluster.rename",
  set_ingress_doors: "ingress.use",
  set_private_access: "private_access.use",
} as const satisfies Record<OperationVerb, Operation>;

/**
 * Whether `asked` runs now for `caller`, where it `lands`. A dashboard caller that carries `approved`, a digest, is an
 * approved proposal's step: it runs only the plan the person approved, Protected or not, since only someone who could
 * protect it approved it. Otherwise `decide` says: a protector-only ask is refused, and asks a person when an agent made
 * it; an agent's destructive ask asks a person; a person's own `ployz` runs a destructive one only carrying the digest of
 * exactly this plan, their yes; the dashboard confirms in its own dialog.
 */
export const gateOperation = Effect.fn("Operations.gate")(function* (caller: Caller, approved: string | null, asked: OperationAsked, lands: Lands = "organization") {
  if (caller.via === "dashboard" && approved !== null) {
    return approved === operationDigest(asked) ? { ok: true } satisfies Gated : { ok: false, refusal: refusal("conflict", OPERATION_MOVED) } satisfies Gated;
  }
  const isProtected = asked.protected !== undefined;
  const destroys = asked.effects.length > 0 || asked.alwaysAsks !== undefined;
  const approver = caller.via === "agent" && (isProtected || destroys) && (yield* hasApprover(caller.organization.id));
  const decision = decide(caller, OPERATION_OF[asked.verb], { lands, protected: isProtected, guarded: true, approver, destroys });
  switch (decision.effect) {
    case "allow":
      return { ok: true } satisfies Gated;
    case "ask": {
      if (decision.who === "you") {
        const digest = operationDigest(asked);
        return approved === digest ? { ok: true } satisfies Gated : { ok: false, refusal: yoursToAnswer(asked, digest) } satisfies Gated;
      }
      return { ok: false, refusal: isProtected ? protectedRefusal(asked) : agentRefusal(asked), asksPerson: true } satisfies Gated;
    }
    case "deny":
      return { ok: false, refusal: isProtected ? protectedRefusal(asked) : refusal("forbidden", decision.reason) } satisfies Gated;
  }
});

const protectedRefusal = (asked: OperationAsked) => refusal("forbidden", OWNER_OR_ADMIN, { protected: { environment: asked.protected ?? null } });
