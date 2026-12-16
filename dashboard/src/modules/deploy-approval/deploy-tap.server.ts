import "@tanstack/react-start/server-only";
import { runsPloyz03 } from "#/modules/runtime/daemon-compat";
import type { EnvironmentRef, JsonValue, Parent, PlanView, RuleView } from "@ployz/sdk";
import { type Against, type CommitAsked, reopens, sourceNeed } from "@ployz/sdk/authority";
import { Effect, Fiber } from "effect";
import { withAdmission } from "#/lib/signed-schema";
import { callStore } from "#/modules/config-store/config-store.server";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import type { Permission } from "#/modules/organization/permissions";
import { sourcesQuery } from "#/modules/config-store/store-freshness";
import { listGithubCommits } from "#/modules/github/github.server";
import { answerForSupport } from "#/modules/support-access/support-view";
import { ownPasskeys, trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { passkeyCode } from "@ployz/sdk/authority";
import { listOrganizationServers } from "#/modules/runtime/connections.server";
import { clusterRead, firstRuntimeRows, OrganizationRuntime, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { pinImageDigests, type PloyzProviderError } from "#/modules/runtime/ployz.server";
import { type PlannedPick, picksToSign, underRule } from "#/modules/deploy-approval/deploy-tap";
import type { SourceOn } from "#/modules/deploy-approval/source-step";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

/** What a Server needs to check a passkey's versions. */
export const SIGNS = ["ployz.container.signed-version.proposal.v1", "ployz.authority.scoped-keys.v1"];

/** What it also needs to take an automatic deploy rule a passkey signed as a step of a bundle. */
const SIGNS_RULE = [...SIGNS, "ployz.container.deploy-rule.v1"];

export const SIGNS_PICK = [...SIGNS_RULE, "ployz.container.selected-commit.v1"];

export function outdated(servers: readonly { readonly name: string; readonly runtime: { readonly capabilities?: readonly string[]; readonly device_enforcement?: boolean | null } }[], needs: readonly string[]) {
  const older = servers.find(({ runtime }) =>
    runsPloyz03(runtime) || needs.some((needed) => !(runtime.capabilities ?? []).includes(needed)));
  return older?.name ?? null;
}

const UNREACHED = "Couldn't reach your servers. Try again.";

function lacksKey(servers: readonly { readonly name: string; readonly runtime: { readonly sealing?: { readonly kind: string } | null } }[]): DeployTap {
  const awaiting = servers.filter(({ runtime }) => runtime.sealing?.kind === "awaits_recovery");
  if (awaiting.length > 0) {
    const [only] = awaiting;
    const message = awaiting.length === 1 && only !== undefined ? `${only.name} needs your recovery code.` : "Your servers need your recovery code.";
    return { kind: "refused", message, recover: true };
  }
  if (servers.some(({ runtime }) => runtime.sealing?.kind === "needs_access")) {
    return { kind: "refused", message: "Your servers are still getting the cluster's key. Try again in a minute." };
  }
  return { kind: "refused", message: "Couldn't read the cluster's key from your servers. Try again." };
}

const GATE_CLUSTER_MS = 25_000;

/**
 * What a person's Deploy needs before it asks for their passkey: nothing when no Server is paired yet or the person
 * only asks for it, else the Cluster's key, the person's passkeys every Server trusts, the digest each
 * tag the plan signs runs as, and what each mount is compared with. Any other answer is why it can't ask, in words the
 * sheet shows.
 */
export type DeployTap =
  | { readonly kind: "off" }
  | ({ readonly kind: "refused" } & Problem)
  | {
    readonly kind: "ready";
    readonly cluster: string;
    readonly passkeys: readonly { readonly credentialId: string; readonly code: string }[];
    readonly pins: Readonly<Record<string, string>>;
    readonly against: Against;
    /** Every Server of the Cluster, by ID, which a rule names. */
    readonly members: readonly string[];
    readonly away: readonly string[];
  };

export type DeploySource =
  | { readonly kind: "sign"; readonly view: RuleView; readonly unchecked: boolean; readonly on?: SourceOn }
  | { readonly kind: "held"; readonly reason: string; readonly unchecked: boolean };

/** The plan Cloud read for a Deploy, with what asking for it needs, or the Store's refusal of the read. */
export type DeployPlan =
  | { readonly kind: "plan"; readonly plan: PlanView; readonly tap: DeployTap; readonly source?: DeploySource; readonly commits?: readonly CommitAsked[] }
  | { readonly kind: "refused"; readonly message: string; readonly details?: JsonValue };

/**
 * The plan of a Deploy of `services` in `environment` with its targets, read here so Cloud looks up only the tags of
 * the specs it read itself, never ones the browser names.
 */
type TapInput = {
  readonly organizationSlug: string;
  readonly environment: EnvironmentRef;
  readonly services: readonly string[];
  /** Classify a Deploy someone else will sign: the gate checks the Servers, not `actor`'s passkeys. */
  readonly classify?: true;
  /** Read whether the Deploy's own tap signs the automatic deploy rule with it. */
  readonly rule?: boolean;
  readonly at?: AdmitDeploy["at"];
};

function splitTag(plan: PlanView, signs: ReadonlySet<string>): string | null {
  const versions = new Map<string, Set<string>>();
  for (const spec of (plan.target ?? []).filter((spec) => signs.has(spec.name) && !spec.container.image.includes("@sha256:"))) {
    const tag = spec.container.image;
    versions.set(tag, new Set([...versions.get(tag) ?? [], plan.pins?.[spec.name]?.image ?? ""]));
  }
  return [...versions].find(([, pinned]) => pinned.size > 1)?.[0] ?? null;
}

export const prepareDeployTap = Effect.fn("DeployTap.prepare")(function* (actor: Actor, input: TapInput) {
  // The Store holds the read to an Environment-bound token's own Environment.
  const access = yield* requireAccess(actor, input.organizationSlug, "changes:deploy", "store");
  const at = input.at === undefined || Object.keys(input.at).length === 0 ? {} : { at: { ...input.at } };
  const query = { query: "plan" as const, environment: input.environment, services: [...input.services], target: true, ...at };
  const read = yield* callStore(access.organization.id, actor.userId, {
    operation: "read", query,
  }, { approval: "not_required", permissions: access.permissions, environment: access.environment });
  if (!read.ok) return { kind: "refused", message: read.refusal.message, details: read.refusal.details } satisfies DeployPlan;
  const plan = read.value;
  const unsigned = (plan.unsigned ?? []).filter((entry) => !underRule(entry));
  const built = plan.sources ?? [];
  const picks = picksToSign(plan.picks ?? [], new Set());
  if (picks.length < (plan.picks ?? []).length) {
    const refusal = yield* cannotCheckPicks(access.organization.id);
    if (refusal !== null) return { kind: "refused", message: refusal } satisfies DeployPlan;
  }
  const signs = new Set(unsigned.filter((entry) => entry.needs === "version").map((entry) => entry.service));
  const signsEvery = signs.size === unsigned.length;
  const pickedPins = signsEvery ? Object.entries(plan.pins ?? {}).filter(([name]) => signs.has(name)).map(([, pin]) => pin) : [];
  const tagsToLookUp = signsEvery ? (plan.target ?? []).filter((spec) => signs.has(spec.name) && plan.pins?.[spec.name] === undefined)
    .map((spec) => spec.container.image).filter((image) => !image.includes("@sha256:")) : [];
  const split = signsEvery ? splitTag(plan, signs) : null;
  if (split !== null) return { kind: "refused", message: `Services on ${split} would run different versions of it. Update each of them, or deploy them one at a time.` } satisfies DeployPlan;
  const signer = input.classify === true ? null : actor.userId;
  const looked = signer === null || tagsToLookUp.length === 0 ? Effect.succeed([])
    : Fiber.join(yield* Effect.forkScoped(pinImageDigests([...new Set(tagsToLookUp)])));
  const pins = looked.pipe(Effect.map((images) => [...images, ...pickedPins]));
  // The Store keeps each Service's last approved version with its Sealed values, so support never reads it. A Store that
  // can't say leaves each Service with nothing to compare with, so every mount of existing data asks.
  const parents = signs.size === 0 || access.kind === "support" ? Effect.succeed({}) : callStore(access.organization.id, actor.userId, {
    operation: "read", query: { query: "parent", environment: input.environment, services: [...signs] },
  }, { approval: "not_required", permissions: access.permissions, environment: access.environment })
    .pipe(Effect.map((read): Readonly<Record<string, Parent>> => read.ok ? read.value.services : {}));
  // Only a member who signs here may sign the rule with the Deploy. Classified, it says whether whoever approves it signs one.
  let source = input.rule !== true || access.kind !== "member" ? null : yield* sourceOf(access, input.environment, plan, actor.userId, picks);
  const versions = unsigned.length + built.length === 0 && picks.length === 0 ? Effect.succeed<DeployTap>({ kind: "off" })
    : gate(signer, access.organization.id, pins, { namespace: plan.namespace, parents, needs: picks.length > 0 ? SIGNS_PICK : SIGNS });
  let tap: DeployTap;
  if (source?.kind === "sign" && picks.length === 0) {
    const ruled = yield* gate(signer, access.organization.id, pins, { namespace: plan.namespace, parents, needs: SIGNS_RULE });
    // A Deploy that can't sign the rule still deploys what it can.
    if (ruled.kind === "refused") source = { kind: "held", reason: ruled.message, unchecked: source.unchecked };
    if (ruled.kind === "off") source = null;
    tap = ruled.kind === "refused" ? yield* versions : ruled;
  } else {
    tap = yield* versions;
  }
  // Support never signs, and reads a plan only as its own view of it allows.
  if (access.kind === "support") {
    if (tap.kind !== "off") return { kind: "refused", message: "Support can't approve this Deploy. Ask a member to deploy it." } satisfies DeployPlan;
    const shown = answerForSupport({ operation: "read", query }, read, access.shows);
    if (!shown.ok) return { kind: "refused", message: shown.refusal.message } satisfies DeployPlan;
    return { kind: "plan", plan: shown.value, tap } satisfies DeployPlan;
  }
  const commits = signer === null || tap.kind !== "ready" || built.length === 0 ? []
    : yield* commitsOf(access, actor, input, built);
  const planned: DeployPlan = { kind: "plan", plan, tap, commits };
  return source === null ? planned : { ...planned, source };
}, Effect.scoped);

const commitsOf = Effect.fn("DeployTap.commits")(function* (
  access: Access, actor: Actor, input: Pick<TapInput, "organizationSlug" | "environment">, services: readonly string[],
) {
  const gate = { approval: "not_required", permissions: access.permissions, environment: access.environment } as const;
  const [rule, heads] = yield* Effect.all([
    callStore(access.organization.id, actor.userId, { operation: "read", query: { query: "rule", environment: input.environment, staged: true } }, gate),
    callStore(access.organization.id, actor.userId, { operation: "read", query: sourcesQuery(input.environment) }, gate),
  ], { concurrency: 2 });
  if (!rule.ok || !heads.ok) return [];
  const asked = rule.value.sources.filter((source) => services.includes(source.service) && source.branch !== null && source.branch !== undefined);
  return yield* Effect.forEach(asked, (source) => Effect.gen(function* () {
    const latest = heads.value.sources.find((state) => state.service === source.service
      && state.repository_id === source.repository_id && state.branch === source.branch)?.latest?.sha
      ?? (yield* listGithubCommits(actor, {
        organizationSlug: input.organizationSlug, repositoryId: source.repository_id, installationId: null, branch: source.branch ?? "",
      }).pipe(Effect.map(({ commits }) => commits[0]?.sha), Effect.orElseSucceed(() => undefined)));
    return latest === undefined ? [] : [{ source, commit: latest } satisfies CommitAsked];
  }), { concurrency: 4 }).pipe(Effect.map((found) => found.flat()));
});

const sourceOf = Effect.fn("DeployTap.source")(function* (
  access: Access, environment: EnvironmentRef, plan: Pick<PlanView, "version" | "sources" | "target">, userId: string,
  picks: readonly PlannedPick[],
) {
  const read = yield* callStore(access.organization.id, userId, {
    operation: "read", query: { query: "rule", environment, staged: true },
  }, { approval: "not_required", permissions: access.permissions, environment: access.environment });
  const unread: DeploySource = { kind: "held", reason: "Couldn't check automatic deploys.", unchecked: true };
  if (!read.ok) return unread;
  const view = read.value;
  const images = view.images ?? [];
  if ((view.sources.length === 0 && images.length === 0) || view.version !== plan.version) return null;
  let need: ReturnType<typeof sourceNeed>;
  let on: SourceOn | null;
  try {
    on = reopens(view, plan.sources ?? []) ?? pausedSource(view, (plan.target ?? []).map((spec) => spec.name));
    need = sourceNeed(view);
  } catch {
    return unread;
  }
  const refreshed = picks.find((pick) => pick.refresh);
  const followed = refreshed === undefined ? undefined : view.sources.find((source) => source.service === refreshed.builder_service);
  on ??= followed?.branch === null || followed?.branch === undefined ? null : { repository_id: followed.repository_id, branch: followed.branch };
  if (on !== null) return { kind: "sign", view, unchecked: false, on } satisfies DeploySource;
  if (need === "none" && picks.length === 0) return null;
  return { kind: "sign", view, unchecked: need === "servers" } satisfies DeploySource;
});

function pausedSource(view: RuleView, shipped: readonly string[]): SourceOn | null {
  const ships = (name: string) => shipped.includes(name);
  const built = view.sources.find((source) => source.paused === true && source.branch
    && (ships(source.service) || (source.shared_by ?? []).some(ships)));
  if (built?.branch) return { repository_id: built.repository_id, branch: built.branch };
  const image = (view.images ?? []).find((candidate) => candidate.paused === true && candidate.registry !== undefined && ships(candidate.service));
  return image?.registry === undefined ? null : { registry: image.registry };
}

type Access = {
  readonly organization: { readonly id: string };
  readonly permissions: Permission[];
  readonly environment: string | undefined;
};

/** What a Save's tap reads: the rule view of what the Save saves and, once asked, what asking for a passkey needs. */
export type SaveTap =
  | { readonly kind: "off" }
  | { readonly kind: "refused"; readonly message: string }
  | { readonly kind: "view"; readonly view: RuleView; readonly tap: DeployTap | null }
  /** A member who can stage but not deploy: their Save keeps no rule, so the view only says whether it holds pushes. */
  | { readonly kind: "unsigned"; readonly view: RuleView };

/**
 * What a person's Save of `environment` reads before it can sign the automatic deploy rule for what it saves: nothing
 * when they can't deploy here, else the staged rule view and, with `gate`,
 * what the Deploy tap reads for a passkey. Only a failed staged read refuses.
 */
export const prepareSaveTap = Effect.fn("SaveTap.prepare")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  readonly environment: EnvironmentRef;
  readonly gate: boolean;
}) {
  const access = yield* requireAccess(actor, input.organizationSlug, "changes:stage");
  if (access.kind !== "member") return { kind: "off" } satisfies SaveTap;
  // The Store keeps a Save's rule only for someone who may deploy.
  const deploys = access.permissions.includes("changes:deploy");
  const read = yield* callStore(access.organization.id, actor.userId, {
    operation: "read", query: { query: "rule", environment: input.environment, staged: true },
  }, { approval: "not_required", permissions: access.permissions, environment: access.environment });
  // Only a Save that could carry a rule waits on the read.
  if (!read.ok) return deploys ? { kind: "refused", message: read.refusal.message } satisfies SaveTap : { kind: "off" } satisfies SaveTap;
  const view = read.value;
  if (view.sources.length === 0 && (view.images ?? []).length === 0) return { kind: "off" } satisfies SaveTap;
  if (!deploys) return { kind: "unsigned", view } satisfies SaveTap;
  const tap = input.gate ? yield* gate(actor.userId, access.organization.id, Effect.succeed([]), { namespace: view.namespace, parents: Effect.succeed({}), needs: SIGNS_RULE }) : null;
  return { kind: "view", view, tap } satisfies SaveTap;
});

/** `userId` null only classifies a Deploy someone else signs: no one's passkeys, and no digest lookups. */
/** A paired Server that can't check a pick that reuses a verified build, which asks no passkey. */
const cannotCheckPicks = Effect.fn("DeployTap.cannotCheckPicks")(function* (organizationId: string) {
  const paired = yield* listOrganizationServers(organizationId);
  if (paired.length === 0) return null;
  const frame = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  if (frame === null || incompleteKeys(frame, "machine").length > 0) return UNREACHED;
  const seen = new Set(frame.machines.map(({ machine }) => machine.id));
  const unseen = paired.find(({ id }) => !seen.has(id));
  if (unseen !== undefined) return `Couldn't reach ${unseen.name ?? unseen.id}. Try again.`;
  const older = outdated(frame.machines.map(({ machine }) => machine), ["ployz.container.selected-commit.v1"]);
  return older === null ? null : `Upgrade ${older} first. Its ployz can't check your passkey.`;
});

export const gate = Effect.fn("DeployTap.gate")(function* <E, R>(userId: string | null, organizationId: string,
  pins: Effect.Effect<readonly { readonly tag: string; readonly image: string }[], PloyzProviderError>, asked: {
  readonly namespace: string;
  /** Read only once the gate would ask. */
  readonly parents: Effect.Effect<Readonly<Record<string, Parent>>, E, R>;
  /** The capabilities each Server needs to check what is signed. */
  readonly needs: readonly string[];
}) {
  const refused = (message: string): DeployTap => ({ kind: "refused", message });
  // With no Server paired nothing checks; the first one deploys what is saved.
  const paired = yield* listOrganizationServers(organizationId);
  if (paired.length === 0) return { kind: "off" } satisfies DeployTap;
  const pinned = userId === null ? null : yield* Effect.forkScoped(pins);
  const reads = yield* Effect.forkScoped(Effect.all([trustedPasskeys(organizationId), listContainers(organizationId, asked.namespace)], { concurrency: 2 })
    .pipe(withClusterBudget(GATE_CLUSTER_MS)));
  const frame = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  // A Server the frame couldn't read is unknown: its key and passkeys are unread.
  if (frame === null || incompleteKeys(frame, "machine").length > 0) return refused(UNREACHED);
  // A paired Server the frame doesn't list is named rather than skipped.
  const seen = new Set(frame.machines.map(({ machine }) => machine.id));
  const unseen = paired.find(({ id }) => !seen.has(id));
  if (unseen !== undefined) return refused(`Couldn't reach ${unseen.name ?? unseen.id}. Try again.`);
  const servers = frame.machines.map(({ machine }) => machine);
  const older = outdated(servers, asked.needs);
  if (older !== null) return refused(`Upgrade ${older} first. Its ployz can't check your passkey.`);
  const [found, listed] = yield* Fiber.join(reads);
  const answers = found ?? [];
  const lists: NonNullable<(typeof answers)[number]["passkeys"]>[] = [];
  const away: string[] = [];
  const answering = new Set<string>();
  for (const server of servers) {
    const held = answers.find(({ id }) => id === server.id)?.passkeys;
    if (held === null || held === undefined) {
      away.push(server.name);
      continue;
    }
    answering.add(server.id);
    lists.push(held);
  }
  if (lists.length === 0) return refused(UNREACHED);
  const keyed = servers.flatMap(({ id, runtime }) => answering.has(id) && runtime.sealing?.kind === "held" ? [{ id, cluster: runtime.sealing.public_key }] : [])[0];
  if (keyed === undefined) return lacksKey(servers.filter(({ id }) => answering.has(id)));
  const { cluster } = keyed;
  const own = userId === null ? null : yield* ownPasskeys(userId);
  const trusted = answers.find(({ id }) => id === keyed.id)?.keys;
  if (trusted === null || trusted === undefined) return refused(UNREACHED);
  const passkeys = (own ?? []).filter((row) => lists.every((held) => held.some(({ trusted }) => passkeyCode(trusted.passkey.public_key) === row.code)));
  if (own !== null && passkeys.length === 0) {
    return { kind: "refused", message: "Your servers don't trust your passkey yet.", passkey: "untrusted" } satisfies DeployTap;
  }
  // Every paired Server, and any the frame, the trust read or the listing knew of, by name, that didn't list its own
  // Containers. A later source's name wins; a paired Server no source named reads as its ID.
  const answered = new Set(listed?.answered);
  const roster = new Map([
    ...paired.map(({ id, name }) => [id, name ?? id] as const),
    ...(listed?.unanswered ?? []).map(({ machine, name }) => [machine, name] as const),
    ...answers.flatMap(({ id, server }) => id === null ? [] : [[id, server] as const]),
    ...frame.machines.map(({ machine }) => [machine.id, machine.name] as const),
  ]);
  const against: Against = {
    ...(yield* admitted(organizationId, yield* asked.parents)), trusted, containers: listed?.containers ?? [],
    unanswered: [...roster].filter(([id]) => !answered.has(id)).map(([, name]) => name),
  };
  const members = frame.machines.filter(({ machine }) => machine.runtime.sealing?.kind === "held" && machine.runtime.sealing.public_key === cluster)
    .map(({ machine }) => machine.id).sort();
  if (pinned === null) return { kind: "ready", cluster, passkeys, pins: {}, against, members, away } satisfies DeployTap;
  return yield* Fiber.join(pinned).pipe(
    Effect.map((images): DeployTap => ({ kind: "ready", cluster, passkeys, pins: Object.fromEntries(images.map(({ tag, image }) => [tag, image])), against, members, away })),
    Effect.catch((error) => Effect.succeed(refused(error.cause instanceof Error ? error.cause.message : "Couldn't look up an image's digest. Try again."))),
  );
}, Effect.scoped);

const admitted = (organizationId: string, parents: Readonly<Record<string, Parent>>) => Effect.gen(function* () {
  const signed = Object.entries(parents).flatMap(([name, parent]) => parent.parent === "signed" ? [[name, parent] as const] : []);
  if (signed.length === 0) return { parents };
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status !== "connected") return { parents };
  const answer = yield* clusterRead(session.connected.admitted(signed.map(([, parent]) => parent.statement)));
  return {
    receipts: answer.trust,
    parents: { ...parents, ...Object.fromEntries(signed.map(([name, parent], index) => [name, { ...parent, statement: withAdmission(parent.statement, answer.admitted[index]) }])) },
  };
}).pipe(Effect.scoped, Effect.orElseSucceed(() => ({ parents })));

/** The Containers of `namespace` that each Server lists itself, or null when Cloud reached none of them. */
const listContainers = (organizationId: string, namespace: string) => Effect.gen(function* () {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  return session.status === "connected" ? yield* clusterRead(session.connected.observeNamespace(namespace)) : null;
}).pipe(Effect.scoped, Effect.orElseSucceed(() => null));
