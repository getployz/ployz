/**
 * A person's Deploy from the browser, signed with one passkey prompt when its Servers need it. The Store's plan names
 * each Service a Server would run only signed (`unsigned`). The browser drafts one version of each with the ployz-core
 * code the Servers check, and the automatic deploy rule as a Source step when what the Deploy saves isn't what the kept
 * rule approves, shows the lines it signs, and the passkey answers one bundle of them. Cloud only relays the plan, the
 * tag pins and the answer, and each Server checks every step.
 */
import type { PlanView, PostedVersion, SavedRule, Signed, Unsigned, VersionsDraft } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { StoreRefused } from "#/lib/refusal";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { type Approval, approve, type SessionOwner, type Signer } from "#/modules/passkeys/browser-session";
import type { IdentityCard, OnlyPasskey } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import type { DeployPlan, DeploySource, DeployTap } from "./deploy-tap.server";
import { draftSource, type OwnerOf, priorFor, type VersionsAsked, withdrawalsOf } from "./source-step";

export const Pending = Schema.Struct({
  environment: Schema.String,
  pending: Schema.NonEmptyArray(Schema.Union([
    Schema.Struct({ service: Schema.String, id: Schema.String, key: Schema.String, generated: Schema.String }),
    Schema.Struct({
      service: Schema.String,
      id: Schema.String,
      key: Schema.String,
      input: Schema.String,
      rules: Schema.optional(Schema.Struct({
        minLength: Schema.optional(Schema.Number),
        maxLength: Schema.optional(Schema.Number),
        pattern: Schema.optional(Schema.String),
        format: Schema.optional(Schema.Literal("email")),
      })),
    }),
  ])),
});
export const isPending = Schema.is(Pending);

/**
 * `version` past the one edit that wrote `written`: a review version is `REVISION:SAVED:TOKEN…`, and the edit moved only
 * the Working revision, by one. Anything else stays as it was, and the plan calls it stale.
 */
export function moved(version: string | null | undefined, written: number | null) {
  const revision = /^(\d+):/u.exec(version ?? "")?.[1];
  if (version === null || version === undefined || revision === undefined || written !== Number(revision) + 1) return version;
  return `${written}${version.slice(revision.length)}`;
}

const decodeBody = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ service: Schema.String })));
const decodeSigned = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ namespace: Schema.String, service: Schema.String, digest: Schema.String })));
const decodeWindow = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ expires_at: Schema.Number })));
const decodePicked = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({
  builder_service: Schema.String, commit: Schema.String, run_services: Schema.Array(Schema.String),
})));

/** The Service a posted version signs, or null for a body that doesn't read: the Store refuses that one itself. */
export const versionService = (version: PostedVersion): string | null =>
  Option.getOrNull(Option.map(decodeBody(version.statement.body), ({ service }) => service));

/** What `version` signs, or null for a body that doesn't read. */
export const signedAs = (version: PostedVersion) => Option.getOrNull(decodeSigned(version.statement.body));

/** Whether `version` signs `service` of `namespace` as `digest`, the spec its runner will send, under a session still open at `now`. */
export const signs = (version: PostedVersion, place: { readonly namespace: string; readonly service: string; readonly digest: string | undefined }, now = Date.now()): boolean => {
  const grant = version.statement.proposal?.session?.body;
  const open = grant === undefined || Option.match(decodeWindow(grant), { onNone: () => false, onSome: ({ expires_at }) => expires_at > now });
  return open && Option.match(decodeSigned(version.statement.body), {
    onNone: () => false,
    onSome: (body) => body.namespace === place.namespace && body.service === place.service && body.digest === place.digest,
  });
};

export type PlannedPick = NonNullable<PlanView["picks"]>[number];

export type SignedPick = NonNullable<AdmitDeploy["selected"]>[number];

export const pickedService = (pick: SignedPick): string | null =>
  Option.getOrNull(Option.map(decodePicked(pick.body), ({ builder_service }) => builder_service));

type RuleGeneration = "kept" | "new";

export const picksToSign = (picks: readonly PlannedPick[], covered: ReadonlySet<string | null>, generation: RuleGeneration = "kept") =>
  picks.filter((pick) => (generation === "new" || pick.signs || pick.refresh) && !covered.has(pick.builder_service));

export const pickedAt = ({ at }: Pick<AdmitDeploy, "at">): { at?: Record<string, string> } => {
  const picked = Object.entries(at ?? {}).flatMap(([service, commit]) => commit === undefined ? [] : [[service, commit] as const]);
  return picked.length === 0 ? {} : { at: Object.fromEntries(picked) };
};

export function reviewed(prepared: Prepared, planned: DeployPlan): Prepared {
  if (prepared.kind !== "admit" || planned.kind !== "plan" || (planned.plan.picks ?? []).length === 0) return prepared;
  const { plan } = planned;
  return {
    kind: "ask",
    ask: {
      namespace: plan.namespace, services: [], draft: null, passkeys: [], command: prepared.command, plan: plan.version,
      prior: null, held: prepared.held, names: new Map(), picks: plan.picks ?? [], away: planned.tap.kind === "ready" ? planned.tap.away : [],
      asked: null,
    },
  };
}

/** What the Store reads after a version as the loss its review was bound to. */
const LOSS_MARK = "#loss-";

/** How long a bundle stays open after the browser drafts it. */
const WINDOW_MS = 10 * 60_000;

/**
 * Whether `given`, a caller's version, names the review the Store versions `current`, as the Store reads it: that
 * version, or it followed by `:` and an approval digest, either one bound to a loss with `#loss-`.
 */
export function namesReview(current: string, given: string) {
  const reviewed = given.split(LOSS_MARK)[0] ?? given;
  return reviewed === current || reviewed.startsWith(`${current}:`);
}

/**
 * Whether `entry`'s Service builds from source under the automatic deploy rule, so no passkey signs a version of it. The
 * Deploy's tap may sign the rule with it, and each Server checks the build against the rule that stands.
 */
export const underRule = ({ needs }: Unsigned) => needs === "rule" || needs === "rebuild";

/**
 * The automatic deploy rule a Deploy carries to the Store: none, so the live rule stands, or one a passkey signed, with
 * the Services it approves, null when it isn't the Source step of the bundle the passkey signed.
 */
export type CarriedRule = { readonly kind: "none" } | { readonly kind: "signed"; readonly sourced: ReadonlySet<string> | null };

/**
 * Whether a Deploy goes to the Store as it is: `admit`, with `source` when a Source step the tap can sign builds a
 * Service it ships; `ask` when a passkey must sign it first, with what to tell someone who sends it unsigned; `refused`
 * when no tap can sign it, `unreached` when Cloud couldn't reach the Servers to ask.
 */
export type Admission =
  | { readonly kind: "admit"; readonly source: boolean }
  | { readonly kind: "ask"; readonly reason: string }
  | { readonly kind: "refused"; readonly reason: string; readonly unreached: boolean };

/**
 * The one check of a Deploy a person may approve, at its link and again at its decision, from the Store's fresh `plan`,
 * the tap read for it (`servers`, and `source` for the rule) and the `rule` it carries. `covered` are the Services it
 * already carries a version of. It checks only what a tap signs: whether each Server takes a build is the Server's to
 * say, and the Deployment shows its refusal.
 */
export function admission(input: {
  readonly plan: Pick<PlanView, "unsigned" | "sources" | "picks">;
  readonly servers: DeployTap;
  readonly source: DeploySource | undefined;
  readonly covered: ReadonlySet<string | null>;
  readonly carriedPickBuilders: ReadonlySet<string | null>;
  readonly rule: CarriedRule;
}): Admission {
  const { plan, servers, source, covered, carriedPickBuilders, rule } = input;
  const open = (plan.unsigned ?? []).filter((entry) => !covered.has(entry.service) && !underRule(entry));
  const picks = picksToSign(plan.picks ?? [], carriedPickBuilders, rule.kind === "signed" ? "new" : "kept");
  // A rule swapped or changed after the tap would be kept, so it is refused.
  if (rule.kind === "signed" && rule.sourced === null) {
    return { kind: "refused", reason: "This deploy's automatic deploy rule changed since you approved it. Approve it again.", unreached: false };
  }
  const unbuilt = (plan.sources ?? []).filter((service) => !covered.has(service) && !(rule.kind === "signed" && rule.sourced?.has(service)));
  const drafts = rule.kind === "none" && source?.kind === "sign";
  const asked = open.length > 0 || picks.length > 0 || (unbuilt.length > 0 && !drafts);
  if (servers.kind === "refused" && (open.length > 0 || picks.length > 0)) return { kind: "refused", reason: servers.message, unreached: true };
  if (servers.kind !== "ready") return { kind: "admit", source: false };
  const stops = blocked(open);
  if (stops !== null) return { kind: "refused", reason: stops, unreached: false };
  if (asked) return { kind: "ask", reason: "Approve this deploy with your passkey on its approval page." };
  return { kind: "admit", source: rule.kind === "none" && source?.kind === "sign" && (plan.sources ?? []).length > 0 };
}

/** Why a Service no passkey can sign keeps the Deploy from asking, or null when a passkey can sign each of `unsigned`. */
export function blocked(unsigned: readonly Unsigned[]) {
  for (const { service, needs } of unsigned) {
    if (needs === "digest") return `${service} pulls a private tag. Write its image by digest (image@sha256:…).`;
  }
  return null;
}

/** What the sheet asks the person to sign, and the Deploy it admits with their answer. */
export type Ask = {
  readonly namespace: string;
  readonly services: readonly string[];
  readonly draft: VersionsDraft | null;
  readonly passkeys: readonly OnlyPasskey[];
  /** The Deploy, at the caller's version, or at the plan's when the caller named none. */
  readonly command: AdmitDeploy;
  /** The Store's plan version the draft signs: only a Volume-loss retry of this plan reuses the answer. */
  readonly plan: string;
  /** The rule the Store kept when the draft read it, which a Deploy that signs another names. */
  readonly prior: SavedRule["prior"];
  readonly held: Held | null;
  readonly names: ReadonlyMap<string, string>;
  readonly picks: readonly PlannedPick[];
  readonly away: readonly string[];
  readonly asked: VersionsAsked | null;
};

/** Why a Deploy goes without the automatic deploy rule it needs, so pushes wait; `unchecked` when they may not. */
export type Held = { readonly reason: string; readonly unchecked: boolean };

export type Prepared =
  | { readonly kind: "admit"; readonly command: AdmitDeploy; readonly held: Held | null }
  | { readonly kind: "stale" }
  | ({ readonly kind: "refused" } & Problem)
  | { readonly kind: "ask"; readonly ask: Ask };

/** One bundle can name only one first Server. A rule mints its own births independently. */
export function firstServer(plan: PlanView, services: VersionsAsked["services"], members: readonly string[]): string | undefined {
  // Preview births derive from the namespace and never take a first Server.
  if (/^pv-[0-9a-f]{16}-[0-9a-f]{8}-[0-9a-f]{8}$/u.test(plan.namespace)) return undefined;
  let first: string | undefined;
  for (const spec of services) {
    const fresh = spec.volumes?.some(({ source, reference }) => {
      if (source.kind !== "provisioned" || source.birth !== undefined) return false;
      const volume = plan.volumes?.[source.name];
      return volume?.unborn && !volume.moved && !spec.container.shared_writes?.includes(reference)
        && spec.mounts.some((mount) => mount.volume === reference);
    });
    if (!fresh) continue;
    const constraints = spec.placement?.constraints ?? [];
    const candidates = members.filter((id) => constraints.every((selector) =>
      (!selector.startsWith("node.id==") || selector === `node.id==${id}`) && selector !== `node.id!=${id}`));
    const [server] = candidates;
    if (server === undefined) throw new Error(`No Server matches the first start of ${spec.name}'s volume.`);
    if (candidates.length > 1) throw new Error(`More than one Server matches the first start of ${spec.name}'s volume.`);
    if (first !== undefined && first !== server) throw new Error("These volumes need different first Servers. Deploy their services separately.");
    first = server;
  }
  return first;
}

/**
 * What `command` needs before it is admitted: nothing, a passkey's answer to the drafted versions and rule, or a reason
 * it can't ask. Nothing prompts here, and a reason is given before any prompt. A rule the tap can't sign never stops
 * the Deploy: it goes without it, and `held` says why. Every exit admits at the caller's version as given, `#loss-` mark
 * and digest included, or at the plan's when the caller named none.
 */
export async function prepareDeploy(
  command: AdmitDeploy,
  read: (command: AdmitDeploy) => Promise<DeployPlan>,
  /** How the rule names its repository's owner; a caller that never reads the rule passes none. */
  ownerOf?: OwnerOf,
  now = Date.now(),
): Promise<Prepared> {
  const planned = await read(command);
  if (planned.kind === "refused") return planned;
  const { plan, tap: gate, source, commits = [] } = planned;
  if (command.version !== null && command.version !== undefined && !namesReview(plan.version, command.version)) return { kind: "stale" };
  const bound: AdmitDeploy = { ...command, version: command.version ?? plan.version };
  let held: Held | null = source?.kind === "held" ? { reason: source.reason, unchecked: source.unchecked } : null;
  const admit = (): Prepared => ({ kind: "admit", command: bound, held });
  // A version the Deploy already carries, such as one a CLI's device key signed, covers its Service: only the rest ask.
  const covered = new Set((command.versions ?? []).map(versionService));
  const unsigned = (plan.unsigned ?? []).filter((entry) => !covered.has(entry.service) && !underRule(entry));
  const built = (plan.sources ?? []).filter((service) => !covered.has(service));
  const rule = source?.kind === "sign" && gate.kind === "ready" && ownerOf !== undefined ? source : null;
  const picks = plan.picks ?? [];
  const picked = new Set((command.selected ?? []).map(pickedService));
  const signing = picksToSign(picks, picked);
  if (gate.kind === "off" || (unsigned.length === 0 && built.length === 0 && rule === null && signing.length === 0)) return admit();
  if (gate.kind === "refused") return gate;
  const refused = blocked(unsigned);
  if (refused !== null) return { kind: "refused", message: refused };
  if (signing.length > 0 && rule === null) {
    return { kind: "refused", message: source?.kind === "held" ? source.reason : "Couldn't check automatic deploys. Try again." };
  }
  const names = new Set([...unsigned.map((entry) => entry.service), ...built]);
  const specs = (plan.target ?? []).filter((spec) => names.has(spec.name));
  const selecting = (chosen: readonly PlannedPick[]) =>
    chosen.map(({ commit, builder_service, run_services }) => ({ commit, builder_service, run_services }));
  let draft: VersionsDraft | null = null;
  let draftedFrom: VersionsAsked;
  try {
    const asked: VersionsAsked = {
      cluster: gate.cluster, namespace: plan.namespace, volumes: plan.volumes, services: specs, pins: gate.pins,
      first_on: firstServer(plan, specs, gate.members),
      operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + WINDOW_MS,
      seed: [...crypto.getRandomValues(new Uint8Array(16))], against: gate.against, commits,
    };
    draftedFrom = asked;
    const draftWith = (chosen: readonly PlannedPick[]) => rule === null || ownerOf === undefined ? Promise.resolve(null)
      : draftSource(chosen.length === 0 ? asked : { ...asked, selected: selecting(chosen) }, rule.view, gate.members, ownerOf, rule.on);
    let drafted = await draftWith(signing);
    const all = picksToSign(picks, picked, "new");
    if (drafted?.kind === "drafted" && drafted.draft?.source !== undefined && all.length > signing.length) drafted = await draftWith(all);
    if (drafted?.kind === "drafted") {
      draft = drafted.draft;
      draftedFrom = drafted.asked;
    } else if (signing.length > 0 && drafted !== null) return { kind: "refused", message: drafted.reason };
    else {
      // Without the rule, only a push placed on a Server the kept rule doesn't name waits, unless the draft named more.
      if (drafted?.kind === "held") held = { reason: drafted.reason, unchecked: rule !== null && rule.unchecked && !drafted.drafted };
      if (specs.length > 0) draft = (await import("@ployz/sdk/authority")).versionSteps(asked);
    }
  } catch (error) {
    return { kind: "refused", message: error instanceof Error ? error.message : "This browser couldn't draft the deploy." };
  }
  if (draft === null) return admit();
  return {
    kind: "ask",
    ask: {
      namespace: plan.namespace, services: draft.steps.map((step) => step.service), draft, passkeys: gate.passkeys,
      command: bound, plan: plan.version, prior: rule === null || draft.source === undefined ? null : priorFor(rule.view, draft.source), held, picks,
      away: gate.away,
      asked: draftedFrom,
      names: new Map((plan.target ?? []).flatMap((spec) => {
        const id = spec.container.labels?.["cloud.ployz.service.id"];
        return id === undefined ? [] : [[id, spec.name] as const];
      })),
    },
  };
}

export type Answer = { readonly versions: PostedVersion[]; readonly rule?: SavedRule; readonly selected?: SignedPick[] };

type Signing = Pick<Ask, "draft" | "asked" | "passkeys" | "prior">;

const REDRAFT = "This browser couldn't draft the deploy.";

export async function draftFor(signer: Signer, shown: VersionsDraft, asked: VersionsAsked | null): Promise<VersionsDraft> {
  if (signer === "passkey") return shown;
  if (asked === null) throw new Error(REDRAFT);
  const { versionSteps } = await import("@ployz/sdk/authority");
  const now = Date.now();
  const draft = versionSteps({ ...asked, issued_at: now, expires_at: now + WINDOW_MS, signer });
  if (draft === null) throw new Error(REDRAFT);
  return draft;
}

function answerOf(draft: VersionsDraft, proposal: Signed, prior: SavedRule["prior"]): Answer {
  const versions = draft.steps.map((step) => {
    const posted: PostedVersion = { statement: { body: step.body, signatures: [], proposal }, births: step.births };
    if (step.tag !== undefined) posted.pin = { tag: step.tag, image: step.image };
    if (step.source !== undefined) posted.source = step.source;
    return posted;
  });
  const picked = (draft.selected ?? []).map((step): SignedPick => ({ body: step.body, signatures: [], proposal }));
  const selected = picked.length === 0 ? {} : { selected: picked };
  const source = draft.source;
  if (source === undefined) return { versions, ...selected };
  const withdrawals = withdrawalsOf(draft, proposal);
  const rule: SavedRule = { rule: { body: source.body, signatures: [], proposal }, births: source.births ?? {}, prior };
  return { versions, ...selected, rule: withdrawals.length > 0 ? { ...rule, withdrawals } : rule };
}

export async function signVersions(ask: Signing, owner: SessionOwner | null = null, card: IdentityCard = "shown"): Promise<Approval<Answer>> {
  const shown = ask.draft;
  if (shown === null) {
    const answer: Answer = { versions: [] };
    return { answer, send: (deliver) => deliver(answer) };
  }
  return approve({
    owner, cluster: ask.asked?.cluster ?? null, purpose: "workflow", passkeys: ask.passkeys, card,
    signers: shown.source !== undefined || (shown.selected ?? []).length > 0 ? { witnessed: "bundle" } : undefined,
    answer: async (signer, sign) => {
      const draft = await draftFor(signer, shown, ask.asked);
      return answerOf(draft, await sign(draft.bundle), ask.prior);
    },
  });
}

/** `command` carrying `answer`. */
export function withAnswer(command: AdmitDeploy, answer: Answer): AdmitDeploy {
  const answered: AdmitDeploy = { ...command, versions: answer.versions };
  if (answer.rule !== undefined) answered.rule = answer.rule;
  if (answer.selected !== undefined) answered.selected = answer.selected;
  return answered;
}

/** An answer to plan `plan` in Environment `place` whose Deploy the Store asked to confirm: the confirmed retry carries it. */
export type Answered = { readonly plan: string; readonly place: string; readonly answer: Answer; readonly held: Held | null };

/** How a Deploy is sent, and where its answer waits for a confirmed retry. */
export type DeploySteps = {
  readonly answered: { current: Answered | null };
  readonly commit: (command: AdmitDeploy, handles: readonly string[]) => Promise<void>;
  readonly prepare: (command: AdmitDeploy) => Promise<Prepared>;
  /** Asks the person to sign `ask`; settles once their Deploy was sent, or throws why it wasn't. */
  readonly ask: (ask: Ask, handles: readonly string[]) => Promise<void>;
  /** Tells the person their changes moved; the Deploy then throws. */
  readonly stale: (command: AdmitDeploy) => Promise<Error>;
  /** Tells the person why nothing deployed; the Deploy then throws. */
  readonly refused: (problem: Problem) => Error;
  /** Tells the person the Deploy went without the rule, and why. */
  readonly held: (held: Held | null) => void;
};

/** Sends `command` with `answered`'s answer, keeping it when the Store asks to confirm with one of `handles`. */
export async function sendAnswer(steps: Pick<DeploySteps, "answered" | "commit" | "held">, command: AdmitDeploy, answered: Answered, handles: readonly string[]) {
  try {
    await steps.commit(withAnswer(command, answered.answer), handles);
  } catch (error) {
    // The Store asks again (Servers hold more by now): the caller's next accepted retry still needs no tap.
    if (error instanceof StoreRefused && handles.includes(error.code)) steps.answered.current = answered;
    throw error;
  }
  steps.held(answered.held);
}

/**
 * Deploys `command`. A confirmed retry of the review an answer was signed for carries that answer, the rule and the
 * rule it read as kept included, so the Store refuses the whole Deploy if the kept rule moved since, rather than
 * deploying without it.
 */
export async function deployWith(steps: DeploySteps, command: AdmitDeploy, handles: readonly string[] = []): Promise<void> {
  const answered = steps.answered.current;
  steps.answered.current = null;
  if (answered !== null && answered.place === environmentKey(command.environment)
    && command.version !== null && command.version !== undefined && namesReview(answered.plan, command.version)) {
    return sendAnswer(steps, command, answered, handles);
  }
  const prepared = await steps.prepare(command);
  if (prepared.kind === "stale") throw await steps.stale(command);
  if (prepared.kind === "refused") throw steps.refused(prepared);
  if (prepared.kind === "ask") return steps.ask(prepared.ask, handles);
  await steps.commit(prepared.command, handles);
  steps.held(prepared.held);
}

export async function signPlanned(plan: PlanView, tap: Extract<DeployTap, { kind: "ready" }>, owner: SessionOwner | null, now = Date.now()): Promise<PostedVersion[]> {
  const names = new Set((plan.unsigned ?? []).filter(({ needs }) => needs === "version").map(({ service }) => service));
  const groups: { services: NonNullable<PlanView["target"]>[number][]; pins: Record<string, string> }[] = [];
  for (const spec of (plan.target ?? []).filter(({ name }) => names.has(name))) {
    const pin = plan.pins?.[spec.name];
    const fits = groups.find((group) => pin === undefined || (group.pins[pin.tag] ?? pin.image) === pin.image);
    const group = fits ?? { services: [], pins: {} };
    if (fits === undefined) groups.push(group);
    group.services.push(spec);
    if (pin !== undefined) group.pins[pin.tag] = pin.image;
  }
  const { versionSteps } = await import("@ployz/sdk/authority");
  const versions: PostedVersion[] = [];
  for (const { services, pins } of groups) {
    const asked: VersionsAsked = {
      cluster: tap.cluster, namespace: plan.namespace, volumes: plan.volumes, services, pins,
      first_on: firstServer(plan, services, tap.members),
      operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + WINDOW_MS,
      seed: [...crypto.getRandomValues(new Uint8Array(16))], against: tap.against, commits: [],
    };
    const draft = versionSteps(asked);
    if (draft !== null) versions.push(...(await signVersions({ draft, asked, passkeys: tap.passkeys, prior: null }, owner)).answer.versions);
  }
  return versions;
}
