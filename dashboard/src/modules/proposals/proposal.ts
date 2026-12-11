import type { Act, ConfigCommand, DestructiveEffect, JsonValue, ServerRef, ServiceVerb } from "@ployz/sdk";
import { destroyedLine } from "#/modules/deploy-approval/review";
import type { Permission } from "#/modules/organization/permissions";

export const PROPOSAL_STATUSES = ["draft", "presented", "approved", "denied"] as const;
export type ProposalStatus = (typeof PROPOSAL_STATUSES)[number];

/** How many steps one proposal holds at most. */
export const PROPOSAL_STEP_LIMIT = 10;

/** One staged restart, stop or start, naming the Service as the Servers know it when it was staged. */
export type ServiceStep = {
  readonly verb: ServiceVerb;
  readonly service: string;
  readonly only: ServerRef | null;
  readonly namespace: string;
  readonly runtime: string;
};

/**
 * One call an agent made that needs a person, held as it was asked so that approving it runs exactly that call: a Cloud
 * operation, a published command or a Store write. `digest` is the plan the person approves, Cloud's operation digest
 * or the Store's `version:digest`: the call runs only while its plan still has that digest. `title` and `effects` are
 * what the card shows. `protected` marks one asked in a Protected Environment, which only someone who can protect it
 * approves. `lacks` marks a person's ask from the dashboard for what their role doesn't hold: only someone holding it
 * approves, and the step runs as them. `started` is set once Cloud took it.
 */
export type CallStep = {
  readonly verb: "call";
  readonly call: { readonly act: Omit<Act, "attempt"> } | { readonly command: string; readonly input: JsonValue } | { readonly write: ConfigCommand };
  readonly title: string;
  readonly effects: readonly DestructiveEffect[];
  readonly digest: string;
  readonly protected?: true;
  readonly lacks?: Permission;
  readonly started?: true;
};

export type ProposalStep = ServiceStep | CallStep;

export const isCall = (step: ProposalStep): step is CallStep => step.verb === "call";

export const removedServer = (steps: readonly ProposalStep[]) => {
  for (const step of steps) {
    if (!isCall(step) || !("act" in step.call)) continue;
    const { action } = step.call.act;
    if (action.action === "remove_server" || action.action === "forget_server") return action.server.machine;
  }
  return null;
};

export const rolledBack = (steps: readonly ProposalStep[]) => {
  for (const step of steps) {
    if (!isCall(step) || !("act" in step.call)) continue;
    const { action } = step.call.act;
    if (action.action === "volume" && action.run.run === "rollback") return { volume: action.volume, snapshot: action.run.snapshot };
  }
  return null;
};

export const asksPasskey = (steps: readonly ProposalStep[]) => removedServer(steps) !== null || rolledBack(steps) !== null;

/** Why a proposal's steps stopped before they all ran: the step that didn't start, and why. */
export type ProposalHalt = { readonly index: number; readonly reason: string };

/**
 * Where one step stands: its run's state, waiting for an earlier step, or never run because an earlier one failed. A
 * call's operation is `started` once Cloud took it, and goes on as its own run.
 */
export type StepProgress = "accepted" | "running" | "done" | "failed" | "unknown" | "waiting" | "not_run" | "started";

const VERBS = { restart: "Restart", stop: "Stop", start: "Start" } as const satisfies Record<ServiceVerb, string>;

/**
 * The name the card shows for a step's Service: the runtime name the approval signs and the Servers act on, with the
 * name the Service has now beside it when a rename left them apart: `web`, or `web-old (web)`.
 */
export const stepName = (step: Pick<ServiceStep, "service" | "runtime">) =>
  step.runtime === step.service ? step.runtime : `${step.runtime} (${step.service})`;

export const stepTitle = (step: ProposalStep) =>
  isCall(step) ? step.title
  : `${VERBS[step.verb]} ${stepName(step)}${step.only === null ? "" : ` on ${step.only.name}`}`;

export const stepService = (step: ProposalStep) => (isCall(step) ? null : step.service);

export const stepLosses = (step: ProposalStep) => {
  if (isCall(step)) return step.effects.map((effect) => destroyedLine(effect, "write" in step.call ? step.call.write.command : undefined));
  if (step.verb === "start") return [];
  return [destroyedLine({ kind: step.verb === "stop" ? "stops_service" : "restarts_service", name: stepName(step), node: "", path: "" })];
};
