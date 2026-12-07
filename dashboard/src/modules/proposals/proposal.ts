import type { Act, ConfigCommand, DestructiveEffect, JsonValue, ServerRef, ServiceVerb } from "@ployz/sdk";
import { destroyedLine, type StoreReview } from "#/modules/deploy-approval/review";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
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
 * What the Store asks a person to approve before a Deploy runs: what it destroys, a full Deploy's prune included, and
 * the digest admission redeems, so a Deploy that would destroy anything else by then is refused, not run.
 */
export type DeployReview = { readonly digest: string; readonly review: StoreReview };

/**
 * A Deploy a caller that can't sign asked for, held whole as the Store will admit it: its Environment, Services, flags,
 * upload and the review version it is bound to, and once a person approved it, the versions their passkey signed.
 * `asked` digests the request as it came, so the same Deployment id asked with another body is refused. `review` is
 * missing only while a Pending value waits for the approval page to make it. `filled` is the revision the approval
 * page's edit of those values wrote, recorded as soon as it lands, so a later page resumes that fill rather than make
 * them again, and only that edit counts as this proposal's. `filling` is the revision a page's edit is about to write.
 */
export type DeployStep = {
  readonly verb: "deploy";
  readonly deploy: { readonly command: AdmitDeploy; readonly asked: string; readonly review?: DeployReview; readonly filled?: number; readonly filling?: number };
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

export type ProposalStep = ServiceStep | DeployStep | CallStep;

export const isDeploy = (step: ProposalStep): step is DeployStep => step.verb === "deploy";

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

/** Whether Servers check the approver's passkey for these steps, so approving them asks for it. */
export const asksPasskey = (steps: readonly ProposalStep[]) => steps.some(isDeploy) || removedServer(steps) !== null || rolledBack(steps) !== null;

/** Why a Deploy's proposal was denied when its Environment moved after it was asked for. */
export const DEPLOY_MOVED = "This deploy changed since it was asked for. Ask again.";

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

/** What a step's Deploy ships: the Services it names, or every one. */
const shipped = ({ deploy }: DeployStep) => (deploy.command.services ?? []).join(", ") || "all services";

/** A step as its card line reads: `Stop web`, `Stop web on fra-1`, `Deploy web, api`, or a call's own title, `Forget fra-1`. */
export const stepTitle = (step: ProposalStep) =>
  isDeploy(step) ? `Deploy ${shipped(step)}`
  : isCall(step) ? step.title
  : `${VERBS[step.verb]} ${stepName(step)}${step.only === null ? "" : ` on ${step.only.name}`}`;

/** The Service a step acts on, for the lines that list it: a Deploy names what it ships, and a call has none. */
export const stepService = (step: ProposalStep) => (isDeploy(step) ? shipped(step) : isCall(step) ? null : step.service);

/**
 * What a step takes away, as the card's Destroys list words it: nothing for a start, nor for a Deploy, whose page lists
 * it. A Save destroys nothing itself, so its lines say the next Deploy does.
 */
export const stepLosses = (step: ProposalStep) => {
  if (isDeploy(step)) return [];
  if (isCall(step)) return step.effects.map((effect) => destroyedLine(effect, "write" in step.call ? step.call.write.command : undefined));
  if (step.verb === "start") return [];
  return [destroyedLine({ kind: step.verb === "stop" ? "stops_service" : "restarts_service", name: stepName(step), node: "", path: "" })];
};
