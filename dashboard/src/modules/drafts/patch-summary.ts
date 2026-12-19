import type { Patch, PatchEdit } from "@ployz/sdk";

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
} as const;

const fieldOf = (edit: PatchEdit) =>
  "var" in edit ? `variable ${edit.var.key}` : Object.entries(FIELD_NAMES).find(([field]) => field in edit)?.[1] ?? "setting";

/** One line per Service a Patch touches, naming what changes, as a person reads it before staging it. */
export const summarizePatch = (patch: Patch) => [
  ...Object.values(patch.services ?? {}).map((change) => "remove" in change
    ? { service: change.remove.name, what: "remove the Service" }
    : { service: change.edit.name, what: change.edit.edits.map(fieldOf).join(", ") }),
  ...(patch.new ?? []).map((spec) => ({ service: spec.name, what: "new Service" })),
];
