import type { EnvValue, Patch, ResolvedServiceSpec } from "@ployz/sdk";
import { stagePatch } from "@ployz/sdk/config";
import { Schema } from "effect";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { type Intent, liveServices, resolveIntent } from "#/modules/drafts/live-edits";
import type { ImportSkip } from "#/modules/drafts/tables";

const SealedValue = Schema.Struct({
  sealed: Schema.String,
  scope: Schema.Union([Schema.Literal("shared"), Schema.Struct({ service: Schema.String })]),
  key: Schema.String,
});

/** A Sealed value as the Config Store kept it: for one Environment's Sealing Key, or an older form ployz can't open. */
const ClientSealed = Schema.Struct({ sealedFor: Schema.String, value: SealedValue });

const Literal = Schema.Struct({ kind: Schema.Literal("literal"), value: Schema.String });
const Secret = Schema.Struct({ kind: Schema.Literal("secret"), encryptedValue: Schema.optional(Schema.NullOr(ClientSealed)) });
/** Templates, secrets awaiting a value or in the older form, and kinds a later Store added: none carries. */
const OtherValue = Schema.Struct({ kind: Schema.String });

const Variable = Schema.Struct({ key: Schema.String, value: Schema.Union([Literal, Secret, OtherValue]) });

const Source = Schema.Struct({ type: Schema.String, image: Schema.optional(Schema.String) });

/** The parts of a Config Store service the import reads; any other field stays in the archive and is reported. */
const WorkingService = Schema.Struct({
  id: Schema.String,
  lineageId: Schema.String,
  config: Schema.Struct({
    privateDns: Schema.optional(Schema.String),
    source: Schema.optional(Source),
    startCommand: Schema.optional(Schema.Unknown),
    replicas: Schema.optional(Schema.Unknown),
  }),
  variables: Schema.optional(Schema.Array(Variable)),
});

/** A Config Store Environment's working document, or a saved revision of it: the same type. */
export const Working = Schema.Struct({ services: Schema.Array(WorkingService) });
export type Working = typeof Working.Type;
type WorkingService = typeof WorkingService.Type;

const isLiteral = Schema.is(Literal);
const isSecret = Schema.is(Secret);
const isCommand = Schema.is(Schema.Array(Schema.String));
const isCount = Schema.is(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)));

type Carried = { readonly to: EnvValue | null } | { readonly why: string };

/**
 * A Sealed variable the Servers can open as it was sealed: its ciphertext, unopened, for the Environment and Service
 * the running copies already carry. Anything else would reach the Server as a value it can't open.
 */
const sealedVariable = (key: string, encrypted: typeof ClientSealed.Type | null | undefined, service: WorkingService, live: ResolvedServiceSpec | undefined): Carried => {
  if (encrypted === null || encrypted === undefined || encrypted.value.key !== key) {
    return { why: "its secret has no value ployz can carry; set it again with ployz set --secret" };
  }
  const identity = live?.container.sealed_identity;
  if (identity === undefined || identity.environment !== encrypted.sealedFor || identity.service !== service.id) {
    return { why: "its secret was sealed for another Service; set it again with ployz set --secret" };
  }
  return { to: encrypted.value };
};

/** `key`'s value in `service` as a Patch carries it, null when the draft unsets it. */
const variableOf = (key: string, service: WorkingService, live: ResolvedServiceSpec | undefined): Carried => {
  const variable = (service.variables ?? []).find((candidate) => candidate.key === key);
  if (variable === undefined) return { to: null };
  if (isLiteral(variable.value)) return { to: variable.value.value };
  if (isSecret(variable.value)) return sealedVariable(key, variable.value.encryptedValue, service, live);
  if (variable.value.kind === "secret") return { why: "its secret has no value ployz can carry; set it again with ployz set --secret" };
  return { why: "it refers to other values; set it again with ployz set" };
};

const NO_SETTING = "ployz has no draft setting for it yet; set it again with ployz";

const stagedWith = (patch: Patch, action: StageAction): { patch: Patch } | { why: string } => {
  try {
    return { patch: stagePatch(patch, action) };
  } catch (error) {
    return { why: `ployz can't read what the Config Store kept: ${error instanceof Error ? error.message : String(error)}` };
  }
};

type Planned = { readonly intent: Intent } | { readonly why: string };
const why = (reason: string): Planned => ({ why: reason });

/** What one staged setting of a Service the draft keeps becomes, or why it can't. */
const intentOf = (name: string, setting: string, service: WorkingService, live: ResolvedServiceSpec | undefined): Planned => {
  const { config } = service;
  switch (setting) {
    case "node":
      return why("a Service never deployed; add it again with ployz service add");
    case "source":
      return config.source?.type === "image" && config.source.image !== undefined
        ? { intent: { service: name, set: "image", to: config.source.image } }
        : why("it builds from source; ployz deploys only an image");
    case "startCommand":
      return isCommand(config.startCommand)
        ? { intent: { service: name, set: "command", to: config.startCommand } }
        : why("a start command line; set it again with ployz set");
    case "replicas":
      return isCount(config.replicas)
        ? { intent: { service: name, set: "replicas", to: config.replicas } }
        : why("it places copies per region; set it again with ployz set");
  }
  if (!/^env\.[^.]+$/u.test(setting)) return why(NO_SETTING);
  const key = setting.slice("env.".length);
  const carried = variableOf(key, service, live);
  return "why" in carried ? carried : { intent: { service: name, set: "var", key, to: carried.to } };
};

/**
 * A Config Store draft as the Patch it makes against what the Servers run now. `staged` names the settings the
 * draft changed, as `{lineage}:{setting}`; `names` the last name each lineage had, for a Service the draft removed.
 * Each `from` is the Servers' live value, the one a Patch lands on: the Store's own record of what it deployed wasn't
 * kept. A setting with no Patch field, or no Server running its Service, is skipped and says why.
 */
export const convertArchivedDraft = (
  namespace: string,
  working: Working,
  staged: ReadonlyArray<string>,
  specs: ReadonlyArray<ResolvedServiceSpec>,
  names: ReadonlyMap<string, string>,
) => {
  const services = new Map(working.services.map((service) => [service.lineageId, service]));
  const live = liveServices(specs);
  let patch: Patch = { namespace };
  const skipped: ImportSkip[] = [];
  for (const key of [...staged].sort()) {
    const split = key.indexOf(":");
    const lineage = split < 0 ? "" : key.slice(0, split);
    const setting = split < 0 ? key : key.slice(split + 1);
    const service = services.get(lineage);
    const name = service === undefined ? names.get(lineage) ?? null : service.config.privateDns ?? null;
    if (name === null) {
      skipped.push({ service: null, setting, why: split < 0 ? NO_SETTING : "it isn't a Service ployz can name; set it again with ployz" });
      continue;
    }
    const found = live.get(name);
    const planned: Planned = service === undefined
      ? setting === "node" ? { intent: { service: name, set: "remove" } } : why("the draft removed this Service")
      : intentOf(name, setting, service, found === undefined || found === "ambiguous" ? undefined : found.spec);
    const resolved = "why" in planned ? { ok: false, why: planned.why } as const : resolveIntent(live, planned.intent);
    if (!resolved.ok) {
      skipped.push({ service: name, setting, why: resolved.why });
      continue;
    }
    // A value no ployz parser reads, such as a cut ciphertext, skips its setting and nothing else.
    const staged = stagedWith(patch, resolved.action);
    if ("why" in staged) skipped.push({ service: name, setting, why: staged.why });
    else patch = staged.patch;
  }
  return { patch, skipped };
};
