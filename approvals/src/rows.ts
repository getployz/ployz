/**
 * The Engine's signed lines as a person reads them. The Engine says every field a passkey signs; this file groups those
 * lines into a few plain rows and says which ones to check. `words.ts` names each part, and what it can't name refuses.
 */
import type { EnvValue, HiddenHost, PatchVolumes, RequestedServiceSpec, SealedValue, SignedLine } from "@ployz/sdk";
import { Refusal } from "./refusal.ts";
import { lookalike, oddText, plain } from "./text.ts";
import { wordsFor, type Label } from "./words.ts";

/** What the page found out itself about the spec it would sign. A row rests on these, never on what a request calls them. */
export type Facts = {
  readonly spec: RequestedServiceSpec;
  /** Whether the Service is shown whole, as nothing of it runs. */
  readonly isNew: boolean;
  readonly placementSigned: boolean;
  /** In the order the spec lists its Volumes. */
  readonly volumes: ReadonlyArray<PatchVolumes["volumes"][string] | undefined>;
  /** The other Services of this deploy that use the same Volume, in the same order. */
  readonly beside: ReadonlyArray<readonly string[]>;
  /** Each Server's name by its ID. */
  readonly servers: ReadonlyMap<string, string>;
  /** Each config file by name, as it runs and as it would be signed. */
  readonly files: ReadonlyMap<string, { readonly from: ReadonlyArray<number> | undefined; readonly to: ReadonlyArray<number> | undefined }>;
  /** The fields that really hold text a line also writes for one that isn't set: a dash, and after it what each now holds. */
  readonly literal: { readonly from: ReadonlySet<string>; readonly to: ReadonlyMap<string, string> };
};

/**
 * - `check` adds trust, exposes data or runs other code, or has look-alike letters. It goes on top.
 * - `program` says what runs.
 * - `setting` is any other change.
 * - `unsigned` is a field the Servers don't take from a signature.
 */
export type Weight = "check" | "program" | "setting" | "unsigned";
/** A value as it stands, or what this page says of one. The two never look alike on screen. */
export type Text = string | { readonly said: string };
export type Detail = Label & { readonly from?: Text; readonly to: Text };
export type Row = {
  readonly weight: Weight;
  readonly what: string;
  /** Whether `what` is a name a machine reads, such as a variable's. */
  readonly name: boolean;
  readonly details: readonly Detail[];
  readonly note: string | null;
  readonly runsCode: boolean;
};

export type FieldLine = Extract<SignedLine, { kind: "field" }>;
type Leaf = {
  readonly from: string | undefined;
  readonly to: string | undefined;
  readonly fromHosts: readonly string[];
  readonly hosts: readonly string[];
  readonly hidden: HiddenHost | undefined;
};

/** How the Engine writes a value that isn't set, and the later of two values that both read so. */
export const UNSET = "-";
export const BOTH_UNSET = "- (changed)";

/** Variables that change which code a program runs, or whom it trusts, whatever its image. */
const LOADERS = /^(NODE_OPTIONS|NODE_PATH|LD_.*|DYLD_.*|GLIBC_TUNABLES|BASH_ENV|BASH_FUNC.*|ENV|PATH|IFS|PS4|PROMPT_COMMAND|ZDOTDIR|PYTHON(STARTUP|PATH|HOME|USERBASE|PLATLIBDIR|EXECUTABLE|BREAKPOINT|PYCACHEPREFIX|WARNINGS|INSPECT)|PIP_.*|PERL5(OPT|LIB|DB)|PERLLIB|RUBY(OPT|LIB)|GEM_(HOME|PATH)|BUNDLE_.*|LUA_(PATH|CPATH|INIT).*|R_(PROFILE|ENVIRON|LIBS).*|JAVA_TOOL_OPTIONS|_?JAVA_OPT(ION)?S|JDK_JAVA_OPTIONS|(CATALINA|MAVEN|GRADLE|SBT)_OPTS|CLASSPATH|PHP_INI_SCAN_DIR|PHPRC|GIT_.*|DOTNET_(STARTUP_HOOKS|ROOT.*|ADDITIONAL_DEPS|SHARED_STORE)|CORECLR_.*|COR_.*|ERL_.*|ELIXIR_ERL_OPTIONS|CARGO_.*|RUSTC.*|RUSTFLAGS|GO(FLAGS|PROXY|ROOT)|npm_config_.*|OPENSSL_(CONF|MODULES|ENGINES).*|GCONV_PATH|LOCPATH|QT_PLUGIN_PATH|GTK_MODULES|SHELL|EDITOR|VISUAL|PAGER|LESSOPEN|HOSTALIASES|RES_OPTIONS|LOCALDOMAIN|https?_proxy|all_proxy|ftp_proxy|no_proxy|SSL_CERT_(FILE|DIR)|SSLKEYLOGFILE|CURL_CA_BUNDLE|REQUESTS_CA_BUNDLE|NODE_EXTRA_CA_CERTS|NODE_TLS_REJECT_UNAUTHORIZED)$/iu;

/** What the heading and the Engine's own lines about secrets already say of a new Service. */
const OWN = new Set(["name", "sealed_identity"]);

const SETTINGS: Readonly<Record<string, string>> = {
  hostname: "Host name", init: "Runs an init process", labels: "Labels", open_stdin: "Keeps input open",
  placement: "Which Servers may run it", regions: "Which regions may run it", restart: "Restarts", rows: "Which regions may run it",
  stop_signal: "Stop signal", stop_timeout_secs: "Time to stop", tty: "Uses a terminal", user: "Runs as user", working_directory: "Working directory",
};
const CHECKS: Readonly<Record<string, string>> = {
  cap_add: "Extra powers on the Server", extra_hosts: "Changes where a name leads", network: "Uses the Server's network",
  pid_mode: "Sees the Server's processes", privileged: "Full control of the Server", shared_writes: "Lets several copies write one Volume",
  sysctls: "Changes the Server's kernel settings",
};
const UNSIGNED: ReadonlyMap<string, string> = new Map(Object.entries({
  mode: "Copies", placement: "Which Servers may run it", preferences: "Placement", pull_policy: "Image pulls",
  regions: "Copies by region", rows: "Copies by region", update: "Rollout", volumes: "Volume size",
  "resources.cpu_nanos": "CPU limit, in billionths of a core", "resources.memory_bytes": "Memory limit, in bytes",
  "resources.memory_reservation_bytes": "Memory kept for it, in bytes",
}));

const SIZE = "source.maximum_bytes";

/** Whether the Servers leave a change to `field` out of what they check a signature against. */
export type Coverage = "signed" | "unsigned" | "name only";

/**
 * How much of a change to `field` a signature covers. Where a Service runs counts only when it reads data or files a
 * Server holds, and then how many copies a region gets still doesn't: of a region added or taken away, only its name is.
 */
export function coverage({ field, from = UNSET, to = UNSET }: { readonly field: string; readonly from?: string | undefined; readonly to?: string }, placementSigned: boolean): Coverage {
  const { group, leaf } = placed(field, false);
  const head = headOf(group);
  if (head === "volumes") return leaf === SIZE ? "unsigned" : "signed";
  if (head === "placement" || head === "rows") return placementSigned && leaf !== "count" ? "signed" : "unsigned";
  if (head === "regions") return !placementSigned || (from !== UNSET && to !== UNSET) ? "unsigned" : "name only";
  return UNSIGNED.has(group) ? "unsigned" : "signed";
}

const SECRET = "(secret)";
const A_SECRET: Text = { said: "a secret" };

/** `text` with each Sealed value as the one word a person needs. */
const readable = (text: string) => plain(text).replaceAll("(secret, not sealed on this computer)", SECRET);

/** The words the Engine names a running Service's field by, where they differ from the spec's own. */
export const EDITED: Readonly<Record<string, string>> = {
  "pre-deploy command": "pre_deploy", "restart policy": "restart", "sealed identity": "sealed_identity", "start command": "command",
  "stop signal": "stop_signal", "stop timeout": "stop_timeout_secs", "update order": "update",
};

const headOf = (group: string) => group.split(".", 1)[0] ?? group;

/** The group a field belongs to, and its place in the group. */
function placed(field: string, isNew: boolean): { group: string; leaf: string } {
  const path = field.replace(/^(container|replicas)\./u, "");
  const variable = /^(?:env|environment)\.(.*)$/su.exec(path);
  if (variable !== null) return { group: `env.${variable[1]}`, leaf: "" };
  if (path.startsWith("configs.") && !isNew) return { group: path, leaf: "" };
  const item = /^((?:ports|volumes|mounts|configs|config_mounts|rows|resources\.devices|resources\.device_reservations)\.\d+)(?:\.(.*))?$/su.exec(path);
  if (item !== null) return { group: item[1] ?? path, leaf: item[2] ?? "" };
  const resource = /^(resources\.[^.]+)(?:\.(.*))?$/su.exec(path);
  if (resource !== null) return { group: resource[1] ?? path, leaf: resource[2] ?? "" };
  const [head = path] = path.split(".", 1);
  return { group: EDITED[head] ?? head, leaf: path.slice(head.length + 1) };
}

/** What this page says of a value. A value that reads like one is quoted, so it can't pass for the page's own words. */
const SAYINGS = /^\W*(an? (different )?secret|removed|empty)\W*$/iu;

/** One side of a change: its text, or this page's word for one that has none to show. */
function side(text: string | undefined): Text {
  if (text === undefined) return { said: "removed" };
  const shown = readable(text);
  if (shown === SECRET) return A_SECRET;
  if (shown === `${SECRET} (secret changed)`) return { said: "a different secret" };
  if (shown === "") return { said: "empty" };
  return SAYINGS.test(shown) ? `“${shown}”` : shown;
}

/** Whether `text` is one address that plainly starts with the only host it reaches. */
function evident(text: string, hosts: readonly string[]): boolean {
  const [scheme = "", rest, ...more] = text.split("://");
  const [host, ...others] = hosts;
  return host !== undefined && rest !== undefined && more.length + others.length === 0 && /^[a-z][a-z0-9+.-]*$/u.test(scheme)
    && (rest === host || rest.startsWith(`${host}/`));
}

/** A leaf's change, then the hosts the Engine found in it when its text alone could mislead about them. */
function detailsOf(leaf: Leaf, label: Label = {}): Detail[] {
  const { from, to, fromHosts, hosts } = leaf;
  const now = side(to);
  const changed = typeof now === "object" && now.said === "a different secret";
  const main: Detail = { ...label, ...(from === undefined || changed ? {} : { from: side(from) }), to: now };
  if (to === undefined || hosts.length === 0 || evident(to, hosts)) return [main];
  return [main, { label: "goes to", ...(fromHosts.length === 0 ? {} : { from: plain(fromHosts.join(", ")) }), to: plain(hosts.join(", ")) }];
}

/** One group's leaves, each taken at most once: whatever no row used is still shown, or refused when it has no words. */
class Leaves {
  readonly #head: string;
  readonly #left: Map<string, Leaf>;

  constructor(head: string, leaves: ReadonlyMap<string, Leaf>) {
    this.#head = head;
    this.#left = new Map(leaves);
  }

  /** The new value of `leaf`, which the caller shows. */
  take(leaf: string): string | undefined {
    const found = this.#left.get(leaf);
    this.#left.delete(leaf);
    return found?.to === undefined ? undefined : plain(found.to);
  }

  /** Leaves out `leaf` when it holds the value nearly every Service has. */
  skip(leaf: string, usual: string) {
    if (this.#left.get(leaf)?.to === usual) this.#left.delete(leaf);
  }

  get(leaf: string) {
    return this.#left.get(leaf);
  }

  has(under: string) {
    return this.names.some((leaf) => leaf.startsWith(under));
  }

  get names() {
    return [...this.#left.keys()];
  }

  get added() {
    return [...this.#left.values()].every(({ from }) => from === undefined);
  }

  get removed() {
    return [...this.#left.values()].every(({ to }) => to === undefined);
  }

  rest(): Detail[] {
    return [...this.#left].flatMap(([leaf, change]) => detailsOf(change, wordsFor(this.#head, leaf)));
  }
}

const BUILD = 12;

/** An image as its name and the ends of the digest that names its content. */
export function image(reference: string): { readonly name: string; readonly repository: string; readonly tag: string | null; readonly build: string | null } {
  const [name = "", digest] = reference.split("@sha256:");
  const colon = name.lastIndexOf(":");
  const tagged = colon > name.lastIndexOf("/");
  return {
    name, repository: tagged ? name.slice(0, colon) : name, tag: tagged ? name.slice(colon + 1) : null,
    build: digest === undefined ? null : `${digest.slice(0, BUILD)}…${digest.slice(-BUILD)}`,
  };
}

const shownImage = (reference: string) => {
  const { name, build } = image(reference);
  return plain(build === null ? name : `${name} (build ${build})`);
};

type Said = Pick<Row, "weight" | "what" | "details"> & Partial<Row>;

function port(leaves: Leaves, isNew: boolean): Said {
  if (!isNew) {
    const mode = leaves.get("mode");
    return mode !== undefined && mode.to === undefined ? { weight: "setting", what: "Closes a port", details: leaves.rest() }
      : { weight: "check", what: "Changes who can reach it", details: leaves.rest() };
  }
  const mode = leaves.take("mode");
  const target = leaves.take("container_port") ?? "";
  if (mode === "host") {
    leaves.skip("bind.kind", "address");
    leaves.skip("bind.kind", "prefix");
    const address = leaves.take("bind.address") ?? leaves.take("bind.prefix");
    const from = [address, leaves.take("published_port")].filter((part) => part !== undefined).join(":");
    return { weight: "check", what: "Opens a port on your Servers",
      details: [{ to: `${from} → ${target}/${leaves.take("transport_protocol") ?? ""}` }, ...leaves.rest()] };
  }
  const host = leaves.take("hostname") ?? "";
  const outside = leaves.take("load_balancer_port") ?? "";
  const open = leaves.take("http_protocol") !== "https";
  const address = open ? `http://${host}:${outside}` : outside === "443" ? host : `${host}:${outside}`;
  const what = mode !== "ingress_login" ? "Public web address"
    : leaves.has("login.only") || leaves.has("login.open") ? "Web address, part of it open without a sign-in" : "Web address, behind a sign-in";
  return { weight: "program", what, details: [
    { to: `${address} → port ${target}` }, ...open ? [{ to: { said: "not encrypted on the way" } }] : [], ...leaves.rest(),
  ] };
}

const gib = (bytes: number) => bytes % 1024 ** 2 === 0 ? `${bytes / 1024 ** 3} GiB` : `${bytes} bytes`;
const date = (millis: number) => new Date(millis).toISOString().replace(/\.000Z$|Z$/u, " UTC").replace("T", " ");

/** A Volume by what the Engine found it to be. Whatever isn't born in this approval may hold data, whoever says it's new. */
function volume(leaves: Leaves, at: number, { volumes, beside, servers }: Facts): Said {
  const held = volumes[at];
  const kind = leaves.take("source.kind");
  const reference = leaves.take("reference") ?? "";
  leaves.skip("source.driver.name", "local");
  leaves.skip("source.create_machine_path", "false");
  const called = { label: "called", to: reference };
  if (kind === "bind") {
    return { weight: "check", what: "Reads files on the Server itself", details: [{ to: leaves.take("source.machine_path") ?? "" }, called, ...leaves.rest()] };
  }
  if (kind === "tmpfs") return { weight: "setting", what: "Temporary storage", details: [{ to: reference }, ...leaves.rest()] };
  const name = leaves.take("source.name") ?? "";
  const names = [{ to: name }, ...name === reference ? [] : [called]];
  const data = held?.data == null ? [] : [{ to: { said: plain(held.data) } }];
  const others = beside[at] ?? [];
  const along = others.length === 0 ? [] : [{ label: "also used by", to: others.map(plain).join(", ") }];
  const on = leaves.take("source.birth.first_on");
  const starts = on === undefined ? [] : [{ label: held?.fresh === true ? "on" : "started on", to: servers.get(on) ?? on }];
  if (held?.reaches_host === true && kind === "ordinary") {
    return { weight: "check", what: "Reads files on the Server itself", details: [...names, ...along, ...data, ...starts, ...leaves.rest()] };
  }
  if (held?.fresh === true) {
    for (const minted of ["namespace", "name", "made_at", "nonce"]) leaves.take(`source.birth.${minted}`);
    return others.length > 0 ? { weight: "check", what: "Shares a new Volume", details: [...names, ...along, ...starts, ...leaves.rest()] }
      : { weight: "setting", what: "New empty Volume", details: [...names, ...starts, ...leaves.rest()] };
  }
  const made = Number(leaves.take("source.birth.made_at") ?? NaN);
  const since = Number.isFinite(made) ? [{ label: "made", to: date(made) }] : [];
  return { weight: "check", what: "Uses a Volume that may already hold data", details: [...names, ...along, ...data, ...starts, ...since, ...leaves.rest()] };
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
function config(name: string, line: Leaf | undefined, { isNew, files, spec }: Facts): Said {
  const what = `Config file ${plain(name)}`;
  const file = files.get(name);
  const [from, to] = [file?.from, file?.to].map((content) => content === undefined ? undefined : textOf(content));
  const at = isNew ? [] : spec.container.config_mounts.filter((mount) => mount.config_name === name)
    .map(({ target }) => ({ label: "at", to: plain(target ?? `/${name}`) }));
  if (line === undefined || file === undefined || from === null || to === null) {
    return { weight: "check", what, details: [...line === undefined ? [] : detailsOf(line), ...at], runsCode: true, note: "This page can't show it: it isn't text." };
  }
  if (to === undefined) return { weight: "check", what, details: [{ to: side(undefined) }] };
  const text = (content: string) => content === "" ? side("") : plain(content);
  const hosts = detailsOf({ ...line, from: undefined, to: "" }).slice(1);
  const details = [{ ...(from === undefined ? {} : { from: text(from) }), to: text(to) }, ...hosts, ...at];
  const odd = oddText(to);
  return { weight: isNew && odd === null ? "program" : "check", what, details, runsCode: !isNew, note: odd };
}

const RUNS_OTHER_CODE = "This variable can make the app run other code.";

const isBare = (value: unknown): boolean => value === null || value === undefined || (typeof value === "object" && Object.values(value).every(isBare));

/** What a request for hardware keeps with nothing set, which reads in a line as if it were gone. */
function hollow({ devices, device_reservations }: RequestedServiceSpec["container"]["resources"], group: string): Detail[] {
  const [, kind, at] = group.split(".");
  const kept = (kind === "devices" ? devices : device_reservations)[Number(at)];
  const bare = kept !== undefined && (isBare(kept) || ("capabilities" in kept && kept.capabilities.some(isBare)));
  return bare ? [{ label: "keeps", to: { said: "an entry with nothing set" } }] : [];
}

function said(group: string, leaves: Leaves, facts: Facts): Said {
  const { isNew } = facts;
  const head = headOf(group);
  const program = isNew ? "program" : "check";
  const at = Number(group.split(".")[1]);
  switch (head) {
    case "command":
    case "entrypoint": {
      const what = isNew ? (head === "command" ? "Start command" : "Entrypoint") : leaves.removed ? "Runs the image's own command" : "Runs a new command";
      return { weight: program, what, details: leaves.rest(), runsCode: true };
    }
    case "pre_deploy": {
      const owned = () => borrowed(facts.spec, facts.spec.pre_deploy?.environment);
      if (leaves.get("privileged")?.to === "true") {
        return { weight: "check", what: "Runs a command with full control of the Server", details: [...leaves.rest(), ...owned()], runsCode: true };
      }
      if (leaves.removed && facts.spec.pre_deploy === null) return { weight: "setting", what: "No command before the deploy", details: leaves.rest() };
      const variables = leaves.names.flatMap((leaf) => leaf.startsWith("environment.") ? [leaf.slice("environment.".length)] : []);
      if (variables.some((key) => LOADERS.test(key))) {
        return { weight: "check", what: "Runs a command before the deploy", details: [...leaves.rest(), ...owned()], runsCode: true, note: RUNS_OTHER_CODE };
      }
      if (!isNew && variables.length === leaves.names.length) return { weight: "setting", what: "Variables of the command before the deploy", details: [...leaves.rest(), ...owned()] };
      return { weight: program, what: "Runs a command before the deploy", details: [...leaves.rest(), ...owned()], runsCode: true };
    }
    case "healthcheck": {
      if (!leaves.has("test") || leaves.removed) return { weight: "setting", what: "Health check", details: leaves.rest() };
      return { weight: program, what: isNew ? "Runs a command as its health check" : "Runs a new command as its health check", details: leaves.rest(), runsCode: true };
    }
    case "ports":
      return port(leaves, isNew);
    case "volumes":
      return volume(leaves, at, facts);
    case "mounts": {
      const from = leaves.take("volume");
      const to = leaves.take("target");
      leaves.skip("no_copy", "false");
      leaves.skip("read_only", "false");
      return { weight: "setting", what: "Mounts a Volume", details: [{ to: `${from} → ${to}` }, ...leaves.rest()] };
    }
    case "configs":
      return config(isNew ? facts.spec.configs[at]?.name ?? "" : group.slice("configs.".length), leaves.get(isNew ? "content" : ""), facts);
    case "config_mounts":
      return { weight: isNew ? "setting" : "check", what: isNew ? "Puts a config file at" : "Changes where config files go", details: leaves.rest() };
    case "sealed_identity":
      return leaves.added ? { weight: "setting", what: "Starts holding secrets", details: leaves.rest() }
        : { weight: "check", what: "Changes whose secrets it can open", details: leaves.rest() };
    case "cap_drop":
      return { weight: isNew ? "setting" : "check", what: "Powers it gives up", details: leaves.rest() };
    case "resources": {
      const limit = group.split(".")[1] ?? "";
      if (limit === "shared_memory_bytes") return { weight: "setting", what: "Shared memory, in bytes", details: leaves.rest() };
      if (limit === "ulimits") return { weight: "setting", what: "Process limits", details: leaves.rest() };
      return { weight: "check", what: "Uses the Server's hardware", details: [...leaves.rest(), ...isNew ? [] : hollow(facts.spec.container.resources, group)] };
    }
  }
  const check = CHECKS[head];
  if (check !== undefined) return { weight: "check", what: check, details: leaves.rest() };
  const setting = SETTINGS[head];
  if (setting !== undefined) return { weight: "setting", what: setting, details: leaves.rest() };
  wordsFor(head, "");
  return { weight: "check", what: group, name: true, details: leaves.rest() };
}

export const sealedIn = (value: EnvValue): SealedValue[] => typeof value === "string" ? [] : "sealed" in value ? [value] : value.template.filter((part) => typeof part === "object");

/** What the secrets in `environment` are saved as and belong to, where that isn't their variable's name and the Service itself. */
function borrowed({ container: { sealed_identity: identity } }: RequestedServiceSpec, environment: Readonly<Record<string, EnvValue>> = {}): Detail[] {
  return Object.entries(environment).flatMap(([name, value]) => {
    const secrets = sealedIn(value);
    const keys = [...new Set(secrets.map(({ key }) => key))].filter((key) => key !== name);
    const owners = [...new Set(secrets.flatMap(({ scope }) => scope === "shared" ? [] : [scope.service]))].filter((owner) => owner !== identity?.service);
    return [
      ...keys.length === 0 ? [] : [{ label: "the secret saved as", to: keys.map(plain).join(", ") }],
      ...owners.length === 0 ? [] : [{ label: "belongs to the Service with ID", to: owners.map(plain).join(", ") }],
    ];
  });
}

function variable(key: string, leaf: Leaf, { spec }: Facts): Said {
  const value = Object.hasOwn(spec.container.environment, key) ? spec.container.environment[key] : undefined;
  const details = [...detailsOf(leaf), ...value === undefined ? [] : borrowed(spec, { [key]: value })];
  if (leaf.to !== undefined && LOADERS.test(key)) {
    return { weight: "check", what: key, name: true, details, note: RUNS_OTHER_CODE, runsCode: true };
  }
  return { weight: "setting", what: key, name: true, details };
}

function imageRow({ from, to = "" }: Leaf, isNew: boolean): Said {
  const other = !isNew && image(from ?? "").repository !== image(to).repository;
  const { tag } = image(to);
  return {
    weight: other ? "check" : "program", what: other ? "Runs a different program" : isNew ? "Image" : "New image", runsCode: other,
    details: [{ ...(from === undefined ? {} : { from: shownImage(from) }), to: shownImage(to) }],
    note: tag === null ? "Ployz Cloud named this build." : `Ployz Cloud says this build is ${plain(tag)}. This page can't check that.`,
  };
}

/** Fields a person writes text in. Any other holds only machine names, where a letter outside plain English is out of place. */
const PROSE = /^(env|pre_deploy|labels|command|entrypoint|healthcheck|configs)(\.|$)/u;

/** Settings that are only on or off. Their row says which, so `true` beside it says nothing more. */
const FLAGS = new Set(["init", "open_stdin", "privileged", "tty"]);

const HIDDEN_HOST = {
  secret: "This page can't see where this sends data.",
  replaced: "This named where it sends data. Now a secret does, and this page can't see it.",
} satisfies Record<HiddenHost, string>;

/** Each reason a row needs a person's eyes whatever it's about. */
function warnings(group: string, leaves: ReadonlyMap<string, Leaf>): string[] {
  const names = !PROSE.test(group);
  const keys = [group, ...leaves.keys()].map((key) => lookalike(key, true));
  const readAsLines = [...leaves].filter(([leaf]) => !group.startsWith("configs.") || leaf === "name");
  const texts = readAsLines.flatMap(([leaf, { to, hosts }]) => [...to === undefined ? [] : [lookalike(to, names || leaf === "name")], ...hosts.map((host) => lookalike(host, true))]);
  const odd = [...keys, ...texts].find((found) => found !== null);
  const hosts = [...leaves.values()].flatMap(({ hidden }) => hidden === undefined ? [] : [HIDDEN_HOST[hidden]]);
  return [...odd == null ? [] : [odd], ...new Set(hosts)];
}

/** What a line says of one field, with a dash told apart from a value that isn't set. */
function leafOf(line: FieldLine, { literal }: Facts): Leaf {
  const wasDash = literal.from.has(line.field);
  const from = line.from === UNSET && !wasDash ? undefined : line.from;
  const to = line.to === UNSET || (line.to === BOTH_UNSET && wasDash) ? undefined : line.to;
  return { from, to: literal.to.get(line.field) ?? to, fromHosts: line.from_hosts ?? [], hosts: line.hosts ?? [], hidden: line.hidden_host };
}

/** The part of a region's line a signature covers: its name alone. */
const NAMED: Pick<Leaf, "fromHosts" | "hosts" | "hidden"> = { fromHosts: [], hosts: [], hidden: undefined };
const regionName = (region: string, { to }: Leaf): Leaf => to === undefined ? { ...NAMED, from: region, to } : { ...NAMED, from: undefined, to: region };

/**
 * The rows `lines`, all of one Service, make.
 *
 * @throws {Refusal} for a field this page has no words for, or two lines about one field.
 */
export function rowsOf(lines: readonly FieldLine[], facts: Facts): Row[] {
  const groups = new Map<string, { group: string; unsigned: boolean; leaves: Map<string, Leaf> }>();
  const put = (group: string, unsigned: boolean, name: string, leaf: Leaf) => {
    const held = groups.get(`${unsigned} ${group}`) ?? { group, unsigned, leaves: new Map<string, Leaf>() };
    if (held.leaves.has(name)) {
      throw new Refusal("This page can't show all of this change", [`${plain(facts.spec.name)}: two fields read the same, ${plain(group)}.`], "Deploy it with ployz deploy instead.");
    }
    held.leaves.set(name, leaf);
    groups.set(`${unsigned} ${group}`, held);
  };
  for (const line of lines) {
    const { group, leaf: name } = placed(line.field, facts.isNew);
    const leaf = leafOf(line, facts);
    const covers = coverage(line, facts.placementSigned);
    if (covers === "name only") put(group, false, name, regionName(name, leaf));
    put(group, covers !== "signed", name, leaf);
  }
  const imageFirst = [...groups.values()].sort((left, right) => Number(right.group === "image") - Number(left.group === "image"));
  return imageFirst.flatMap(({ group, unsigned, leaves }): Row[] => {
    if (facts.isNew && OWN.has(group)) return [];
    const head = headOf(group);
    const row: Said = unsigned ? { weight: "unsigned", what: UNSIGNED.get(group) ?? UNSIGNED.get(head) ?? group, details: unsignedDetails(group, leaves, facts) }
      : named(group, leaves, facts);
    const odd = warnings(group, leaves);
    const check = !unsigned && odd.length > 0;
    const details = FLAGS.has(group) ? row.details.filter(({ label, from, to }) => label !== undefined || from !== undefined || to !== "true") : row.details;
    const note = [...odd, ...row.note == null ? [] : [row.note]].join(" ");
    return [{ name: false, runsCode: false, ...row, details, note: note === "" ? null : note, ...(check ? { weight: "check" } : {}) }];
  });
}

function named(group: string, leaves: ReadonlyMap<string, Leaf>, facts: Facts): Said {
  const only = leaves.get("");
  if (group.startsWith("env.") && only !== undefined) return variable(group.slice("env.".length), only, facts);
  if (group === "image" && only !== undefined) return imageRow(only, facts.isNew);
  if (group === "regions") return { weight: "setting", what: "Which regions may run it", details: [...leaves.values()].flatMap((leaf) => detailsOf(leaf)) };
  return said(group, new Leaves(headOf(group), leaves), facts);
}

function unsignedDetails(group: string, leaves: ReadonlyMap<string, Leaf>, { spec }: Facts): Detail[] {
  if (headOf(group) !== "volumes") return new Leaves(headOf(group), leaves).rest();
  const key = plain(spec.volumes[Number(group.split(".")[1])]?.reference ?? "");
  const size = (text: string | undefined) => text === undefined ? side(undefined) : gib(Number(text));
  return [...leaves.values()].map(({ from, to }) => ({ key, ...(from === undefined ? {} : { from: size(from) }), to: size(to) }));
}
