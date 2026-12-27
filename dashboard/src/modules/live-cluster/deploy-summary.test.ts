import type { Patch, PatchEdit, PortPublication, RequestedServiceSpec, ResolvedServiceSpec, RowKind, RowOp, ServiceId, SignedLine } from "@ployz/sdk";
import { signedLines } from "@ployz/sdk/config";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { lastKnown, secretWarnings, silentServers, summarizeDeploy } from "./deploy-summary";

// SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
const WEB = "1".repeat(32) as ServiceId;
const DIGEST = `sha256:${"a".repeat(64)}`;
const SECRET = { sealed: btoa("x".repeat(64)), scope: { service: "00000000-0000-4000-8000-000000000002" }, key: "TOKEN" } as const;

const read = (words: ReadonlyArray<{ readonly kind: string; readonly text?: string }>) => words.map(({ text }) => text).join("");
const signedFor = (patch: Patch, installed: ResolvedServiceSpec[] = []) => signedLines(patch, installed, true, []);
const lineOf = (patch: Patch, lines: ReadonlyArray<SignedLine> = signedFor(patch)) =>
  summarizeDeploy(patch, lines).map(({ service, changes }) => `${service}: ${changes.map(read).join(", ")}`);
const editing = (...edits: PatchEdit[]): Patch => ({ namespace: "shop--production", services: { [WEB]: { edit: { name: "web", edits } } } });

const port = asTestDouble<PortPublication>();
const domain = (hostname: string, container_port = 80) => port({ mode: "ingress", hostname, load_balancer_port: 443, container_port, http_protocol: "http" });
const loggedIn = (hostname: string) => port({ mode: "ingress_login", hostname, load_balancer_port: 443, container_port: 80, http_protocol: "http", login: {} });
const host = (published_port: number, address?: string) => port({
  mode: "host", bind: address === undefined ? { kind: "all" } : { kind: "address", address }, published_port, container_port: 80, transport_protocol: "tcp",
});
const IDENTITY = { organization: "o", environment: "00000000-0000-4000-8000-000000000001", service: "00000000-0000-4000-8000-000000000002" };
const NO_LIMITS = { cpu_nanos: null, memory_bytes: null, memory_reservation_bytes: null, shared_memory_bytes: null, devices: [], device_reservations: [], ulimits: {} };

type Kind = PatchEdit extends infer Edit ? Edit extends unknown ? keyof Edit : never : never;
/** An edit of each kind and the words a person must read for it. A kind the SDK adds fails to compile here. */
const volume = (name: string) => ({ name, maximum_bytes: 1024, birth: { namespace: "shop--production", name, made_at: 1000, nonce: "0".repeat(32) } });
const EDITS = {
  image: [{ from: `nginx:1.27@${DIGEST}`, to: `nginx:1.29@${DIGEST}` }, "nginx 1.27 → 1.29"],
  command: [{ from: [], to: ["serve"] }, "start command"],
  entrypoint: [{ from: [], to: ["/run"] }, "entrypoint"],
  var: [{ key: "MODE", from: null, to: "debug" }, "variable MODE"],
  sealed_identity: [{ from: null, to: IDENTITY }, "whose secrets it reads"],
  healthcheck: [{ from: null, to: { state: "disabled" } }, "healthcheck"],
  resources: [{ from: NO_LIMITS, to: { ...NO_LIMITS, memory_bytes: 1 } }, "resource limits"],
  restart: [{ from: { name: "no" }, to: { name: "always" } }, "restart policy"],
  stop_timeout: [{ from: null, to: 5 }, "stop timeout"],
  stop_signal: [{ from: null, to: "SIGINT" }, "stop signal"],
  replicas: [{ from: { mode: { mode: "replicated", replicas: 1 } }, to: { mode: { mode: "replicated", replicas: 3 } } }, "3 copies"],
  placement: [{ from: { constraints: [] }, to: { constraints: ["node.labels.disk==fast"] } }, "placement"],
  ports: [{ from: [], to: [domain("shop.example.com")] }, "domain shop.example.com"],
  pre_deploy: [{ from: null, to: { command: ["migrate"], environment: {} } }, "pre-deploy command"],
  update: [{ from: { order: "start_first" }, to: { order: "stop_first" } }, "update order"],
  volume: [{ target: "/data", from: volume("data"), to: volume("data-2") }, "volume at /data"],
  config: [{ name: "app.toml", from: null, to: [1] }, "config file app.toml"],
  config_mounts: [{ from: [], to: [{ config_name: "app.toml", target: "/etc/app.toml" }] }, "where its config files go"],
} satisfies Record<Kind, readonly [unknown, string]>;
const edits = Object.entries(EDITS).map(([kind, [change]]) => ({ [kind]: change }) as PatchEdit);

describe("a Deploy's line for a running Service", () => {
  it.each(Object.entries(EDITS))("names a changed %s", (kind, [change, words]) => {
    expect(lineOf(editing({ [kind]: change } as PatchEdit))).toEqual([`web: ${words}`]);
  });

  it("hides no kind of change behind another", () => {
    const [line = ""] = lineOf(editing(...edits));
    for (const [, words] of Object.values(EDITS)) expect(line).toContain(words);
  });

  it("counts variables, and says one that goes", () => {
    const variable = (key: string, to: string | null): PatchEdit => ({ var: { key, from: "a", to } });
    expect(lineOf(editing(variable("A", "b"), variable("B", null), variable("C", "b")))).toEqual(["web: 3 variables"]);
    expect(lineOf(editing(variable("A", null)))).toEqual(["web: variable A removed"]);
  });

  it("names each domain and port that comes, goes, moves or loses its login", () => {
    const ports = (from: PortPublication[], to: PortPublication[]) => lineOf(editing({ ports: { from, to } }));
    expect(ports([domain("old.example.com")], [domain("new.example.com"), host(5432)])).toEqual(["web: domain new.example.com, port 5432, domain old.example.com removed"]);
    expect(ports([domain("a.example.com")], [domain("a.example.com", 8080)])).toEqual(["web: domain a.example.com to port 8080"]);
    expect(ports([loggedIn("a.example.com")], [domain("a.example.com")])).toEqual(["web: domain a.example.com without its login"]);
  });

  it("says a build that keeps its tag is another one, without its digest", () => {
    expect(lineOf(editing({ image: { from: `app:main@${DIGEST}`, to: `app:main@sha256:${"b".repeat(64)}` } }))).toEqual(["web: app main, another build"]);
  });

  it("tells a device given from one taken away, and both from a memory limit", () => {
    const device = (path: string, cgroup_permissions = "rwm") => ({ machine_path: path, container_path: path, cgroup_permissions });
    const resources = (from: ReturnType<typeof device>[], to: ReturnType<typeof device>[], memory_bytes: number | null = null) =>
      lineOf(editing({ resources: { from: { ...NO_LIMITS, devices: from }, to: { ...NO_LIMITS, devices: to, memory_bytes } } }));
    const [sda, sdb] = [device("/dev/sda"), device("/dev/sdb")];
    expect(resources([], [sda])).toEqual(["web: access to the server's devices"]);
    expect(resources([sda], [])).toEqual(["web: access to the server's devices removed"]);
    expect(resources([sda], [sda, sdb])).toEqual(["web: more access to the server's devices"]);
    expect(resources([sda], [device("/dev/sda", "r")])).toEqual(["web: less access to the server's devices"]);
    expect(resources([sda], [sdb])).toEqual(["web: different access to the server's devices"]);
    expect(resources([], [sda], 64_000_000)).toEqual(["web: access to the server's devices, resource limits"]);
  });

  it("says a port that opens to every address, and each of two that share a number", () => {
    const ports = (from: PortPublication[], to: PortPublication[]) => lineOf(editing({ ports: { from, to } }));
    expect(ports([host(5432, "127.0.0.1")], [host(5432)])).toEqual(["web: port 5432 open to every address"]);
    expect(ports([host(5432)], [host(5432, "127.0.0.1")])).toEqual(["web: port 5432 settings"]);
    expect(ports([host(5432, "127.0.0.1")], [host(5432, "10.0.0.5"), host(5432, "127.0.0.1"), host(80)])).toEqual(["web: port 5432 settings, port 80"]);
  });

  it("says a count the copies disagree on, which no edit holds", () => {
    const running = (replicas: number) => asTestDouble<ResolvedServiceSpec>()({
      name: "web", service_id: WEB, mode: { mode: "replicated", replicas }, container: { image: "nginx:1.27", pull_policy: "missing", restart: { name: "unless-stopped" } },
    });
    const patch = editing({ image: { from: "nginx:1.27", to: "nginx:1.29" } });
    expect(lineOf(patch, signedFor(patch, [running(4), running(2)]))).toEqual(["web: nginx 1.27 → 1.29, 4 copies"]);
  });

  it("says something for every line it signs, on its own", () => {
    const unknown: SignedLine = { kind: "field", service: { state: "running", name: "web", id: WEB.slice(0, 12) }, field: "warp drive.speed", from: "-", to: "9" };
    expect(lineOf(editing(), [unknown])).toEqual(["web: warp drive"]);
    const patch = editing(...edits);
    const lines = signedFor(patch).filter(({ kind }) => kind === "field");
    expect(lines.length).toBeGreaterThanOrEqual(edits.length);
    for (const line of lines) expect(lineOf(patch, [line]), JSON.stringify(line)).not.toEqual(["web: "]);
  });

  it("names a removed Service", () => {
    expect(lineOf({ namespace: "shop--production", services: { [WEB]: { remove: { name: "old" } } } })).toEqual(["old: removed"]);
  });
});

it("names each setting a new Service signs, one no version of this page knows too", () => {
  const volume = asTestDouble<RequestedServiceSpec["volumes"][number]>();
  const spec = asTestDouble<RequestedServiceSpec>()({
    name: "db", mode: { mode: "replicated", replicas: 1 }, ports: [host(5432)],
    volumes: [
      volume({ source: { kind: "provisioned", name: "db-data", maximum_bytes: 1, labels: {} } }),
      volume({ source: { kind: "bind", machine_path: "/var/run/docker.sock", create_machine_path: false, propagation: null, recursive: null } }),
    ],
    container: asTestDouble<RequestedServiceSpec["container"]>()({ image: `postgres:17@${DIGEST}`, environment: { TOKEN: SECRET, MODE: "a" }, privileged: true }),
  });
  const signed = ["container.image", "container.command", "container.environment.TOKEN", "container.environment.MODE", "container.sealed_identity", "container.privileged", "volumes", "mounts", "ports", "warp_drive"]
    .map((field): SignedLine => ({ kind: "field", service: { state: "new", name: "db" }, field, to: "x" }));
  expect(lineOf({ namespace: "shop--production", new: [spec] }, signed)).toEqual([
    "db: new, postgres 17, start command, 2 variables, full control of its server, volume db-data, the server's /var/run/docker.sock, port 5432, warp drive",
  ]);
  for (const line of signed) expect(lineOf({ namespace: "shop--production", new: [spec] }, [line]), JSON.stringify(line)).not.toEqual(["db: new"]);
});

describe("a Deploy's warnings", () => {
  const web = { state: "running", name: "web", id: WEB } as const;
  const warned = (line: SignedLine, silent: string[] = [], patch: Patch = editing()) => secretWarnings(patch, [line], silent).map(read);
  const keys = ["DB_PASSWORD"];

  it.each<[string, SignedLine, string | null]>([
    ["opens another's", { kind: "opens", service: web, owner: "db", keys }, "web will be able to read db's DB_PASSWORD."],
    ["reads a running one's", { kind: "reads", service: web, owner: "db", keys }, "web will be able to read db's DB_PASSWORD."],
    ["shares a holder's", { kind: "shares", service: web, holder: "api", keys }, "web will be able to read api's DB_PASSWORD."],
    ["opens another environment's", { kind: "foreign", service: web, keys }, "web will be able to read another environment's DB_PASSWORD."],
    ["opens nobody's", { kind: "unlisted", service: web, shared: false, unanswered: false, keys }, "web will be able to read DB_PASSWORD that no service on your servers has."],
    ["may open a silent Server's", { kind: "unlisted", service: web, shared: false, unanswered: true, keys }, "web will be able to read DB_PASSWORD that may be another service's: machine-2 didn't answer."],
    ["may save over a silent Server's", { kind: "saved", service: web, unanswered: true, keys }, "web will be able to read DB_PASSWORD that may be another service's: machine-2 didn't answer."],
    ["saves its own", { kind: "saved", service: web, unanswered: false, keys }, null],
    ["changes a setting", { kind: "field", service: web, field: "container.image", to: "x" }, null],
    ["is removed", { kind: "removed", service: { state: "gone", name: "web", id: WEB } }, null],
  ])("a Service that %s", (_name, line, words) => {
    expect(warned(line, ["machine-2"])).toEqual(words === null ? [] : [words]);
  });

  it("says nothing of a secret that starts in the same Deploy, as a template's do", () => {
    const patch = { namespace: "shop--production", new: [asTestDouble<RequestedServiceSpec>()({ name: "db" })] };
    expect(warned({ kind: "reads", service: { state: "new", name: "web" }, owner: "db", keys }, [], patch)).toEqual([]);
  });

  it("says a variable whose address a secret hides, though the Service's line counts it", () => {
    const variable = (key: string, to: Extract<PatchEdit, { var: unknown }>["var"]["to"]): PatchEdit => ({ var: { key, from: "https://api.shop.com/x", to } });
    const hidden = (...changes: PatchEdit[]) => secretWarnings(editing(...changes), signedFor(editing(...changes)).filter(({ kind }) => kind === "field"), []).map(read);
    expect(hidden(variable("URL", { template: ["https://", SECRET, "/x"] }))).toEqual(["web's URL hides its address."]);
    expect(hidden(variable("A", "1"), variable("URL", SECRET))).toEqual(["web's URL hides its address."]);
    expect(hidden(variable("URL", { template: ["postgres://u:", SECRET, "@db/x"] }))).toEqual(["web's URL may hide its address."]);
  });

  it("counts more secrets than a person reads at a glance", () => {
    expect(warned({ kind: "reads", service: web, owner: "db", keys: ["A", "B", "C"] })).toEqual(["web will be able to read db's 3 secrets."]);
  });
});

describe("a Deploy's line on a silent Server", () => {
  const silent = { id: "b".repeat(32), name: "machine-2" };
  const line = (...rows: RowOp[]) => silentServers(editing(), lastKnown([rows], [silent]));
  const machine = asTestDouble<RowOp>()({ op: "put", kind: "machine", row: { machine: { id: silent.id } } });
  const copy = (service_id: string) => asTestDouble<RowOp>()({ op: "put", kind: "container", row: { container_id: "c1", machine_id: silent.id, resolved_spec: { service_id } } });
  const undecoded = (kind: RowKind, key: string): RowOp => ({ op: "incomplete", kind, key });
  const unsure = "machine-2 didn't answer. If web runs there, it won't change.";
  const holds = "machine-2 didn't answer, so web won't change there.";

  it("says it only when that Server last held a Service this Deploy changes", () => {
    expect(line(machine, copy(WEB))).toBe(holds);
    expect(line(machine, copy("2".repeat(32)))).toBeNull();
    expect(line(machine)).toBeNull();
  });

  it("takes the last row read for a Server that went silent, and says it may when no row was ever read", () => {
    expect(line(machine, undecoded("machine", silent.id), copy(WEB), undecoded("container", "c1"))).toBe(holds);
    expect(line(machine, undecoded("container", "c2"))).toBe(unsure);
    expect(line(machine, undecoded("machine", silent.id))).toBe(unsure);
    expect(line()).toBe(unsure);
    expect(silentServers(editing(), lastKnown([], [silent]))).toBe(unsure);
  });
});
