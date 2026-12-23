/**
 * The page's own check that a review is whole. It compares the spec a passkey would sign with the spec a copy runs,
 * value by value and without the Engine's wording, and names each difference no signed line speaks for. Two values that
 * read the same, such as two secrets, still differ here.
 */
import type { Patch, PatchVolumes, RequestedServiceSpec, ResolvedServiceSpec, SignedLine } from "@ployz/sdk";
import { overlayPatch } from "@ployz/sdk/config";
import { coverage, EDITED } from "./rows.ts";
import { asEngineEscapes } from "./text.ts";

type Json = null | boolean | number | string | Json[] | { [key: string]: Json | undefined };

const isRecord = (value: Json | undefined): value is { [key: string]: Json | undefined } => typeof value === "object" && value !== null && !Array.isArray(value);
const isUnset = (value: Json | undefined) => value === undefined || value === null
  || (Array.isArray(value) ? value.length === 0 : isRecord(value) && Object.keys(value).length === 0);

const canonical = (value: Json | undefined): string => Array.isArray(value) ? `[${value.map(canonical).join()}]`
  : isRecord(value) ? `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${canonical(value[key])}`).join()}}` : JSON.stringify(value ?? null);

const holdsRecords = (value: Json | undefined): value is Json[] => Array.isArray(value) && value.some((item) => typeof item === "object");
const at = (path: string, key: string) => path === "" ? key : `${path}.${key}`;

/** Each path where `was` and `now` differ, down to the value a line would name. */
function differences(was: Json | undefined, now: Json | undefined, path: string): string[] {
  if ((isUnset(was) && isUnset(now)) || canonical(was) === canonical(now)) return [];
  const isVariable = /(^|\.)environment\.[^]*$/u.test(path);
  const branches = !isVariable && (isRecord(was) || isRecord(now) || holdsRecords(was) || holdsRecords(now));
  if (!branches) return [path];
  const [before, after] = [Object.entries(was ?? {}), Object.entries(now ?? {})].map((entries) => new Map<string, Json | undefined>(entries));
  const inside = [...new Set([...before?.keys() ?? [], ...after?.keys() ?? []])]
    .flatMap((key) => differences(before?.get(key), after?.get(key), at(path, key)));
  return inside.length === 0 ? [path] : inside;
}

/** `spec` with each config file under its name, as the Engine's lines about a running Service name them. */
const filesByName = (spec: RequestedServiceSpec) => ({ ...spec, configs: Object.fromEntries(spec.configs.map(({ name, content }) => [name, content])) });

const REPLICAS = new Set(["mode", "regions", "rows"]);
const ENGINE_WORD = new Map(Object.entries(EDITED).map(([word, field]) => [field, word]));

/** The name the Engine's line gives `path` of a running Service. */
function edited(path: string): string {
  const field = path.startsWith("container.") && !path.startsWith("container.config_mounts") ? path.slice("container.".length) : path;
  if (field.startsWith("environment.")) return `env.${field.slice("environment.".length)}`;
  const [head = field] = field.split(".", 1);
  return `${REPLICAS.has(head) ? `replicas.${head}` : ENGINE_WORD.get(head) ?? head}${field.slice(head.length)}`;
}

function land(patch: Patch, installed: readonly ResolvedServiceSpec[]): RequestedServiceSpec {
  const spec = overlayPatch(patch, installed, true).targets[0]?.spec;
  if (spec === undefined) throw new Error("The Engine didn't land a spec to compare with.");
  return spec;
}

/** `running` in the form a passkey signs, by the Engine's own conversion: an edit lands on it and is taken off again. */
function asSigned(running: ResolvedServiceSpec, namespace: Patch["namespace"]): RequestedServiceSpec {
  let name = "PROBE";
  while (Object.hasOwn(running.container.environment, name)) name += "_";
  const probe = { var: { key: name, from: null, to: "1" } };
  const spec = land({ namespace, services: { [running.service_id]: { edit: { name: running.name, edits: [probe] } } } } as Patch, [running]);
  const { [name]: _, ...environment } = spec.container.environment;
  return { ...spec, container: { ...spec.container, environment } };
}

/** A new Service named `name` with nothing set, which is what the Engine's lines about a new Service leave unsaid. */
const empty = (name: RequestedServiceSpec["name"], namespace: Patch["namespace"]) => land({
  namespace,
  new: [{ name, mode: { mode: "replicated", replicas: 1 }, container: { image: "none", pull_policy: "missing", restart: { name: "unless-stopped" } } }],
} as unknown as Patch, []);

/**
 * Each field where `spec` differs from what `copies` run, or from an empty Service when none do, that `lines` say
 * nothing about.
 */
export function unsaid(
  { spec, placement_signed }: Pick<PatchVolumes, "spec" | "placement_signed">, copies: readonly ResolvedServiceSpec[],
  namespace: Patch["namespace"], lines: readonly SignedLine[],
): string[] {
  const said = new Set(lines.flatMap((line) => line.kind === "field" ? [line.field] : []));
  const found = copies.length === 0
    ? differences(empty(spec.name, namespace) as unknown as Json, spec as unknown as Json, "")
    : copies.flatMap((copy) => differences(
      filesByName(asSigned(copy, namespace)) as unknown as Json, filesByName(spec) as unknown as Json, "",
    ).map(edited));
  return [...new Set(found)].filter((path) => coverage({ field: path }, placement_signed) !== "unsigned" && !said.has(asEngineEscapes(path)));
}

/** Each field of `spec` whose value is `text` and nothing else, as the Engine's lines name it. */
export function placesOf(text: string, spec: RequestedServiceSpec, isNew: boolean): string[] {
  const find = (value: Json | undefined, path: string): string[] => {
    const parts = isRecord(value) && Array.isArray(value["template"]) ? value["template"] : Array.isArray(value) ? value : [value];
    if (parts.every((part) => typeof part === "string") && parts.join("") === text) return [path];
    return isRecord(value) || holdsRecords(value) ? Object.entries(value).flatMap(([key, item]) => find(item, at(path, key))) : [];
  };
  return find((isNew ? spec : filesByName(spec)) as unknown as Json, "").map((path) => asEngineEscapes(isNew ? path : edited(path)));
}
