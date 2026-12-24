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

function portChanges(from: ReadonlyArray<PortPublication>, to: ReadonlyArray<PortPublication>): Words[] {
  const byName = (ports: ReadonlyArray<PortPublication>) => new Map(ports.map((port) => [JSON.stringify(portName(port)), port]));
  const [was, now] = [byName(from), byName(to)];
  const added = [...now].flatMap(([name, port]): Words[] => {
    const before = was.get(name);
    if (JSON.stringify(before) === JSON.stringify(port)) return [];
    const login = port.mode === "ingress_login" ? " behind a login" : before?.mode === "ingress_login" ? " without its login" : "";
    const inside = before !== undefined && before.container_port !== port.container_port ? ` to port ${port.container_port}` : "";
    return [[...portName(port), said(login + inside || (before === undefined ? "" : " settings"))]];
  });
  const removed = [...was].flatMap(([name, port]): Words[] => now.has(name) ? [] : [[...portName(port), said(" removed")]]);
  return added.length + removed.length > 0 ? [...added, ...removed] : [[said("ports")]];
}

const reachesDevices = ({ devices, device_reservations }: ContainerResources) => JSON.stringify([devices, device_reservations]);
const resources = (from: ContainerResources | null, to: ContainerResources) =>
  said(reachesDevices(to) === (from === null ? "[[],[]]" : reachesDevices(from)) ? "resource limits" : "access to the server's devices");

const IDENTITY = "whose secrets it reads";
const MOUNTS = "where its config files go";

/** Each kind of change `edits` holds, in a person's words. */
function editChanges(edits: ReadonlyArray<PatchEdit>): Words[] {
  const variables = edits.flatMap((edit) => "var" in edit ? [{ name: edit.var.key, gone: edit.var.to === null }] : []);
  const files = edits.flatMap((edit) => "config" in edit ? [{ name: edit.config.name, gone: edit.config.to === null }] : []);
  // A Service's first secret brings its identity along. One of another Service gets a warning of its own.
  const bringsIdentity = edits.some((edit) => "var" in edit && holdsSecret(edit.var.to));
  return [
    ...edits.flatMap((edit): Words[] => {
      if ("var" in edit || "config" in edit) return [];
      if ("image" in edit) return [imageChange(edit.image.from, edit.image.to)];
      if ("replicas" in edit) return [[copies(edit.replicas.to)]];
      if ("ports" in edit) return portChanges(edit.ports.from, edit.ports.to);
      if ("resources" in edit) return [[resources(edit.resources.from, edit.resources.to)]];
      if ("sealed_identity" in edit) return bringsIdentity ? [] : [[said(IDENTITY)]];
      if ("config_mounts" in edit) return [[said(MOUNTS)]];
      const [field = "setting"] = Object.keys(edit);
      return [[said(Object.entries(FIELD_NAMES).find(([name]) => name === field)?.[1] ?? field.replaceAll("_", " "))]];
    }),
    ...counted("variable", variables),
    ...counted("config file", files),
  ];
}

type SpecField = Exclude<keyof RequestedServiceSpec | keyof ServiceContainerSpec, "name" | "container" | "image">;

/** What each setting of a new Service says in its summary, by the first part of the signed field's path. */
const NEW_FIELDS = {
  mode: (spec) => [[copies(spec)]],
  regions: (spec) => [[copies(spec)]],
  rows: (spec) => [[copies(spec)]],
  placement: "placement",
  preferences: "placement",
  ports: (spec) => portChanges([], spec.ports),
  volumes: ({ volumes }) => volumes.map(({ source }) => source.kind === "bind"
    ? [said("the server's "), value(source.machine_path)] : source.kind === "tmpfs" ? [said("temporary storage")] : [said("volume "), value(source.name)]),
  // Each is the mount of a volume named beside it.
  mounts: () => [],
  configs: ({ configs }) => counted("config file", configs.map(({ name }) => ({ name, gone: false }))),
  config_mounts: () => [],
  environment: ({ container }) => counted("variable", Object.keys(container.environment).map((name) => ({ name, gone: false }))),
  sealed_identity: ({ container }) => Object.values(container.environment).some(holdsSecret) ? [] : [[said(IDENTITY)]],
  resources: ({ container }) => [[resources(null, container.resources)]],
  pre_deploy: FIELD_NAMES.pre_deploy,
  update: FIELD_NAMES.update,
  command: FIELD_NAMES.command,
  entrypoint: FIELD_NAMES.entrypoint,
  healthcheck: FIELD_NAMES.healthcheck,
  restart: FIELD_NAMES.restart,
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
} satisfies Record<SpecField, string | ((spec: RequestedServiceSpec) => ReadonlyArray<Words>)>;

const isSpecField = (field: string): field is SpecField => Object.hasOwn(NEW_FIELDS, field);

function newChanges(spec: RequestedServiceSpec, lines: ReadonlyArray<SignedLine>): Words[] {
  const fields = new Set(lines.flatMap((line) => line.kind === "field" && line.service.state === "new" && line.service.name === spec.name
    ? [line.field.replace(/^container\./u, "").split(".")[0] ?? line.field] : []));
  fields.delete("image");
  const changes = [...fields].flatMap((field): ReadonlyArray<Words> => {
    const words = isSpecField(field) ? NEW_FIELDS[field] : field.replaceAll("_", " ");
    return words instanceof Function ? words(spec) : [[said(words)]];
  });
  const distinct = new Map(changes.map((words) => [JSON.stringify(words), words]));
  return [[said("new")], [value(imageName(spec.container.image))], ...distinct.values()];
}

/** One line for each Service `patch` changes. `lines` are what the passkey signs for it. */
export const summarizeDeploy = (patch: Patch, lines: ReadonlyArray<SignedLine>): ServiceSummary[] => [
  ...Object.entries(patch.services ?? {}).map(([key, change]) => "remove" in change
    ? { key, service: change.remove.name, removed: true, changes: [[said("removed")]] }
    : { key, service: change.edit.name, removed: false, changes: editChanges(change.edit.edits) }),
  ...(patch.new ?? []).map((spec) => ({ key: `new:${spec.name}`, service: spec.name, removed: false, changes: newChanges(spec, lines) })),
];

const SOME = 2;
const secretNames = (keys: ReadonlyArray<string>, otherwise: string): Words =>
  keys.length === 0 || keys.length > SOME ? [said(otherwise)] : keys.flatMap((key, index) => [...(index === 0 ? [] : [said(" and ")]), value(key)]);

/** Each secret of another Service a change hands over, in one sentence. `silent` names the Servers that didn't answer. */
export function secretWarnings(patch: Patch, lines: ReadonlyArray<SignedLine>, silent: ReadonlyArray<string>): Words[] {
  const starting = new Set((patch.new ?? []).map(({ name }) => name));
  const sentences = lines.flatMap((line): Words[] => {
    const reads = (...rest: ReadonlyArray<Piece>): Words[] => [[said(`${line.service.name} will be able to read `), ...rest]];
    switch (line.kind) {
      case "field":
      case "removed":
        return [];
      case "opens":
        return reads(said(`${line.owner}'s `), ...secretNames(line.keys, "secrets"), said("."));
      case "reads":
        // Both start in this deploy, as a template's do: no secret here is older than it.
        return starting.has(line.owner) ? [] : reads(said(`${line.owner}'s `), ...secretNames(line.keys, `${line.keys.length} secrets`), said("."));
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
    // An undecoded row beside the one it last read is only stale. Alone, it may be any Service's copy.
    if (undecoded("container").some((key) => !copies.some(({ container_id }) => container_id === key))) return [];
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
