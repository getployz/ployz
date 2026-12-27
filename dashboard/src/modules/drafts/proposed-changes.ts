/**
 * What an agent may propose, and the Patch it makes of what the Servers run. Each change stages the edit the
 * dashboard's own control would, through the same rules, so a proposal can be nothing a person couldn't stage by hand.
 */
import type { EnvValue, Patch, PatchEdit, RequestedServiceSpec, ResolvedServiceSpec, ServiceId } from "@ployz/sdk";
import { stagePatch, templateTokens } from "@ployz/sdk/config";
import { Schema } from "effect";
import { editOf, liveServices } from "#/modules/drafts/live-edits";
import { isIngress, makePrivate, newDomain, userHeader, withAccess, withDomain } from "#/modules/live-cluster/domain-login";
import { landEdits } from "#/modules/live-cluster/environment-model";
import {
  bytesOf, BYTES_PER_GB, type CheckDraft, CONFIG_NAME, checkDraft, checkOf, type Checked, defaultPort, HOSTNAME, hookDraft, hookOf, keepIn, MAX_RETRIES, NANOS_PER_CPU, newService,
  refusal, regionCount, SERVICE_NAME,
} from "#/modules/live-cluster/settings-values";

const Text = Schema.NonEmptyString;
const service = Text.annotate({ description: "The Service's name." });
const about = <S extends Schema.Top>(schema: S, description: string) => schema.annotate({ description });
const Seconds = Schema.optional(Schema.Int.check(Schema.isGreaterThan(0)));
const isText = Schema.is(Schema.String);

/** `secret` and `volume` are listed so an agent that means to make one learns who can, rather than looking for a way around. */
const Change = Schema.Union([
  Schema.Struct({ service, set: Schema.Literal("add"), to: about(Text, "A new Service running one copy of this image. Later changes in the same call set it up.") }),
  Schema.Struct({ service, set: Schema.Literal("remove") }),
  Schema.Struct({ service, set: Schema.Literal("image"), to: about(Text, "An image reference.") }),
  Schema.Struct({ service, set: Schema.Literal("command"), to: about(Schema.Array(Schema.String), "The start command, one argument each; empty for the image's own.") }),
  Schema.Struct({
    service, set: Schema.Literal("var"), key: about(Text, "The variable's name."),
    to: about(Schema.NullOr(Schema.Union([Schema.String, Schema.Record(Schema.String, Schema.Unknown)])), "Plain text, or null to unset. A sealed value is always refused."),
  }),
  Schema.Struct({ service, set: Schema.Literal("secret"), key: Schema.optional(Schema.String), to: Schema.optional(Schema.Unknown) }).annotate({
    description: "Always refused: a person sets secrets. Never send the value.",
  }),
  Schema.Struct({
    service, set: Schema.Literal("replicas"), to: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)),
    region: about(Schema.optional(Text), "For a Service that counts its copies by region: the region to change."),
  }),
  Schema.Struct({ service, set: Schema.Literal("region"), to: about(Schema.NullOr(Text), "The one region it runs in, or null for any.") }),
  Schema.Struct({
    service, set: Schema.Literal("healthcheck"),
    to: about(Schema.NullOr(Schema.Union([
      Schema.Literal("off"),
      Schema.Struct({ path: Text, port: Schema.optional(Schema.Int), timeout_seconds: Seconds }),
      Schema.Struct({ command: Text, timeout_seconds: Seconds }),
    ])), "An HTTP path, a shell command, off, or null for the image's own."),
  }),
  Schema.Struct({ service, set: Schema.Literal("cpu"), to: about(Schema.NullOr(Schema.Finite), "Most vCPUs each copy may use, or null for no limit.") }),
  Schema.Struct({ service, set: Schema.Literal("memory"), to: about(Schema.NullOr(Schema.Finite), "Most memory each copy may use, in GB, or null for no limit.") }),
  Schema.Struct({
    service, set: Schema.Literal("restart"), to: Schema.Literals(["unless-stopped", "on-failure", "always", "no"]),
    retries: about(Schema.optional(Schema.Int), "For on-failure: how many times."),
  }),
  Schema.Struct({ service, set: Schema.Literal("stop_signal"), to: about(Schema.NullOr(Text), "Such as SIGTERM, or null for automatic.") }),
  Schema.Struct({ service, set: Schema.Literal("stop_grace"), to: about(Schema.NullOr(Schema.Int), "Seconds a copy gets to stop, or null for the default.") }),
  Schema.Struct({
    service, set: Schema.Literal("update_order"),
    to: about(Schema.NullOr(Schema.Literals(["start_first", "stop_first", "rolling"])), "Null for automatic. It deploys only with a change that starts new copies."),
  }),
  Schema.Struct({
    service, set: Schema.Literal("pre_deploy"),
    to: about(Schema.NullOr(Schema.Struct({ command: Text, timeout_seconds: Seconds })), "A shell command run once before new copies start, or null for none."),
  }),
  Schema.Struct({
    service, set: Schema.Literal("config_file"), key: about(Text, "The file's name."),
    to: about(Schema.NullOr(Schema.Struct({ content: Schema.String, mount: Schema.optional(Text) })), "The whole file, and for a new one the absolute path it's mounted at. Null removes it. Never put a secret in it."),
  }),
  Schema.Struct({
    service, set: Schema.Literal("domain"), key: about(Text, "The hostname."),
    to: about(Schema.NullOr(Schema.Int), "The container port it reaches, or null to remove it."),
  }),
  Schema.Struct({
    service, set: Schema.Literal("access"),
    to: about(Schema.Union([
      Schema.Struct({ who: Schema.Literal("anyone") }),
      Schema.Struct({
        who: Schema.Literal("organization"),
        open: about(Schema.optional(Schema.Array(Schema.String)), "Every path open without signing in; leave out to keep them."),
        user_header: about(Schema.optional(Schema.String), "The header that carries the visitor's email; empty for none."),
      }),
    ]), "Who can open its domains."),
  }),
  Schema.Struct({ service, set: Schema.Literal("volume"), key: Schema.optional(Schema.String), to: Schema.optional(Schema.Unknown) }).annotate({
    description: "Always refused: a person adds volumes.",
  }),
]);

export const Changes = Schema.Array(Change).check(Schema.isMinLength(1));
export type Change = typeof Change.Type;
/** The changes that are edits of one Service's settings. */
type Setting = Exclude<Change, { set: "add" | "remove" | "secret" | "volume" }>;

export const secretRefused = (name: string, key: string) =>
  `A secret never passes through an agent or Cloud. Propose the rest without ${key}, and ask a person to set it: in ${name}'s Variables in the dashboard, or with ployz set ${name}.env.${key} --secret`;

/** Whether `text` holds a `${{ service.KEY }}` reference. */
export const namesAnotherService = (text: string) => templateTokens(text).some((token) => token.kind === "ref" && token.service !== null);

/** Why no Service may take `change`, whatever the Servers run, or null. It's said before anything is read. */
const refusedOutright = (change: Change): string | null => {
  switch (change.set) {
    case "secret": return secretRefused(change.service, change.key ?? "KEY");
    case "volume":
      return `A proposal can't give ${change.service} a volume, since it could open data another Service keeps. Ask a person to add ${change.service} with ployz service add --volume, or from a template in the dashboard`;
    case "var": {
      if (change.to === null) return null;
      if (!isText(change.to)) return secretRefused(change.service, change.key);
      return !namesAnotherService(change.to) ? null
        : `${change.key} names another Service's value, which a proposal can't open. Ask a person to set it with ployz set ${change.service}.env.${change.key} --secret`;
    }
    default: return null;
  }
};

export const refusedChanges = (changes: ReadonlyArray<Change>) => numbered(changes.map(refusedOutright));

/** Each problem with the number of the change it's about, or null when there's none. */
const numbered = (problems: ReadonlyArray<string | null>) => {
  const said = problems.flatMap((why, index) => why === null ? [] : [`change ${index + 1}: ${why}`]);
  return said.length === 0 ? null : `${said.join("; ")}.`;
};

const holdsSealed = (value: EnvValue | null | undefined) => {
  if (value === null || value === undefined || isText(value)) return false;
  return "template" in value ? value.template.some((part) => !isText(part)) : true;
};

/** Each variable `patch` changes on a running Service, with the Service it's on. */
const variablesOf = (patch: Patch) => Object.entries(patch.services ?? {}).flatMap(([id, change]) => "remove" in change ? []
  : change.edit.edits.flatMap((edit) => "var" in edit ? [{ ...edit.var, id, service: change.edit.name }] : []));

/** Why `patch` can't be staged on `staged`: it puts plain text over a secret either one names. Null when it doesn't. */
export const plainOverSecret = (patch: Patch, staged: Patch) => {
  const edits = variablesOf(patch);
  const secrets = [...edits, ...variablesOf(staged)].filter(({ from, to }) => holdsSealed(from) || holdsSealed(to));
  const over = edits.find(({ id, key, to }) => to !== null && !holdsSealed(to) && secrets.some((secret) => secret.id === id && secret.key === key));
  return over === undefined ? null : secretRefused(over.service, over.key);
};

type Edits = Checked<ReadonlyArray<PatchEdit>>;
const no = (why: string): Edits => ({ ok: false, why });
const one = (edit: PatchEdit): Edits => ({ ok: true, value: [edit] });

const configEdits = (spec: RequestedServiceSpec, { key: name, to }: Extract<Setting, { set: "config_file" }>): Edits => {
  const from = spec.configs.find((config) => config.name === name)?.content ?? null;
  const mounts = spec.container.config_mounts;
  const mounted = mounts.find((mount) => mount.config_name === name);
  if (to === null) {
    if (from === null) return no(`it has no config file ${name}`);
    const kept = mounts.filter((mount) => mount.config_name !== name);
    return { ok: true, value: [{ config: { name, from, to: null } }, { config_mounts: { from: mounts, to: kept } }] };
  }
  if (!CONFIG_NAME.test(name)) return no("a file name is letters, digits, dots, hyphens and underscores");
  const file: PatchEdit = { config: { name, from, to: bytesOf(to.content) } };
  if (mounted !== undefined) {
    return to.mount === undefined || to.mount === mounted.target ? one(file) : no(`${name} is mounted at ${mounted.target}; remove it to mount it elsewhere`);
  }
  const target = to.mount ?? `/${name}`;
  if (!target.startsWith("/")) return no("mount it at an absolute path, such as /etc/app.toml");
  return { ok: true, value: [file, { config_mounts: { from: mounts, to: [...mounts, { config_name: name, target, uid: null, gid: null, mode: null }] } }] };
};

/** The form a person would fill in to ask for the healthcheck `to`, from the `blank` one. */
const checkAsked = (to: Extract<Setting, { set: "healthcheck" }>["to"], blank: CheckDraft): CheckDraft => {
  if (to === null) return blank;
  if (to === "off") return { ...blank, kind: "off" };
  const timeout = to.timeout_seconds === undefined ? blank.timeout : String(to.timeout_seconds);
  return "path" in to
    ? { ...blank, kind: "http", path: to.path, port: String(to.port ?? blank.port), timeout }
    : { ...blank, kind: "command", command: to.command, timeout };
};

/** The edits `change` makes of `spec`, or why it can't: `running` is each copy the Servers run now, before any change. */
const editsOf = (change: Setting, spec: RequestedServiceSpec, running: ReadonlyArray<ResolvedServiceSpec>, taken: ReadonlySet<string>): Edits => {
  const { container, ports } = spec;
  switch (change.set) {
    case "image": {
      const why = refusal({ field: "imageReference", value: change.to });
      return why === null ? one({ image: { from: container.image, to: change.to } }) : no(why);
    }
    case "var": {
      const { key, to } = change;
      if (to !== null && !isText(to)) return no(secretRefused(change.service, key));
      const holdsSecret = running.some((copy) => holdsSealed(copy.container.environment[key]));
      if (to !== null && holdsSecret) return no(secretRefused(change.service, key));
      return one({ var: { key, from: container.environment[key] ?? null, to } });
    }
    case "replicas": {
      const from = { mode: spec.mode, regions: spec.regions, rows: spec.rows };
      if (spec.mode.mode !== "replicated") return no("it runs a copy on every server");
      if (change.region !== undefined && (spec.rows ?? []).length === 0) {
        if (spec.regions?.[change.region] === undefined) return no(`it doesn't count its copies in ${change.region}`);
        const next = regionCount(from, change.region, change.to);
        return next.ok ? one({ replicas: { from, to: next.value } }) : next;
      }
      if ((spec.rows ?? []).length === 0 && Object.keys(spec.regions ?? {}).length > 0) return no("it counts its copies by region; name one as region");
      const edited = editOf({ service: change.service, set: "replicas", to: change.to }, spec);
      return "why" in edited ? no(edited.why) : one(edited.edit);
    }
    case "command": return one({ command: { from: container.command, to: [...change.to] } });
    case "region": return one({ placement: { from: spec.placement, to: keepIn(spec.placement, change.to) } });
    case "healthcheck": {
      const port = defaultPort(spec);
      const next = checkOf(checkAsked(change.to, checkDraft(null, port)), container.healthcheck, port);
      return next.ok ? one({ healthcheck: { from: container.healthcheck, to: next.value } }) : next;
    }
    case "cpu":
    case "memory": {
      const { to } = change;
      const why = to === null ? null : refusal({ field: change.set === "cpu" ? "cpuLimit" : "memLimit", value: to });
      if (why !== null) return no(why);
      const limit = change.set === "cpu" ? { cpu_nanos: to === null ? null : Math.round(to * NANOS_PER_CPU) } : { memory_bytes: to === null ? null : Math.round(to * BYTES_PER_GB) };
      return one({ resources: { from: container.resources, to: { ...container.resources, ...limit } } });
    }
    case "restart": {
      if (change.to !== "on-failure") {
        return change.retries === undefined ? one({ restart: { from: container.restart, to: { name: change.to } } }) : no("only on-failure takes retries");
      }
      const retries = change.retries ?? MAX_RETRIES;
      const why = refusal({ field: "maxRetries", value: retries });
      return why === null ? one({ restart: { from: container.restart, to: { name: "on-failure", maximum_retry_count: retries } } }) : no(why);
    }
    case "stop_signal": {
      const from = container.stop_signal ?? null;
      if (change.to === null) return one({ stop_signal: { from, to: null } });
      // SAFETY: the parser refuses a signal it doesn't know, which is what this asks it.
      const why = refusal({ field: "stopSignal", value: change.to as "SIGTERM" });
      return why === null ? one({ stop_signal: { from, to: change.to } }) : no(why);
    }
    case "stop_grace": {
      const why = change.to === null ? null : refusal({ field: "stopGracePeriod", value: change.to });
      return why === null ? one({ stop_timeout: { from: container.stop_timeout_secs, to: change.to } }) : no(why);
    }
    case "update_order": return one({ update: { from: spec.update, to: { ...spec.update, order: change.to } } });
    case "pre_deploy": {
      const { to } = change;
      const draft = hookDraft(null);
      const next = hookOf(to === null ? draft : { line: to.command, timeout: String(to.timeout_seconds ?? draft.timeout) }, spec.pre_deploy);
      return next.ok ? one({ pre_deploy: { from: spec.pre_deploy, to: next.value } }) : next;
    }
    case "config_file": return configEdits(spec, change);
    case "domain": {
      const host = change.key.toLowerCase();
      const held = ports.find((port) => isIngress(port) && port.hostname === host);
      if (change.to === null) return held === undefined ? no(`${host} isn't its domain`) : one({ ports: { from: ports, to: withDomain(ports, host, null) } });
      if (!HOSTNAME.test(host)) return no("a domain is lowercase letters, digits and hyphens, with a dot between labels");
      if (change.to < 1 || change.to > 65535) return no("a port is a number from 1 to 65535");
      if (taken.has(host)) return no(`${host} is already in use here`);
      const entry = held !== undefined && isIngress(held) ? { ...held, container_port: change.to } : newDomain(ports, running[0]?.ports ?? [], host, change.to);
      return one({ ports: { from: ports, to: withDomain(ports, host, entry) } });
    }
    case "access": {
      const { to } = change;
      if (!ports.some(isIngress)) return no("it has no domain; add one first");
      if (to.who === "anyone") return one({ ports: { from: ports, to: withAccess(ports, () => null) } });
      const next = withAccess(makePrivate(ports), (login) => {
        const paths = login === null || to.open === undefined ? login : { ...login, open: [...to.open] };
        return to.user_header === undefined ? paths : userHeader(to.user_header.trim())(paths);
      });
      return one({ ports: { from: ports, to: next } });
    }
  }
};

type Held = { readonly id: ServiceId | null; readonly spec: RequestedServiceSpec };

/** `spec` as the dashboard edits it: a running copy's spec, whose settings a Patch reads the same way as a new one's. */
const editable = (spec: ResolvedServiceSpec): RequestedServiceSpec => spec;

/**
 * `changes` as one Patch on the Servers' live `specs`, each on top of the ones before it, or why they can't be. A new
 * Service starts from its image alone, so it has only what these changes give it.
 */
export const proposedPatch = (namespace: string, specs: ReadonlyArray<ResolvedServiceSpec>, changes: ReadonlyArray<Change>): Checked<Patch> => {
  const live = liveServices(specs);
  // SAFETY: each ID is read off a spec the Servers sent.
  const held = new Map<string, Held>([...live].flatMap(([name, found]) => found === "ambiguous" ? [] : [[name, { id: found.serviceId as ServiceId, spec: editable(found.spec) }]]));
  const removed = new Set<string>();
  let patch: Patch = { namespace };
  const apply = (change: Change): string | null => {
    const name = change.service;
    const refused = refusedOutright(change);
    if (refused !== null || change.set === "secret" || change.set === "volume") return refused;
    if (change.set === "add") {
      if (!SERVICE_NAME.test(name)) return "a name is lowercase letters, digits and hyphens, starting with a letter";
      if (live.has(name) || held.has(name)) return `${name} is already a Service here`;
      const spec = newService(name, change.to);
      if (!spec.ok) return spec.why;
      patch = stagePatch(patch, { put_new: { spec: spec.value } });
      const withDefaults = (patch.new ?? []).find((staged) => staged.name === name);
      if (withDefaults !== undefined) held.set(name, { id: null, spec: withDefaults });
      return null;
    }
    if (live.get(name) === "ambiguous") return `${name} runs under two Service IDs`;
    const found = held.get(name);
    if (found === undefined) return `no Server runs ${name}`;
    if (removed.has(name)) return `an earlier change removes ${name}`;
    if (change.set === "remove") {
      if (found.id === null) return `${name} is only added here; leave it out`;
      removed.add(name);
      patch = stagePatch(patch, { remove: { service_id: found.id, name } });
      return null;
    }
    const taken = new Set([...held].flatMap(([other, { spec }]) => other === name ? [] : spec.ports.flatMap((port) => isIngress(port) ? [port.hostname] : [])));
    const running = specs.filter((spec) => spec.service_id === found.id);
    const edits = editsOf(change, found.spec, running, taken);
    if (!edits.ok) return edits.why;
    const spec = landEdits(found.spec, edits.value);
    const { id } = found;
    patch = id === null
      ? stagePatch(patch, { put_new: { spec } })
      : edits.value.reduce<Patch>((staged, edit) => stagePatch(staged, { stage: { service_id: id, name, edit } }), patch);
    held.set(name, { id, spec });
    return null;
  };
  const problem = numbered(changes.map((change) => {
    try {
      return apply(change);
    } catch (error) {
      return error instanceof Error ? error.message.replace(/\.$/u, "") : String(error);
    }
  }));
  return problem === null ? { ok: true, value: patch } : { ok: false, why: problem };
};
