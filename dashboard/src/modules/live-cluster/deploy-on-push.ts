/**
 * Deploy on push as the Servers hold it: a rule a person signed for one branch, and the later one that ends it. This
 * browser reads both from each Server, so "off" is only ever what the Servers answered, never what Cloud says.
 */
import type { RuleInstall } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { approve } from "#/modules/passkeys/passkey-approval";
import { ANSWER_MS, ask, type Fleet, within } from "./live-cluster";

const Rule = Schema.fromJsonString(Schema.Struct({
  rule: Schema.String,
  generation: Schema.Number,
  namespace: Schema.String,
  machines: Schema.Array(Schema.String),
  source: Schema.Struct({ repository_id: Schema.Number, repository: Schema.String, branch: Schema.String, events: Schema.Array(Schema.String) }),
  services: Schema.Array(Schema.Struct({ name: Schema.String })),
  ended: Schema.Boolean,
  preview: Schema.optional(Schema.Unknown),
}));

/** One branch's rule in an Environment, by the newest generation any Server answered with. */
export type BranchRule = {
  readonly rule: string;
  readonly namespace: string;
  readonly repositoryId: number;
  readonly repository: string;
  readonly branch: string;
  readonly services: ReadonlyArray<string>;
  readonly ended: boolean;
  readonly install: RuleInstall;
  /** The Servers that answered and still deploy each push, by name. */
  readonly on: ReadonlyArray<string>;
  /** The Servers it names that didn't answer, or haven't yet while the Fleet still settles, by name. */
  readonly silent: ReadonlyArray<string>;
};

export type BranchRules = { readonly fleet: Fleet; readonly namespace: string; readonly rules: ReadonlyArray<BranchRule> };

/** Every branch that deploys, or deployed, `namespace` on push, asked of every Server. Throws when none answers. */
export async function readBranchRules(fleet: Fleet, namespace: string): Promise<BranchRules> {
  const answers = await Promise.all(fleet.servers.map(async ({ id, name, machine }) => {
    if (machine === null) return { id, name, rules: null };
    const held = await within(ask<{ rules: RuleInstall[] }>(machine, "list_rules", {}), ANSWER_MS).catch(() => null);
    return { id, name, rules: held?.rules.flatMap((install) => Option.match(Schema.decodeUnknownOption(Rule)(install.rule.body), {
      onNone: () => [],
      onSome: (body) => body.namespace === namespace && body.preview === undefined && body.source.events.includes("push") ? [{ install, body }] : [],
    })) ?? null };
  }));
  if (answers.every(({ rules }) => rules === null)) throw new Error("None of your servers answered.");
  const newest = new Map<string, { install: RuleInstall; body: typeof Rule.Type }>();
  for (const one of answers.flatMap(({ rules }) => rules ?? [])) {
    if (one.body.generation > (newest.get(one.body.rule)?.body.generation ?? -1)) newest.set(one.body.rule, one);
  }
  const rules = [...newest.values()].map(({ install, body }): BranchRule => ({
    rule: body.rule,
    namespace,
    repositoryId: body.source.repository_id,
    repository: body.source.repository,
    branch: body.source.branch,
    services: body.services.map(({ name }) => name),
    ended: body.ended,
    install,
    on: answers.filter(({ id, rules }) => rules?.some((held) => held.body.rule === body.rule && !held.body.ended && held.body.machines.includes(id)))
      .map(({ name }) => name),
    silent: answers.filter(({ id, rules }) => rules === null && body.machines.includes(id)).map(({ name }) => name),
  })).sort((left, right) => left.repository.localeCompare(right.repository) || left.branch.localeCompare(right.branch));
  return { fleet, namespace, rules };
}

/** The end of `rule`, answered by the person's passkey. One that was already signed goes out again as it is, with no prompt. */
export async function signEnd({ rule, namespace, ended, install }: BranchRule): Promise<RuleInstall> {
  if (ended) return install;
  const { autoDeployRuleEndBody } = await import("@ployz/sdk/authority");
  const { body } = autoDeployRuleEndBody({ namespace, rules: [install.rule], sources: [], target: [] }, { rule, issued_at: Date.now(), signer: "passkey" });
  const clickStillCounts = navigator.userActivation?.isActive !== false;
  return { rule: await approve({ purpose: "rule", card: clickStillCounts ? "skipped" : "shown", answer: (sign) => sign(body) }), templates: install.templates };
}
