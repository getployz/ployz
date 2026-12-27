/**
 * The rules a Deploy signs beside its versions, so a push keeps deploying what the person signed last. They are drafted
 * here from the rules each Server says it holds and the branches the person is shown, never from what Cloud says is held.
 */
import type { Patch, RequestedServiceSpec, RuleInstall } from "@ployz/sdk";
import type { AddedFromGithub, RulesAsked, RuleSummary } from "@ployz/sdk/authority";
import { Schema } from "effect";
import { toErrorMessage } from "#/lib/error-message";
import { stagedServices } from "#/modules/drafts/staged-source";
import { ANSWER_MS, ask, type Fleet, type LiveNamespace, within } from "./live-cluster";

export type HeldRules = {
  /** Every rule a Server that answered holds, ended ones too. */
  readonly held: ReadonlyArray<RuleInstall>;
  /** The Servers too old to hold a rule, by name. */
  readonly tooOld: ReadonlyArray<string>;
  /** The Servers that didn't answer, by name: each takes a rule signed now from the others once it's back. */
  readonly silent: ReadonlyArray<string>;
  readonly able: boolean;
};

const refusesAsUnknown = Schema.is(Schema.Struct({ code: Schema.Literal("unsupported") }));

/** The rules every Server holds. Throws when none that could hold one answers. */
export async function readHeldRules(fleet: Fleet): Promise<HeldRules> {
  const answers = await Promise.all(fleet.reached.map(async ({ name, machine }) => {
    try {
      return { name, rules: (await within(ask<{ rules: RuleInstall[] }>(machine, "list_rules", {}), ANSWER_MS)).rules };
    } catch (error) {
      return { name, rules: refusesAsUnknown(error) ? "too_old" as const : null };
    }
  }));
  const read = answers.flatMap(({ rules }) => rules === null || rules === "too_old" ? [] : [rules]);
  const tooOld = answers.filter(({ rules }) => rules === "too_old").map(({ name }) => name);
  if (read.length === 0 && tooOld.length < answers.length) throw new Error("No server said which branches deploy on push. Try again.");
  const silent = fleet.servers.filter(({ name }) => !answers.some((answer) => answer.name === name && answer.rules !== null)).map(({ name }) => name);
  return { held: read.flat(), tooOld, silent, able: read.length > 0 };
}

/** What a Deploy signs for deploy on push, or why it can't. */
export type PushReview =
  | { readonly ok: true; readonly asked?: RulesAsked; readonly summaries: ReadonlyArray<RuleSummary>; readonly tooOld: ReadonlyArray<string>; readonly silent: ReadonlyArray<string> }
  | { readonly ok: false; readonly why: string };

export const NO_RULES: PushReview = { ok: true, summaries: [], tooOld: [], silent: [] };

/** The Services `push` lets go of beside those the Deploy removes or adds again: each was discarded before it ran. */
export const discardedFrom = (push: PushReview, { removals, added }: Pick<Landing, "removals" | "added">) =>
  push.ok ? push.summaries.flatMap(({ withdrawn = [] }) => withdrawn).filter((name) =>
    !removals.includes(name) && !added.some(({ spec }) => spec.name === name)) : [];

/** The Services `summaries` start deploying on push. */
export const startedBy = (summaries: ReadonlyArray<RuleSummary>) =>
  summaries.flatMap(({ services }) => services).filter(({ changes }) => changes.includes("new to the rule"));

/** How long a Deploy's passkey answer stays open on the Servers. */
const WINDOW_MS = 10 * 60_000;

/** The terms of a bundle a person answers from now on. */
export const signingNow = () => {
  const now = Date.now();
  return { operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + WINDOW_MS };
};

/** What GitHub calls one repository. */
export type RepositoryName = NonNullable<RulesAsked["repositories"]>[number];

type Landing = {
  readonly namespace: string;
  readonly specs: ReadonlyArray<RequestedServiceSpec>;
  readonly removals: ReadonlyArray<string>;
  readonly added: ReadonlyArray<AddedFromGithub>;
  readonly turnsOn: { readonly rule: string } | null;
  /** Everything staged in the Environment, this Deploy's or not. */
  readonly staging: Pick<Patch, "new">;
  /** What GitHub calls the repositories now, as far as Cloud knows. */
  readonly repositories: ReadonlyArray<RepositoryName>;
};

/** Every Service that runs, last ran or is in `staging`, or undefined while a silent Server's can't be told: a rule lets go of the rest. */
const presentIn = ({ services, complete, lastRan }: LiveNamespace, staging: Landing["staging"]) =>
  complete || lastRan !== null ? [...new Set([...services.map(({ name }) => name), ...lastRan?.names ?? [], ...stagedServices(staging)])] : undefined;

/** The rules `landing` signs, as the person reads them before the passkey prompt. */
export async function reviewPush(live: LiveNamespace, landing: Landing, { held, tooOld, silent, able }: HeldRules): Promise<PushReview> {
  const { namespace, specs, removals, added, turnsOn, staging, repositories } = landing;
  const { cluster, servers } = live.fleet;
  if (cluster === null || (held.length === 0 && added.length === 0 && turnsOn === null)) return NO_RULES;
  if (!able) return { ok: false, why: "Your servers can't deploy on push yet. Upgrade them." };
  const seed = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
  const present = presentIn(live, turnsOn === null ? staging : {});
  // SAFETY: the Servers' own IDs and rules, and the Services they run; the draft parses each of them again.
  const asked = { held, machines: servers.map(({ id }) => id), running: live.installed, removed: removals, added, present, repositories, seed, turned_on: turnsOn?.rule, silent: live.unanswered.map(({ name }) => name) } as RulesAsked;
  try {
    const { patchVersions } = await import("@ployz/sdk/authority");
    const { rules = [] } = patchVersions({ cluster, namespace, specs, ...signingNow(), rules: asked });
    const summaries = rules.map(({ summary }) => summary);
    return summaries.length === 0 ? NO_RULES : { ok: true, asked, summaries, tooOld, silent };
  } catch (error) {
    return { ok: false, why: toErrorMessage(error, "Deploy on push couldn't be read.") };
  }
}
