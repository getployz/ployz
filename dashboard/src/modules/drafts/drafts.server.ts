import "@tanstack/react-start/server-only";
import { isDeepStrictEqual } from "node:util";
import type { Patch, PatchEdit, RequestedServiceSpec } from "@ployz/sdk";
import { dropShipped, environmentId, patchFromFragment, stagePatch } from "@ployz/sdk/config";
import { and, asc, eq, isNull, sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { namesAnotherService, plainOverSecret } from "#/modules/drafts/proposed-changes";
import { pendingImage, type StagedSource, type StagedSources, sourcesIn } from "#/modules/drafts/staged-source";
import { mayLeave, orderMatters, sharedWith, stageOver } from "#/modules/drafts/staged-fields";
import { type DraftAuthor, draftPatch, type ImportSkip, type Landing } from "#/modules/drafts/tables";
import { type Caller, throughAgent } from "#/modules/identity/actor";
import { stagedCount } from "#/modules/live-cluster/environment-model";
import { Database } from "#/server/database.server";
import { Conflict, NotFound, Validation } from "#/server/public-error";

/** A Patch bigger than this is refused: a person reviews every line of it before signing. */
const MAX_PATCH_BYTES = 256 * 1024;

export type StageAction = Parameters<typeof stagePatch>[1];

/** An Environment's staging: the empty Patch at revision 0 until someone saves one. */
export type Staging = {
  readonly namespace: string;
  readonly patch: Patch;
  readonly sources: StagedSources;
  readonly revision: number;
  readonly updatedAt: string | null;
  readonly author: DraftAuthor | null;
  /** Why the last Deploy left what it tried to ship staged, while some of that still is. */
  readonly problem: string | null;
  /** What was already deployed of the fields staged now, the newest last: a field staged again counts from its value. */
  readonly handed: ReadonlyArray<Patch>;
  /** What the Deploys that haven't ended yet are setting, the newest last. */
  readonly landing: ReadonlyArray<Patch>;
};

export type Proposal = {
  readonly id: string;
  readonly namespace: string;
  readonly title: string | null;
  readonly author: DraftAuthor;
  readonly patch: Patch;
  readonly skipped: ReadonlyArray<ImportSkip>;
  readonly createdAt: string;
};

/** A save that named a revision someone else already replaced: nothing was written, and `current` is what stands. */
export type Saved = { readonly saved: true; readonly staging: Staging } | { readonly saved: false; readonly current: Staging };

/** The Namespace as `ployz` names it, or a Validation naming the bad name. */
export const parseNamespace = (namespace: string) =>
  Effect.try({
    try: () => {
      environmentId(namespace);
      return namespace;
    },
    catch: () => new Validation({ message: `${namespace} isn't an Environment's name.`, field: "namespace", userFacing: true }),
  });

/**
 * `json` as a Patch for `namespace`, read by the same strict parser every client uses: an edit or field this release
 * doesn't know is refused, never dropped.
 */
export const parsePatch = (json: string, namespace: string) =>
  Effect.gen(function* () {
    if (Buffer.byteLength(json) > MAX_PATCH_BYTES) {
      return yield* new Validation({ message: "This draft is too big to keep. Split it into smaller ones.", field: "patch", userFacing: true });
    }
    const patch = yield* Effect.try({
      try: (): Patch => patchFromFragment(Buffer.from(json).toString("base64url")),
      catch: (cause) => new Validation({
        message: `This isn't a draft ployz can read: ${cause instanceof Error ? cause.message : String(cause)}`,
        field: "patch",
        userFacing: true,
      }),
    });
    if (patch.namespace !== namespace) {
      return yield* new Validation({ message: `This draft is for ${patch.namespace}, not ${namespace}.`, field: "patch", userFacing: true });
    }
    return patch;
  });

export const emptyPatch = (namespace: string): Patch => ({ namespace });

const notProposed = (message: string) => new Validation({ message: `${message} Nothing was proposed.`, field: "patch", userFacing: true });

/**
 * A whole Patch someone other than the person staging it sends in a link. It may neither add a Service nor change
 * whose Sealed values a Service opens: either, beside another Service's ciphertext, would hand that Service's
 * secrets to an image the sender chose.
 */
export const offered = (patch: Patch) => {
  if ((patch.new ?? []).length > 0) {
    return Effect.fail(notProposed("A proposal can't add a Service. Add it with ployz service add."));
  }
  const edits = Object.values(patch.services ?? {}).flatMap((change) => "edit" in change ? change.edit.edits : []);
  if (edits.some((edit) => "volume" in edit)) {
    return Effect.fail(notProposed("A proposal can't move a Service onto another volume. A person has to do that themselves."));
  }
  return edits.some((edit) => "sealed_identity" in edit)
    ? Effect.fail(notProposed("A proposal can't change whose secrets a Service opens. Ask a person to set the secret under the Service's Variables in the dashboard."))
    : Effect.succeed(patch);
};

const isPlain = Schema.is(Schema.String);

/** Why `spec` could open something the Environment already keeps, or null when all it runs is its own image. */
const reaches = (spec: RequestedServiceSpec) => {
  const values = [...Object.values(spec.container.environment), ...Object.values(spec.pre_deploy?.environment ?? {})];
  if (!values.every(isPlain)) return `${spec.name} can't start with a secret from a proposal. Leave it out and ask a person to set it with ployz set --secret, or ask them to add ${spec.name} themselves.`;
  if (spec.container.sealed_identity !== undefined) return `${spec.name} can't open another Service's secrets. Ask a person to set the ones it needs with ployz set --secret.`;
  if (spec.volumes.length > 0 || spec.mounts.length > 0) return `${spec.name} can't mount a volume from a proposal. A person has to add it, in their own terminal or from a template in the dashboard.`;
  return null;
};

/**
 * A Patch Cloud built from an agent's changes. Unlike one {@link offered} whole, it may add a Service, but only one that
 * reaches nothing already here: beside another Service's secrets or data, an image the agent chose would hand them over.
 * No running Service may take a Sealed value or change whose it opens either.
 */
export const offeredByAgent = (patch: Patch) => Effect.gen(function* () {
  const { new: added = [], ...edits } = patch;
  yield* offered(edits);
  const problem = added.map(reaches).find((why) => why !== null);
  if (problem !== undefined) return yield* notProposed(problem);
  const seals = Object.values(patch.services ?? {}).some((change) => "edit" in change
    && change.edit.edits.some((edit) => "var" in edit && edit.var.to !== null && !isPlain(edit.var.to)));
  if (seals) return yield* notProposed("A proposal can't carry a secret. Ask a person to set it with ployz set --secret.");
  return patch;
});

/** The settings of a new Service that touch only its own containers. One missing here is refused, so a later one is too. */
const OWN_SETTINGS = {
  service: new Set(["name", "mode"]),
  container: new Set(["image", "command", "entrypoint", "environment", "pull_policy", "restart", "healthcheck", "stop_timeout_secs", "stop_signal"]),
  resources: new Set(["cpu_nanos", "memory_bytes"]),
};

/** Whether `value` leaves its setting at the default, as the parser spells one out. */
const isDefault = <Value>(value: Value): boolean =>
  value === null || value === undefined || value === false
  || (Array.isArray(value) ? value.length === 0 : value instanceof Object && Object.values(value).every(isDefault));

const settingsBeyond = <Value>(own: ReadonlySet<string>, settings: ReadonlyArray<[string, Value]>) =>
  settings.flatMap(([name, value]) => own.has(name) || isDefault(value) ? [] : [name]);

/** Why the CLI may not propose `spec`, or null: it sends a whole spec, where Cloud builds an agent's from a few changes. */
const beyondItself = ({ container: { resources, ...container }, ...service }: RequestedServiceSpec) => {
  const { name } = service;
  const beyond = [
    ...settingsBeyond(OWN_SETTINGS.service, Object.entries(service)),
    ...settingsBeyond(OWN_SETTINGS.container, Object.entries(container)),
    ...settingsBeyond(OWN_SETTINGS.resources, Object.entries(resources ?? {})).map((limit) => `resources.${limit}`),
  ];
  if (beyond.length > 0) return `A proposal can't add ${name} with ${beyond.join(", ")}. Leave that out, or ask a person to add ${name} themselves.`;
  const key = Object.entries(container.environment).find(([, value]) => isPlain(value) && namesAnotherService(value))?.[0];
  return key === undefined ? null : `${name}'s ${key} names another Service's value, which a proposal can't open. Leave it out, and ask a person to set it.`;
};

/** A whole Patch from the CLI. It may add a Service that reaches nothing already here and sets only {@link OWN_SETTINGS}. */
export const offeredByCli = (patch: Patch) => Effect.gen(function* () {
  const { new: added = [], ...edits } = patch;
  yield* offered(edits);
  const problem = added.map((spec) => reaches(spec) ?? beyondItself(spec)).find((why) => why !== null);
  if (problem !== undefined) return yield* notProposed(problem);
  return patch;
});

/** The first new Service in `patch` that `staged` also adds: staging one would replace the other's draft. */
export const alreadyAdded = (patch: Patch, staged: Patch) =>
  (patch.new ?? []).find((spec) => (staged.new ?? []).some((draft) => draft.name === spec.name))?.name ?? null;

export const patchIsEmpty = (patch: Patch) =>
  Object.keys(patch.services ?? {}).length === 0 && (patch.new ?? []).length === 0;

/** Who `caller` writes a draft as: a person, or the agent acting for them. */
export const authorOf = (caller: Caller): DraftAuthor =>
  throughAgent(caller)
    ? { kind: "agent", userId: caller.userId, client: caller.credential.kind === "oauth" ? caller.credential.client : caller.agent?.name ?? null }
    : { kind: "person", userId: caller.userId };

/** Whether `patch` still stages an edit or a removal `sent` tried to ship, or a new Service by a name it did. */
const stillStages = (patch: Patch, sent: Patch) =>
  alreadyAdded(sent, patch) !== null || stagedCount(dropShipped(patch, sent, sent)) < stagedCount(patch);

const problemOf = ({ patch, unshipped }: typeof draftPatch.$inferSelect) =>
  unshipped !== null && stillStages(patch, unshipped.patch) ? unshipped.why : null;

const handedOf = ({ patch, handed }: Pick<typeof draftPatch.$inferSelect, "patch" | "handed">) =>
  handed.flatMap((sent) => sharedWith(sent, patch) ?? []);

/**
 * `landing` once the Deploy of `sent` ended. An earlier one in its lane is over too, so one whose end was never noted
 * holds its fields no longer than the next Deploy that sets them otherwise.
 */
function landingAfter(landing: ReadonlyArray<Landing>, sent: Patch) {
  const ended = landing.findIndex(({ patch }) => isDeepStrictEqual(patch, sent));
  return landing.filter(({ lane }, at) => at > ended || (at < ended && lane !== landing[ended]?.lane));
}

const patchesOf = (landing: ReadonlyArray<Landing>) => landing.map(({ patch }) => patch);

const stagingOf = (namespace: string, row: typeof draftPatch.$inferSelect | undefined): Staging =>
  row === undefined
    ? { namespace, patch: emptyPatch(namespace), sources: {}, revision: 0, updatedAt: null, author: null, problem: null, handed: [], landing: [] }
    : { namespace, patch: row.patch, sources: sourcesIn(row.patch, row.sources), revision: row.revision, updatedAt: row.updatedAt.toISOString(), author: row.author, problem: problemOf(row), handed: handedOf(row), landing: patchesOf(row.landing) };

const ofOrganization = (organizationId: string, namespace: string) =>
  and(eq(draftPatch.organizationId, organizationId), eq(draftPatch.namespace, namespace));

const readStagingRow = Effect.fn("Drafts.readStagingRow")(function* (organizationId: string, namespace: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(draftPatch)
    .where(and(ofOrganization(organizationId, namespace), eq(draftPatch.kind, "staging"))).limit(1);
  return row;
});

export const readStaging = (organizationId: string, namespace: string) =>
  Effect.map(readStagingRow(organizationId, namespace), (row) => stagingOf(namespace, row));

/** Drop the reason `row` holds once none of its changes are staged, so staging one again starts clean. One noted since stays. */
const forgetReasonIn = Effect.fn("Drafts.forgetReason")(function* ({ id, revision, unshipped }: typeof draftPatch.$inferSelect) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(draftPatch).set({ unshipped: null })
    .where(and(eq(draftPatch.id, id), eq(draftPatch.revision, revision), sql`${draftPatch.unshipped} = ${JSON.stringify(unshipped)}::jsonb`));
});

/**
 * Drop what `row` says was deployed of fields no longer staged: staged again later, one counts from what runs, so
 * someone else's change to it since still shows.
 */
const forgetHandedIn = Effect.fn("Drafts.forgetHanded")(function* (row: typeof draftPatch.$inferSelect) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(draftPatch).set({ handed: handedOf(row) })
    .where(and(eq(draftPatch.id, row.id), eq(draftPatch.revision, row.revision), sql`${draftPatch.handed} = ${JSON.stringify(row.handed)}::jsonb`));
});

/**
 * Save `patch` as the Environment's staging if it still stands at `revision`. An empty Patch is saved too, never
 * deleted, so revisions only climb and a save that read an older row can never land on a newer one. A save without
 * `sources`, as every CLI's is, leaves them.
 */
export const saveStaging = Effect.fn("Drafts.saveStaging")(function* (
  organizationId: string, namespace: string, patch: Patch, revision: number, author: DraftAuthor, sources?: StagedSources,
) {
  const { drizzle } = yield* Database;
  const [row] = revision === 0
    ? yield* drizzle.insert(draftPatch)
      .values({ organizationId, namespace, kind: "staging", author, patch, sources })
      .onConflictDoNothing()
      .returning()
    : yield* drizzle.update(draftPatch)
      .set({ patch, author, sources, revision: sql`${draftPatch.revision} + 1`, updatedAt: sql`now()` })
      .where(and(ofOrganization(organizationId, namespace), eq(draftPatch.kind, "staging"), eq(draftPatch.revision, revision)))
      .returning();
  if (row !== undefined) {
    if (row.unshipped !== null && problemOf(row) === null) yield* forgetReasonIn(row);
    if (!isDeepStrictEqual(handedOf(row), row.handed)) yield* forgetHandedIn(row);
    return { saved: true, staging: stagingOf(namespace, row) } satisfies Saved;
  }
  return { saved: false, current: yield* readStaging(organizationId, namespace) } satisfies Saved;
});

/** How many times one edit reads and saves again when another editor saved in between. */
const EDIT_ATTEMPTS = 5;

/**
 * Apply `actions` to the Environment's staging and save it, as one edit: each one the way `ployz set` stages it. An
 * editor that saved in between is kept, and the edit lands on top of theirs. `picked` is where Services the edit adds
 * build from. `clash` says why the edit can't land on what is staged, asked of the very staging it lands on.
 */
export const editStaging = Effect.fn("Drafts.editStaging")(function* (
  organizationId: string, namespace: string, actions: ReadonlyArray<StageAction>, author: DraftAuthor, picked: StagedSources = {},
  clash: (staged: Patch) => string | null = () => null,
) {
  for (let attempt = 1; ; attempt += 1) {
    const current = yield* readStaging(organizationId, namespace);
    const why = clash(current.patch);
    if (why !== null) return yield* new Conflict({ message: why, userFacing: true });
    const patch = yield* Effect.try({
      try: () => actions.reduce<Patch>((staged, action) => stageOver(staged, action, current.landing), current.patch),
      catch: (cause) => new Validation({ message: cause instanceof Error ? cause.message : String(cause), userFacing: true }),
    });
    const saved = yield* saveStaging(organizationId, namespace, patch, current.revision, author, sourcesIn(patch, { ...current.sources, ...picked }));
    if (saved.saved) return saved.staging;
    if (attempt === EDIT_ATTEMPTS) return yield* Effect.die(new Error("Staging kept changing under this edit."));
  }
});

/**
 * Take what a Deploy shipped out of the Environment's staging, as `ployz deploy` does once every Server ran it: a
 * Service someone staged more on since keeps its changes, and so does one another Deploy still changes. An unreadable
 * `shipped` drops nothing.
 */
export const dropShippedStaging = Effect.fn("Drafts.dropShipped")(function* (organizationId: string, namespace: string, shipped: string) {
  const sent = yield* Effect.option(parsePatch(shipped, namespace));
  if (sent._tag === "None") return;
  for (let attempt = 1; attempt <= EDIT_ATTEMPTS; attempt += 1) {
    const current = yield* readStagingRow(organizationId, namespace);
    if (current === undefined) return;
    const went = mayLeave(sent.value, current.patch, patchesOf(landingAfter(current.landing, sent.value)));
    const left = dropShipped(current.patch, went, went);
    if (JSON.stringify(left) === JSON.stringify(current.patch)) return;
    const saved = yield* saveStaging(organizationId, namespace, left, current.revision, current.author);
    if (saved.saved) return;
  }
});

/** Keep why a Deploy left `shipped` staged. One whose changes left staging while it ran keeps nothing. */
export const noteUnshipped = Effect.fn("Drafts.noteUnshipped")(function* (organizationId: string, namespace: string, shipped: string, why: string) {
  const { drizzle } = yield* Database;
  const sent = yield* Effect.option(parsePatch(shipped, namespace));
  if (sent._tag === "None") return;
  for (let attempt = 1; attempt <= EDIT_ATTEMPTS; attempt += 1) {
    const { patch, revision } = yield* readStaging(organizationId, namespace);
    if (!stillStages(patch, sent.value)) return;
    const noted = yield* drizzle.update(draftPatch).set({ unshipped: { patch: sent.value, why } })
      .where(and(ofOrganization(organizationId, namespace), eq(draftPatch.kind, "staging"), eq(draftPatch.revision, revision)))
      .returning({ id: draftPatch.id });
    if (noted.length > 0) return;
  }
});

/** The most Deploys of the same staged fields kept: a person who sets one again seconds apart makes a few. */
const MAX_HANDED = 8;

/**
 * Note that `shipped` is being deployed from the Environment's staging, and forget why the last Deploy left it staged.
 * Answers what was deployed `before` it of the same fields, the newest last, and the `lane` it runs in: behind the newest
 * unfinished Deploy it has to land after, or else its `own`, so no other Deploy holds it up. It waits only on Deploys
 * handed off before it, so no two wait for each other.
 */
export const handOffStaging = Effect.fn("Drafts.handOff")(function* (organizationId: string, namespace: string, shipped: string, own: string) {
  const alone = { before: [], lane: own };
  const sent = yield* Effect.option(parsePatch(shipped, namespace));
  if (sent._tag === "None") return alone;
  const { drizzle } = yield* Database;
  const staging = and(ofOrganization(organizationId, namespace), eq(draftPatch.kind, "staging"));
  const [row] = yield* drizzle.select().from(draftPatch).where(staging).for("update");
  if (row === undefined) return alone;
  const lane = row.landing.filter(({ patch }) => orderMatters(sent.value, patch)).at(-1)?.lane ?? own;
  const before = handedOf(row).filter((one) => !isDeepStrictEqual(one, sharedWith(sent.value, one)));
  yield* drizzle.update(draftPatch).set({
    unshipped: null, handed: [...before, sent.value].slice(-MAX_HANDED), landing: [...row.landing, { patch: sent.value, lane }].slice(-MAX_HANDED),
  }).where(staging);
  return { before: before.flatMap((one) => sharedWith(one, sent.value) ?? []), lane };
});

/** Note that a Deploy of `shipped` ended, however it did: what the Servers run is no longer about to change to it. */
export const endHandOff = Effect.fn("Drafts.endHandOff")(function* (organizationId: string, namespace: string, shipped: string) {
  const sent = yield* Effect.option(parsePatch(shipped, namespace));
  if (sent._tag === "None") return;
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const staging = and(ofOrganization(organizationId, namespace), eq(draftPatch.kind, "staging"));
    const [row] = yield* database.drizzle.select().from(draftPatch).where(staging).for("update");
    if (row !== undefined) yield* database.drizzle.update(draftPatch).set({ landing: landingAfter(row.landing, sent.value) }).where(staging);
  }));
});

/** Stage a new Service `name` that builds from `source`. */
export const stageFromSource = (organizationId: string, namespace: string, name: string, source: StagedSource, author: DraftAuthor) => {
  // SAFETY: the Servers fill every other field of a new Service with its default, as `ployz service add` leaves them.
  const spec = { name, mode: { mode: "replicated", replicas: 1 }, container: { image: pendingImage(name), pull_policy: "missing" } } as RequestedServiceSpec;
  return editStaging(organizationId, namespace, [{ put_new: { spec } }], author, { [name]: source });
};

const openProposal = and(eq(draftPatch.kind, "proposal"), isNull(draftPatch.closedAt));

const proposalOf = (row: typeof draftPatch.$inferSelect): Proposal => ({
  id: row.id,
  namespace: row.namespace,
  title: row.title,
  author: row.author,
  patch: row.patch,
  skipped: row.skipped ?? [],
  createdAt: row.createdAt.toISOString(),
});

export const listProposals = Effect.fn("Drafts.listProposals")(function* (organizationId: string, namespace: string | null) {
  const { drizzle } = yield* Database;
  const where = namespace === null
    ? and(eq(draftPatch.organizationId, organizationId), openProposal)
    : and(ofOrganization(organizationId, namespace), openProposal);
  const rows = yield* drizzle.select().from(draftPatch).where(where).orderBy(asc(draftPatch.createdAt));
  return rows.map(proposalOf);
});

/** The proposal `sourceKey` made, if it made one. */
export const proposalFrom = Effect.fn("Drafts.proposalFrom")(function* (organizationId: string, sourceKey: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(draftPatch)
    .where(and(eq(draftPatch.organizationId, organizationId), eq(draftPatch.sourceKey, sourceKey))).limit(1);
  return row === undefined ? null : proposalOf(row);
});

/** Every Environment of the Organization with staged changes or a proposal waiting. */
export const listDrafts = Effect.fn("Drafts.list")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(draftPatch).where(eq(draftPatch.organizationId, organizationId))
    .orderBy(asc(draftPatch.namespace), asc(draftPatch.createdAt));
  const staged = rows.filter((row) => row.kind === "staging" && !patchIsEmpty(row.patch)).map((row) => stagingOf(row.namespace, row));
  return { staged, proposals: rows.filter((row) => row.kind === "proposal" && row.closedAt === null).map(proposalOf) };
});

/** Whether a person chose every value themselves, so one may make a secret plain. */
const offeredByPerson = ({ kind }: DraftAuthor) => kind === "person" || kind === "import";

/** Offer `patch` to the Environment's people. With a `sourceKey`, a second offer from the same source is the first one. */
export const propose = Effect.fn("Drafts.propose")(function* (
  organizationId: string,
  proposal: { readonly patch: Patch; readonly title: string | null; readonly author: DraftAuthor; readonly sourceKey?: string; readonly skipped?: ReadonlyArray<ImportSkip> },
) {
  if (!offeredByPerson(proposal.author)) {
    const why = plainOverSecret(proposal.patch, (yield* readStaging(organizationId, proposal.patch.namespace)).patch);
    if (why !== null) return yield* notProposed(`${why}.`);
  }
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(draftPatch).values({
    organizationId,
    namespace: proposal.patch.namespace,
    kind: "proposal",
    author: proposal.author,
    title: proposal.title,
    patch: proposal.patch,
    sourceKey: proposal.sourceKey ?? null,
    skipped: proposal.skipped ?? null,
  }).onConflictDoNothing({ target: [draftPatch.organizationId, draftPatch.sourceKey] }).returning();
  const kept = row === undefined && proposal.sourceKey !== undefined ? yield* proposalFrom(organizationId, proposal.sourceKey) : null;
  if (kept !== null) return { proposal: kept, made: false };
  if (row === undefined) return yield* Effect.die(new Error("The proposal wasn't saved."));
  return { proposal: proposalOf(row), made: true };
});

export const readProposal = Effect.fn("Drafts.readProposal")(function* (organizationId: string, id: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(draftPatch)
    .where(and(eq(draftPatch.organizationId, organizationId), eq(draftPatch.id, id), openProposal));
  if (row === undefined) return yield* new NotFound({ message: "No such proposal. Someone may have taken or dropped it." });
  return proposalOf(row);
});

/** A Patch as the stage actions that would make it, so taking it stages each change the way an editor would. */
export const actionsOf = (patch: Patch): StageAction[] => [
  ...Object.entries(patch.services ?? {}).flatMap(([serviceId, change]): StageAction[] => "remove" in change
    ? [{ remove: { service_id: serviceId, name: change.remove.name } }]
    : change.edit.edits.map((edit: PatchEdit) => ({ stage: { service_id: serviceId, name: change.edit.name, edit } }))),
  ...(patch.new ?? []).map((spec: RequestedServiceSpec): StageAction => ({ put_new: { spec } })),
];

const closeProposal = (organizationId: string, id: string) =>
  Effect.flatMap(Database, ({ drizzle }) => drizzle.update(draftPatch).set({ closedAt: sql`now()` })
    .where(and(eq(draftPatch.organizationId, organizationId), eq(draftPatch.id, id), openProposal))
    .returning({ id: draftPatch.id }));

/**
 * Stage proposal `id` on top of the Environment's staging and close it, in one transaction: a second take finds it
 * closed, so taking it twice stages it once.
 */
export const takeProposal = Effect.fn("Drafts.takeProposal")(function* (organizationId: string, id: string, author: DraftAuthor) {
  const proposal = yield* readProposal(organizationId, id);
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    const [held] = yield* closeProposal(organizationId, id);
    if (held === undefined) return yield* new NotFound({ message: "No such proposal. Someone may have taken or dropped it." });
    return yield* editStaging(organizationId, proposal.namespace, actionsOf(proposal.patch), author, {}, (staged) => {
      const added = alreadyAdded(proposal.patch, staged);
      if (added !== null) return `${added} is already staged as a new Service. Discard one of them first.`;
      return offeredByPerson(proposal.author) ? null : plainOverSecret(proposal.patch, staged);
    });
  }));
});

export const dropProposal = Effect.fn("Drafts.dropProposal")(function* (organizationId: string, id: string) {
  return { dropped: (yield* closeProposal(organizationId, id)).length };
});
