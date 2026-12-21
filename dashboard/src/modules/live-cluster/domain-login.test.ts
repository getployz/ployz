import type { Patch, PortPublication, ServiceId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { type Ingress, type Login, type LoginChange, access, closePath, loginDraft, loginEdits, makePrivate, newDomain, openPath, portsAction, unified, userHeader, withAccess, withDomain, withLogin } from "./domain-login";

const port = { load_balancer_port: 443, container_port: 80, http_protocol: "http" } as const;
const health = { open: ["/health"], user_header: "X-WEBAUTH-USER" };
const gated = (hostname: string, login: Login): Ingress => ({ mode: "ingress_login", hostname, ...port, login });
const admin = gated("admin.example.com", health);
const ops = gated("ops.example.com", { only: ["/admin"] });
const open: Ingress = { mode: "ingress", hostname: "www.example.com", ...port };
const tcp: PortPublication = { mode: "host", bind: { kind: "all" }, published_port: 5432, container_port: 5432, transport_protocol: "tcp" };

describe("who can open a Service", () => {
  it.each([
    ["anyone with no domain", [tcp], { kind: "anyone" }],
    ["anyone when every domain is public", [open], { kind: "anyone" }],
    ["the organization when every domain has one login", [admin, gated("api.example.com", { user_header: "X-WEBAUTH-USER", open: ["/health"] })], { kind: "organization", login: health }],
    ["mixed when some domains are public", [admin, open], { kind: "mixed" }],
    ["mixed when the logins differ", [ops, admin], { kind: "mixed" }],
    ["the organization once its only public domain is removed", withDomain([admin, open], open.hostname, null), { kind: "organization", login: health }],
  ] as const)("is %s", (_, ports, expected) => {
    expect(access(ports)).toEqual(expected);
  });
});

describe("the one login for every domain", () => {
  it.each([
    ["is the login they share", [admin, open, gated("api.example.com", health)], health],
    ["keeps open paths listed in another order", [gated("a.example.com", { open: ["/health", "/webhook/*"] }), gated("b.example.com", { open: ["/webhook/*", "/health"] })], { open: ["/health", "/webhook/*"] }],
    ["asks on every path when their paths differ", [admin, ops], {}],
    ["keeps a header every login sends", [admin, gated("api.example.com", { user_header: "X-WEBAUTH-USER" })], { user_header: "X-WEBAUTH-USER" }],
    ["drops a header they don't all send", [admin, gated("api.example.com", { user_header: "X-USER" })], {}],
    ["asks on every path when no domain has a login", [open], {}],
  ] as const)("%s", (_, ports, expected) => {
    expect(unified(ports)).toEqual(expected);
  });
});

describe("a new domain", () => {
  it.each([
    ["is public on a public Service", [open], [], {}],
    ["takes the login of a private Service", [admin], [], { mode: "ingress_login", login: health }],
    ["takes the shared login on a mixed Service", [admin, open], [], { mode: "ingress_login", login: health }],
    ["asks for a login on every path when the logins differ", [admin, ops], [], { mode: "ingress_login", login: {} }],
    ["takes the login of a private domain removed to add it again", [open], [admin, open], { mode: "ingress_login", login: health }],
  ] as const)("%s", (_, staged, running, expected) => {
    expect(newDomain(staged, running, "new.example.com", 8080)).toEqual({
      mode: "ingress", hostname: "new.example.com", load_balancer_port: 443, container_port: 8080, http_protocol: "https", ...expected,
    });
  });
});

const keep: LoginChange = (login) => login;
const reports = loginDraft({ open: ["/reports"] });

describe("changing who can open a Service", () => {
  it.each([
    ["making it public clears every login", [admin, ops, tcp], () => null, [{ ...open, hostname: admin.hostname }, { ...open, hostname: ops.hostname }, tcp]],
    ["opening a path keeps the rest of each login and leaves one asked only on some paths", [admin, ops], openPath("/webhook/*"), [gated(admin.hostname, { ...health, open: ["/health", "/webhook/*"] }), ops]],
    ["opening a path leaves public domains public", [open], openPath("/webhook/*"), [open]],
    ["closing the last open path drops the list", [admin], closePath("/health"), [gated(admin.hostname, { user_header: "X-WEBAUTH-USER" })]],
    ["clearing the header keeps the paths", [admin, ops], userHeader(""), [gated(admin.hostname, { open: ["/health"] }), ops]],
    ["an edited copy opens what it added and closes what it removed", [admin, ops], loginEdits({ ...loginDraft(health), open: ["/webhook/*", "/metrics"] }) ?? keep, [gated(admin.hostname, { user_header: "X-WEBAUTH-USER", open: ["/webhook/*", "/metrics"] }), ops]],
    ["an untouched copy leaves a path closed elsewhere since closed", [gated(admin.hostname, {})], loginEdits(reports) ?? keep, [gated(admin.hostname, {})]],
    ["a copy with a new header leaves a path closed elsewhere since closed", [gated(admin.hostname, {})], loginEdits({ ...reports, header: "X-USER" }) ?? keep, [gated(admin.hostname, { user_header: "X-USER" })]],
  ] as const)("%s", (_, ports, change, expected) => {
    expect(withAccess(ports, change)).toEqual(expected);
  });
});

describe("making every domain private", () => {
  it.each([
    ["gives public domains the shared login", [admin, open, tcp], [admin, gated(open.hostname, health), tcp]],
    ["asks on every path when the logins differ, never copying one domain's paths to another", [admin, ops, open], [gated(admin.hostname, {}), gated(ops.hostname, {}), gated(open.hostname, {})]],
  ] as const)("%s", (_, ports, expected) => {
    expect(makePrivate(ports)).toEqual(expected);
  });

  it("works on what is staged when it's sent, so a path closed elsewhere since stays closed", () => {
    const id = "a".repeat(32) as ServiceId;
    const shown = [gated(admin.hostname, { open: ["/reports"] }), open];
    const closed = [gated(admin.hostname, {}), open];
    const latest: Patch = { namespace: "ns", services: { [id]: { edit: { name: "web", edits: [{ ports: { from: shown, to: closed } }] } } } };
    expect(portsAction(latest, { id, name: "web", spec: { ports: shown } }, makePrivate)).toEqual({
      stage: { service_id: id, name: "web", edit: { ports: { from: shown, to: [gated(admin.hostname, {}), gated(open.hostname, {})] } } },
    });
  });
});

it("an edited copy that ends where it started changes nothing", () => {
  expect(loginEdits({ ...loginDraft(health), header: " X-WEBAUTH-USER " })).toBeNull();
});

describe("a domain edit", () => {
  const id = "a".repeat(32) as ServiceId;
  const service = { id, name: "web", spec: { ports: [open] } };

  it("lands on what is staged when it's sent, so a new domain takes a login staged elsewhere since", () => {
    const elsewhere = withLogin({ ...open }, { only: ["/admin"] });
    const latest: Patch = { namespace: "ns", services: { [id]: { edit: { name: "web", edits: [{ ports: { from: [open], to: [elsewhere] } }] } } } };
    const add = (ports: ReadonlyArray<PortPublication>) => withDomain(ports, "new.example.com", newDomain(ports, [open], "new.example.com", 80));
    expect(portsAction(latest, service, add)).toEqual({
      stage: { service_id: id, name: "web", edit: { ports: { from: [open], to: [elsewhere, {
        mode: "ingress_login", hostname: "new.example.com", load_balancer_port: 443, container_port: 80, http_protocol: "https", login: { only: ["/admin"] },
      }] } } },
    });
  });

  it("refuses a Service staged for removal since", () => {
    const latest: Patch = { namespace: "ns", services: { [id]: { remove: { name: "web" } } } };
    expect(() => portsAction(latest, service, (ports) => [...ports])).toThrow("web changed elsewhere");
  });
});
