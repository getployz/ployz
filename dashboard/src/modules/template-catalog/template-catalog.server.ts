import "@tanstack/react-start/server-only";
import { Data, Effect, Option, Schema } from "effect";
import type { StoreRefusal } from "#/lib/refusal";
import type { CatalogTemplate } from "./template-catalog";
import { type TemplateFeature, type TemplateIndexEntry, type TemplateSpec, type TemplateVariant } from "#/modules/config-store/store-view-types";

const DEFAULT_URL = "https://getployz.github.io/templates/index.json";
const TIMEOUT_MS = 10_000;
const CACHE_TTL_MS = 10 * 60_000;

type Cached<T> = { readonly url: string; readonly expiresAt: number; readonly value: T };
let indexCache: Cached<TemplateIndexEntry[]> | null = null;
let catalogCache: Cached<CatalogTemplate[]> | null = null;

/** Clears the in-process template catalog TTL cache (used by tests). */
export function clearTemplateCatalogCache() {
  indexCache = null;
  catalogCache = null;
}

/** The catalog at `PLOYZ_TEMPLATES_URL` couldn't be reached or read. */
export class TemplateCatalogUnavailable extends Data.TaggedError("TemplateCatalogUnavailable") {
  override get message() {
    return "Can't reach the template catalog. Try again.";
  }
}

/** Template `id` has no variant `variant`; `valid` lists the ones it has. */
export class TemplateVariantNotFound extends Data.TaggedError("TemplateVariantNotFound")<{ readonly id: string; readonly variant: string; readonly valid: readonly string[] }> {
  override get message() {
    return `The ${this.id} template has no ${this.variant} variant.`;
  }
}

/** The catalog has no template `id`; `valid` lists the IDs it has. */
export class TemplateNotFound extends Data.TaggedError("TemplateNotFound")<{ readonly id: string; readonly valid: readonly string[] }> {
  override get message() {
    return `There is no ${this.id} template.`;
  }
}

export type TemplateCatalogError = TemplateCatalogUnavailable | TemplateNotFound | TemplateVariantNotFound;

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
const TEMPLATE_FEATURES = ["repository", "domains", "limits", "login", "domain_login", "uuid", "healthcheck_port", "long_healthcheck"] as const satisfies readonly TemplateFeature[];
const known: readonly string[] = TEMPLATE_FEATURES;
const isNames = Schema.is(Schema.Array(Schema.String));
const Requires = Schema.declare<TemplateFeature[]>(
  (value): value is TemplateFeature[] => isNames(value) && value.every((name) => known.includes(name)),
);
const Variant = Schema.Struct({
  id: TemplateId,
  name: Schema.String,
  description: Schema.String,
  requires: Schema.optional(Requires),
});
const Entry = Schema.Struct({
  id: TemplateId,
  version: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 4_294_967_295 })),
  requires: Schema.optional(Requires),
  name: Schema.String,
  description: Schema.String,
  kind: Schema.optional(Schema.Literals(["template", "database"])),
  category: Schema.String,
  appVersion: Schema.optional(Schema.String),
  icon: Schema.String,
  variants: Schema.optional(Schema.Array(Schema.Unknown)),
});
const Index = Schema.Struct({ templates: Schema.Array(Schema.Unknown) });
const hasEnvelope = Schema.is(Schema.Struct({ id: Schema.String, version: Schema.Int, variant: Schema.optional(Schema.String) }));
/** Only the envelope is checked here: the Store checks the rest of a spec, `requires` included, before it plans one. */
const Spec = Schema.declare<TemplateSpec & { readonly id: string; readonly version: number; readonly variant?: string }>(
  (value): value is TemplateSpec & { readonly id: string; readonly version: number; readonly variant?: string } => hasEnvelope(value),
);

const getJson = <S extends Schema.Top>(url: URL, schema: S) => get(url).pipe(
  Effect.flatMap((response) => Effect.tryPromise({ try: () => response.json(), catch: () => new TemplateCatalogUnavailable() })),
  Effect.flatMap(Schema.decodeUnknownEffect(schema)),
  Effect.mapError(() => new TemplateCatalogUnavailable()),
);

/** `entry` with only the variants this Cloud can install: none when it can't read the default, whose spec an older reader takes. */
function installable({ variants: listed, ...entry }: typeof Entry.Type): TemplateIndexEntry[] {
  if (listed === undefined) return [entry];
  const [first, ...rest] = listed.map((variant) => Schema.decodeUnknownOption(Variant)(variant));
  if (first === undefined) return [entry];
  if (Option.isNone(first)) return [];
  const variants = [first, ...rest].flatMap((variant): TemplateVariant[] =>
    Option.toArray(variant).map(({ requires, ...each }) => (requires ? { ...each, requires: [...requires] } : each)));
  return [{ ...entry, variants }];
}

/** The templates this Cloud can install. An entry it can't read, or one requiring a feature it lacks, is left out; fields it doesn't know are ignored. */
export const readTemplateIndex = Effect.fn("readTemplateIndex")(function* () {
  const url = yield* catalogUrl;
  const now = Date.now();
  if (indexCache !== null && indexCache.url === url.href && indexCache.expiresAt > now) {
    return indexCache.value;
  }
  const index = yield* getJson(url, Index);
  const entries = index.templates.flatMap((entry) => Option.toArray(Schema.decodeUnknownOption(Entry)(entry)).flatMap(installable));
  indexCache = { url: url.href, expiresAt: Date.now() + CACHE_TTL_MS, value: entries };
  return entries;
});

/** Where `variant`'s spec sits beside `index.json`: the version's own path for the default or a template without variants. */
export function specPath(entry: TemplateIndexEntry, variant: TemplateVariant | undefined) {
  return variant === undefined || entry.variants?.[0]?.id === variant.id
    ? `templates/${entry.id}/${entry.version}.json`
    : `templates/${entry.id}/${entry.version}/${variant.id}.json`;
}

/** Every template with its icon as a data URL: the dashboard's policy loads no image off another host. */
export const readCatalogTemplates = Effect.fn("readCatalogTemplates")(function* () {
  const base = yield* catalogUrl;
  const now = Date.now();
  if (catalogCache !== null && catalogCache.url === base.href && catalogCache.expiresAt > now) {
    return catalogCache.value;
  }
  const entries = yield* readTemplateIndex();
  const templates = yield* Effect.forEach(entries, (entry) => Effect.try({ try: () => new URL(entry.icon, base), catch: () => new TemplateCatalogUnavailable() }).pipe(
    Effect.flatMap(get),
    Effect.flatMap((response) => Effect.tryPromise({ try: () => response.text(), catch: () => new TemplateCatalogUnavailable() })),
    Effect.map((svg): CatalogTemplate => ({
      ...entry,
      iconUrl: svg.includes("<svg") ? `data:image/svg+xml;base64,${Buffer.from(svg).toString("base64")}` : null,
    })),
    Effect.catchTag("TemplateCatalogUnavailable", () => Effect.succeed<CatalogTemplate>({ ...entry, iconUrl: null })),
  ), { concurrency: 8 });
  catalogCache = { url: base.href, expiresAt: Date.now() + CACHE_TTL_MS, value: templates };
  return templates;
});

/** Template `id`'s latest version, as `variant` or its default variant. The Store validates it when it plans. */
export const readTemplateSpec = Effect.fn("readTemplateSpec")(function* (id: string, variant?: string) {
  const base = yield* catalogUrl;
  const entries = yield* readTemplateIndex();
  const entry = entries.find((each) => each.id === id);
  if (entry === undefined) return yield* new TemplateNotFound({ id, valid: entries.map((each) => each.id) });
  const variants = entry.variants ?? [];
  const picked = variant === undefined ? variants[0] : variants.find((each) => each.id === variant);
  if (variant !== undefined && picked === undefined) {
    return yield* new TemplateVariantNotFound({ id, variant, valid: variants.map((each) => each.id) });
  }
  const spec = yield* getJson(new URL(specPath(entry, picked), base), Spec);
  if (spec.id !== entry.id || spec.version !== entry.version || spec.variant !== picked?.id) {
    return yield* new TemplateCatalogUnavailable();
  }
  return spec;
});

/** A failed catalog read as the Store refuses: `not_found` names the IDs there are. */
export function catalogRefusal(error: TemplateCatalogError): StoreRefusal {
  if (error._tag === "TemplateNotFound" || error._tag === "TemplateVariantNotFound") {
    return { code: "not_found", message: error.message, details: { valid_children: [...error.valid] } };
  }
  return { code: "unavailable", message: error.message, details: null };
}
