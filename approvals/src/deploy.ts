import type { ContainerObservation, Patch, PatchConflict, PatchVolumes, RequestedServiceSpec, ResolvedServiceSpec, SignedLine, StagedFile } from "@ployz/sdk";
import { patchVolumes } from "@ployz/sdk/authority";
import { overlayPatch, patchTo, placeOf, signedLines, stagedFiles } from "@ployz/sdk/config";
import { Refusal } from "./refusal.ts";
import type { DeployRequest } from "./request.ts";
import { BOTH_UNSET, rowsOf, sealedIn, UNSET, type Detail, type Facts, type FieldLine, type Row } from "./rows.ts";
import { refuseUnknown, secretRow, secretText, type SecretLine } from "./secrets.ts";
import type { Live } from "./servers.ts";
import { lookalike, plain } from "./text.ts";
import { placesOf, unsaid } from "./unsaid.ts";

export type ServiceChange = {
  readonly name: string;
  /** One line: how much changes. */
  readonly summary: string;
  readonly rows: readonly Row[];
};

export type Deploy = {
  readonly namespace: string;
  /** Where it lands, as a person names it. */
  readonly place: string;
  readonly services: readonly ServiceChange[];
  readonly removals: readonly string[];
  /** The Services that run beside them and stay as they are. */
  readonly unchanged: readonly string[];
  /** The specs to sign, each image by digest. */
  readonly specs: readonly RequestedServiceSpec[];
  /** Every line as `ployz deploy` prints it, and each config file whole. */
  readonly exact: readonly string[];
  readonly files: readonly StagedFile[];
};

const DIGEST = /@sha256:[0-9a-f]{64}$/u;
const names = new Intl.ListFormat("en");
const ASK_AGAIN = "Review the change in Ployz Cloud, then ask again.";
const EVERY_SERVER = "Check that every Server is online, then open this request again.";
const ACTIVE = new Set(["running", "paused", "restarting"]);
const isActive = ({ runtime }: ContainerObservation) => ACTIVE.has(runtime.state);

function conflict({ service, kind }: PatchConflict): string {
  const name = plain(service);
  switch (kind.conflict) {
    case "moved": {
      const field = typeof kind.field === "string" ? kind.field.replaceAll("_", " ")
        : "var" in kind.field ? kind.field.var.key : "config" in kind.field ? kind.field.config.name : "a setting";
      return `${name}: ${plain(field)} isn't what the request says it is now.`;
    }
    case "unread": return `${name} may already run on a Server that didn't answer.`;
    case "gone": return `${name}: no Server runs it.`;
    case "taken": return `${name}: the request calls it new, but your Servers already run it.`;
    case "renamed": return `${name}: the request calls it ${plain(kind.staged)}.`;
    case "mixed": return `${name}: its copies run ${kind.versions} different versions.`;
    case "update_only": return `${name}: only rollout settings change, and those need a change to go with.`;
    case "invalid_configs": return `${name}: ${plain(kind.why)}`;
    default: return `${name}: your Servers say “${plain((kind as { readonly conflict: string }).conflict)}”, which this page doesn't know.`;
  }
}

/** `spec` with its tag set to the digest Cloud read for it, refusing a digest of anything else. */
function pinned(spec: RequestedServiceSpec, pins: DeployRequest["pins"]): RequestedServiceSpec {
  const tag = spec.container.image;
  if (DIGEST.test(tag)) return spec;
  const pin = Object.hasOwn(pins, tag) ? pins[tag] : undefined;
  if (pin === undefined) throw new Refusal("Ployz Cloud didn't say which build to run", [`${plain(spec.name)}: no digest came with ${plain(tag)}.`], ASK_AGAIN);
  if (!pin.startsWith(`${tag}@`) || pin.length !== tag.length + 72 || !DIGEST.test(pin)) {
    throw new Refusal("Ployz Cloud named another image", [`${plain(spec.name)}: it asks for ${plain(tag)}, but the digest is for ${plain(pin)}.`], ASK_AGAIN);
  }
  return { ...spec, container: { ...spec.container, image: pin } };
}

/** The first of `all` that is there twice. */
const twice = (all: readonly string[]) => all.find((name, at) => all.indexOf(name) !== at);

const count = (many: number, one: string) => `${many} ${one}${many === 1 ? "" : "s"}`;

function summarise(isNew: boolean, stopped: boolean, rows: readonly Row[]): string {
  const signed = rows.filter((row) => row.weight !== "unsigned");
  const variables = signed.filter((row) => row.name).length;
  if (stopped) return "Not running now, so all of it is listed";
  if (isNew) return variables === 0 ? "New Service" : `New Service with ${count(variables, "variable")}`;
  const images = signed.some((row) => row.what === "New image" || row.what === "Runs a different program");
  const others = signed.length - variables - (images ? 1 : 0);
  const parts = [images && "the image", variables > 0 && count(variables, "variable"), others > 0 && count(others, "other setting")]
    .filter((part) => part !== false);
  if (parts.length === 0) return "Changes nothing your passkey covers";
  return `Changes ${names.format(parts)}`;
}

type Spec = Pick<RequestedServiceSpec, "container" | "pre_deploy">;

const variablesOf = (spec: Spec) => [...Object.entries(spec.container.environment), ...Object.entries(spec.pre_deploy?.environment ?? {})];
const secretsOf = (spec: Spec) => [...new Set(variablesOf(spec).filter(([, value]) => sealedIn(value).length > 0).map(([key]) => plain(key)))].sort();

const isSecret = (line: SignedLine): line is SecretLine => line.kind !== "field" && line.kind !== "removed";
/** Whether a line may be about secrets a Server that didn't answer holds: one names a secret, or whose secrets open changes. */
const mayReach = (line: SignedLine) => isSecret(line) || (line.kind === "field" && line.field.startsWith("sealed identity"));

/** The identity a new Service's secrets are sealed for, which the Engine's line about them leaves out. */
function sealedAs({ container: { sealed_identity: identity } }: RequestedServiceSpec, isNew: boolean): Detail[] {
  return !isNew || identity == null ? [] : [{ label: "sealed for", to: `${plain(identity.organization)} / ${plain(identity.service)}` }];
}

/** `rows` with what the Service holds beside each row that changes the code it runs. */
function withHoldings(rows: readonly Row[], spec: RequestedServiceSpec): Row[] {
  const secrets = secretsOf(spec);
  if (secrets.length === 0) return [...rows];
  const note = `It can read ${names.format(secrets)}.`;
  return rows.map((row) => row.weight === "check" && row.runsCode ? { ...row, note: row.note === null ? note : `${row.note} ${note}` } : row);
}

export function placeName(namespace: string): string {
  const place = placeOf(namespace);
  if (place.kind !== "environment") return plain(namespace);
  const named = `${place.project} / ${place.environment}`;
  return namespace === `${place.project}--${place.environment}` ? named : `${named} (${plain(namespace)})`;
}

const hostsOf = (hosts: readonly string[] | undefined) => hosts === undefined || hosts.length === 0 ? "" : ` (host: ${hosts.join(", ")})`;
const HIDDEN = { secret: " (its host may be inside a secret)", replaced: " (its host can no longer be read)" };

function shown(line: SignedLine): string {
  const service = line.service.name;
  switch (line.kind) {
    case "field": {
      const from = line.from === undefined ? "" : `${line.from}${hostsOf(line.from_hosts)} → `;
      return `${service} ${line.field}: ${from}${line.to}${hostsOf(line.hosts)}${line.hidden_host === undefined ? "" : HIDDEN[line.hidden_host]}`;
    }
    case "removed": return `${service}: removed`;
    default: return `${service} ${secretText(line)}`;
  }
}

const contentOf = (spec: Pick<RequestedServiceSpec, "configs"> | undefined, file: string) => spec?.configs.find(({ name }) => name === file)?.content;
/** What file `name` holds before `spec`: the text of a copy it changes, as half of an earlier deploy may have landed. */
function startOf(own: readonly ResolvedServiceSpec[], spec: RequestedServiceSpec, name: string) {
  const to = String(contentOf(spec, name));
  return contentOf(own.find((copy) => String(contentOf(copy, name)) !== to) ?? own[0], name);
}
const unreadable = (error: unknown) => plain(error instanceof Error ? error.message : String(error));

/** `specs` with the birth of each new Volume made here, never taken from the request, and what every other Volume holds. */
function withVolumes(request: DeployRequest, specs: readonly RequestedServiceSpec[], live: Live): PatchVolumes[] {
  const stranger = Object.entries(request.first_on).find(([, id]) => !live.servers.some((server) => server.id === id));
  if (stranger !== undefined) throw new Refusal("This request names a Server you don't have", [`It starts the Volume ${plain(stranger[0])} there.`], ASK_AGAIN);
  const [only, ...others] = live.servers;
  const names = specs.flatMap(({ volumes }) => volumes).flatMap(({ source }) => source.kind === "provisioned" ? [source.name] : []);
  const alone = only !== undefined && others.length === 0 ? Object.fromEntries(names.map((name) => [name, only.id])) : {};
  try {
    return patchVolumes({
      namespace: request.patch.namespace, specs, containers: live.containers, first_on: { ...alone, ...request.first_on },
      made_at: Date.now(), seed: [...crypto.getRandomValues(new Uint8Array(16))],
    });
  } catch (error) {
    throw new Refusal("This page can't vouch for a Volume", [unreadable(error)], ASK_AGAIN);
  }
}

/** The specs a Patch lands on, as `ployz_client::patch::read_live` picks them: a stopped copy counts only when none of its Service runs. */
function installedOf(copies: readonly ContainerObservation[]): ResolvedServiceSpec[] {
  const running = new Set(copies.filter(isActive).map(({ resolved_spec }) => resolved_spec.service_id));
  return copies.filter((copy) => isActive(copy) || !running.has(copy.resolved_spec.service_id)).map((copy) => copy.resolved_spec);
}

/** A new Service as the Servers would list it, for the secrets it holds alone. Its ID is only a place among the others. */
const asListed = ({ container: { shared_writes: _, ...container }, ...spec }: RequestedServiceSpec, at: number) => ({
  ...spec, container, volumes: [], mounts: [], update: { ...spec.update, order: spec.update.order ?? "start_first" }, service_id: String(at).padStart(32, "f"),
}) as unknown as ResolvedServiceSpec;

/**
 * The specs whose secrets count as someone's beside `spec`: every copy's, a stopped one's too, but not its own when it's
 * shown whole, and every other new Service's of this deploy, so what one takes from another is said by name.
 */
function secretHolders(copies: readonly ContainerObservation[], spec: RequestedServiceSpec, added: readonly RequestedServiceSpec[]): ResolvedServiceSpec[] {
  const whole = added.includes(spec);
  return [...copies.map((copy) => copy.resolved_spec).filter(({ name }) => !whole || name !== spec.name), ...added.filter((other) => other !== spec).map(asListed)];
}

/** The Volume a source names, for one that outlives its Service. */
const volumeName = ({ source }: RequestedServiceSpec["volumes"][number]) =>
  source.kind === "bind" ? `bind ${source.machine_path}` : source.kind === "tmpfs" ? null : source.name;

/** The other Services of `specs` that use each of `spec`'s Volumes. */
const besideOf = (spec: RequestedServiceSpec, specs: readonly RequestedServiceSpec[]) => spec.volumes.map((volume) => {
  const name = volumeName(volume);
  return name === null ? [] : specs.filter((other) => other !== spec && other.volumes.some((held) => volumeName(held) === name)).map((other) => other.name);
});

/**
 * What `request` would make a passkey sign, read against what the Servers run now. Cloud's Patch only says what to
 * build: the rows come from comparing the finished specs with the Servers' own, so nothing signed goes unsaid.
 *
 * @throws {Refusal} when the change doesn't fit what runs, names no build, or leaves nothing to sign.
 */
export function readDeploy(request: DeployRequest, live: Live): Deploy {
  const { namespace } = request.patch;
  const complete = live.silent.length === 0;
  const copies = live.containers.filter((copy) => copy.namespace === namespace && copy.kind === "service_container");
  const running = copies.filter(isActive).map((copy) => copy.resolved_spec);
  const installed = installedOf(copies);
  const runningOf = (spec: RequestedServiceSpec) => running.filter(({ name }) => name === spec.name);

  let landed: ReturnType<typeof overlayPatch>;
  try {
    landed = overlayPatch(request.patch, installed, complete);
  } catch (error) {
    throw new Refusal("This page can't read the change", [unreadable(error)], ASK_AGAIN);
  }
  if (landed.conflicts.some(({ kind }) => kind.conflict === "unread")) {
    throw new Refusal(`${names.format(live.silent)} didn't answer`, landed.conflicts.map(conflict), EVERY_SERVER);
  }
  const repeated = twice([...landed.targets.map(({ spec }) => spec.name), ...landed.removals]);
  if (repeated !== undefined) throw new Refusal("This request names a Service twice", [`It holds two changes to ${plain(repeated)}.`], ASK_AGAIN);
  if (landed.conflicts.length > 0) throw new Refusal("This doesn't fit what your Servers run now", landed.conflicts.map(conflict), ASK_AGAIN);

  const wanted = landed.targets.filter((target) => !target.settled).map((target) => pinned(target.spec, request.pins));
  if (wanted.length === 0) {
    throw landed.removals.length === 0 ? new Refusal("Nothing to approve", ["Your Servers already run this."], "You can close this page.")
      : new Refusal("Nothing here needs your passkey", [`It only removes ${landed.removals.map(plain).join(", ")}.`], "Go back to Ployz Cloud.");
  }
  const absent = complete ? [] : wanted.filter((spec) => runningOf(spec).length === 0).map((spec) => `${plain(spec.name)} doesn't run on any Server that answered.`);
  if (absent.length > 0) throw new Refusal(`${names.format(live.silent)} didn't answer`, absent, EVERY_SERVER);
  const reviewed = withVolumes(request, wanted, live);
  const specs = reviewed.map(({ spec }) => spec);

  let patch: Patch;
  try {
    patch = patchTo(namespace, specs, running);
  } catch (error) {
    throw new Refusal("This page can't show all of this change", [unreadable(error)], "Deploy it with ployz deploy instead.");
  }
  const added = specs.filter((spec) => runningOf(spec).length === 0);
  const linesOf = (spec: RequestedServiceSpec) =>
    signedLines(patch, secretHolders(copies, spec, added), complete, []).filter(({ service }) => service.name === spec.name);
  const all = reviewed.map((review) => ({ ...review, lines: linesOf(review.spec) }));
  refuseUnknown(all.flatMap(({ lines }) => lines));
  const untold = complete ? [] : all.filter(({ lines }) => lines.some(mayReach))
    .map(({ spec }) => `${plain(spec.name)} would open more secrets, and one that didn't answer may run the Service they belong to.`);
  if (untold.length > 0) throw new Refusal(`${names.format(live.silent)} didn't answer`, untold, EVERY_SERVER);
  const missing = all.flatMap((review) => unsaid(review, runningOf(review.spec), namespace, review.lines).map((field) => `${plain(review.spec.name)}: ${plain(field)}`));
  if (missing.length > 0) throw new Refusal("This page can't show all of this change", missing, "Deploy it with ployz deploy instead.");

  const servers = new Map(live.servers.map(({ id, name }) => [id, name]));
  const services = all.map(({ spec, volumes, placement_signed, lines }): ServiceChange => {
    const own = runningOf(spec);
    const isNew = own.length === 0;
    const files = new Map([...new Set([...own.flatMap(({ configs }) => configs), ...spec.configs].map(({ name }) => name))].map((name) =>
      [name, { from: startOf(own, spec, name), to: contentOf(spec, name) }] as const));
    const keptDashes = new Set(placesOf(UNSET, spec, isNew));
    const facts: Facts = {
      spec, isNew, placementSigned: placement_signed, volumes: spec.volumes.map(({ reference }) => volumes[reference]), beside: besideOf(spec, specs), servers, files,
      literal: {
        from: new Set(own.flatMap((copy) => placesOf(UNSET, copy, false)).filter((field) => !keptDashes.has(field))),
        to: new Map([UNSET, BOTH_UNSET].flatMap((text) => placesOf(text, spec, isNew).map((field) => [field, text] as const))),
      },
    };
    const fields = lines.filter((line): line is FieldLine => line.kind === "field");
    const about = lines.filter(isSecret);
    const identity = sealedAs(spec, isNew);
    const reaches = about.map((line) => secretRow(line, identity));
    if (identity.length > 0 && !about.some(({ kind }) => kind === "saved" || kind === "opens")) {
      reaches.push({ weight: "setting", what: "Can hold secrets", name: false, details: identity, note: null, runsCode: false });
    }
    const rows = withHoldings([...reaches, ...rowsOf(fields, facts)], spec);
    const odd = lookalike(spec.name, true);
    if (odd !== null) rows.unshift({ weight: "check", what: spec.name, name: true, details: [], note: odd, runsCode: false });
    return { name: spec.name, summary: summarise(isNew, copies.some(({ resolved_spec }) => isNew && resolved_spec.name === spec.name), rows), rows };
  });
  const touched = new Set<string>([...specs.map(({ name }) => name), ...landed.removals]);
  const unchanged = [...new Set<string>(installed.map(({ name }) => name))].filter((name) => !touched.has(name)).map(plain).sort();
  return {
    namespace, place: placeName(namespace), services, removals: landed.removals.map(plain), unchanged, specs,
    exact: all.flatMap(({ lines }) => lines).map(shown), files: stagedFiles(patch, running, complete),
  };
}
