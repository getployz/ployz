import "@tanstack/react-start/server-only";
import type { Patch } from "@ployz/sdk";
import { stagePatch } from "@ployz/sdk/config";
import { and, eq, inArray, like } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { configStoreArchive } from "#/modules/config-store-archive/tables";
import { convertArchivedDraft, Working } from "#/modules/drafts/archive-convert";
import { emptyPatch, type Proposal, propose, proposalFrom } from "#/modules/drafts/drafts.server";
import { draftPatch } from "#/modules/drafts/tables";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";

/** A proposal's source when the import made it: one per Config Store Environment. */
const SOURCE = "config_store_archive:";

export type Imported =
  | { readonly kind: "imported"; readonly made: boolean; readonly proposal: Proposal }
  | { readonly kind: "none" | "unreachable"; readonly message: string };

const EnvironmentRow = Schema.Struct({ working: Schema.fromJsonString(Working) });
const StagedRow = Schema.Struct({ key: Schema.String });
const SavedRow = Schema.Struct({ revision: Schema.Number, intent: Schema.fromJsonString(Working) });
const readEnvironment = Schema.decodeUnknownOption(EnvironmentRow);
const readStaged = Schema.decodeUnknownOption(StagedRow);
const readSaved = Schema.decodeUnknownOption(SavedRow);

/** Each Service lineage's newest name across the saved revisions, for a Service the draft itself removed. */
const lineageNames = (saved: ReadonlyArray<typeof SavedRow.Type>) => {
  const names = new Map<string, string>();
  for (const { intent } of [...saved].sort((left, right) => left.revision - right.revision)) {
    for (const { lineageId, config } of intent.services) {
      if (config.privateDns !== undefined) names.set(lineageId, config.privateDns);
    }
  }
  return names;
};

const installedSpecs = Effect.fn("ArchiveImport.installed")(function* (organizationId: string, namespace: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return null;
  const installed = yield* opened.connected.installedSpecs(namespace).pipe(Effect.option);
  return installed._tag === "Some" && installed.value.complete ? installed.value.specs : null;
}, Effect.scoped);

/** The Environments whose Config Store drafts wait to be imported: they had staged changes, and no import ran yet. */
export const importableDrafts = Effect.fn("ArchiveImport.importable")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ namespace: configStoreArchive.namespace, environmentId: configStoreArchive.environmentId })
    .from(configStoreArchive)
    .where(and(eq(configStoreArchive.organizationId, organizationId), eq(configStoreArchive.source, "config_staged")));
  const done = yield* drizzle.select({ sourceKey: draftPatch.sourceKey }).from(draftPatch)
    .where(and(eq(draftPatch.organizationId, organizationId), like(draftPatch.sourceKey, `${SOURCE}%`)));
  const imported = new Set(done.map((row) => row.sourceKey));
  return rows.flatMap(({ namespace, environmentId }) =>
    namespace === null || environmentId === null || imported.has(`${SOURCE}${environmentId}`) ? [] : [namespace]);
});

/**
 * Bring the Config Store's staged draft for `namespace` back as one proposal, once. A second run finds the first
 * proposal by its source and makes no other, whether or not someone took or dropped it since: a person who dropped it
 * meant to. It reads what every Server runs, for each change's `from`, and writes nothing when one doesn't answer.
 * Sealed values stay the ciphertext they were.
 */
export const importArchivedDrafts = Effect.fn("ArchiveImport.import")(function* (organizationId: string, namespace: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ source: configStoreArchive.source, environmentId: configStoreArchive.environmentId, payload: configStoreArchive.payload })
    .from(configStoreArchive)
    .where(and(
      eq(configStoreArchive.organizationId, organizationId),
      eq(configStoreArchive.namespace, namespace),
      inArray(configStoreArchive.source, ["config_environment", "config_staged", "config_saved"]),
    ));
  const environment = rows.find((row) => row.source === "config_environment");
  const staged = rows.flatMap((row) => row.source === "config_staged" ? Option.toArray(readStaged(row.payload)).map(({ key }) => key) : []);
  if (environment === undefined || environment.environmentId === null || staged.length === 0) {
    return { kind: "none", message: "The old Config Store had nothing staged for this Environment." } satisfies Imported;
  }
  const sourceKey = `${SOURCE}${environment.environmentId}`;
  const earlier = yield* proposalFrom(organizationId, sourceKey);
  if (earlier !== null) return { kind: "imported", made: false, proposal: earlier } satisfies Imported;
  const specs = yield* installedSpecs(organizationId, namespace);
  if (specs === null) return { kind: "unreachable", message: `${SERVERS_UNANSWERED_MESSAGE} Nothing was imported.` } satisfies Imported;
  const working = readEnvironment(environment.payload);
  if (Option.isNone(working)) return { kind: "none", message: "The old Config Store's draft for this Environment can't be read." } satisfies Imported;
  const names = lineageNames(rows.flatMap((row) => row.source === "config_saved" ? Option.toArray(readSaved(row.payload)) : []));
  const { actions, skipped } = convertArchivedDraft(working.value.working, staged, specs, names);
  // A value the Store kept that no ployz parser reads, such as a cut ciphertext, skips its setting and nothing else.
  let patch: Patch = emptyPatch(namespace);
  for (const action of actions) {
    const staged = yield* Effect.try(() => stagePatch(patch, action)).pipe(Effect.option);
    if (Option.isSome(staged)) patch = staged.value;
    else skipped.push({ service: "stage" in action ? action.stage.name : null, setting: "a value", why: "ployz can't read what the Config Store kept for it" });
  }
  const { proposal, made } = yield* propose(organizationId, {
    patch,
    title: "Staged in the Config Store before 0.5",
    author: { kind: "import" },
    sourceKey,
    skipped,
  });
  return { kind: "imported", made, proposal } satisfies Imported;
});
