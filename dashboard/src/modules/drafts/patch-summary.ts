import type { EnvValue, JsonValue, Patch, PatchEdit, RequestedServiceSpec, ServiceId } from "@ployz/sdk";
import { signedLines } from "@ployz/sdk/config";
import { Schema } from "effect";
import { projectJsonValue } from "#/lib/json";
import { configText } from "#/modules/live-cluster/settings-values";
import { sourceLine, sourceOf, type StagedSource, type StagedSources } from "./staged-source";

export const FIELD_NAMES = {
  image: "image",
  command: "start command",
  entrypoint: "entrypoint",
  sealed_identity: "sealed identity",
  healthcheck: "healthcheck",
  resources: "resources",
  restart: "restart policy",
  stop_timeout: "stop timeout",
  stop_signal: "stop signal",
  replicas: "replicas",
  placement: "placement",
  ports: "ports",
  pre_deploy: "pre-deploy command",
  update: "update order",
  config_mounts: "config mounts",
} as const;

const isText = Schema.is(Schema.String);

/** Part of a value as a person reads it: its own text, a word of ours, a secret, or a file's lines. */
export type Piece =
  | { readonly kind: "text" | "said"; readonly text: string }
  | { readonly kind: "secret" }
  | { readonly kind: "lines"; readonly lines: ReadonlyArray<string> };
type Shown = ReadonlyArray<Piece>;

const said = (text: string): Shown => [{ kind: "said", text }];
const verbatim = (text: string): Shown => [{ kind: "text", text }];
const SECRET: Shown = [{ kind: "secret" }];
const UNSET = said("unset");

/** Characters that move the text around them or can't be seen: line breaks, controls, bidi marks and odd spaces. */
const UNSEEN = /[\p{C}\p{Zl}\p{Zp}\p{DI}]|(?! )\p{Zs}/gu;
/** Text that reads like a word of ours. */
const OURS = /(?:^| to )(?:unset|empty|new service|removed)$|\ba secret\b|\(changed\)|of binary, sha256/iu;

const escaped = (character: string) => Array.from({ length: character.length }, (_, unit) => `\\u${character.charCodeAt(unit).toString(16).padStart(4, "0")}`).join("");
const quoted = (text: string) => JSON.stringify(text).replace(UNSEEN, escaped);

/** `text` as it is, or quoted when a person could take it for another value, a word of ours or a line of its own. */
export const plain = (text: string) =>
  text === "" || text.trimEnd() !== text || text.startsWith('"') || text.search(UNSEEN) !== -1 || OURS.test(text) ? quoted(text) : text;
const shownText = (text: string) => verbatim(text.startsWith(" ") ? quoted(text) : plain(text));

/** A config file whole, line by line. One that isn't text reads as the size and hash the signing screen shows. */
const shownFile = (content: ReadonlyArray<number> | null): Shown => {
  if (content === null) return UNSET;
  if (content.length === 0) return said("empty");
  const text = configText(content);
  if (text === null) return said(binaryFile(content));
  const lines = text.split("\n");
  return lines.length === 1 ? shownText(text) : [{ kind: "lines", lines: lines.map((line) => line === "" ? "" : plain(line)) }];
};

const binaryFile = (content: ReadonlyArray<number>) => {
  const edit: PatchEdit = { config: { name: "file", from: null, to: [...content] } };
  // SAFETY: 32 lowercase hex digits, as a ServiceId is.
  const [line] = signedLines({ namespace: "file", services: { ["0".repeat(32) as ServiceId]: { edit: { name: "file", edits: [edit] } } } }, [], true, []);
  if (line?.kind !== "field") throw new Error("a config file always makes a line");
  return line.to;
};

const isUnset = (value: JsonValue) => ["null", "[]", "{}"].includes(JSON.stringify(value));
const isMap = (value: JsonValue | undefined): value is { [key in string]: JsonValue } => value instanceof Object && !Array.isArray(value);

/** A variable's value: only a variable holds a secret, so nothing else is ever read as one. */
const shownVariable = (value: JsonValue, text: (text: string) => Shown): Shown => {
  if (isText(value)) return text(value);
  if (isMap(value) && "sealed" in value) return SECRET;
  if (isMap(value) && Array.isArray(value["template"])) {
    return value["template"].flatMap((part, index) => [...(index === 0 ? [] : said(" ")), ...(isText(part) ? verbatim(quoted(part)) : SECRET)]);
  }
  return shownJson(value, true);
};

const listed = (open: string, items: ReadonlyArray<Shown>, close: string): Shown =>
  [...verbatim(open), ...items.flatMap((item, index) => index === 0 ? item : [...verbatim(","), ...item]), ...verbatim(close)];

/** `value` as JSON, its variables' secrets as only that, and less its unset parts unless `whole`. */
const shownJson = (value: JsonValue, whole: boolean): Shown => {
  if (isText(value)) return verbatim(quoted(value));
  if (Array.isArray(value)) return listed("[", value.map((item) => shownJson(item, whole)), "]");
  if (!isMap(value)) return verbatim(JSON.stringify(value));
  return listed("{", Object.entries(value).filter(([, part]) => whole || !isUnset(part)).map(([key, part]) => [
    ...verbatim(`${quoted(key)}:`),
    ...(key === "environment" && isMap(part)
      ? listed("{", Object.entries(part).map(([name, held]) => [...verbatim(`${quoted(name)}:`), ...shownVariable(held, (text) => verbatim(quoted(text)))]), "}")
      : shownJson(part, whole)),
  ]), "}");
};

/** Whether `value` holds a Sealed part. */
export const holdsSecret = (value: EnvValue | null) =>
  value !== null && !isText(value) && ("sealed" in value || value.template.some((part) => !isText(part)));

const textOf = (shown: Shown) => shown.map((piece) => piece.kind === "text" || piece.kind === "said" ? piece.text : "").join("");

/** Any setting's value but a file's: text as it is, anything else as JSON. */
const shownValue = <Value>(value: Value, whole = false): Shown => {
  const json = projectJsonValue(value) ?? null;
  if (json === null || (!whole && isUnset(json))) return UNSET;
  if (isText(json)) return shownText(json);
  const shown = shownJson(json, whole);
  return !whole && textOf(shown) === "{}" ? UNSET : shown;
};
const shownEnv = (value: EnvValue | null): Shown => value === null ? UNSET : shownVariable(projectJsonValue(value) ?? null, shownText);

/** A setting that says nothing: a new Service leaves it as every Service starts. */
const isBlank = <Value>(value: Value) => value === false || shownValue(value) === UNSET;

export type Change = { readonly field: string; readonly from: Shown; readonly to: Shown };

const named = (kind: string, name: string) => `${kind} ${/^[\w.-]+$/u.test(name) ? name : quoted(name)}`;
const readsSame = (from: Shown, to: Shown) => JSON.stringify(from).normalize() === JSON.stringify(to).normalize();

/** A change to `field`, said to be one when both sides would read the same. */
const changed = (field: string, from: Shown, to: Shown): Change => ({ field, from, to: readsSame(from, to) ? [...to, ...said(" (changed)")] : to });
const added = (field: string, to: Shown): Change => ({ field, from: said("new Service"), to });

/**
 * Every setting of a new Service a person would sign: what it opens and runs as, its secrets as only that. Nothing
 * is left out for being rare, since a rare setting (privileged, a capability, a mount) is what grants the most.
 */
const newSpecLines = (spec: RequestedServiceSpec, source: StagedSource | null) => {
  const { container, configs, ...service } = spec;
  const { environment, sealed_identity: sealedIdentity, image, ...rest } = container;
  return [
    source === null ? added("image", shownText(image)) : added("source", shownText(sourceLine(source))),
    ...(sealedIdentity === undefined ? [] : [added("sealed identity", shownValue(sealedIdentity))]),
    ...Object.entries(environment).map(([key, value]) => added(named("variable", key), shownEnv(value))),
    ...configs.map(({ name, content }) => added(named("config file", name), shownFile(content))),
    ...Object.entries(rest).flatMap(([field, value]) => isBlank(value) ? [] : [added(field, shownValue(value))]),
    ...Object.entries(service).flatMap(([field, value]) => field === "name" || isBlank(value) ? [] : [added(field, shownValue(value))]),
  ];
};

const changeOf = (edit: PatchEdit): Change => {
  if ("config" in edit) return changed(named("config file", edit.config.name), shownFile(edit.config.from), shownFile(edit.config.to));
  if ("var" in edit) return changed(named("variable", edit.var.key), shownEnv(edit.var.from), shownEnv(edit.var.to));
  const field = Object.entries(FIELD_NAMES).find(([name]) => name in edit)?.[1] ?? "setting";
  const [values] = Object.values(edit);
  const [from, to] = [shownValue(values?.from), shownValue(values?.to)];
  return readsSame(from, to) ? changed(field, shownValue(values?.from, true), shownValue(values?.to, true)) : changed(field, from, to);
};

/**
 * Each Service a Patch touches and what changes, values included, as a person reads it before staging it. The name is
 * the one the Patch carries, which its sender chose; the Service ID beside it is what the change lands on.
 */
export const summarizePatch = (patch: Patch, sources: StagedSources = {}) => [
  ...Object.entries(patch.services ?? {}).map(([id, change]) => "remove" in change
    ? { key: id, service: change.remove.name, id, changes: [changed("the Service", said("runs"), said("removed"))] }
    : { key: id, service: change.edit.name, id, changes: change.edit.edits.map(changeOf) }),
  ...(patch.new ?? []).map((spec) => ({ key: `new:${spec.name}`, service: spec.name, id: null, changes: newSpecLines(spec, sourceOf(sources, spec.name)) })),
];
