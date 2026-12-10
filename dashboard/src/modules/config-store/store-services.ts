import type { Apply, ConfigCommand, DiffView, DomainRow, EnvironmentRef, EnvironmentView, JsonValue, ProjectListing, ServiceListing, ServiceSettingChange, SettingDefault, SettingRow, SourceKind } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { adjectives, animals, uniqueNamesGenerator } from "unique-names-generator";
import { asRecord } from "#/lib/json";
import { DNS_LABEL_MAX } from "#/utils/dns-name";
import { slugifySegment } from "#/utils/slug";
import { SOURCE_FIELDS } from "./store-branches";
import { replicaCount } from "./volume-sharing";

/** Where a new Service's image comes from. */
export type NewServiceSource =
  | { type: "empty" }
  | { type: "image"; image: string }
  | { type: "git"; repository: string; branch: string | null };

function sourceName(source: NewServiceSource) {
  if (source.type === "git") return source.repository.split("/").at(-1) ?? "";
  if (source.type === "image") return source.image.split("/").at(-1)?.split(/[:@]/)[0] ?? "";
  return randomName();
}

/** Why a name isn't what a Store name must be (a Service's, Volume's, Environment's or Project's): a DNS label. */
export function dnsLabelError(name: string): string | null {
  if (name.length > DNS_LABEL_MAX) return `Use at most ${DNS_LABEL_MAX} characters.`;
  return /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/u.test(name) ? null
    : "Use lowercase letters, digits and hyphens, starting and ending with a letter or digit.";
}

/** A name for something nobody named yet, like `brave-otter`: a DNS label. */
export const randomName = () => uniqueNamesGenerator({ dictionaries: [adjectives, animals], separator: "-", length: 2, style: "lowerCase" });

/**
 * A new Service's name: a DNS label from its repository or image, numbered (`web-2`) when a Service here has it as a
 * name or Private DNS. The Store refuses a name taken meanwhile.
 */
export function newServiceName(source: NewServiceSource, services: readonly ServiceListing[]) {
  return serviceName(sourceName(source), services);
}

/**
 * A new Project's name: its first Service's, from that Service's repository or image, numbered (`nginx-2`) when a
 * Project has it. The Store refuses a name taken meanwhile.
 */
export function newProjectName(source: NewServiceSource & { type: "git" | "image" }, projects: readonly ProjectListing[]) {
  return uniqueName(sourceName(source), projects.map((project) => project.name));
}

/** `wanted` as a new Service's name: numbered when a Service here has it as a name or Private DNS. */
export function serviceName(wanted: string, services: readonly ServiceListing[]) {
  return uniqueName(wanted, services.flatMap((service) => [service.name, service.private_dns]));
}

/**
 * The first of `wanted`, `wanted-2`, `wanted-3`… that is none of `taken`, as a DNS label: the stem is trimmed so the
 * number fits in 63 characters. A `tail` (`-1413`) is kept whole between the stem and the number; one that leaves no
 * room for a stem throws.
 */
export function uniqueName(wanted: string, taken: Iterable<string>, { tail = "" }: { tail?: string } = {}) {
  if (tail.endsWith("-")) throw new Error(`uniqueName: tail ${JSON.stringify(tail)} ends in "-"`);
  const used = new Set(taken);
  const base = slugifySegment(wanted).slice(0, DNS_LABEL_MAX).replace(/-+$/u, "") || "service";
  for (let n = 1; ; n++) {
    const end = `${tail}${n === 1 ? "" : `-${n}`}`;
    const room = DNS_LABEL_MAX - end.length;
    if (room < 1) throw new Error(`uniqueName: tail ${JSON.stringify(tail)} leaves no room for a stem before ${JSON.stringify(end)}`);
    const name = `${base.slice(0, room).replace(/-+$/u, "")}${end}`;
    if (!used.has(name)) return name;
  }
}

/** The command that creates a Service from a source, with the id the caller minted. */
export function createServiceCommand(id: string, environment: EnvironmentRef, name: string, source: NewServiceSource):
  ConfigCommand & { command: "create_service" | "create_git_service" } {
  return source.type === "git"
    ? { command: "create_git_service", id, environment, name, repository: source.repository, branch: source.branch }
    : { command: "create_service", id, environment, name, image: source.type === "image" ? source.image : null };
}

const EMPTY_SETTING_ROWS = new Map<string, SettingRow>();

type CompactSettingsMeta = {
  readonly defaults: readonly SettingDefault[];
  readonly defaultsBySetting: ReadonlyMap<string, SettingDefault>;
  readonly sources: ReadonlyMap<string, SourceKind>;
};

const compactMetaByView = new WeakMap<EnvironmentView, CompactSettingsMeta>();
const expandedRowsByView = new WeakMap<EnvironmentView, Map<string, Map<string, SettingRow>>>();

function defaultValueOf(entry: SettingDefault, service: string, source: SourceKind): JsonValue {
  if (entry.default_is_service_name) return service;
  const override = entry.source_defaults?.[source];
  return override !== undefined ? override : entry.default;
}

/**
 * Attaches `CanvasView.service_defaults` and active Service source kinds to a compact `EnvironmentView`
 * so `serviceSettingRows` expands omitted default rows lazily on demand. Idempotent per view reference.
 */
export function attachCompactDefaults(
  view: EnvironmentView,
  defaults: readonly SettingDefault[],
  services: readonly Pick<ServiceListing, "name" | "source" | "change">[],
): EnvironmentView {
  if (compactMetaByView.has(view) || defaults.length === 0) return view;
  const sources = new Map<string, SourceKind>();
  for (const service of services) {
    if (service.change !== "delete" && !sources.has(service.name)) sources.set(service.name, service.source);
  }
  const defaultsBySetting = new Map(defaults.map((entry) => [entry.setting, entry]));
  compactMetaByView.set(view, { defaults, defaultsBySetting, sources });
  return view;
}

/** Preserves compact setting defaults across a pending overlay copy (`withPendingChanges`). */
export function copyCompactDefaults(from: EnvironmentView, to: EnvironmentView): EnvironmentView {
  const meta = compactMetaByView.get(from);
  if (meta !== undefined) compactMetaByView.set(to, meta);
  return to;
}

/** Default metadata for a `SERVICE.SETTING` path omitted from a compact `EnvironmentView`, if it is a known Service Setting. */
export function compactSettingDefault(view: EnvironmentView, path: string): { readonly default: JsonValue; readonly apply: Apply } | null {
  const meta = compactMetaByView.get(view);
  if (meta === undefined) return null;
  const dot = path.indexOf(".");
  if (dot < 0) return null;
  const service = path.slice(0, dot);
  const setting = path.slice(dot + 1);
  const entry = meta.defaultsBySetting.get(setting);
  if (entry === undefined) return null;
  const source = meta.sources.get(service);
  if (source === undefined) return null;
  if (entry.sources !== undefined && !entry.sources.includes(source)) return null;
  return { default: defaultValueOf(entry, service, source), apply: entry.apply };
}

/** One Service's Setting rows from an Environment view, by Setting name (expanding compact `service_defaults` lazily). */
export function serviceSettingRows(view: EnvironmentView, service: string): Map<string, SettingRow> {
  if (service.includes(".")) {
    const prefix = `${service}.`;
    return new Map(view.settings.flatMap((row) => row.path.startsWith(prefix) ? [[row.path.slice(prefix.length), row] as const] : []));
  }
  const meta = compactMetaByView.get(view);
  if (meta === undefined) return settingRowsByService(view).get(service) ?? EMPTY_SETTING_ROWS;
  let byService = expandedRowsByView.get(view);
  const cached = byService?.get(service);
  if (cached !== undefined) return cached;
  const explicit = settingRowsByService(view).get(service);
  const source = meta.sources.get(service);
  if (source === undefined) return explicit ?? EMPTY_SETTING_ROWS;
  const merged = new Map<string, SettingRow>(explicit);
  for (const entry of meta.defaults) {
    if (merged.has(entry.setting)) continue;
    if (entry.sources !== undefined && !entry.sources.includes(source)) continue;
    const def = defaultValueOf(entry, service, source);
    merged.set(entry.setting, { path: `${service}.${entry.setting}`, value: def, default: def, apply: entry.apply });
  }
  if (byService === undefined) {
    byService = new Map();
    expandedRowsByView.set(view, byService);
  }
  byService.set(service, merged);
  return merged;
}

const rowsByService = new WeakMap<EnvironmentView, Map<string, Map<string, SettingRow>>>();

export function settingRowsByService(view: EnvironmentView): Map<string, Map<string, SettingRow>> {
  const known = rowsByService.get(view);
  if (known) return known;
  const index = new Map<string, Map<string, SettingRow>>();
  for (const row of view.settings) {
    const dot = row.path.indexOf(".");
    if (dot < 0) continue;
    const service = row.path.slice(0, dot);
    let rows = index.get(service);
    if (!rows) {
      rows = new Map();
      index.set(service, rows);
    }
    rows.set(row.path.slice(dot + 1), row);
  }
  rowsByService.set(view, index);
  return index;
}

type ServiceDiffNode = DiffView["changes"][number];

const serviceNodesByDiff = new WeakMap<DiffView, Map<string, ServiceDiffNode>>();
const serviceChangesByDiff = new WeakMap<DiffView, Map<string, Map<string, ServiceSettingChange>>>();
const EMPTY_SERVICE_CHANGES = new Map<string, ServiceSettingChange>();

function serviceNode(diff: DiffView, id: string): ServiceDiffNode | undefined {
  let index = serviceNodesByDiff.get(diff);
  if (!index) {
    index = new Map();
    for (const change of diff.changes) {
      if (change.type === "service" && !index.has(change.id)) index.set(change.id, change);
    }
    serviceNodesByDiff.set(diff, index);
  }
  return index.get(id);
}

/** How many changes the next Deploy makes to one Service: its rows, as Details lists them, a source change being one. */
export const serviceChangeCount = (diff: DiffView, id: string) => serviceNode(diff, id)?.settings.length ?? 0;

/** What the next Deploy changes in one Service, by Setting name (`name` for a rename). */
export function serviceChanges(diff: DiffView, id: string): Map<string, ServiceSettingChange> {
  let byService = serviceChangesByDiff.get(diff);
  const cached = byService?.get(id);
  if (cached !== undefined) return cached;
  const node = serviceNode(diff, id);
  if (!node) return EMPTY_SERVICE_CHANGES;
  const changes = new Map(node.settings.map((row) => [row.path.slice(row.path.indexOf(".") + 1), row]));
  // The source is one change; each field it holds reads as changed where it differs.
  const source = changes.get("source");
  if (source) {
    for (const [name, key] of SOURCE_FIELDS) {
      const part = (value: JsonValue) => {
        const held = asRecord(value)?.[key] ?? null;
        return key === "credentials" ? (held === true ? { secret: true } : null) : held;
      };
      const [before, after] = [part(source.before), part(source.after)];
      if (JSON.stringify(before) !== JSON.stringify(after)) changes.set(name, { ...source, before, after });
    }
  }
  if (!byService) {
    byService = new Map();
    serviceChangesByDiff.set(diff, byService);
  }
  byService.set(id, changes);
  return changes;
}

/** A scalar Setting's value as a field shows it: blank when it has none. */
export function settingText(value: JsonValue | undefined) {
  return value === null || value === undefined ? "" : String(value);
}

/** A Setting as deployed: what the next Deploy changes it from, else what it holds. */
const deployedValue = (row: SettingRow | undefined, change: ServiceSettingChange | undefined) =>
  (change ? change.before : row?.value) ?? row?.default ?? null;

/** The vCPUs a Service's deployed replicas may use together; null when it has no limit or no replicas. */
export function deployedVcpuLimit(rows: ReadonlyMap<string, SettingRow>, changes: ReadonlyMap<string, ServiceSettingChange>) {
  const cpus = Number(settingText(deployedValue(rows.get("cpuLimit"), changes.get("cpuLimit"))));
  const limit = cpus * replicaCount({ value: deployedValue(rows.get("replicas"), changes.get("replicas")), default: null });
  return limit > 0 ? limit : null;
}

/** The pink trail's props for a field whose staged change is `change`: changed, and what is deployed. */
export const changedProps = (change: { before: JsonValue } | undefined, shown: (value: JsonValue) => string = settingText) =>
  ({ isChanged: change !== undefined, baselineValue: change ? shown(change.before) : undefined });

/** A route row's value in a diff, as far as a domain needs it. */
const decodeRoute = Schema.decodeUnknownOption(Schema.Struct({ hostname: Schema.String }));
/** A Service's `managedHostnames` in a diff. */
const decodeManaged = Schema.decodeUnknownOption(Schema.Array(Schema.Struct({
  prefix: Schema.String, targetPort: Schema.NullOr(Schema.Number), login: Schema.optional(Schema.Unknown),
})));

/**
 * Whether the next Deploy changes a domain: a generated one whose prefix or port its Service's `managedHostnames`
 * didn't have, a custom one with the route row whose value before or after has its hostname.
 */
export function domainChanged(changes: ReadonlyMap<string, ServiceSettingChange>, domain: DomainRow) {
  if (domain.kind === "generated") {
    const change = changes.get("managedHostnames");
    if (change === undefined) return false;
    const before = Option.getOrElse(decodeManaged(change.before), () => []);
    const login = (value: JsonValue) =>
      JSON.stringify(Option.getOrElse(decodeManaged(value), () => []).find((managed) => managed.prefix === domain.prefix)?.login ?? null);
    return !before.some((managed) => managed.prefix === domain.prefix && managed.targetPort === domain.port)
      || login(change.before) !== login(change.after);
  }
  const hasHostname = (route: JsonValue) => Option.exists(decodeRoute(route), ({ hostname }) => hostname === domain.hostname);
  return [...changes].some(([setting, change]) => setting.startsWith("routes.") && (hasHostname(change.before) || hasHostname(change.after)));
}
