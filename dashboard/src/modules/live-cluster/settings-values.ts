/**
 * A healthcheck and a pre-deploy command as a person edits them, and back to the spec values a Deploy signs. A field
 * the person left as shown keeps the spec's own value, so changing only a timeout never rewrites a command.
 */
import type { HealthcheckSpec, PatchReplicas, Placement, PreDeployHook, RequestedServiceSpec, ServiceSettingInput } from "@ployz/sdk";
import { parseServiceSetting } from "@ployz/sdk/config";
import { Schema } from "effect";
import { toErrorMessage } from "#/lib/error-message";

export const NANOS_PER_CPU = 1e9;
export const BYTES_PER_GB = 1e9;

/** The retries `ployz.ts` gives an on-failure policy with none set. */
export const MAX_RETRIES = 10;

const isText = Schema.is(Schema.String);

export const SERVICE_NAME = /^[a-z][a-z0-9-]{0,62}$/u;
export const NAME_RULE = "A name is lowercase letters, digits and hyphens, starting with a letter.";
export const CONFIG_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/u;
/** A hostname as a browser reaches it: lowercase, its labels letters, digits and hyphens, with a dot between them. */
export const HOSTNAME = /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/u;

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** A file's bytes as text, or null when they aren't UTF-8 and only ployz can change them. */
export function configText(content: ReadonlyArray<number>): string | null {
  try {
    return decoder.decode(Uint8Array.from(content));
  } catch {
    return null;
  }
}

export const bytesOf = (text: string) => Array.from(new TextEncoder().encode(text));

/** The port an HTTP check probes when none is set: the domains' port, else PORT, else 8080, as lowering picks it. */
export function defaultPort(spec: Pick<RequestedServiceSpec, "ports" | "container">): string {
  const routed = spec.ports.flatMap((port) => port.mode === "ingress" || port.mode === "ingress_login" ? [port.container_port] : []);
  if (routed.length > 0 && routed.every((port) => port === routed[0])) return String(routed[0]);
  const declared = spec.container.environment["PORT"];
  return isText(declared) && /^\d+$/u.test(declared) ? declared : "8080";
}

const REGION_LABEL = "node.labels.region==";

/** The one region `placement` keeps a Service in, as `Region::required_by` reads it. */
export const keptIn = (placement: Placement) =>
  placement.constraints.find((constraint) => constraint.startsWith(REGION_LABEL))?.slice(REGION_LABEL.length) ?? null;

/** `placement` kept in `region`, as `Region::keep` writes it, or in any region when null. */
export const keepIn = (placement: Placement, region: string | null): Placement => ({
  constraints: [...placement.constraints.filter((constraint) => !constraint.startsWith(REGION_LABEL)), ...(region === null ? [] : [`${REGION_LABEL}${region}`])],
});

/** The message `ployz.ts` refuses `setting` with, or null when it takes it. */
export function refusal(setting: ServiceSettingInput): string | null {
  try {
    parseServiceSetting(setting.field, setting.value);
    return null;
  } catch (error) {
    return toErrorMessage(error, "That value isn't allowed.");
  }
}

/** `words` as one line a shell splits back into the same words. */
export function shellLine(words: ReadonlyArray<string>): string {
  return words.map((word) => /^[\w@%+=:,./-]+$/u.test(word) ? word : `'${word.replaceAll("'", `'\\''`)}'`).join(" ");
}

const seconds = (millis: number | null | undefined) => millis === null || millis === undefined ? "" : String(Math.round(millis / 1000));

/** The seconds a new copy may take to pass, and a pre-deploy command may run, when `ployz.ts` sets none. */
const CHECK_TIMEOUT = 300;
const HOOK_TIMEOUT = 300;

export type CheckKind = "image" | "off" | "http" | "command";
export type CheckDraft = { kind: CheckKind; path: string; port: string; command: string; timeout: string };

/** `check` as the form shows it, with `port` for an HTTP check it doesn't yet have. */
export function checkDraft(check: HealthcheckSpec | null, port: string): CheckDraft {
  const blank = { path: "/", port, command: "", timeout: String(CHECK_TIMEOUT) };
  if (check === null) return { kind: "image", ...blank };
  switch (check.state) {
    case "disabled": return { kind: "off", ...blank };
    case "http": return { ...blank, kind: "http", path: check.path, port: String(check.port), timeout: String(check.timeout_seconds) };
    case "configured": {
      const [form, ...rest] = check.test;
      const command = form === "CMD-SHELL" ? rest[0] ?? "" : shellLine(rest);
      return { ...blank, kind: "command", command, timeout: seconds(check.deadline_millis ?? check.start_period_millis) || String(CHECK_TIMEOUT) };
    }
  }
}

export type Checked<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly why: string };

/**
 * The healthcheck `draft` asks for, or why `ployz.ts` would refuse it. A command check keeps its own test and timings
 * unless the person changed its command; a new one runs in a shell with the timings `ployz.ts` gives one.
 */
export function checkOf(draft: CheckDraft, was: HealthcheckSpec | null, port: string): Checked<HealthcheckSpec | null> {
  if (draft.kind === "image") return { ok: true, value: null };
  if (draft.kind === "off") return { ok: true, value: { state: "disabled" } };
  const timeoutSeconds = Number(draft.timeout === "" ? CHECK_TIMEOUT : draft.timeout);
  if (draft.kind === "http") {
    const path = draft.path.trim();
    const why = refusal({ field: "healthcheck", value: { type: "http", path, port: Number(draft.port), timeoutSeconds } });
    return why === null ? { ok: true, value: { state: "http", path, port: Number(draft.port), timeout_seconds: timeoutSeconds } } : { ok: false, why };
  }
  const line = draft.command.trim();
  const why = refusal({ field: "healthcheck", value: { type: "command", command: line, timeoutSeconds } });
  if (why !== null) return { ok: false, why };
  const kept = was?.state === "configured" ? was : null;
  const same = kept !== null && line === checkDraft(kept, port).command;
  const timings = kept ?? { interval_millis: 10_000, timeout_millis: 5_000, start_interval_millis: 1_000, retries: 3 };
  return { ok: true, value: {
    ...timings, state: "configured", test: same ? kept.test : ["CMD-SHELL", line], start_period_millis: timeoutSeconds * 1000, deadline_millis: timeoutSeconds * 1000,
  } };
}

export type HookDraft = { line: string; timeout: string };

/** A pre-deploy command as the form shows it: what `/bin/sh -c` runs, else its words as one shell line. */
export function hookDraft(hook: PreDeployHook | null): HookDraft {
  if (hook === null) return { line: "", timeout: String(HOOK_TIMEOUT) };
  const { command } = hook;
  const line = command.length === 3 && command[0] === "/bin/sh" && command[1] === "-c" ? command[2] ?? "" : shellLine(command);
  return { line, timeout: seconds(hook.timeout_millis) || String(HOOK_TIMEOUT) };
}

/** The pre-deploy hook `draft` asks for, or why `ployz.ts` would refuse it. Its command is kept unless the person changed it. */
export function hookOf(draft: HookDraft, was: PreDeployHook | null): Checked<PreDeployHook | null> {
  const line = draft.line.trim();
  if (line === "") return { ok: true, value: null };
  const timeout = Number(draft.timeout === "" ? HOOK_TIMEOUT : draft.timeout);
  const why = refusal({ field: "preDeployCommand", value: line }) ?? refusal({ field: "preDeployTimeout", value: timeout });
  if (why !== null) return { ok: false, why };
  const same = was !== null && line === hookDraft(was).line;
  return { ok: true, value: {
    environment: {}, privileged: null, user: null, ...was,
    command: same ? was.command : ["/bin/sh", "-c", line], timeout_millis: timeout * 1000,
  } };
}

/** `replicas`, counted by region, with `count` copies in `region`. */
export function regionCount(replicas: PatchReplicas, region: string, count: number): Checked<PatchReplicas> {
  if (!Number.isInteger(count) || count < 1) return { ok: false, why: "A region runs at least one copy." };
  const regions = { ...replicas.regions, [region]: count };
  const total = Object.values(regions).reduce((sum, each) => sum + each, 0);
  const why = refusal({ field: "replicas", value: total });
  return why === null ? { ok: true, value: { ...replicas, mode: { mode: "replicated", replicas: total }, regions } } : { ok: false, why };
}

/** One copy of `image` as a new Service named `name`, every other setting its default, as `ployz service add` stages one. */
export function newService(name: string, image: string): Checked<RequestedServiceSpec> {
  const why = refusal({ field: "imageReference", value: image });
  if (why !== null) return { ok: false, why };
  // SAFETY: the Servers fill every field left out with its default.
  return { ok: true, value: { name, mode: { mode: "replicated", replicas: 1 }, container: { image, pull_policy: "missing" } } as RequestedServiceSpec };
}
