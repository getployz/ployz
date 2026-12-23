import type { Patch, PatchConflict, RequestedServiceSpec, ResolvedServiceSpec, SignedLine, StagedFile } from "@ployz/sdk";
import { overlayPatch, patchTo, placeOf, signedLines, stagedFiles } from "@ployz/sdk/config";
import { Refusal } from "./refusal.ts";
import type { DeployRequest } from "./request.ts";
import { rowsOf, type Row } from "./rows.ts";
import { lookalike, plain } from "./text.ts";
import { unsaid } from "./unsaid.ts";

export type Live = {
  readonly installed: ReadonlyArray<ResolvedServiceSpec>;
  /** The Servers that didn't say what they run. */
  readonly silent: readonly string[];
};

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
  }
}

/** `spec` with its tag set to the digest Cloud read for it, refusing a digest of anything else. */
function pinned(spec: RequestedServiceSpec, pins: DeployRequest["pins"], lookedUp: Set<string>): RequestedServiceSpec {
  const tag = spec.container.image;
  if (DIGEST.test(tag)) return spec;
  const pin = Object.hasOwn(pins, tag) ? pins[tag] : undefined;
  if (pin === undefined) throw new Refusal("Ployz Cloud didn't say which build to run", [`${plain(spec.name)}: no digest came with ${plain(tag)}.`], ASK_AGAIN);
  if (!pin.startsWith(`${tag}@`) || pin.length !== tag.length + 72 || !DIGEST.test(pin)) {
    throw new Refusal("Ployz Cloud named another image", [`${plain(spec.name)}: it asks for ${plain(tag)}, but the digest is for ${plain(pin)}.`], ASK_AGAIN);
  }
  lookedUp.add(pin);
  return { ...spec, container: { ...spec.container, image: pin } };
}

/** The first of `all` that is there twice. */
const twice = (all: readonly string[]) => all.find((name, at) => all.indexOf(name) !== at);

const count = (many: number, one: string) => `${many} ${one}${many === 1 ? "" : "s"}`;

function summarise(isNew: boolean, rows: readonly Row[]): string {
  const signed = rows.filter((row) => row.weight !== "unsigned");
  const variables = signed.filter((row) => row.name).length;
  if (isNew) return variables === 0 ? "New Service" : `New Service with ${count(variables, "variable")}`;
  const images = signed.some((row) => row.what === "New image" || row.what === "Runs a different program");
  const others = signed.length - variables - (images ? 1 : 0);
  const parts = [images && "the image", variables > 0 && count(variables, "variable"), others > 0 && count(others, "other setting")]
    .filter((part) => part !== false);
  if (parts.length === 0) return "Changes nothing your passkey covers";
  return `Changes ${names.format(parts)}`;
}

type Extra = Exclude<SignedLine, { kind: "field" | "removed" }>;

function reach(line: Extra): Row {
  const base = { weight: "check", name: false, note: null, runsCode: false } as const;
  switch (line.kind) {
    case "opens": return { ...base, what: `Can open ${line.owner}'s secrets`, details: line.keys.map((to) => ({ to })) };
    case "shares": return { ...base, what: `Gets secrets ${line.holder} also holds`, details: line.keys.map((to) => ({ to })) };
    case "foreign": return { ...base, what: "Can open secrets from another Environment", details: [] };
  }
}

const secretsOf = (spec: RequestedServiceSpec) => Object.entries({ ...spec.container.environment, ...spec.pre_deploy?.environment })
  .filter(([, value]) => typeof value === "object" && ("sealed" in value || value.template.some((part) => typeof part === "object")))
  .map(([key]) => plain(key)).sort();

/** `rows` with what the Service holds beside each row that changes the code it runs. */
function withHoldings(rows: readonly Row[], spec: RequestedServiceSpec): Row[] {
  const secrets = secretsOf(spec);
  if (secrets.length === 0) return [...rows];
  const note = `It can read ${names.format(secrets)}.`;
  return rows.map((row) => row.weight === "check" && row.runsCode ? { ...row, note: row.note === null ? note : `${row.note} ${note}` } : row);
}

export function placeName(namespace: string): string {
  const place = placeOf(namespace);
  return place.kind === "environment" ? `${place.project} / ${place.environment}` : plain(namespace);
}

function shown(line: SignedLine): string {
  const service = line.service.name;
  switch (line.kind) {
    case "field": return `${service} ${line.field}: ${line.from === undefined ? "" : `${line.from} → `}${line.to}`;
    case "removed": return `${service}: removed`;
    case "foreign": return `${service} opens secrets sealed for another Environment`;
    case "opens": return `${service} opens ${line.owner}'s secrets: ${line.keys.join(", ")}`;
    case "shares": return `${service} opens shared secrets also held by ${line.holder}: ${line.keys.join(", ")}`;
  }
}

/**
 * What `request` would make a passkey sign, read against what the Servers run now. Cloud's Patch only says what to
 * build: the rows come from comparing the finished specs with the Servers' own, so nothing signed goes unsaid.
 *
 * @throws {Refusal} when the change doesn't fit what runs, names no build, or leaves nothing to sign.
 */
export function readDeploy(request: DeployRequest, live: Live): Deploy {
  let landed: ReturnType<typeof overlayPatch>;
  try {
    landed = overlayPatch(request.patch, live.installed, live.silent.length === 0);
  } catch (error) {
    throw new Refusal("This page can't read the change", [plain(error instanceof Error ? error.message : String(error))], ASK_AGAIN);
  }
  if (landed.conflicts.some(({ kind }) => kind.conflict === "unread")) {
    throw new Refusal(`${names.format(live.silent)} didn't answer`, landed.conflicts.map(conflict), "Check that every Server is online, then open this request again.");
  }
  const repeated = twice([...landed.targets.map(({ spec }) => spec.name), ...landed.removals]);
  if (repeated !== undefined) throw new Refusal("This request names a Service twice", [`It holds two changes to ${plain(repeated)}.`], ASK_AGAIN);
  if (landed.conflicts.length > 0) throw new Refusal("This doesn't fit what your Servers run now", landed.conflicts.map(conflict), ASK_AGAIN);

  const { namespace } = request.patch;
  const lookedUp = new Set<string>();
  const specs = landed.targets.filter((target) => !target.settled).map((target) => pinned(target.spec, request.pins, lookedUp));
  if (specs.length === 0) {
    throw landed.removals.length === 0 ? new Refusal("Nothing to approve", ["Your Servers already run this."], "You can close this page.")
      : new Refusal("Nothing here needs your passkey", [`It only removes ${landed.removals.map(plain).join(", ")}.`], "Go back to Ployz Cloud.");
  }

  let patch: Patch;
  try {
    patch = patchTo(namespace, specs, live.installed);
  } catch (error) {
    throw new Refusal("This page can't show all of this change", [plain(error instanceof Error ? error.message : String(error))], "Deploy it with ployz deploy instead.");
  }
  const lines = signedLines(patch, live.installed, live.silent.length === 0, []);
  const missing = specs.flatMap((spec) => unsaid(spec, live.installed.filter(({ name }) => name === spec.name), namespace, lines.filter(({ service }) => service.name === spec.name))
    .map((field) => `${plain(spec.name)}: ${plain(field)}`));
  if (missing.length > 0) throw new Refusal("This page can't show all of this change", missing, "Deploy it with ployz deploy instead.");
  const services = specs.map((spec): ServiceChange => {
    const own = lines.filter((line) => line.service.name === spec.name);
    const isNew = own.some((line) => line.service.state === "new");
    const fields = own.filter((line) => line.kind === "field");
    const reaches = own.filter((line) => line.kind !== "field" && line.kind !== "removed").map(reach);
    const rows = withHoldings([...reaches, ...rowsOf(fields, isNew, lookedUp)], spec);
    const odd = lookalike(spec.name, true);
    if (odd !== null) rows.unshift({ weight: "check", what: spec.name, name: true, details: [], note: odd, runsCode: false });
    return { name: spec.name, summary: summarise(isNew, rows), rows };
  });
  const touched = new Set<string>([...specs.map(({ name }) => name), ...landed.removals]);
  const unchanged = [...new Set<string>(live.installed.map(({ name }) => name))].filter((name) => !touched.has(name)).map(plain).sort();
  return {
    namespace, place: placeName(namespace), services, removals: landed.removals.map(plain), unchanged, specs,
    exact: lines.map(shown), files: stagedFiles(patch, live.installed, live.silent.length === 0),
  };
}

