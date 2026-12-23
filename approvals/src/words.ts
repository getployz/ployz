/**
 * What this page calls each field a deploy can set. A field with no words here can't be shown, so the page refuses it:
 * a new Engine field blocks the approve button until someone says here what it means.
 */
import { Refusal } from "./refusal.ts";
import { plain } from "./text.ts";

/** One part of a group, in the page's words, with the `key` a machine reads where the part has one. */
export type Label = { readonly label?: string; readonly key?: string };

/**
 * By the group's first word, then by the path inside it. `*` stands for a name someone chose and `#` for a place in a
 * list. A part with no words of its own, `""`, is all its row is about.
 */
const PARTS: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  cap_add: {}, cap_drop: {}, command: {}, entrypoint: {}, extra_hosts: {}, hostname: {}, image: {}, init: {}, network: {}, open_stdin: {},
  pid_mode: {}, privileged: {}, pull_policy: {}, shared_writes: {}, stop_signal: {}, tty: {}, user: {}, working_directory: {},
  stop_timeout_secs: { "": "seconds" },
  config_mounts: { config_name: "file", target: "at", uid: "owned by user", gid: "owned by group", mode: "permissions" },
  healthcheck: {
    state: "kind", test: "command", interval_millis: "every, in ms", timeout_millis: "gives up after, in ms",
    start_period_millis: "first waits, in ms", start_interval_millis: "while starting, every, in ms", retries: "tries",
    deadline_millis: "in all at most, in ms", path: "path", port: "port", timeout_seconds: "gives up after, in seconds",
  },
  labels: { "*": "" },
  mode: { mode: "kind", replicas: "copies" },
  mounts: { volume: "Volume", target: "at", read_only: "read only", no_copy: "starts without the image's files", subpath: "only its folder" },
  placement: { constraints: "" },
  ports: {
    mode: "kind", hostname: "address", load_balancer_port: "public port", container_port: "port inside", http_protocol: "protocol",
    published_port: "port", transport_protocol: "protocol", "bind.kind": "listens on", "bind.address": "listens on", "bind.prefix": "listens on",
    login: "sign-in", "login.open": "no sign-in on", "login.only": "asks for a sign-in only on", "login.user_header": "says who signed in, in the header",
  },
  pre_deploy: {
    command: "command", "environment.*": "", privileged: "full control of the Server", timeout_millis: "gives up after, in ms", user: "runs as user",
  },
  preferences: {
    "prefer.servers": "rather on", "prefer.services": "rather beside", "prefer.labels.*": "rather where",
    "avoid.servers": "rather not on", "avoid.services": "rather not beside", "avoid.labels.*": "rather not where",
  },
  regions: { "*": "" },
  resources: {
    machine_path: "device", container_path: "seen as", cgroup_permissions: "may", driver: "driver", count: "how many", device_ids: "which",
    "capabilities.#": "for", "options.*": "option", "*.soft": "soft limit", "*.hard": "hard limit",
  },
  restart: { name: "", maximum_retry_count: "tries at most" },
  rows: { region: "region", pool: "pool", "labels.*": "only where", without: "never where", count: "copies" },
  sealed_identity: { organization: "organization", environment: "Environment", service: "sealed for" },
  sysctls: { "*": "" },
  update: { order: "order", monitor_millis: "watched for, in ms", snapshot_before_start: "restore point first of" },
  volumes: {
    reference: "called", "source.kind": "kind", "source.name": "name", "source.maximum_bytes": "size",
    "source.machine_path": "path", "source.create_machine_path": "makes the folder when it's missing", "source.propagation": "passes on mounts",
    "source.recursive": "folders mounted inside it", "source.driver.name": "driver", "source.driver.options.*": "driver option",
    "source.labels.*": "label", "source.size_bytes": "size in bytes", "source.mode": "permissions", "source.options.#": "option",
    "source.birth.first_on": "started on", "source.birth.adopts": "taken over on", "source.birth.restored": "from a restore",
    "source.birth.namespace": "made in", "source.birth.name": "made as", "source.birth.made_at": "made", "source.birth.nonce": "ID",
  },
};

const WHOLE: Label = {};

/** `field`, whose words this page doesn't have. */
const unknown = (field: string) => new Refusal("This page can't show all of this change", [`It sets ${plain(field)}, which this page doesn't know.`],
  "Deploy it with ployz deploy instead.");

/**
 * What to call `leaf` of a group that starts with `head`.
 *
 * @throws {Refusal} when this page has no words for it.
 */
export function wordsFor(head: string, leaf: string): Label {
  const parts = Object.hasOwn(PARTS, head) ? PARTS[head] : undefined;
  if (parts === undefined) throw unknown(leaf === "" ? head : `${head}.${leaf}`);
  const exact = Object.hasOwn(parts, leaf) ? parts[leaf] : undefined;
  if (exact !== undefined) return exact === "" ? WHOLE : { label: exact };
  if (leaf === "") return WHOLE;
  for (const [pattern, label] of Object.entries(parts)) {
    const found = new RegExp(`^${pattern.replaceAll(".", "\\.").replace("*", "(.+)").replace("#", "\\d+")}$`, "su").exec(leaf);
    if (found === null) continue;
    const key = found[1] === undefined ? {} : { key: plain(found[1]) };
    return label === "" ? key : { label, ...key };
  }
  throw unknown(`${head}.${leaf}`);
}
