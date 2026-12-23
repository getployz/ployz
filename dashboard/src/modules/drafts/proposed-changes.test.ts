import type { Patch, RequestedServiceSpec, ResolvedServiceSpec, ServiceId } from "@ployz/sdk";
import { stagePatch } from "@ployz/sdk/config";
import { describe, expect, it } from "vitest";
import { type Change, proposedPatch } from "#/modules/drafts/proposed-changes";
import { landEdits } from "#/modules/live-cluster/environment-model";
import { newService } from "#/modules/live-cluster/settings-values";

const NAMESPACE = "shop--production";
// SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
const [WEB, DB, EU] = ["1", "2", "3"].map((digit) => digit.repeat(32)) as [ServiceId, ServiceId, ServiceId];
const SEALED = { sealed: Buffer.alloc(64, 7).toString("base64"), scope: "shared", key: "TOKEN" } as const;

/** `name` as a Server runs it, every setting its default but `rest`. */
const running = (id: ServiceId, name: string, container: Partial<RequestedServiceSpec["container"]>, rest: Partial<RequestedServiceSpec> = {}) => {
  const made = newService(name, "nginx:1.28");
  if (!made.ok) throw new Error(made.why);
  const spec = stagePatch({ namespace: NAMESPACE }, { put_new: { spec: made.value } }).new?.[0];
  if (spec === undefined) throw new Error("nothing was staged");
  // SAFETY: a spec with no volumes resolves to itself, its Service ID beside it.
  return { ...spec, ...rest, container: { ...spec.container, ...container }, service_id: id } as ResolvedServiceSpec;
};
const domain = (hostname: string) => ({ mode: "ingress", hostname, load_balancer_port: 443, container_port: 80, http_protocol: "https" }) as const;
const LIVE = [
  running(WEB, "web", { environment: { MODE: "live", TOKEN: SEALED } }, { ports: [domain("www.example.com")] }),
  running(DB, "db", {}, { ports: [domain("db.example.com")] }),
  running(EU, "eu", {}, { mode: { mode: "replicated", replicas: 3 }, regions: { fra: 2, syd: 1 } }),
];

type Asked = Change extends infer Each ? Each extends { service: string } ? Omit<Each, "service"> : never : never;
const propose = (service: string, asked: ReadonlyArray<Asked>) =>
  proposedPatch(NAMESPACE, LIVE, asked.map((change) => ({ service, ...change })));

const patchOf = (service: string, asked: ReadonlyArray<Asked>): Patch => {
  const made = propose(service, asked);
  if (!made.ok) throw new Error(made.why);
  return made.value;
};

/** `web` once the proposal lands on it, as a Deploy would start it. */
const landed = (service: string, asked: ReadonlyArray<Asked>) => {
  const id = { web: WEB, eu: EU }[service] ?? WEB;
  const change = patchOf(service, asked).services?.[id];
  const spec = LIVE.find((live) => live.service_id === id);
  if (change === undefined || !("edit" in change) || spec === undefined) throw new Error("no edit was proposed");
  return landEdits(spec, change.edit.edits);
};

const login = { mode: "ingress_login", hostname: "www.example.com" };

describe("a proposed change", () => {
  // Catches a kind the dashboard stages that an agent can't propose, or that proposes another value than it said.
  it.each<readonly [string, ReadonlyArray<Asked>, object]>([
    ["image", [{ set: "image", to: "nginx:1.29" }], { container: { image: "nginx:1.29" } }],
    ["command", [{ set: "command", to: ["serve", "-v"] }], { container: { command: ["serve", "-v"] } }],
    ["var", [{ set: "var", key: "MODE", to: "new" }], { container: { environment: { MODE: "new", TOKEN: SEALED } } }],
    ["var unset", [{ set: "var", key: "MODE", to: null }], { container: { environment: { TOKEN: SEALED } } }],
    ["a secret unset", [{ set: "var", key: "TOKEN", to: null }], { container: { environment: { MODE: "live" } } }],
    ["replicas", [{ set: "replicas", to: 4 }], { mode: { mode: "replicated", replicas: 4 } }],
    ["region", [{ set: "region", to: "fra" }], { placement: { constraints: ["node.labels.region==fra"] } }],
    ["healthcheck path", [{ set: "healthcheck", to: { path: "/up", timeout_seconds: 30 } }], { container: { healthcheck: { state: "http", path: "/up", port: 80, timeout_seconds: 30 } } }],
    ["healthcheck command", [{ set: "healthcheck", to: { command: "true" } }], { container: { healthcheck: { state: "configured", test: ["CMD-SHELL", "true"] } } }],
    ["healthcheck off", [{ set: "healthcheck", to: "off" }], { container: { healthcheck: { state: "disabled" } } }],
    ["cpu and memory together", [{ set: "cpu", to: 0.5 }, { set: "memory", to: 1 }], { container: { resources: { cpu_nanos: 5e8, memory_bytes: 1e9 } } }],
    ["restart", [{ set: "restart", to: "on-failure", retries: 3 }], { container: { restart: { name: "on-failure", maximum_retry_count: 3 } } }],
    ["stop signal", [{ set: "stop_signal", to: "SIGINT" }], { container: { stop_signal: "SIGINT" } }],
    ["stop grace", [{ set: "stop_grace", to: 45 }], { container: { stop_timeout_secs: 45 } }],
    ["update order", [{ set: "update_order", to: "stop_first" }], { update: { order: "stop_first" } }],
    ["pre-deploy", [{ set: "pre_deploy", to: { command: "migrate" } }], { pre_deploy: { command: ["/bin/sh", "-c", "migrate"], timeout_millis: 300_000 } }],
    ["config file", [{ set: "config_file", key: "app.toml", to: { content: "a", mount: "/etc/app.toml" } }], { configs: [{ name: "app.toml", content: [97] }], container: { config_mounts: [{ config_name: "app.toml", target: "/etc/app.toml" }] } }],
    ["two domains", [{ set: "domain", key: "a.example.com", to: 80 }, { set: "domain", key: "b.example.com", to: 81 }], { ports: [{ hostname: "www.example.com" }, { hostname: "a.example.com" }, { hostname: "b.example.com", container_port: 81 }] }],
    ["a domain removed", [{ set: "domain", key: "www.example.com", to: null }], { ports: [] }],
    ["access", [{ set: "access", to: { who: "organization", open: ["/hook"], user_header: "X-USER" } }], { ports: [{ ...login, login: { open: ["/hook"], user_header: "X-USER" } }] }],
    ["a domain added behind the login", [{ set: "access", to: { who: "organization" } }, { set: "domain", key: "a.example.com", to: 80 }], { ports: [login, { mode: "ingress_login", hostname: "a.example.com" }] }],
  ])("sets %s", (_, asked, expected) => {
    expect(landed("web", asked)).toMatchObject(expected);
  });

  it("changes one region's copies and keeps the sum", () => {
    expect(landed("eu", [{ set: "replicas", to: 4, region: "fra" }])).toMatchObject({ mode: { replicas: 5 }, regions: { fra: 4, syd: 1 } });
  });

  it("removes a running Service", () => {
    expect(patchOf("web", [{ set: "remove" }])).toEqual({ namespace: NAMESPACE, services: { [WEB]: { remove: { name: "web" } } } });
  });

  it("adds a Service with the settings the same call gives it, and nothing else", () => {
    const { new: added, services } = patchOf("api", [
      { set: "add", to: "acme/api:1" }, { set: "var", key: "MODE", to: "new" }, { set: "domain", key: "api.example.com", to: 80 }, { set: "replicas", to: 2 },
    ]);
    expect(services).toBeUndefined();
    expect(added).toMatchObject([{
      name: "api", mode: { replicas: 2 }, ports: [{ hostname: "api.example.com" }], volumes: [], mounts: [], container: { image: "acme/api:1", environment: { MODE: "new" }, privileged: false },
    }]);
    expect(added?.[0]?.container.sealed_identity).toBeUndefined();
  });

  it.each<readonly [string, string, ReadonlyArray<Asked>, RegExp]>([
    // Catches a secret typed in a chat replacing a sealed one, readable in Cloud from then on.
    ["plain text over a secret", "web", [{ set: "var", key: "TOKEN", to: "hunter2" }], /never passes through an agent.*ployz set web\.env\.TOKEN --secret/u],
    ["plain text over a secret it unsets first", "web", [{ set: "var", key: "TOKEN", to: null }, { set: "var", key: "TOKEN", to: "hunter2" }], /change 2: A secret never passes through an agent/u],
    ["another Service's value by name", "web", [{ set: "var", key: "URL", to: "x ${{ db.PASSWORD }}" }], /another Service's value/u],
    ["a volume", "api", [{ set: "add", to: "acme/api:1" }, { set: "volume", key: "postgres-data", to: "/data" }], /change 2: .*volume.*ployz service add --volume/u],
    ["a new Service under a running one's name", "db", [{ set: "add", to: "acme/api:1" }], /already a Service/u],
    ["another Service's domain", "web", [{ set: "domain", key: "db.example.com", to: 80 }], /already in use/u],
    ["a count without its region", "eu", [{ set: "replicas", to: 4 }], /name one as region/u],
    ["a change to a Service it removes", "web", [{ set: "remove" }, { set: "image", to: "nginx:1.29" }], /change 2: an earlier change removes web/u],
    ["a value the servers would refuse", "web", [{ set: "cpu", to: -1 }], /change 1/u],
    ["a Service no Server runs", "ghost", [{ set: "image", to: "nginx:1.29" }], /no Server runs ghost/u],
  ])("refuses %s", (_, service, asked, why) => {
    const made = propose(service, asked);
    expect(made).toEqual({ ok: false, why: expect.stringMatching(why) });
    expect(JSON.stringify(made)).not.toContain("hunter2");
  });
});
