/**
 * A Deploy from the dashboard, the way `ployz deploy` runs one: land the staged Patch on the specs this browser read
 * from the Servers, pin each tag, show the person every line the passkey signs, then sign one version per changed
 * Service in one passkey prompt. Nothing here takes a spec from Cloud: Cloud only names each tag's digest, which must be
 * that tag by digest, and the person reads the whole reference.
 */
import type { Patch, PatchConflict, RequestedServiceSpec, ResolvedServiceSpec, RuleInstall, SignedLine, Signed, StagedFile } from "@ployz/sdk";
import type { AddedFromGithub, RulesAsked, RuleSummary } from "@ployz/sdk/authority";
import { alreadyRuns, editsTo, overlayPatch, signedLines, stagedFiles } from "@ployz/sdk/config";
import type { Staging } from "#/modules/drafts/drafts.server";
import { editsOn, lessLanding } from "#/modules/drafts/staged-fields";
import { hashKey } from "@tanstack/react-query";
import { engineSources, isBuiltImage, pendingImage, type StagedSources } from "#/modules/drafts/staged-source";
import { silentServers, secretWarnings, type LastKnown } from "./deploy-summary";
import type { LiveNamespace } from "./live-cluster";
import { discardedFrom, type PushReview, signingNow, startedBy } from "./push-rules";
import type { KeptVersion } from "./service-versions";

const DIGEST = /@sha256:[0-9a-f]{64}$/u;

/** Whether `image` names its content, as a Server pulls it. */
export const byDigest = (image: string) => DIGEST.test(image);

/** Whether `pin` is `tag` pinned to a digest, as `ployz_core::authority::deploy::pins_tag` reads it. */
export const pinsTag = (tag: string, pin: string) => pin.startsWith(`${tag}@`) && byDigest(pin) && pin.length === tag.length + 72;

/** A branch that deploys on push again, by the rule a person ended for it. */
export type TurnsOn = { readonly rule: string; readonly repositoryId: number; readonly branch: string };

export type Prepared =
  | { readonly kind: "nothing" }
  | { readonly kind: "conflicts"; readonly conflicts: ReadonlyArray<PatchConflict> }
  | {
    readonly kind: "ready";
    /** What the person reads, each line as `ployz deploy` prints it. */
    readonly lines: ReadonlyArray<SignedLine>;
    /** Each config file it writes, whole. */
    readonly files: ReadonlyArray<StagedFile>;
    readonly specs: ReadonlyArray<RequestedServiceSpec>;
    /** Each new Service that builds from GitHub: a rule covers it, and its first build starts it. */
    readonly added: ReadonlyArray<AddedFromGithub>;
    readonly turnsOn: TurnsOn | null;
    readonly removals: ReadonlyArray<string>;
    /** The tags to pin before signing. */
    readonly tags: ReadonlyArray<string>;
  };

const copiesOf = (live: LiveNamespace) => live.services.flatMap((service) => service.copies);

/** Each read's last answer from {@link ranOf}, which every component on a page asks for the same staging. */
const answered = new WeakMap<LiveNamespace, { readonly staged: Patch; readonly landing: ReadonlyArray<Patch>; readonly ran: Patch | null }>();

const NONE: ReadonlyArray<Patch> = [];

/** The part of `staged` every Server already runs and no Deploy in `landing` is changing, or null when there is none. */
export function ranOf(staged: Patch, live: LiveNamespace, landing = NONE): Patch | null {
  if (Object.keys(staged.services ?? {}).length === 0 && (staged.new ?? []).length === 0) return null;
  const last = answered.get(live);
  if (last?.staged === staged && last.landing === landing) return last.ran;
  const runs = alreadyRuns(lessLanding(staged, landing), live.installed, live.complete, copiesOf(live));
  const ran = runs.services === undefined && runs.new === undefined ? null : runs;
  answered.set(live, { staged, landing, ran });
  return ran;
}

/** What was deployed from a staging before: what it set, and what of that is still landing. */
export type Earlier = Pick<Staging, "handed" | "landing">;

const NOTHING_EARLIER: Earlier = { handed: NONE, landing: NONE };

/** `staged` landed on what this browser read, or why it can't deploy yet. */
export function prepare(
  staged: Patch, live: LiveNamespace, sealedHere: Iterable<string>, sources: StagedSources = {}, { handed, landing } = NOTHING_EARLIER,
): Prepared {
  const landed = overlayPatch(staged, live.installed, live.complete, copiesOf(live), live.lastRan, handed);
  if (landed.conflicts.length > 0) return { kind: "conflicts", conflicts: landed.conflicts };
  const builds = engineSources(sources);
  const added: AddedFromGithub[] = [];
  const specs: RequestedServiceSpec[] = [];
  const free = lessLanding(staged, landing);
  /** Whether the Servers run `spec` only until an earlier Deploy lands. */
  const changing = (id: string | null, { name }: RequestedServiceSpec) => (id !== null && editsOn(free, id).length < editsOn(staged, id).length)
    || ((staged.new ?? []).some((draft) => draft.name === name) && !(free.new ?? []).some((draft) => draft.name === name));
  for (const { service_id, spec, settled } of landed.targets) {
    if (settled && !changing(service_id, spec)) continue;
    const source = spec.container.image === pendingImage(spec.name) && Object.hasOwn(builds, spec.name) ? builds[spec.name] : undefined;
    if (source === undefined) specs.push(spec);
    else added.push({ spec, source });
  }
  if (specs.length === 0 && added.length === 0 && landed.removals.length === 0) return { kind: "nothing" };
  const tags = [...new Set(specs.map((spec) => spec.container.image).filter((image) => !byDigest(image) && !isBuiltImage(image)))];
  return {
    kind: "ready", lines: signedLines(staged, live.installed, live.complete, sealedHere, live.stopped, live.replaced, handed),
    files: stagedFiles(staged, live.installed, live.complete), specs, added, turnsOn: null, removals: landed.removals, tags };
}

/** Deploy on push turned on again, alone: nothing staged is signed beside it. */
const turningOn = (turnsOn: TurnsOn): Prepared => ({ kind: "ready", lines: [], files: [], specs: [], added: [], turnsOn, removals: [], tags: [] });

export type Pinned = { readonly ok: true; readonly specs: RequestedServiceSpec[]; readonly pins: ReadonlyArray<{ readonly tag: string; readonly image: string }> }
  | { readonly ok: false; readonly why: string };

/** `specs` with each tag set to the digest Cloud read for it, refusing any pin that isn't that tag by digest. */
export function pinSpecs(specs: ReadonlyArray<RequestedServiceSpec>, pins: ReadonlyArray<{ readonly tag: string; readonly image: string }>): Pinned {
  const byTag = new Map(pins.map((pin) => [pin.tag, pin.image]));
  for (const [tag, image] of byTag) {
    if (!pinsTag(tag, image)) return { ok: false, why: `Ployz Cloud named ${image} for ${tag}, which isn't that tag by digest. Nothing was signed.` };
  }
  const pinned: RequestedServiceSpec[] = [];
  for (const spec of specs) {
    const { image } = spec.container;
    if (byDigest(image)) {
      pinned.push(spec);
      continue;
    }
    // A build's name alone would run whatever a later push put under it.
    if (isBuiltImage(image)) return { ok: false, why: `${spec.name} has no GitHub branch to build from here. Discard it and add it from GitHub again. Nothing was signed.` };
    const pin = byTag.get(image);
    if (pin === undefined) return { ok: false, why: `No digest was read for ${image}. Nothing was signed.` };
    pinned.push({ ...spec, container: { ...spec.container, image: pin } });
  }
  return { ok: true, specs: pinned, pins: [...byTag].map(([tag, image]) => ({ tag, image })) };
}

/** What to sign alone: a part of staging, or deploy on push turned on again. */
export type Part = {
  /** What is signed: every staged change, or only a part such as the new Services that make a template's Volumes. */
  readonly signs: Patch;
  /** Staging's own copy of `signs`, which leaves staging once it runs. */
  readonly staged: Patch;
  readonly turnsOn?: TurnsOn;
};

/** Staging as it stood when a person asked to deploy it or opened Details. Later edits wait for the next Deploy. */
export type Review = Part & {
  readonly prepared: Prepared;
  /** Each secret handed over or address hidden, in a sentence. */
  readonly warnings: ReturnType<typeof secretWarnings>;
  readonly silent: ReadonlyArray<string>;
  readonly running: ReadonlySet<string>;
};

export function reviewOf(
  part: Part, live: LiveNamespace, sealedHere: Iterable<string>, sources: StagedSources = {}, earlier?: Earlier,
): Review {
  const { signs, turnsOn } = part;
  const prepared = turnsOn === undefined ? prepare(signs, live, sealedHere, sources, earlier) : turningOn(turnsOn);
  const silent = live.unanswered.map(({ name }) => name);
  return {
    ...part, prepared, silent, running: new Set(live.installed.map((spec) => spec.name)),
    warnings: prepared.kind === "ready" ? secretWarnings(signs, prepared.lines, silent) : [],
  };
}

/** Each running Service `signs` gives an exact image and more, which may be a rollback that brings settings back. */
export const rollbacksToCheck = ({ services = {} }: Patch) => Object.entries(services).flatMap(([id, change]) => {
  if (!("edit" in change)) return [];
  const { name, edits } = change.edit;
  const image = edits.flatMap((edit) => "image" in edit && byDigest(edit.image.to) ? [edit.image.to] : [])[0];
  return image === undefined || edits.length === 1 ? [] : [{ id, name, image, settings: edits.filter((edit) => !("image" in edit)) }];
});

/** Whether `rollback` brings back any setting that one of the `kept` versions of its Service had beside its image. */
export function bringsBackSettings(
  { image, settings }: ReturnType<typeof rollbacksToCheck>[number], running: ResolvedServiceSpec, kept: ReadonlyArray<KeptVersion>,
) {
  const staged = new Set(settings.map((edit) => hashKey([edit])));
  return kept.some(({ spec }) => {
    if (spec.container.image !== image) return false;
    try {
      return editsTo(running, spec).some((edit) => staged.has(hashKey([edit])));
    } catch {
      return false;
    }
  });
}

/**
 * What had to be asked before a Review can be signed: each tag's digest, what each silent Server last held, the rules the
 * Servers hold, and the Services a rollback gives back the settings of a version they keep.
 */
export type Checked = {
  readonly pinned: Pinned; readonly affected: string | null; readonly push: PushReview; readonly settingsBack: ReadonlyArray<string>;
};

export const checkedOf = (
  { signs }: Review, pinned: Pinned, known: ReadonlyArray<LastKnown>, push: PushReview, settingsBack: ReadonlyArray<string> = [],
): Checked => ({ pinned, affected: silentServers(signs, known), push, settingsBack });

/**
 * Whether Deploy shows Details before it signs. A removal alone may sign nothing, so no passkey would confirm it, and a
 * Service added from GitHub hands what it runs to everyone who can push. A repository's new name is approved by eye, and
 * so is what a push no longer ships.
 */
export const needsLook = ({ prepared, warnings }: Review, { pinned, affected, push, settingsBack }: Checked) =>
  prepared.kind !== "ready" || prepared.specs.length === 0 || prepared.added.length > 0 || !pinned.ok || !push.ok
  || warnings.length > 0 || affected !== null || push.silent.length > 0 || settingsBack.length > 0
  || push.summaries.some(({ source }) => source.kind === "github" && source.renamed_from !== undefined)
  || discardedFrom(push, prepared).length > 0;

/** Whether a Deploy signed now signs what `seen` showed for `asked`: no push landed since, and no rule changed. */
export const stillAsShown = (asked: Review, seen: Checked, now: Review, push: PushReview) => {
  const lands = ({ prepared }: Review) => prepared.kind === "ready" ? JSON.stringify([prepared.specs, prepared.added, prepared.removals]) : null;
  return seen.push.ok && push.ok && JSON.stringify(push.summaries) === JSON.stringify(seen.push.summaries)
    && lands(asked) !== null && lands(now) === lands(asked);
};

/** `staged` less the Services in `added`, which leave staging once their first build runs. */
export function shippedNow(staged: Patch, added: ReadonlyArray<AddedFromGithub>): Patch {
  const { new: drafts = [], ...rest } = staged;
  const now = drafts.filter(({ name }) => !added.some(({ spec }) => spec.name === name));
  return now.length === 0 ? rest : { ...rest, new: now };
}

/** The branches a Deploy builds at once, each with the Services it starts, or those `summaries` turn on. */
export function firstBuildsOf({ added, turnsOn }: Pick<Extract<Prepared, { kind: "ready" }>, "added" | "turnsOn">, summaries: ReadonlyArray<RuleSummary>) {
  if (turnsOn !== null) {
    const { repositoryId, branch } = turnsOn;
    return [{ repositoryId, branch, services: startedBy(summaries).map(({ name }) => name) }];
  }
  const builds = new Map<string, { repositoryId: number; branch: string; services: string[] }>();
  for (const { spec, source: { repository_id: repositoryId, branch } } of added) {
    const key = `${repositoryId} ${branch}`;
    const build = builds.get(key) ?? { repositoryId, branch, services: [] };
    build.services.push(spec.name);
    builds.set(key, build);
  }
  return [...builds.values()];
}

/**
 * Each Volume a new Service in the signed specs gives a birth naming its first Server, keyed by the name the Servers give it,
 * `{namespace}_{volume}` as `Namespace::volume_name` builds it. The drive leases every Server and refuses a copy found
 * anywhere else before the first writer starts; the Servers hold each copy to the signed birth either way.
 */
export function firstCopiesOf(namespace: string, specs: ReadonlyArray<RequestedServiceSpec>, running: ReadonlySet<string>) {
  const copies: Array<readonly [string, string]> = [];
  for (const spec of specs) {
    // A running Service's Volumes have their first copy already, wherever they have moved since.
    if (running.has(spec.name)) continue;
    for (const volume of spec.volumes ?? []) {
      const { source } = volume;
      if (source.kind === "provisioned" && source.birth?.first_on !== undefined) {
        copies.push([`${namespace}_${source.name}`, source.birth.first_on]);
      }
    }
  }
  return Object.fromEntries(copies);
}

/**
 * One version of each spec and the rules a push deploys them by, signed in one passkey prompt by `sign`, which answers
 * the bundle. Each step rides the answered bundle, as a Server checks it. Asks for no passkey when nothing needs one.
 */
export async function signDeploy(
  asked: {
    readonly cluster: string; readonly namespace: string; readonly specs: ReadonlyArray<RequestedServiceSpec>;
    readonly rules?: RulesAsked;
  },
  sign: (bundle: string) => Promise<Signed>,
): Promise<{ readonly versions: Signed[]; readonly rules: RuleInstall[] }> {
  if (asked.specs.length === 0 && asked.rules === undefined) return { versions: [], rules: [] };
  const { patchVersions } = await import("@ployz/sdk/authority");
  const { bundle, steps, rules = [] } = patchVersions({ ...asked, ...signingNow() });
  const proposal = await sign(bundle);
  const riding = (body: string): Signed => ({ body, signatures: [], proposal });
  return { versions: steps.map(({ body }) => riding(body)), rules: rules.map(({ body, templates }) => ({ rule: riding(body), templates })) };
}
