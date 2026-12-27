/**
 * Deploy on push as the Servers hold it: a rule a person signed for one branch, and the later one that ends it. This
 * browser reads both from each Server, so "off" is only ever what the Servers answered, never what Cloud says.
 */
import type { MachineObservation, RuleInstall } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { approve } from "#/modules/passkeys/passkey-approval";
import { ANSWER_MS, ask, type Fleet, within } from "./live-cluster";

const Rule = Schema.fromJsonString(Schema.Struct({
  rule: Schema.String,
  generation: Schema.Number,
  namespace: Schema.String,
  machines: Schema.Array(Schema.String),
  source: Schema.Struct({ repository_id: Schema.Number, repository: Schema.String, branch: Schema.String, events: Schema.Array(Schema.String) }),
  services: Schema.Array(Schema.Struct({ name: Schema.String, image_from: Schema.optional(Schema.String) })),
  ended: Schema.Boolean,
  issued_at: Schema.Number,
  preview: Schema.optional(Schema.Unknown),
}));

/** One generation of a branch's rule, with the Server that answered with it, or null for one known from an earlier read. */
type Generation = { readonly install: RuleInstall; readonly body: typeof Rule.Type; readonly holder: string | null };

/**
 * Whether pushes to a branch deploy, by what the Servers its rule names answered. Only {@link told} makes one, and "off"
 * takes every one of them holding the end. `on` names those that still deploy, `silent` those that didn't say.
 */
export type BranchState =
  | { readonly kind: "on" | "turning_off"; readonly on: ReadonlyArray<string>; readonly silent: ReadonlyArray<string> }
  | { readonly kind: "off" };

/** One branch's rule in an Environment, by the newest generation known of it. */
export type BranchRule = {
  readonly rule: string;
  readonly generation: number;
  readonly namespace: string;
  readonly repositoryId: number;
  readonly repository: string;
  readonly branch: string;
  readonly services: ReadonlyArray<string>;
  /** The Service whose build each of `services` that builds nothing itself runs. */
  readonly runsBuildOf: ReadonlyMap<string, string>;
  /** When a person signed this generation, in Unix milliseconds. */
  readonly issuedAt: number;
  readonly install: RuleInstall;
  readonly state: BranchState;
  readonly known: ReadonlyArray<Generation>;
};

export type BranchRules = { readonly fleet: Fleet; readonly namespace: string; readonly rules: ReadonlyArray<BranchRule> };

/** What `known` says of one rule, on the Servers `names` lists. */
function told(known: ReadonlyArray<Generation>, names: ReadonlyMap<string, string>): BranchRule | null {
  const newest = [...known].sort((left, right) => right.body.generation - left.body.generation || Number(left.body.ended) - Number(right.body.ended))[0];
  if (newest === undefined) return null;
  const { install, body } = newest;
  const held = (id: string) => known.filter(({ holder }) => holder === id).map((one) => one.body);
  const servers = [...names].filter(([id]) => known.some((one) => one.body.machines.includes(id)));
  const on = servers.filter(([id]) => held(id).some((one) => !one.ended && one.machines.includes(id)));
  const unconfirmed = servers.filter(([id]) => !held(id).some((one) => one.ended && one.generation === body.generation));
  const named = (some: typeof servers) => some.map(([, name]) => name);
  return {
    rule: body.rule,
    generation: body.generation,
    namespace: body.namespace,
    repositoryId: body.source.repository_id,
    repository: body.source.repository,
    branch: body.source.branch,
    services: body.services.map(({ name }) => name),
    runsBuildOf: new Map(body.services.flatMap(({ name, image_from: from }) => from === undefined ? [] : [[name, from] as const])),
    issuedAt: body.issued_at,
    install,
    state: body.ended && on.length === 0 && unconfirmed.length === 0
      ? { kind: "off" }
      : { kind: body.ended ? "turning_off" : "on", on: named(on), silent: named(unconfirmed.filter((one) => !on.includes(one))) },
    known,
  };
}

/**
 * The Servers a rule may wait on, by name. The Fleet's list came from the first Server Cloud named, before it proved
 * anything, so one of `named` that isn't on it counts until the Servers that proved themselves don't list it either.
 */
async function serverNames(fleet: Fleet, named: ReadonlySet<string>): Promise<ReadonlyMap<string, string>> {
  const names = new Map(fleet.servers.map(({ id, name }) => [id, name]));
  const unlisted = [...named].filter((id) => !names.has(id));
  if (unlisted.length === 0) return names;
  const lists = (await Promise.all(fleet.reached.map(({ machine }) =>
    within(ask<{ machines: MachineObservation[] }>(machine, "list_machines", {}), ANSWER_MS).catch(() => null)))).filter((list) => list !== null);
  for (const id of unlisted) {
    const listed = lists.flatMap(({ machines }) => machines).find(({ machine }) => machine.id === id);
    if (listed !== undefined || lists.length === 0) names.set(id, listed?.machine.name ?? id.slice(0, 12));
  }
  return names;
}

/**
 * Every branch that deploys, or deployed, `namespace` on push, asked of every Server. One in `before` stays though no
 * Server answers with it. Throws when none answers.
 */
export async function readBranchRules(fleet: Fleet, namespace: string, before: ReadonlyArray<BranchRule> = []): Promise<BranchRules> {
  const answers = await Promise.all(fleet.servers.map(async ({ id, machine }) => {
    if (machine === null) return null;
    const held = await within(ask<{ rules: RuleInstall[] }>(machine, "list_rules", {}), ANSWER_MS).catch(() => null);
    return held?.rules.flatMap((install): Generation[] => Option.match(Schema.decodeUnknownOption(Rule)(install.rule.body), {
      onNone: () => [],
      onSome: (body) => body.namespace === namespace && body.preview === undefined && body.source.events.includes("push") ? [{ install, body, holder: id }] : [],
    })) ?? null;
  }));
  if (answers.every((rules) => rules === null)) throw new Error("None of your servers answered.");
  const earlier = new Map(before.flatMap(({ known }) => known).map((one) => [one.install.rule.body, { ...one, holder: null }]));
  const known = new Map<string, Generation[]>();
  for (const one of [...earlier.values(), ...answers.flatMap((rules) => rules ?? [])]) known.set(one.body.rule, [...known.get(one.body.rule) ?? [], one]);
  const names = await serverNames(fleet, new Set([...known.values()].flat().flatMap(({ body }) => body.machines)));
  const rules = [...known.values()].flatMap((generations) => told(generations, names) ?? [])
    .sort((left, right) => left.repository.localeCompare(right.repository) || left.branch.localeCompare(right.branch));
  return { fleet, namespace, rules };
}

/** The end of `rule`, answered by the person's passkey. One that was already signed goes out again as it is, with no prompt. */
export async function signEnd({ rule, namespace, state, install }: BranchRule): Promise<RuleInstall> {
  if (state.kind !== "on") return install;
  const { autoDeployRuleEndBody } = await import("@ployz/sdk/authority");
  const { body } = autoDeployRuleEndBody({ namespace, rules: [install.rule], sources: [], target: [] }, { rule, issued_at: Date.now(), signer: "passkey" });
  const clickStillCounts = navigator.userActivation?.isActive !== false;
  return { rule: await approve({ purpose: "rule", card: clickStillCounts ? "skipped" : "shown", answer: (sign) => sign(body) }), templates: install.templates };
}
