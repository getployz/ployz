import type { Patch, PatchEdit, PortPublication, RequestedServiceSpec, RowKind, RowOp, ServiceId, SignedLine } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { lastKnown, secretWarnings, silentServers, summarizeDeploy } from "./deploy-summary";

// SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
const WEB = "1".repeat(32) as ServiceId;
const DIGEST = `sha256:${"a".repeat(64)}`;
const SECRET = { sealed: btoa("x".repeat(64)), scope: { service: "db" }, key: "TOKEN" } as const;

const read = (words: ReadonlyArray<{ readonly kind: string; readonly text?: string }>) => words.map(({ text }) => text).join("");
const lineOf = (patch: Patch, lines: ReadonlyArray<SignedLine> = []) =>
  summarizeDeploy(patch, lines).map(({ service, changes }) => `${service}: ${changes.map(read).join(", ")}`);
const editing = (...edits: PatchEdit[]): Patch => ({ namespace: "shop--production", services: { [WEB]: { edit: { name: "web", edits } } } });

const port = asTestDouble<PortPublication>();
const domain = (hostname: string, container_port = 80) => port({ mode: "ingress", hostname, load_balancer_port: 443, container_port });
const loggedIn = (hostname: string) => port({ mode: "ingress_login", hostname, load_balancer_port: 443, container_port: 80 });
const host = (published_port: number) => port({ mode: "host", published_port, container_port: 80, transport_protocol: "tcp" });
const NO_LIMITS = { cpu_nanos: null, memory_bytes: null, memory_reservation_bytes: null, shared_memory_bytes: null, devices: [], device_reservations: [], ulimits: {} };

type Kind = PatchEdit extends infer Edit ? Edit extends unknown ? keyof Edit : never : never;
/** An edit of each kind and the words a person must read for it. A kind the SDK adds fails to compile here. */
const EDITS = {
  image: [{ from: `nginx:1.27@${DIGEST}`, to: `nginx:1.29@${DIGEST}` }, "nginx 1.27 → 1.29"],
  command: [{ from: [], to: ["serve"] }, "start command"],
  entrypoint: [{ from: [], to: ["/run"] }, "entrypoint"],
  var: [{ key: "MODE", from: null, to: "debug" }, "variable MODE"],
  sealed_identity: [{ from: null, to: null }, "whose secrets it reads"],
  healthcheck: [{ from: null, to: null }, "healthcheck"],
  resources: [{ from: NO_LIMITS, to: { ...NO_LIMITS, memory_bytes: 1 } }, "resource limits"],
  restart: [{ from: "no", to: "always" }, "restart policy"],
  stop_timeout: [{ from: null, to: 5 }, "stop timeout"],
  stop_signal: [{ from: null, to: "SIGINT" }, "stop signal"],
  replicas: [{ from: { mode: { mode: "replicated", replicas: 1 } }, to: { mode: { mode: "replicated", replicas: 3 } } }, "3 copies"],
  placement: [{ from: {}, to: {} }, "placement"],
  ports: [{ from: [], to: [domain("shop.example.com")] }, "domain shop.example.com"],
  pre_deploy: [{ from: null, to: null }, "pre-deploy command"],
  update: [{ from: {}, to: {} }, "update order"],
  config: [{ name: "app.toml", from: null, to: [1] }, "config file app.toml"],
  config_mounts: [{ from: [], to: [] }, "where its config files go"],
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

  it("says a device apart from a memory limit", () => {
    const devices = [{ machine_path: "/dev/sda", container_path: "/dev/sda", cgroup_permissions: "rwm" }];
    const to = { ...NO_LIMITS, devices };
    expect(lineOf(editing({ resources: { from: NO_LIMITS, to } }))).toEqual(["web: access to the server's devices"]);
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
