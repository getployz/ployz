/**
 * A spec with every field set, on two sides that differ in every value. The types ask for all of it: a field or a form
 * the Engine adds fails to compile here until it's set, and then the every-field test changes it.
 */
import type { EnvValue, HealthcheckSpec, HostBind, PortPublication, RequestedServiceSpec, RestartPolicy, SealedScope, ServiceMode, ServiceNetwork, VolumeSource } from "@ployz/sdk";
import { environmentId } from "@ployz/sdk/config";

type Plain = string | number | boolean;
type Set<T> = Exclude<T, null | undefined>;
/** `T` with no field left out or null, however deep. */
type Whole<T> = T extends Plain ? T : T extends readonly unknown[] ? { [K in keyof T]: Whole<T[K]> } : { [K in keyof T]-?: Whole<Set<T[K]>> };
/** Every form of `Union`, each whole, by its tag. */
type Forms<Union, Tag extends keyof Union> = { readonly [Form in Union[Tag] & string]: Whole<Extract<Union, { [K in Tag]: Form }>> };

export type Side = 0 | 1;
export const NAMESPACE = "shop--production";
export const MACHINES = ["a", "b"].map((letter, at) => ({ id: letter.repeat(32), name: `machine-${at + 1}` }));
export const uuid = (digit: number) => `${digit}`.repeat(8) + `-${digit}${digit}${digit}${digit}-4${digit}${digit}${digit}-8${digit}${digit}${digit}-` + `${digit}`.repeat(12);
export const OWN = uuid(1);
export const digest = (digit: string) => `@sha256:${digit.repeat(64)}`;
export const sealed = (byte: number, scope: SealedScope, key: string) => ({ sealed: Buffer.alloc(48, byte).toString("base64"), scope, key });
export const identity = (service: string) => ({ organization: "ada", environment: environmentId(NAMESPACE), service });

const pick = <T,>(side: Side, one: T, other: T): T => side === 0 ? one : other;

type Birth = Whole<Set<Extract<VolumeSource, { kind: "provisioned" }>["birth"]>>;
/** One birth in the two forms the Engine takes: a Volume that began on a Server, or one taken over there. */
function births(side: Side, name: string): { readonly began: Birth; readonly adopted: Birth } {
  const { adopts, first_on, restored, ...born } = {
    namespace: NAMESPACE, name, made_at: 1_700_000_000_000 + side, nonce: `${side + 1}`.repeat(32),
    adopts: MACHINES[side]!.id, first_on: MACHINES[side]!.id, restored: side === 0,
  } as unknown as Birth;
  return { began: { ...born, first_on, restored } as Birth, adopted: { ...born, adopts } as Birth };
}

const volumes = (side: Side): Forms<VolumeSource, "kind"> => ({
  bind: {
    kind: "bind", machine_path: `/srv/${side}`, create_machine_path: side === 0, propagation: pick(side, "shared", "slave"), recursive: pick(side, "disabled", "readonly"),
  },
  external: { kind: "external", name: `outside${side}` },
  ordinary: {
    kind: "ordinary", name: `named${side}`, driver: { name: pick(side, "local", "nfs"), options: { o: `opt${side}` } }, labels: { team: `team${side}` }, birth: births(side, `named${side}`).adopted,
  },
  provisioned: { kind: "provisioned", name: `sized${side}`, maximum_bytes: 1024 ** 3 * (1 + side), labels: { team: `team${side}` }, birth: births(side, `sized${side}`).began },
  tmpfs: { kind: "tmpfs", size_bytes: 1024 + side, mode: 448 + side, options: [["noexec", `v${side}`]] },
});

const binds = (side: Side): Forms<HostBind, "kind"> => ({
  all: { kind: "all" },
  address: { kind: "address", address: `10.0.0.${1 + side}` },
  prefix: { kind: "prefix", prefix: `10.${side}.0.0/16` },
});

function ports(side: Side): Whole<PortPublication>[] {
  const web = (at: number) => ({
    hostname: `${pick(side, "a", "b")}${at}.example.com`, load_balancer_port: 8443 + side, container_port: 80 + side, http_protocol: pick<"http" | "https">(side, "http", "https"),
  });
  const forms = (bind: Whole<HostBind>, at: number): Forms<PortPublication, "mode"> => ({
    ingress: { mode: "ingress", ...web(at) },
    // Open and only never go together, so the second form of a login follows below.
    ingress_login: { mode: "ingress_login", ...web(at + 1), login: { open: [`/open${side}`], user_header: pick(side, "X-User", "X-Who") } } as Whole<Extract<PortPublication, { mode: "ingress_login" }>>,
    host: { mode: "host", bind, published_port: 9000 + at + side * 100, container_port: 9000 + side, transport_protocol: pick(side, "tcp", "udp") },
  });
  const { all, address, prefix } = binds(side);
  const first = forms(all, 0);
  return [
    ...Object.values(first), forms(address, 3).host, forms(prefix, 6).host,
    { ...first.ingress_login, ...web(9), login: { only: [`/only${side}`] } } as Whole<PortPublication>,
  ];
}

const healthchecks = (side: Side): Forms<HealthcheckSpec, "state"> => ({
  disabled: { state: "disabled" },
  http: { state: "http", path: `/up${side}`, port: 80 + side, timeout_seconds: 5 + side },
  configured: {
    state: "configured", test: ["CMD", `check${side}`], interval_millis: 10 + side, timeout_millis: 20 + side, start_period_millis: 30 + side,
    start_interval_millis: 40 + side, retries: 5 + side, deadline_millis: 60 + side,
  },
});
const restarts: Forms<RestartPolicy, "name"> = {
  no: { name: "no" }, always: { name: "always" }, "unless-stopped": { name: "unless-stopped" }, "on-failure": { name: "on-failure", maximum_retry_count: 3 },
};
const modes = (side: Side): Forms<ServiceMode, "mode"> => ({ replicated: { mode: "replicated", replicas: 2 + side }, global: { mode: "global" } });
const networks: { readonly [N in ServiceNetwork]: N } = { ingress_holder: "ingress_holder", tunnel: "tunnel", tunnel_origin: "tunnel_origin", unrecognized: "unrecognized" };

const variables = (side: Side): Record<string, EnvValue> => ({
  PLAIN: `v${side}`,
  SECRET: sealed(1 + side, { service: pick(side, OWN, uuid(2)) }, "SECRET"),
  SHARED: sealed(3 + side, "shared", pick(side, "SHARED", "LICENSE")),
  URL: { template: [pick(side, "https://a.example/", "https://b.example/"), sealed(5 + side, { service: pick(side, OWN, uuid(3)) }, pick(side, "TOKEN", "OTHER"))] },
});

export function full(side: Side): Whole<RequestedServiceSpec> {
  const matched = { servers: [`box-${side}`], services: [`svc-${side}`], labels: { disk: `disk${side}` } };
  const spec: Whole<Omit<RequestedServiceSpec, "container" | "pre_deploy">> & { container: object; pre_deploy: object } = {
    name: "full", mode: modes(side).replicated,
    container: {
      config_mounts: [{ config_name: pick(side, "one.conf", "two.conf"), target: `/etc/app${side}`, uid: 1 + side, gid: 1 + side, mode: 420 + side }],
      image: `nginx:1.2${side}${digest(`${1 + side}`)}`, command: ["serve", `--port=${side}`], entrypoint: [`/entry-${side}`],
      environment: variables(side), sealed_identity: { ...identity(pick(side, OWN, uuid(4))), ...side === 0 ? {} : { organization: "grace", environment: uuid(5) } },
      labels: { team: `team${side}` }, hostname: `web-${side}`, extra_hosts: [`db:10.0.0.${1 + side}`], cap_add: [pick(side, "NET_ADMIN", "SYS_TIME")],
      cap_drop: [pick(side, "CHOWN", "KILL")], healthcheck: healthchecks(side).http, pull_policy: pick(side, "always", "never"), init: side === 0,
      user: `100${side}`, working_directory: `/app${side}`, tty: side === 0, open_stdin: side === 0, privileged: side === 0,
      pid_mode: pick(side, "host", "container:db"),
      resources: {
        cpu_nanos: 1_000_000_000 + side, memory_bytes: 64_000_000 + side, memory_reservation_bytes: 32_000_000 + side, shared_memory_bytes: 1_000_000 + side,
        devices: [{ machine_path: `/dev/fuse${side}`, container_path: `/dev/seen${side}`, cgroup_permissions: pick(side, "rwm", "r") }],
        device_reservations: [{ driver: pick(side, "nvidia", "amd"), count: 1 + side, device_ids: [`id${side}`], capabilities: [["gpu", `cap${side}`]], options: { a: `opt${side}` } }],
        ulimits: { nofile: { soft: 10 + side, hard: 20 + side } },
      },
      stop_timeout_secs: 30 + side, stop_signal: pick(side, "SIGTERM", "SIGINT"), sysctls: { "net.core.somaxconn": `${100 + side}` },
      restart: { name: "on-failure", maximum_retry_count: 3 + side }, network: pick(side, networks.ingress_holder, networks.tunnel),
      shared_writes: [pick(side, "provisioned", "ordinary")],
    } satisfies Whole<Omit<RequestedServiceSpec["container"], "environment">> & { environment: object },
    placement: { constraints: [`node.labels.disk==disk${side}`] },
    regions: pick<Record<string, number>>(side, { fsn: 2 }, { nbg: 3 }),
    rows: [{ region: pick(side, "fsn", "nbg"), pool: pick(side, "fast", "slow"), labels: { disk: `disk${side}` }, without: [pick(side, "gpu", "arm")], count: 2 + side }],
    preferences: { prefer: matched, avoid: { servers: [`far-${side}`], services: [`loud-${side}`], labels: { disk: `old${side}` } } },
    ports: ports(side),
    volumes: [...Object.entries(volumes(side)).map(([reference, source]) => ({ reference, source })), { reference: `spare${side}`, source: { ...volumes(side).tmpfs, mode: 100 + side } }],
    mounts: ["bind", "external", "ordinary", "provisioned", "tmpfs"].map((volume, at) => ({
      volume, target: `/data${at}${side}`, read_only: side === 0, no_copy: side === 0, subpath: `sub${side}`,
    })),
    configs: [{ name: "one.conf", content: [97 + side] }, { name: "two.conf", content: [99 + side] }],
    pre_deploy: {
      command: ["migrate", `step${side}`], environment: variables(side), privileged: side === 0, timeout_millis: 1000 + side, user: `app${side}`,
    } satisfies Whole<Omit<Set<RequestedServiceSpec["pre_deploy"]>, "environment">> & { environment: object },
    update: { order: pick(side, "start_first", "stop_first"), monitor_millis: 5 + side, snapshot_before_start: [`svc-${side}`] },
  };
  return spec as unknown as Whole<RequestedServiceSpec>;
}

/** The forms one spec can't hold at once, each as the value at a path of {@link full}. */
export const otherForms = (side: Side): readonly (readonly [string, unknown])[] => [
  ...Object.values(healthchecks(side)).map((form) => ["container.healthcheck", form] as const),
  ...Object.values(restarts).map((form) => ["container.restart", form] as const),
  ...Object.values(modes(side)).map((form) => ["mode", form] as const),
  ...Object.values(networks).map((form) => ["container.network", form] as const),
];
