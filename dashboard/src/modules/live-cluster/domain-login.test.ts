import type { Patch, PortPublication, ServiceId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { type Ingress, type Login, access, closePath, loginEdits, makePrivate, newDomain, openPath, portsAction, userHeader, withAccess, withDomain, withLogin } from "./domain-login";

const port = { load_balancer_port: 443, container_port: 80, http_protocol: "http" } as const;
const health = { open: ["/health"], user_header: "X-WEBAUTH-USER" };
const gated = (hostname: string, login: Login): Ingress => ({ mode: "ingress_login", hostname, ...port, login });
const admin = gated("admin.example.com", health);
const ops = gated("ops.example.com", { only: ["/admin"] });
const open: Ingress = { mode: "ingress", hostname: "www.example.com", ...port };
const tcp: PortPublication = { mode: "host", bind: { kind: "all" }, published_port: 5432, container_port: 5432, transport_protocol: "tcp" };

describe("who can open a Service", () => {
  it.each([
    ["anyone with no domain", [], [], { kind: "anyone" }],
    ["anyone when every domain is public", [open], [], { kind: "anyone" }],
    ["the organization when every domain has one login", [admin, gated("api.example.com", { user_header: "X-WEBAUTH-USER", open: ["/health"] })], [], { kind: "organization", login: health }],
    ["mixed when some domains are public", [admin, open], [], { kind: "mixed", login: health }],
    ["mixed with no shared login when the logins differ", [admin, ops, open], [], { kind: "mixed", login: null }],
    ["what runs when no domain is staged", [tcp], [admin], { kind: "organization", login: health }],
    ["what is staged over what runs", [open], [admin], { kind: "anyone" }],
  ] as const)("is %s", (_, staged, running, expected) => {
    expect(access(staged, running)).toEqual(expected);
  });
});

describe("a new domain", () => {
  it.each([
    ["is public on a public Service", [open], {}],
    ["takes the login of a private Service", [admin], { mode: "ingress_login", login: health }],
    ["takes the shared login on a mixed Service", [admin, open], { mode: "ingress_login", login: health }],
    ["asks for a login on every path when the logins differ", [admin, ops], { mode: "ingress_login", login: {} }],
  ] as const)("%s", (_, staged, expected) => {
    expect(newDomain(staged, [], "new.example.com", 8080)).toEqual({
      mode: "ingress", hostname: "new.example.com", load_balancer_port: 443, container_port: 8080, http_protocol: "https", ...expected,
    });
  });
});

describe("changing who can open a Service", () => {
  it.each([
    ["making it private gives public domains the shared login", [admin, open, tcp], makePrivate({ kind: "mixed", login: health }), [admin, gated(open.hostname, health), tcp]],
    ["making it private keeps differing logins and gives public domains every path", [admin, ops, open], makePrivate({ kind: "mixed", login: null }), [admin, ops, gated(open.hostname, {})]],
    ["making it public clears every login", [admin, ops, tcp], () => null, [{ ...open, hostname: admin.hostname }, { ...open, hostname: ops.hostname }, tcp]],
    ["opening a path keeps the rest of each login", [admin, ops], openPath("/webhook/*"), [gated(admin.hostname, { ...health, open: ["/health", "/webhook/*"] }), gated(ops.hostname, { only: ["/admin"], open: ["/webhook/*"] })]],
    ["opening a path leaves public domains public", [open], openPath("/webhook/*"), [open]],
    ["closing the last open path drops the list", [admin], closePath("/health"), [gated(admin.hostname, { user_header: "X-WEBAUTH-USER" })]],
    ["clearing the header keeps the paths", [admin, ops], userHeader(""), [gated(admin.hostname, { open: ["/health"] }), ops]],
    ["an edited copy opens what it added and closes what it removed", [admin, ops], loginEdits(health, { open: ["/webhook/*", "/metrics"], header: "X-WEBAUTH-USER" }) ?? ((login: Login | null) => login), [gated(admin.hostname, { user_header: "X-WEBAUTH-USER", open: ["/webhook/*", "/metrics"] }), gated(ops.hostname, { only: ["/admin"], open: ["/webhook/*", "/metrics"] })]],
  ] as const)("%s", (_, ports, change, expected) => {
    expect(withAccess(ports, change)).toEqual(expected);
  });
});

it("an edited copy that ends where it started changes nothing", () => {
  expect(loginEdits(health, { open: ["/health"], header: " X-WEBAUTH-USER " })).toBeNull();
});

describe("a domain edit", () => {
  const id = "a".repeat(32) as ServiceId;
  const service = { id, name: "web", spec: { ports: [open] } };

  it("lands on what is staged when it's sent, keeping a login staged elsewhere since", () => {
    const elsewhere = withLogin({ ...open }, { only: ["/admin"] });
    const latest: Patch = { namespace: "ns", services: { [id]: { edit: { name: "web", edits: [{ ports: { from: [open], to: [elsewhere] } }] } } } };
    const added = newDomain([open], [open], "new.example.com", 80);
    expect(portsAction(latest, service, (ports) => withDomain(ports, added.hostname, added))).toEqual({
      stage: { service_id: id, name: "web", edit: { ports: { from: [open], to: [elsewhere, added] } } },
    });
  });

  it("refuses a Service staged for removal since", () => {
    const latest: Patch = { namespace: "ns", services: { [id]: { remove: { name: "web" } } } };
    expect(() => portsAction(latest, service, (ports) => [...ports])).toThrow("web changed elsewhere");
  });
});
