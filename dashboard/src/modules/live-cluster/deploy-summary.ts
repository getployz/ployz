/**
 * A Deploy as a person reads it in two seconds: one line per Service naming every kind of change, and a sentence for
 * each secret of another Service it hands over. The signed lines themselves are under Details.
 */
import type { ContainerResources, Patch, PatchEdit, PatchReplicas, PortPublication, RequestedServiceSpec, RowKind, RowOp, ServiceContainerSpec, SignedLine } from "@ployz/sdk";
import { FIELD_NAMES, holdsSecret, type Piece, plain } from "#/modules/drafts/patch-summary";

type Words = ReadonlyArray<Piece>;
export type ServiceSummary = { readonly key: string; readonly service: string; readonly removed: boolean; readonly changes: ReadonlyArray<Words> };

const said = (text: string): Piece => ({ kind: "said", text });
const value = (text: string): Piece => ({ kind: "text", text: plain(text) });

function grouped<Item>(items: ReadonlyArray<Item>, nameOf: (item: Item) => string) {
  const groups = new Map<string, Item[]>();
  for (const item of items) groups.set(nameOf(item), [...groups.get(nameOf(item)) ?? [], item]);
  return groups;
}

const listed = (names: ReadonlyArray<string>) => new Intl.ListFormat("en").format(names);

/** `image` without its digest: its name, and its tag or what stands for one. */
function imageParts(image: string) {
  const [reference = image, digest] = image.split("@");
  const colon = reference.lastIndexOf(":");
  const tagged = colon > reference.lastIndexOf("/");
  return { name: tagged ? reference.slice(0, colon) : reference, tag: tagged ? reference.slice(colon + 1) : digest === undefined ? "latest" : "untagged" };
}

const imageName = (image: string) => Object.values(imageParts(image)).join(" ");

function imageChange(from: string, to: string): Words {
  const [was, now] = [imageParts(from), imageParts(to)];
  if (was.name !== now.name) return [value(`${imageName(from)} → ${imageName(to)}`)];
  return was.tag === now.tag ? [value(imageName(to)), said(", another build")] : [value(`${imageName(from)} → ${now.tag}`)];
}

function copies({ mode, regions, rows }: PatchReplicas): Piece {
  const split = Object.keys(regions ?? {}).length > 0 || (rows ?? []).length > 0;
  if (mode.mode === "global") return said("a copy on every server");
  return said(`${mode.replicas} ${mode.replicas === 1 ? "copy" : "copies"}${split ? ", split by region" : ""}`);
}

/** Each named thing of one kind, counted once there is more than one. */
const counted = (kind: string, names: ReadonlyArray<{ readonly name: string; readonly gone: boolean }>): Words[] => {
  const [first, ...more] = names;
  if (first === undefined) return [];
  if (more.length > 0) return [[said(`${names.length} ${kind}s`)]];
  return [[said(`${kind} `), value(first.name), ...(first.gone ? [said(" removed")] : [])]];
};

const portName = (port: PortPublication): Words => {
  if (port.mode === "host") return [said(`port ${port.published_port}${port.transport_protocol === "udp" ? " (UDP)" : ""}`)];
  const outside = [80, 443].includes(port.load_balancer_port) ? "" : `:${port.load_balancer_port}`;
  return [said("domain "), value(`${port.hostname}${outside}`)];
};

const behindLogin = (ports: ReadonlyArray<PortPublication>) => ports.every(({ mode }) => mode === "ingress_login");

const openToAll = (port: PortPublication) => port.mode === "host" && (port.bind.kind === "all"
  || (port.bind.kind === "address" ? ["0.0.0.0", "::"].includes(port.bind.address) : port.bind.prefix.endsWith("/0")));

/** Each port that comes, goes or changes, by the name a person reads: one number on two addresses is one name. */
function portChanges(from: ReadonlyArray<PortPublication>, to: ReadonlyArray<PortPublication>): Words[] {
  const byName = (ports: ReadonlyArray<PortPublication>) => grouped(ports, (port) => JSON.stringify(portName(port)));
  const [was, now] = [byName(from), byName(to)];
  const changes = [
    ...[...now].flatMap(([name, ports]): Words[] => {
      const before = was.get(name);
      const [port] = ports;
      if (port === undefined || JSON.stringify(before) === JSON.stringify(ports)) return [];
      if (before === undefined) return [[...portName(port), said(behindLogin(ports) ? " behind a login" : "")]];
      const login = behindLogin(before) === behindLogin(ports) ? "" : behindLogin(ports) ? " behind a login" : " without its login";
      const inside = ports.length === 1 && before.some(({ container_port }) => container_port !== port.container_port) ? ` to port ${port.container_port}` : "";
      const open = ports.some(openToAll) && !before.some(openToAll) ? " open to every address" : "";
      return [[...portName(port), said(login + inside + open || " settings")]];
    }),
    ...[...was].flatMap(([name, [port]]): Words[] => port === undefined || now.has(name) ? [] : [[...portName(port), said(" removed")]]),
  ];
  return changes.length > 0 ? changes : [[said("ports")]];
}

/** Each thing of the server's a Service can use. A reservation is one whole. */
const deviceGrants = ({ devices, device_reservations }: ContainerResources) => new Set([
  ...devices.flatMap(({ machine_path, cgroup_permissions }) => [...cgroup_permissions].map((permission) => `${permission} ${machine_path}`)),
  ...device_reservations.map((reservation) => JSON.stringify(reservation)),
]);

const DEVICES = "access to the server's devices";

function deviceChange(from: ContainerResources | null, to: ContainerResources): string {
  const [was, now] = [from === null ? new Set<string>() : deviceGrants(from), deviceGrants(to)];
  if (now.size === 0) return `${DEVICES} removed`;
  if (was.size === 0) return DEVICES;
  const [given, taken] = [[...now].some((grant) => !was.has(grant)), [...was].some((grant) => !now.has(grant))];
  return given === taken ? `different ${DEVICES}` : `${given ? "more" : "less"} ${DEVICES}`;
}

const LIMITS = ["cpu_nanos", "memory_bytes", "memory_reservation_bytes", "shared_memory_bytes", "ulimits"];
const IDENTITY = "whose secrets it reads";
const MOUNTS = "where its config files go";

type FieldLine = Extract<SignedLine, { kind: "field" }>;
/** A signed line's setting by the spec's name for it, and the part of it that differs. */
type Signed = { readonly setting: string; readonly part: string; readonly line: FieldLine };

/** What the Patch says of one Service, to word its signed lines better than their text alone does. */
type Staged = {
  readonly isNew: boolean;
  readonly image?: { readonly from: string | null; readonly to: string };
  readonly replicas?: PatchReplicas;
  readonly ports?: { readonly from: ReadonlyArray<PortPublication>; readonly to: ReadonlyArray<PortPublication> };
  readonly resources?: { readonly from: ContainerResources | null; readonly to: ContainerResources };
  readonly volumes: RequestedServiceSpec["volumes"];
  readonly configs: RequestedServiceSpec["configs"];
  /** Whether it had no identity and gets a secret, which brings its own. */
  readonly firstSecret: () => boolean;
  /** The signed field of each variable and config file an edit sets, and of each it unsets. */
  readonly keeps: ReadonlySet<string>;
  readonly unsets: ReadonlySet<string>;
};

const NOTHING_NAMED = { volumes: [], configs: [], keeps: new Set<string>(), unsets: new Set<string>() };

function ofEdits(edits: ReadonlyArray<PatchEdit>): Staged {
  const named = edits.flatMap((edit) => {
    if ("var" in edit) return [{ field: `env.${edit.var.key}`, kept: edit.var.to !== null }];
    return "config" in edit ? [{ field: `configs.${edit.config.name}`, kept: edit.config.to !== null }] : [];
  });
  const identity = edits.flatMap((edit) => "sealed_identity" in edit ? [edit.sealed_identity] : []);
  return edits.reduce<Staged>((staged, edit) => {
    if ("image" in edit) return { ...staged, image: edit.image };
    if ("replicas" in edit) return { ...staged, replicas: edit.replicas.to };
    if ("ports" in edit) return { ...staged, ports: edit.ports };
    return "resources" in edit ? { ...staged, resources: edit.resources } : staged;
  }, {
    ...NOTHING_NAMED,
    isNew: false,
    firstSecret: () => identity.some(({ from }) => from === null) && edits.some((edit) => "var" in edit && holdsSecret(edit.var.to)),
    keeps: new Set(named.flatMap(({ field, kept }) => kept ? [field] : [])),
    unsets: new Set(named.flatMap(({ field, kept }) => kept ? [] : [field])),
  });
}

const ofNew = (spec: RequestedServiceSpec): Staged => ({
  ...NOTHING_NAMED,
  isNew: true,
  image: { from: null, to: spec.container.image },
  replicas: spec,
  ports: { from: [], to: spec.ports },
  resources: { from: null, to: spec.container.resources },
  volumes: spec.volumes,
  configs: spec.configs,
  firstSecret: () => Object.values(spec.container.environment).some(holdsSecret),
});

/** The setting at `field`: an edit's line names it as `ployz diff` does, a new Service's by its path in the spec. */
function signed(line: FieldLine): Signed {
  const path = line.field.replace(/^container\./u, "");
  const shown = Object.entries(FIELD_NAMES).find(([, name]) => path === name || path.startsWith(`${name}.`));
  const [setting, name] = shown ?? [path.split(".", 1)[0] ?? path, path.split(".", 1)[0] ?? path];
  return { setting, part: path.slice(name.length + 1), line };
}

/** Whether `line` unsets its value. A value can read "-" too, so the edit decides when it is found. */
const unset = ({ field, to }: FieldLine, { keeps, unsets }: Staged) => unsets.has(field) || (to === "-" && !keeps.has(field));

const hiddenAddress = ({ hidden_host, to }: FieldLine) => hidden_host === undefined ? ""
  : hidden_host === "secret" && to.includes("(host: ") ? " (its address may be hidden)" : " (its address is hidden)";

/** Each named thing a running Service's lines change, with one that hides an address apart from the count. */
function namedChanges(kind: string, lines: ReadonlyArray<Signed>, staged: Staged): Words[] {
  const [hides, plainly] = [lines.filter(({ line }) => hiddenAddress(line) !== ""), lines.filter(({ line }) => hiddenAddress(line) === "")];
  return [
    ...counted(kind, plainly.map(({ part, line }) => ({ name: part, gone: unset(line, staged) }))),
    ...hides.map(({ part, line }) => [said(`${kind} `), value(part), said(hiddenAddress(line))]),
  ];
}

/** The variables signed. Only a running Service's had an address that a secret can hide. */
function variables(lines: ReadonlyArray<Signed>, staged: Staged): Words[] {
  return staged.isNew ? counted("variable", lines.map(({ part }) => ({ name: part, gone: false }))) : namedChanges("variable", lines, staged);
}

function configFiles(lines: ReadonlyArray<Signed>, staged: Staged): Words[] {
  if (!staged.isNew) return namedChanges("config file", lines, staged);
  const files = new Set(lines.map(({ part }) => part.split(".", 1)[0] ?? part));
  return counted("config file", [...files].map((index) => ({ name: staged.configs[Number(index)]?.name ?? index, gone: false })));
}

/** The count signed: what is staged, or the one for copies that disagree on it, which no edit holds. */
function replicaChanges(lines: ReadonlyArray<Signed>, { replicas }: Staged): Words[] {
  if (replicas !== undefined) return [[copies(replicas)]];
  const count = lines.find(({ part }) => part === "mode.replicas")?.line.to;
  if (count === undefined) return [[said("copies")]];
  const split = lines.some(({ part }) => /^(?:regions|rows)\./u.test(part));
  return [[said(`${count} ${count === "1" ? "copy" : "copies"}${split ? ", split by region" : ""}`)]];
}

function resourceChanges(lines: ReadonlyArray<Signed>, { resources }: Staged): Words[] {
  const parts = new Set(lines.map(({ part }) => part.split(".", 1)[0] ?? part));
  return [...parts].map((part) => {
    if (LIMITS.includes(part)) return [said("resource limits")];
    if (part !== "devices" && part !== "device_reservations") return [said(part.replaceAll("_", " "))];
    return [said(resources === undefined ? DEVICES : deviceChange(resources.from, resources.to))];
  });
}

const volumeNames = ({ volumes }: Staged): Words[] => volumes.map(({ source }) => source.kind === "bind"
  ? [said("the server's "), value(source.machine_path)] : source.kind === "tmpfs" ? [said("temporary storage")] : [said("volume "), value(source.name)]);

type EditKind = PatchEdit extends infer Edit ? Edit extends unknown ? keyof Edit : never : never;
type SpecField = Exclude<keyof RequestedServiceSpec | keyof ServiceContainerSpec, "name" | "container">;
type Setting = SpecField | Exclude<EditKind, "var" | "config"> | "env";
type Phrases = (lines: ReadonlyArray<Signed>, staged: Staged, settings: ReadonlySet<string>) => ReadonlyArray<Words>;

/** What each setting says in its Service's line. A setting missing here says its own name. */
const SETTINGS = {
  image: (_lines, { image }) => [image === undefined ? [said("image")] : image.from === null ? [value(imageName(image.to))] : imageChange(image.from, image.to)],
  mode: replicaChanges,
  regions: replicaChanges,
  rows: replicaChanges,
  replicas: replicaChanges,
  placement: "placement",
  preferences: "placement",
  ports: (_lines, { ports }) => ports === undefined ? [[said("ports")]] : portChanges(ports.from, ports.to),
  volumes: (_lines, staged) => volumeNames(staged),
  mounts: (_lines, _staged, settings) => settings.has("volumes") ? [] : [[said("where its volumes go")]],
  configs: configFiles,
  config_mounts: (_lines, { isNew }, settings) => isNew && settings.has("configs") ? [] : [[said(MOUNTS)]],
  env: variables,
  environment: variables,
  sealed_identity: (_lines, { firstSecret }, settings) => (settings.has("env") || settings.has("environment")) && firstSecret() ? [] : [[said(IDENTITY)]],
  resources: resourceChanges,
  pre_deploy: FIELD_NAMES.pre_deploy,
  update: FIELD_NAMES.update,
  command: FIELD_NAMES.command,
  entrypoint: FIELD_NAMES.entrypoint,
  healthcheck: FIELD_NAMES.healthcheck,
  restart: FIELD_NAMES.restart,
  stop_timeout: FIELD_NAMES.stop_timeout,
  stop_timeout_secs: FIELD_NAMES.stop_timeout,
  stop_signal: FIELD_NAMES.stop_signal,
  privileged: "full control of its server",
  cap_add: "extra system privileges",
  cap_drop: "dropped system privileges",
  pid_mode: "access to other processes",
  sysctls: "kernel settings",
  labels: "Docker labels",
  network: "network",
  shared_writes: "writing one volume from several copies",
  hostname: "hostname",
  extra_hosts: "extra hosts",
  pull_policy: "image pull policy",
  init: "init process",
  user: "user",
  working_directory: "working directory",
  tty: "terminal",
  open_stdin: "terminal",
} satisfies Record<Setting, string | Phrases>;

const isSetting = (setting: string): setting is Setting => Object.hasOwn(SETTINGS, setting);
const ownName = (setting: string): Words => [said(setting.replaceAll("_", " "))];

/** Settings a running Service's line counts, last in it. */
const COUNTED = ["env", "configs"];

/** Each kind of change `lines` sign for one Service, in a person's words. */
function changesIn(lines: ReadonlyArray<SignedLine>, staged: Staged): Words[] {
  const bySetting = grouped(lines.flatMap((line) => line.kind === "field" ? [signed(line)] : []), ({ setting }) => setting);
  const settings = new Set(bySetting.keys());
  const ordered = [...bySetting].sort(([left], [right]) => staged.isNew
    ? Number(right === "image") - Number(left === "image") : COUNTED.indexOf(left) - COUNTED.indexOf(right));
  const changes = ordered.flatMap(([setting, of]): ReadonlyArray<Words> => {
    const words: string | Phrases | undefined = isSetting(setting) ? SETTINGS[setting] : undefined;
    if (words === undefined) return [ownName(setting)];
    if (words instanceof Function) return words(of, staged, settings);
    const hides = staged.isNew ? "" : of.map(({ line }) => hiddenAddress(line)).find((note) => note !== "") ?? "";
    return [[said(words + hides)]];
  });
  return [...new Map(changes.map((words) => [JSON.stringify(words), words])).values()];
}

/**
 * One line for each Service `patch` changes, from `lines`, what the passkey signs for it. The Patch only picks nicer
 * words, so a line it holds no edit for, or that no one has named here, still says something.
 */
export function summarizeDeploy(patch: Patch, lines: ReadonlyArray<SignedLine>): ServiceSummary[] {
  const running = Object.entries(patch.services ?? {}).map(([key, change]): ServiceSummary => {
    if ("remove" in change) return { key, service: change.remove.name, removed: true, changes: [[said("removed")]] };
    const own = lines.filter(({ service }) => service.state !== "new" && key.startsWith(service.id));
    return { key, service: change.edit.name, removed: false, changes: changesIn(own, ofEdits(change.edit.edits)) };
  });
  const added = (patch.new ?? []).map((spec): ServiceSummary => {
    const own = lines.filter(({ service }) => service.state === "new" && service.name === spec.name);
    return { key: `new:${spec.name}`, service: spec.name, removed: false, changes: [[said("new")], ...changesIn(own, ofNew(spec))] };
  });
  return [...running, ...added];
}

const SOME = 2;
const secretNames = (keys: ReadonlyArray<string>, otherwise: string): Words =>
  keys.length === 0 || keys.length > SOME ? [said(otherwise)] : keys.flatMap((key, index) => [...(index === 0 ? [] : [said(" and ")]), value(key)]);

/** Each secret of another Service a change hands over, in one sentence. `silent` names the Servers that didn't answer. */
export function secretWarnings(patch: Patch, lines: ReadonlyArray<SignedLine>, silent: ReadonlyArray<string>): Words[] {
  const startsInThisDeploy = (owner: string) => (patch.new ?? []).some(({ name }) => name === owner);
  const sentences = lines.flatMap((line): Words[] => {
    const reads = (...rest: ReadonlyArray<Piece>): Words[] => [[said(`${line.service.name} will be able to read `), ...rest]];
    switch (line.kind) {
      case "field":
      case "removed":
        return [];
      case "opens":
        return reads(said(`${line.owner}'s `), ...secretNames(line.keys, "secrets"), said("."));
      case "reads":
        return startsInThisDeploy(line.owner) ? [] : reads(said(`${line.owner}'s `), ...secretNames(line.keys, `${line.keys.length} secrets`), said("."));
      case "shares":
        return reads(said(`${line.holder}'s `), ...secretNames(line.keys, `${line.keys.length} secrets`), said("."));
      case "foreign":
        return reads(said("another environment's "), ...secretNames(line.keys, "secrets"), said("."));
      case "saved":
      case "unlisted":
        if (line.unanswered) return reads(...secretNames(line.keys, `${line.keys.length} secrets`), said(` that may be another service's: ${listed(silent)} didn't answer.`));
        return line.kind === "saved" ? [] : reads(...secretNames(line.keys, `${line.keys.length} secrets`), said(" that no service on your servers has."));
    }
  });
  return [...new Map(sentences.map((words) => [JSON.stringify(words), words])).values()];
}

/** A silent Server and the Service IDs of the copies it last told the others it holds, or null when none of them knows. */
export type LastKnown = { readonly name: string; readonly held: ReadonlySet<string> | null };

/** What each of `silent` last held by `records`, the rows each Server that answers keeps of every Server. */
export function lastKnown(records: ReadonlyArray<ReadonlyArray<RowOp>>, silent: ReadonlyArray<{ readonly id: string; readonly name: string }>): LastKnown[] {
  const known = records.flatMap((rows) => {
    const puts = rows.flatMap((op) => op.op === "put" ? [op] : []);
    const copies = puts.flatMap((op) => op.kind === "container" ? [op.row] : []);
    const undecoded = (kind: RowKind) => rows.flatMap((op) => op.op === "incomplete" && op.kind === kind ? [op.key] : []);
    const neverRead = undecoded("container").filter((key) => !copies.some(({ container_id }) => container_id === key));
    if (neverRead.length > 0) return [];
    const servers = puts.flatMap((op) => op.kind === "machine" ? [op.row.machine.id] : []).filter((id) => !undecoded("machine").includes(id));
    return [{ copies, servers: new Set<string>([...servers, ...copies.map(({ machine_id }) => machine_id)]) }];
  });
  return silent.map(({ id, name }) => {
    const knowing = known.filter(({ servers }) => servers.has(id));
    const held = knowing.flatMap(({ copies }) => copies.flatMap((copy) => copy.machine_id === id ? [copy.resolved_spec.service_id] : []));
    return { name, held: knowing.length === 0 ? null : new Set<string>(held) };
  });
}

/** The one line on Servers that didn't answer and hold, or may hold, a copy of a Service `patch` changes. */
export function silentServers(patch: Patch, silent: ReadonlyArray<LastKnown>): string | null {
  const changed = Object.entries(patch.services ?? {}).map(([id, change]) => ({ id, name: "remove" in change ? change.remove.name : change.edit.name }));
  const affected = silent.flatMap(({ name, held }) => {
    const services = changed.filter(({ id }) => held === null || held.has(id));
    return services.length === 0 ? [] : [{ name, services, known: held !== null }];
  });
  if (affected.length === 0) return null;
  const services = listed([...new Set(affected.flatMap((server) => server.services.map(({ name }) => name)))]);
  const names = listed(affected.map(({ name }) => name));
  return affected.every(({ known }) => known)
    ? `${names} didn't answer, so ${services} won't change there.`
    : `${names} didn't answer. If ${services} runs there, it won't change.`;
}
