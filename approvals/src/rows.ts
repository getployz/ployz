/**
 * The Engine's signed lines as a person reads them. The Engine says every field a passkey signs; this file groups those
 * lines into a few plain rows and says which ones to check. A field it has no words for is shown under its own name and
 * checked, so a new kind of change is never quiet.
 */
import type { PatchVolumes, SignedLine } from "@ployz/sdk";
import { lookalike, plain } from "./text.ts";

/** What the page found out itself about the spec it would sign. A row rests on these, never on what a request calls them. */
export type Facts = {
  /** Whether the Service is shown whole, as nothing of it runs. */
  readonly isNew: boolean;
  readonly placementSigned: boolean;
  /** In the order the spec lists its Volumes. */
  readonly volumes: ReadonlyArray<PatchVolumes["volumes"][string] | undefined>;
  /** Each Server's name by its ID. */
  readonly servers: ReadonlyMap<string, string>;
  /** Each config file by name, as it runs and as it would be signed. */
  readonly files: ReadonlyMap<string, { readonly from: ReadonlyArray<number> | undefined; readonly to: ReadonlyArray<number> | undefined }>;
};

/**
 * - `check` adds trust, exposes data or runs other code, or has look-alike letters. It goes on top.
 * - `program` says what runs.
 * - `setting` is any other change.
 * - `unsigned` is a field the Servers don't take from a signature.
 */
export type Weight = "check" | "program" | "setting" | "unsigned";
export type Detail = { readonly label?: string; readonly from?: string; readonly to: string };
export type Row = {
  readonly weight: Weight;
  readonly what: string;
  /** Whether `what` is a name a machine reads, such as a variable's. */
  readonly name: boolean;
  readonly details: readonly Detail[];
  readonly note: string | null;
  readonly runsCode: boolean;
};

type FieldLine = Extract<SignedLine, { kind: "field" }>;
type Leaf = { readonly from: string | undefined; readonly to: string };

/** How the Engine writes a value that isn't set. */
const UNSET = "-";

/** Variables that change which code a program runs, whatever its image. */
const LOADERS = /^(NODE_OPTIONS|NODE_PATH|LD_.*|DYLD_.*|BASH_ENV|ENV|PATH|PYTHON(STARTUP|PATH|HOME|WARNINGS|INSPECT)|PERL5(OPT|LIB|DB)|RUBY(OPT|LIB)|JAVA_TOOL_OPTIONS|_?JAVA_OPTIONS|JDK_JAVA_OPTIONS|CLASSPATH|PHP_INI_SCAN_DIR|PHPRC|GIT_.*|DOTNET_STARTUP_HOOKS|CORECLR_.*|COR_.*|ERL_.*|ELIXIR_ERL_OPTIONS|GCONV_PATH|SHELL|EDITOR|PAGER|HOSTALIASES|https?_proxy|all_proxy|no_proxy|SSL_CERT_(FILE|DIR)|NODE_EXTRA_CA_CERTS|NODE_TLS_REJECT_UNAUTHORIZED)$/iu;

/** What every new Service has of its own. The Engine says on a line apart when the secrets are another Service's. */
const OWN = new Set(["name", "sealed_identity"]);

/** The Engine's note that a secret decides which host a value reaches, wherever in the line it stands. */
const HIDDEN_HOST = /\((its host is inside a secret|where this value goes depends on a secret not sealed on this computer)\)/u;

const SETTINGS: Readonly<Record<string, string>> = {
  cap_drop: "Powers it gives up", healthcheck: "Health check", hostname: "Host name", init: "Runs an init process",
  labels: "Labels", mounts: "Mounted at", open_stdin: "Keeps input open", placement: "Which Servers may run it",
  regions: "Which regions may run it", restart: "Restarts", rows: "Which regions may run it", stop_signal: "Stop signal",
  stop_timeout_secs: "Time to stop", tty: "Uses a terminal", user: "Runs as user",
  working_directory: "Working directory",
};
const CHECKS: Readonly<Record<string, string>> = {
  cap_add: "Extra powers on the Server", extra_hosts: "Changes where a name leads", network: "Uses the Server's network",
  pid_mode: "Sees the Server's processes", privileged: "Full control of the Server", sysctls: "Changes the Server's kernel settings",
};
const UNSIGNED: Readonly<Record<string, string>> = {
  mode: "Copies", placement: "Which Servers may run it", preferences: "Placement", pull_policy: "Image pulls",
  regions: "Copies by region", rows: "Copies by region", update: "Rollout",
  "resources.cpu_nanos": "CPU limit", "resources.memory_bytes": "Memory limit", "resources.memory_reservation_bytes": "Memory limit",
};

/**
 * Whether the Servers leave a change to `field` out of what they check a signature against. Where a Service runs counts
 * only when it reads data or files a Server holds, and then how many copies a region gets still doesn't.
 */
export function isUnsigned({ field, from = UNSET, to = UNSET }: { readonly field: string; readonly from?: string | undefined; readonly to?: string }, placementSigned: boolean): boolean {
  const { group, leaf } = placed(field, false);
  if (group === "placement") return !placementSigned;
  if (group === "regions") return !placementSigned || (from !== UNSET && to !== UNSET);
  if (group === "rows") return !placementSigned || /^\d+\.count$/u.test(leaf);
  return group in UNSIGNED;
}

const SECRET = "(secret)";

/** `text` with each Sealed value as the one word a person needs. */
const readable = (text: string) => plain(text).replaceAll("(secret, not sealed on this computer)", SECRET)
  .replace("(where this value goes depends on a secret not sealed on this computer)", "(a secret decides where this goes)");

/** The words the Engine names a running Service's field by, where they differ from the spec's own. */
export const EDITED: Readonly<Record<string, string>> = {
  "pre-deploy command": "pre_deploy", "restart policy": "restart", "sealed identity": "sealed_identity", "start command": "command",
  "stop signal": "stop_signal", "stop timeout": "stop_timeout_secs", "update order": "update",
};

/** The group a field belongs to, and its place in the group. */
function placed(field: string, isNew: boolean): { group: string; leaf: string } {
  const path = field.replace(/^(container|replicas)\./u, "");
  const variable = /^(?:env|environment)\.(.*)$/su.exec(path);
  if (variable !== null) return { group: `env.${variable[1]}`, leaf: "" };
  if (path.startsWith("configs.") && !isNew) return { group: path, leaf: "" };
  const item = /^((?:ports|volumes|mounts|configs|config_mounts)\.\d+)(?:\.(.*))?$/su.exec(path);
  if (item !== null) return { group: item[1] ?? path, leaf: item[2] ?? "" };
  const resource = /^(resources\.[^.]+)(?:\.(.*))?$/su.exec(path);
  if (resource !== null) return { group: resource[1] ?? path, leaf: resource[2] ?? "" };
  const [head = path] = path.split(".", 1);
  return { group: EDITED[head] ?? head, leaf: path.slice(head.length + 1) };
}

/** One group's leaves, each taken at most once: whatever no words used is still shown. */
class Leaves {
  readonly #left: Map<string, Leaf>;

  constructor(leaves: ReadonlyMap<string, Leaf>) {
    this.#left = new Map(leaves);
  }

  take(leaf: string): string | undefined {
    const found = this.#left.get(leaf);
    this.#left.delete(leaf);
    return found === undefined ? undefined : plain(found.to);
  }

  /** Leaves out `leaf` when it holds the value nearly every Service has. */
  skip(leaf: string, usual: string) {
    if (this.#left.get(leaf)?.to === usual) this.#left.delete(leaf);
  }

  drop(under: string) {
    for (const leaf of this.#left.keys()) if (leaf.startsWith(under)) this.#left.delete(leaf);
  }

  has(under: string) {
    return [...this.#left.keys()].some((leaf) => leaf.startsWith(under));
  }

  get names() {
    return [...this.#left.keys()];
  }

  get added() {
    return [...this.#left.values()].every(({ from }) => from === undefined || from === UNSET);
  }

  get removed() {
    return [...this.#left.values()].every(({ to }) => to === UNSET);
  }

  rest(): Detail[] {
    return [...this.#left].map(([leaf, { from, to }]) => ({ ...(leaf === "" ? {} : { label: leaf }), ...detail({ from, to }) }));
  }
}

function detail({ from, to }: Leaf): Detail {
  const now = to === UNSET ? "removed" : readable(to);
  if (from === undefined || from === UNSET) return { to: now === SECRET ? "a secret" : now };
  const was = readable(from);
  if (now === `${SECRET} (secret changed)`) return { to: "a different secret" };
  if (now === SECRET) return { from: was, to: "a secret" };
  return { from: was === SECRET ? "a secret" : was, to: now };
}

/** An image as its name and the start of the digest that names its content. */
export function image(reference: string): { readonly name: string; readonly repository: string; readonly build: string | null } {
  const [name = "", digest] = reference.split("@sha256:");
  const colon = name.lastIndexOf(":");
  return { name, repository: colon > name.lastIndexOf("/") ? name.slice(0, colon) : name, build: digest?.slice(0, 12) ?? null };
}

const shownImage = (reference: string) => {
  const { name, build } = image(reference);
  return build === null ? name : `${name} (build ${build})`;
};

type Said = Pick<Row, "weight" | "what" | "details"> & Partial<Row>;

function port(leaves: Leaves, isNew: boolean): Said {
  if (!isNew) {
    return leaves.removed ? { weight: "setting", what: "Closes a port", details: leaves.rest() }
      : { weight: "check", what: "Changes who can reach it", details: leaves.rest() };
  }
  const mode = leaves.take("mode");
  const target = leaves.take("container_port") ?? "";
  if (mode === "host") {
    leaves.drop("bind.kind");
    const address = leaves.take("bind.address") ?? leaves.take("bind.prefix");
    const from = [address, leaves.take("published_port")].filter((part) => part !== undefined).join(":");
    return { weight: "check", what: "Opens a port on your Servers",
      details: [{ to: `${from} → ${target}/${leaves.take("transport_protocol") ?? ""}` }, ...leaves.rest()] };
  }
  const host = leaves.take("hostname") ?? "";
  const outside = leaves.take("load_balancer_port") ?? "";
  leaves.drop("http_protocol");
  const address = outside === "443" || outside === "80" ? host : `${host}:${outside}`;
  return { weight: "program", what: mode === "ingress_login" ? "Web address, behind a sign-in" : "Public web address",
    details: [{ to: `${address} → port ${target}` }, ...leaves.rest()] };
}

/** A Volume by what the Engine found it to be. Whatever isn't born in this approval may hold data, whoever says it's new. */
function volume(leaves: Leaves, held: Facts["volumes"][number], servers: Facts["servers"]): Said {
  const kind = leaves.take("source.kind");
  leaves.take("reference");
  leaves.skip("source.driver.name", "local");
  leaves.skip("source.create_machine_path", "false");
  if (kind === "bind") {
    return { weight: "check", what: "Reads files on the Server itself", details: [{ to: leaves.take("source.machine_path") ?? "" }, ...leaves.rest()] };
  }
  if (kind === "tmpfs") return { weight: "setting", what: "Temporary storage", details: leaves.rest() };
  const name = { to: leaves.take("source.name") ?? "" };
  const on = leaves.take("source.birth.first_on");
  for (const field of ["namespace", "name", "made_at", "nonce"]) leaves.take(`source.birth.${field}`);
  const data = held?.data == null ? [] : [{ to: plain(held.data) }];
  const bytes = Number(leaves.take("source.maximum_bytes"));
  const size = Number.isFinite(bytes) ? [{ label: "size", to: `${(bytes / 1024 ** 3).toFixed(1).replace(/\.0$/u, "")} GiB` }] : [];
  if (held?.reaches_host === true && kind === "ordinary") {
    return { weight: "check", what: "Reads files on the Server itself", details: [{ to: leaves.take("source.driver.options.device") ?? name.to }, ...data, ...leaves.rest()] };
  }
  if (held?.fresh !== true) return { weight: "check", what: "Uses a Volume that may already hold data", details: [name, ...data, ...size, ...leaves.rest()] };
  const starts = on === undefined ? [] : [{ label: "on", to: servers.get(on) ?? on }];
  return { weight: "setting", what: "New empty Volume", details: [name, ...size, ...starts, ...leaves.rest()] };
}

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function textOf(content: ReadonlyArray<number>): string | null {
  try {
    return decoder.decode(new Uint8Array(content));
  } catch {
    return null;
  }
}

/** A config file from its own bytes: the Engine's line names them but shows a long file's ends alone. */
function config(name: string, line: string, files: Facts["files"]): Said {
  const what = `Config file ${plain(name)}`;
  const file = files.get(name);
  const [from, to] = [file?.from, file?.to].map((content) => content === undefined ? undefined : textOf(content));
  if (file === undefined || from === null || to === null) {
    return { weight: "check", what, details: [{ to: readable(line) }], note: "This page can't show it: it isn't text." };
  }
  if (to === undefined) return { weight: "program", what, details: [{ to: "removed" }] };
  const hosts = /\(host: [^()]*\)$/u.exec(line)?.[0];
  return { weight: "program", what, details: [{ ...(from === undefined ? {} : { from: plain(from) }), to: plain(to) }, ...hosts === undefined ? [] : [{ to: plain(hosts) }]] };
}

const RUNS_OTHER_CODE = "This variable can make the app run other code.";

function said(group: string, leaves: Leaves, { isNew, volumes, servers, files }: Facts): Said {
  const head = group.split(".")[0] ?? group;
  const program = isNew ? "program" : "check";
  switch (head) {
    case "command":
    case "entrypoint": {
      const gone = leaves.removed;
      const what = isNew ? (head === "command" ? "Start command" : "Entrypoint") : gone ? "Runs the image's own command" : "Runs a new command";
      return { weight: program, what, details: leaves.rest(), runsCode: true };
    }
    case "pre_deploy": {
      if (leaves.has("privileged")) return { weight: "check", what: "Runs a command with full control of the Server", details: leaves.rest(), runsCode: true };
      if (leaves.removed) return { weight: "setting", what: "No command before the deploy", details: leaves.rest() };
      const variables = leaves.names.flatMap((leaf) => leaf.startsWith("environment.") ? [leaf.slice("environment.".length)] : []);
      if (variables.some((key) => LOADERS.test(key))) {
        return { weight: "check", what: "Runs a command before the deploy", details: leaves.rest(), runsCode: true, note: RUNS_OTHER_CODE };
      }
      if (!isNew && variables.length === leaves.names.length) return { weight: "setting", what: "Variables of the command before the deploy", details: leaves.rest() };
      return { weight: program, what: "Runs a command before the deploy", details: leaves.rest(), runsCode: true };
    }
    case "healthcheck": {
      if (!leaves.has("test") || leaves.removed) return { weight: "setting", what: "Health check", details: leaves.rest() };
      return { weight: program, what: isNew ? "Runs a command as its health check" : "Runs a new command as its health check", details: leaves.rest(), runsCode: true };
    }
    case "ports":
      return port(leaves, isNew);
    case "volumes":
      return volume(leaves, volumes[Number(group.split(".")[1])], servers);
    case "mounts": {
      const from = leaves.take("volume");
      const to = leaves.take("target");
      leaves.drop("no_copy");
      leaves.skip("read_only", "false");
      return { weight: "setting", what: "Mounts a Volume", details: [{ to: `${from} → ${to}` }, ...leaves.rest()] };
    }
    case "configs":
      return config(isNew ? leaves.take("name") ?? "" : group.slice("configs.".length), leaves.take(isNew ? "content" : "") ?? "", files);
    case "config_mounts":
      return { weight: isNew ? "setting" : "check", what: isNew ? "Puts a config file at" : "Puts a config file somewhere new", details: leaves.rest() };
    case "sealed_identity":
      return leaves.added ? { weight: "setting", what: "Starts holding secrets", details: leaves.rest() }
        : { weight: "check", what: "Opens another Service's secrets", details: leaves.rest() };
    case "resources": {
      const limit = group.split(".")[1] ?? "";
      if (limit === "shared_memory_bytes") return { weight: "setting", what: "Shared memory", details: leaves.rest() };
      if (limit === "ulimits") return { weight: "setting", what: "Process limits", details: leaves.rest() };
      return { weight: "check", what: "Uses the Server's hardware", details: leaves.rest() };
    }
  }
  const check = CHECKS[head];
  if (check !== undefined) return { weight: "check", what: check, details: leaves.rest() };
  const setting = SETTINGS[head];
  if (setting !== undefined) return { weight: "setting", what: setting, details: leaves.rest() };
  return { weight: "check", what: group, name: true, details: leaves.rest() };
}

function variable(key: string, { from, to }: Leaf): Said {
  const details = [detail({ from, to })];
  if (to !== UNSET && LOADERS.test(key)) {
    return { weight: "check", what: key, name: true, details, note: RUNS_OTHER_CODE, runsCode: true };
  }
  return { weight: "setting", what: key, name: true, details };
}

function imageRow({ from, to }: Leaf, isNew: boolean): Said {
  const other = !isNew && image(from ?? "").repository !== image(to).repository;
  return {
    weight: other ? "check" : "program", what: other ? "Runs a different program" : isNew ? "Image" : "New image", runsCode: other,
    details: [{ ...(from === undefined ? {} : { from: shownImage(from) }), to: shownImage(to) }],
    note: "Ployz Cloud named this build.",
  };
}

/** Fields that hold only machine names, where any letter outside plain English is out of place. */
const NAMES = /^(image|ports|volumes|mounts|config_mounts|extra_hosts|env)(\.|$)/u;

/** Settings that are only on or off. Their row says which, so `true` beside it says nothing more. */
const FLAGS = new Set(["init", "open_stdin", "privileged", "tty"]);

/** Why a row needs a person's eyes whatever it's about. */
function warning(group: string, row: Said, leaves: ReadonlyMap<string, Leaf>): string | null {
  const names = NAMES.test(group) && !group.startsWith("env.");
  const texts = group.startsWith("configs.") ? row.details.map(({ to }) => to) : [...leaves.values()].map(({ to }) => to);
  const odd = lookalike(row.what, row.name) ?? texts.map((text) => lookalike(text, names)).find((found) => found !== null);
  if (odd != null) return odd;
  return texts.some((text) => HIDDEN_HOST.test(text)) ? "This page can't see where this sends data." : null;
}

/** The rows `lines`, all of one Service, make. */
export function rowsOf(lines: readonly FieldLine[], facts: Facts): Row[] {
  const groups = new Map<string, { group: string; unsigned: boolean; leaves: Map<string, Leaf> }>();
  for (const line of lines) {
    const { group, leaf } = placed(line.field, facts.isNew);
    const unsigned = isUnsigned(line, facts.placementSigned);
    const held = groups.get(`${unsigned} ${group}`) ?? { group, unsigned, leaves: new Map<string, Leaf>() };
    held.leaves.set(leaf, { from: line.from, to: line.to });
    groups.set(`${unsigned} ${group}`, held);
  }
  const imageFirst = [...groups.values()].sort((left, right) => Number(right.group === "image") - Number(left.group === "image"));
  return imageFirst.flatMap(({ group, unsigned, leaves }): Row[] => {
    if (facts.isNew && OWN.has(group)) return [];
    const only = leaves.get("");
    const row: Said = unsigned ? { weight: "unsigned", what: UNSIGNED[group] ?? group, details: new Leaves(leaves).rest() }
      : group.startsWith("env.") && only !== undefined ? variable(group.slice("env.".length), only)
      : group === "image" && only !== undefined ? imageRow(only, facts.isNew)
      : said(group, new Leaves(leaves), facts);
    const check = unsigned ? null : warning(group, row, leaves);
    const details = FLAGS.has(group) ? row.details.filter(({ label, from, to }) => label !== undefined || from !== undefined || to !== "true") : row.details;
    return [{ name: false, note: null, runsCode: false, ...row, details, ...(check === null ? {} : { weight: "check", note: check }) }];
  });
}
