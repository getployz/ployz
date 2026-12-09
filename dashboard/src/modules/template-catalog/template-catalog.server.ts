import "@tanstack/react-start/server-only";
import type { TemplateFeature, TemplateIndexEntry, TemplateSpec } from "@ployz/sdk";
import { TEMPLATE_FEATURES } from "@ployz/sdk/cloud-contract";
import { Data, Effect, Option, Schema } from "effect";
import type { StoreRefusal } from "#/lib/refusal";
import type { CatalogTemplate } from "./template-catalog";

const DEFAULT_URL = "https://getployz.github.io/templates/index.json";
const TIMEOUT_MS = 10_000;

/** The catalog at `PLOYZ_TEMPLATES_URL` couldn't be reached or read. */
export class TemplateCatalogUnavailable extends Data.TaggedError("TemplateCatalogUnavailable") {
  override get message() {
    return "Can't reach the template catalog. Try again.";
  }
}

/** The catalog has no template `id`; `valid` lists the IDs it has. */
export class TemplateNotFound extends Data.TaggedError("TemplateNotFound")<{ readonly id: string; readonly valid: readonly string[] }> {
  override get message() {
    return `There is no ${this.id} template.`;
  }
}

export type TemplateCatalogError = TemplateCatalogUnavailable | TemplateNotFound;

const catalogUrl = Effect.try({
  try: () => new URL(process.env["PLOYZ_TEMPLATES_URL"]?.trim() || DEFAULT_URL),
  catch: () => new TemplateCatalogUnavailable(),
});

const get = (url: URL) => Effect.tryPromise({
  try: async () => {
    const response = await fetch(url, { signal: AbortSignal.timeout(TIMEOUT_MS) });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return response;
  },
  catch: () => new TemplateCatalogUnavailable(),
});

/** One DNS label, as the Store's ServiceTemplateId. */
const TemplateId = Schema.String.check(Schema.isPattern(/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/));
/** A template's `requires`: every name must be a feature this Cloud implements. */
const known: readonly string[] = TEMPLATE_FEATURES;
const isNames = Schema.is(Schema.Array(Schema.String));
const Requires = Schema.declare<TemplateFeature[]>(
  (value): value is TemplateFeature[] => isNames(value) && value.every((name) => known.includes(name)),
);
const Entry = Schema.Struct({
  id: TemplateId,
  version: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 4_294_967_295 })),
  requires: Schema.optional(Requires),
  name: Schema.String,
  description: Schema.String,
  category: Schema.String,
  appVersion: Schema.optional(Schema.String),
  icon: Schema.String,
});
const Index = Schema.Struct({ templates: Schema.Array(Schema.Unknown) });
const hasEnvelope = Schema.is(Schema.Struct({ id: Schema.String, version: Schema.Int }));
/** Only the envelope is checked here: the Store checks the rest of a spec, `requires` included, before it plans one. */
const Spec = Schema.declare<TemplateSpec & { readonly id: string; readonly version: number }>(
  (value): value is TemplateSpec & { readonly id: string; readonly version: number } => hasEnvelope(value),
);

const getJson = <S extends Schema.Top>(url: URL, schema: S) => get(url).pipe(
  Effect.flatMap((response) => Effect.tryPromise({ try: () => response.json(), catch: () => new TemplateCatalogUnavailable() })),
  Effect.flatMap(Schema.decodeUnknownEffect(schema)),
  Effect.mapError(() => new TemplateCatalogUnavailable()),
);

/** The templates this Cloud can install. An entry it can't read, or one requiring a feature it lacks, is left out; fields it doesn't know are ignored. */
export const readTemplateIndex = Effect.fn("readTemplateIndex")(function* () {
  const index = yield* getJson(yield* catalogUrl, Index);
  return index.templates.flatMap((entry): TemplateIndexEntry[] => Option.toArray(Schema.decodeUnknownOption(Entry)(entry)));
});

/** Every template with its icon as a data URL: the dashboard's policy loads no image off another host. */
export const readCatalogTemplates = Effect.fn("readCatalogTemplates")(function* () {
  const base = yield* catalogUrl;
  const entries = yield* readTemplateIndex();
  return yield* Effect.forEach(entries, (entry) => Effect.try({ try: () => new URL(entry.icon, base), catch: () => new TemplateCatalogUnavailable() }).pipe(
    Effect.flatMap(get),
    Effect.flatMap((response) => Effect.tryPromise({ try: () => response.text(), catch: () => new TemplateCatalogUnavailable() })),
    Effect.map((svg): CatalogTemplate => ({
      ...entry,
      iconUrl: svg.includes("<svg") ? `data:image/svg+xml;base64,${Buffer.from(svg).toString("base64")}` : null,
    })),
    Effect.catchTag("TemplateCatalogUnavailable", () => Effect.succeed<CatalogTemplate>({ ...entry, iconUrl: null })),
  ), { concurrency: 8 });
});

/** Template `id`'s latest version. The Store validates it when it plans. */
export const readTemplateSpec = Effect.fn("readTemplateSpec")(function* (id: string) {
  const base = yield* catalogUrl;
  const entries = yield* readTemplateIndex();
  const entry = entries.find((each) => each.id === id);
  if (entry === undefined) return yield* new TemplateNotFound({ id, valid: entries.map((each) => each.id) });
  const spec = yield* getJson(new URL(`templates/${entry.id}/${entry.version}.json`, base), Spec);
  if (spec.id !== entry.id || spec.version !== entry.version) return yield* new TemplateCatalogUnavailable();
  return spec;
});

/** A failed catalog read as the Store refuses: `not_found` names the IDs there are. */
export function catalogRefusal(error: TemplateCatalogError): StoreRefusal {
  if (error._tag === "TemplateNotFound") {
    return { code: "not_found", message: error.message, details: { valid_children: [...error.valid] } };
  }
  return { code: "unavailable", message: error.message, details: null };
}
