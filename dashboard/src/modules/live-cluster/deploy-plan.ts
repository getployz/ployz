/**
 * A Deploy from the dashboard, the way `ployz deploy` runs one: land the staged Patch on the specs this browser read
 * from the Servers, pin each tag, show the person every line the passkey signs, then sign one version per changed
 * Service in one passkey prompt. Nothing here takes a spec from Cloud: Cloud only names each tag's digest, which must be
 * that tag by digest, and the person reads the whole reference.
 */
import type { Patch, PatchConflict, RequestedServiceSpec, SignedLine, Signed, StagedFile } from "@ployz/sdk";
import { alreadyRuns, overlayPatch, signedLines, stagedFiles } from "@ployz/sdk/config";
import { silentServers, secretWarnings, type LastKnown } from "./deploy-summary";
import type { LiveNamespace } from "./live-cluster";

const DIGEST = /@sha256:[0-9a-f]{64}$/u;

/** Whether `image` names its content, as a Server pulls it. */
export const byDigest = (image: string) => DIGEST.test(image);

const built = (image: string) => image.startsWith("ployz-build/");

/** Whether `pin` is `tag` pinned to a digest, as `ployz_core::authority::deploy::pins_tag` reads it. */
export const pinsTag = (tag: string, pin: string) => pin.startsWith(`${tag}@`) && byDigest(pin) && pin.length === tag.length + 72;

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
    readonly removals: ReadonlyArray<string>;
    /** The tags to pin before signing. */
    readonly tags: ReadonlyArray<string>;
  };

const copiesOf = (live: LiveNamespace) => live.services.flatMap((service) => service.copies);

/** Each read's last answer from {@link ranOf}, which every component on a page asks for the same staging. */
const answered = new WeakMap<LiveNamespace, { readonly staged: Patch; readonly ran: Patch | null }>();

/** The part of `staged` every Server already runs, or null when none of it does. */
export function ranOf(staged: Patch, live: LiveNamespace): Patch | null {
  if (Object.keys(staged.services ?? {}).length === 0 && (staged.new ?? []).length === 0) return null;
  const last = answered.get(live);
  if (last?.staged === staged) return last.ran;
  const runs = alreadyRuns(staged, live.installed, live.complete, copiesOf(live));
  const ran = runs.services === undefined && runs.new === undefined ? null : runs;
  answered.set(live, { staged, ran });
  return ran;
}

/** `staged` landed on what this browser read, or why it can't deploy yet. */
export function prepare(staged: Patch, live: LiveNamespace, sealedHere: Iterable<string>): Prepared {
  const landed = overlayPatch(staged, live.installed, live.complete, copiesOf(live), live.lastRan);
  if (landed.conflicts.length > 0) return { kind: "conflicts", conflicts: landed.conflicts };
  const specs = landed.targets.filter((target) => !target.settled).map((target) => target.spec);
  if (specs.length === 0 && landed.removals.length === 0) return { kind: "nothing" };
  const tags = [...new Set(specs.map((spec) => spec.container.image).filter((image) => !byDigest(image) && !built(image)))];
  return {
    kind: "ready", lines: signedLines(staged, live.installed, live.complete, sealedHere, live.stopped, live.replaced),
    files: stagedFiles(staged, live.installed, live.complete), specs, removals: landed.removals, tags };
}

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
    if (built(image)) return { ok: false, why: `${spec.name} runs a build no digest names. Deploy it through its automatic deploy rule. Nothing was signed.` };
    const pin = byTag.get(image);
    if (pin === undefined) return { ok: false, why: `No digest was read for ${image}. Nothing was signed.` };
    pinned.push({ ...spec, container: { ...spec.container, image: pin } });
  }
  return { ok: true, specs: pinned, pins: [...byTag].map(([tag, image]) => ({ tag, image })) };
}

/** Staging as it stood when a person asked to deploy it or opened Details. Later edits wait for the next Deploy. */
export type Review = {
  /** What is signed: every staged change, or only a part such as the new Services that make a template's Volumes. */
  readonly signs: Patch;
  /** Staging's own copy of `signs`, which leaves staging once it runs. */
  readonly staged: Patch;
  readonly prepared: Prepared;
  /** Each secret handed over or address hidden, in a sentence. */
  readonly warnings: ReturnType<typeof secretWarnings>;
  readonly silent: ReadonlyArray<string>;
  readonly running: ReadonlySet<string>;
};

export function reviewOf({ signs, staged }: Pick<Review, "signs" | "staged">, live: LiveNamespace, sealedHere: Iterable<string>): Review {
  const prepared = prepare(signs, live, sealedHere);
  const silent = live.unanswered.map(({ name }) => name);
  return {
    signs, staged, prepared, silent, running: new Set(live.installed.map((spec) => spec.name)),
    warnings: prepared.kind === "ready" ? secretWarnings(signs, prepared.lines, silent) : [],
  };
}

/** What had to be asked before a Review can be signed: each tag's digest, and what each silent Server last held. */
export type Checked = { readonly pinned: Pinned; readonly affected: string | null };

export const checkedOf = ({ signs }: Review, pinned: Pinned, known: ReadonlyArray<LastKnown>): Checked => ({ pinned, affected: silentServers(signs, known) });

/** Whether Deploy shows Details before it signs. A removal alone signs nothing, so no passkey would confirm it. */
export const needsLook = ({ prepared, warnings }: Review, { pinned, affected }: Checked) =>
  prepared.kind !== "ready" || prepared.specs.length === 0 || !pinned.ok || warnings.length > 0 || affected !== null;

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

/** How long a Deploy's passkey answer stays open on the Servers. */
const WINDOW_MS = 10 * 60_000;

/**
 * One version of each spec, signed in one passkey prompt by `sign`, which answers the bundle. Each step rides the
 * answered bundle, as a Server checks it.
 */
export async function signVersions(
  asked: { readonly cluster: string; readonly namespace: string; readonly specs: ReadonlyArray<RequestedServiceSpec> },
  sign: (bundle: string) => Promise<Signed>,
): Promise<Signed[]> {
  const { patchVersions } = await import("@ployz/sdk/authority");
  const now = Date.now();
  const draft = patchVersions({
    cluster: asked.cluster, namespace: asked.namespace, specs: asked.specs,
    operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + WINDOW_MS,
  });
  const bundle = await sign(draft.bundle);
  return draft.steps.map((step) => ({ body: step.body, signatures: [], proposal: bundle }));
}
