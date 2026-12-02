import type { JsonValue } from "@ployz/sdk";
import { Option, Schema } from "effect";

const Match = Schema.Struct({
  servers: Schema.optionalKey(Schema.Array(Schema.String)),
  services: Schema.optionalKey(Schema.Array(Schema.String)),
  labels: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)),
});

const Preferences = Schema.Struct({ prefer: Schema.optionalKey(Match), avoid: Schema.optionalKey(Match) });

const NAMES = new Set(["server", "service"]);
const LABEL = "label:";

export type Side = "prefer" | "avoid";

export type Terms = { readonly prefer: readonly string[]; readonly avoid: readonly string[] };

const termsOf = (match: typeof Match.Type | undefined): string[] => [
  ...(match?.servers ?? []).map((server) => `server=${server}`),
  ...(match?.services ?? []).map((service) => `service=${service}`),
  ...Object.entries(match?.labels ?? {}).map(([key, value]) => `${NAMES.has(key) ? LABEL : ""}${key}=${value}`),
];

export function placementTerms(value: JsonValue | undefined): Terms {
  const read = Schema.decodeUnknownOption(Preferences)(value ?? null);
  const preferences = Option.getOrUndefined(read);
  return { prefer: termsOf(preferences?.prefer), avoid: termsOf(preferences?.avoid) };
}

const LABEL_KEY = /^(label:)?[A-Za-z0-9_.-]+$/;

export function termProblem(term: string): string | null {
  const [key, value, ...rest] = term.split("=");
  if (key === undefined || value === undefined || value === "" || rest.length > 0 || !LABEL_KEY.test(key)) {
    return "Use server=NAME, service=NAME or a label like disk=nvme.";
  }
  const label = key.startsWith(LABEL) ? key.slice(LABEL.length) : key;
  if (label === "region" || label === "pool") return "Set region and pool on a replicas row.";
  return null;
}

function matchOf(terms: readonly string[]): JsonValue | null {
  const servers: string[] = [];
  const services: string[] = [];
  const labels: [string, string][] = [];
  for (const term of terms) {
    const [key = "", value = ""] = term.split("=");
    if (key === "server") servers.push(value);
    else if (key === "service") services.push(value);
    else labels.push([key.startsWith(LABEL) ? key.slice(LABEL.length) : key, value]);
  }
  if (servers.length + services.length + labels.length === 0) return null;
  return {
    ...(servers.length > 0 && { servers }),
    ...(services.length > 0 && { services }),
    ...(labels.length > 0 && { labels: Object.fromEntries(labels) }),
  };
}

export function placementValue(terms: Terms): JsonValue {
  const prefer = matchOf(terms.prefer);
  const avoid = matchOf(terms.avoid);
  if (prefer === null && avoid === null) return null;
  return { ...(prefer !== null && { prefer }), ...(avoid !== null && { avoid }) };
}
