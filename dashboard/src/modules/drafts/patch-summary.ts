import type { JsonValue, Patch, PatchEdit, RequestedServiceSpec } from "@ployz/sdk";
import { Schema } from "effect";
import { bytesText } from "#/lib/size";
import { configText } from "#/modules/live-cluster/settings-values";
import { sourceLine, sourceOf, type StagedSource, type StagedSources } from "./staged-source";

const FIELD_NAMES = {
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

const fieldOf = (edit: PatchEdit) =>
  "var" in edit ? `variable ${edit.var.key}` : "config" in edit ? `config file ${edit.config.name}` : Object.entries(FIELD_NAMES).find(([field]) => field in edit)?.[1] ?? "setting";

const SEALED = /"sealed":/u;
const isText = Schema.is(Schema.String);

/** Any value an edit moves a field from or to. */
type EditValue = { [Field in keyof UnionToFields]: UnionToFields[Field] }[keyof UnionToFields];
type UnionToFields = { [Edit in PatchEdit as keyof Edit & string]: Edit[keyof Edit] extends infer Change ? Change extends { from: infer Value } ? Value : never : never };

type SpecValue = RequestedServiceSpec[keyof RequestedServiceSpec] | RequestedServiceSpec["container"][keyof RequestedServiceSpec["container"]];

/** A config file whole, as a person reads it. */
const shownFile = (content: ReadonlyArray<number> | null) => {
  if (content === null) return "unset";
  if (content.length === 0) return "empty";
  return configText(content) ?? `a file of ${bytesText(content.length)} that isn't text`;
};

const UNSET = new Set(["null", "[]", "{}"]);

/** A part of a setting that says nothing, left out of its JSON. */
const lessUnset = (_: string, value: JsonValue) => UNSET.has(JSON.stringify(value)) ? undefined : value;

/** A value as a reviewer reads it: text and files as they are, a secret as only that, anything else as JSON less its unset parts. */
const shown = (value: EditValue | SpecValue | undefined) => {
  if (value === null || value === undefined) return "unset";
  if (isText(value)) return value;
  const json = JSON.stringify(value, lessUnset);
  if (json === undefined || UNSET.has(json)) return "unset";
  return SEALED.test(json) ? "a secret" : json;
};

/** A setting that says nothing: a new Service leaves it as every Service starts. */
const isBlank = (value: SpecValue) => value === false || shown(value) === "unset";

/**
 * Every setting of a new Service a person would sign: what it opens and runs as, its secrets as only that. Nothing
 * is left out for being rare, since a rare setting (privileged, a capability, a mount) is what grants the most.
 */
const newSpecLines = (spec: RequestedServiceSpec, source: StagedSource | null) => {
  const { container, configs, ...service } = spec;
  const { environment, sealed_identity: sealedIdentity, image, ...rest } = container;
  return [
    source === null ? { field: "image", from: "new Service", to: image } : { field: "source", from: "new Service", to: sourceLine(source) },
    ...(sealedIdentity === undefined ? [] : [{ field: "sealed identity", from: "new Service", to: shown(sealedIdentity) }]),
    ...Object.entries(environment).map(([key, value]) => ({ field: `variable ${key}`, from: "new Service", to: shown(value) })),
    ...configs.map(({ name, content }) => ({ field: `config file ${name}`, from: "new Service", to: shownFile(content) })),
    ...Object.entries(rest).flatMap(([field, value]) => isBlank(value) ? [] : [{ field, from: "new Service", to: shown(value) }]),
    ...Object.entries(service).flatMap(([field, value]) => field === "name" || isBlank(value) ? [] : [{ field, from: "new Service", to: shown(value) }]),
  ];
};

const valuesOf = (edit: PatchEdit) => {
  if ("config" in edit) return { field: fieldOf(edit), from: shownFile(edit.config.from), to: shownFile(edit.config.to) };
  const [change] = Object.values(edit);
  return { field: fieldOf(edit), from: shown(change?.from), to: shown(change?.to) };
};

/**
 * Each Service a Patch touches and what changes, values included, as a person reads it before staging it. The name is
 * the one the Patch carries, which its sender chose; the Service ID beside it is what the change lands on.
 */
export const summarizePatch = (patch: Patch, sources: StagedSources = {}) => [
  ...Object.entries(patch.services ?? {}).map(([id, change]) => "remove" in change
    ? { key: id, service: change.remove.name, id, changes: [{ field: "the Service", from: "runs", to: "removed" }] }
    : { key: id, service: change.edit.name, id, changes: change.edit.edits.map(valuesOf) }),
  ...(patch.new ?? []).map((spec) => ({ key: `new:${spec.name}`, service: spec.name, id: null, changes: newSpecLines(spec, sourceOf(sources, spec.name)) })),
];
