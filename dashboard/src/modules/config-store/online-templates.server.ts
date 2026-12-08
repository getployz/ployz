import "@tanstack/react-start/server-only";
import type { TemplateSpec } from "@ployz/sdk";
import { Schema } from "effect";

const DEFAULT_TEMPLATES_URL = "https://getployz.github.io/templates/specs.json";
const FETCH_TIMEOUT_MS = 3_000;
const CACHE_TTL_MS = 5 * 60 * 1_000;
const DISABLED_VALUES = new Set(["", "off", "none"]);

type CacheEntry = {
  readonly url: string;
  readonly templates: TemplateSpec[];
  readonly fetchedAt: number;
};

let cache: CacheEntry | null = null;
let inFlight: { readonly url: string; readonly promise: Promise<TemplateSpec[] | null> } | null = null;

function resolveTemplatesUrl(): string | null {
  const configured = process.env["PLOYZ_TEMPLATES_URL"];
  if (configured !== undefined) {
    const trimmed = configured.trim();
    return DISABLED_VALUES.has(trimmed.toLowerCase()) ? null : trimmed;
  }
  if (process.env["NODE_ENV"] === "test" || process.env["VITEST"]) {
    return null;
  }
  return DEFAULT_TEMPLATES_URL;
}

const hasTemplateEnvelope = Schema.is(Schema.Struct({ schema: Schema.Literal(1), id: Schema.String }));
const OnlineTemplateSpec = Schema.declare<TemplateSpec>(
  (value): value is TemplateSpec => hasTemplateEnvelope(value) && value.id.length > 0,
);
const isOnlineCatalog = Schema.is(Schema.Array(OnlineTemplateSpec));

function fallbackFor(url: string): TemplateSpec[] | null {
  return cache?.url === url ? cache.templates : null;
}

function fetchCatalog(url: string): Promise<TemplateSpec[] | null> {
  if (inFlight?.url === url) {
    return inFlight.promise;
  }
  let current: { readonly url: string; readonly promise: Promise<TemplateSpec[] | null> } | null = null;
  const promise = (async (): Promise<TemplateSpec[] | null> => {
    try {
      const response = await fetch(url, {
        signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
        headers: { accept: "application/json" },
      });
      if (!response.ok) {
        console.warn(`[online-templates] HTTP ${response.status} from ${url}; using fallback.`);
        return fallbackFor(url);
      }
      const payload = await response.json();
      if (!isOnlineCatalog(payload)) {
        console.warn(`[online-templates] invalid catalog payload from ${url}; using fallback.`);
        return fallbackFor(url);
      }
      const templates = [...payload];
      cache = { url, templates, fetchedAt: Date.now() };
      return templates;
    } catch (error) {
      console.warn(`[online-templates] fetch failed for ${url}; using fallback.`, error);
      return fallbackFor(url);
    } finally {
      if (inFlight === current) {
        inFlight = null;
      }
    }
  })();
  current = { url, promise };
  inFlight = current;
  return promise;
}

export async function readOnlineTemplates(): Promise<TemplateSpec[] | null> {
  const url = resolveTemplatesUrl();
  if (url === null) return null;

  if (cache?.url === url) {
    if (Date.now() - cache.fetchedAt < CACHE_TTL_MS) {
      return cache.templates;
    }
    void fetchCatalog(url);
    return cache.templates;
  }

  return fetchCatalog(url);
}

export async function findOnlineTemplate(id: string): Promise<TemplateSpec | null> {
  const templates = await readOnlineTemplates();
  if (templates === null) return null;
  return templates.find((template) => template.id === id) ?? null;
}

export function resetOnlineTemplatesCacheForTest(): void {
  cache = null;
  inFlight = null;
}
