import type { Patch, PortPublication, ServiceId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { loginDraft, loginOf, newDomain, portsAction, withDomain, withLogin } from "./domain-login";

const port = { load_balancer_port: 443, container_port: 80, http_protocol: "http" } as const;
const gated: PortPublication = { mode: "ingress_login", hostname: "admin.example.com", ...port, login: { open: ["/health"], user_header: "X-WEBAUTH-USER" } };
const adminOnly: PortPublication = { mode: "ingress_login", hostname: "ops.example.com", ...port, login: { only: ["/admin"] } };
const open: PortPublication = { mode: "ingress", hostname: "www.example.com", ...port };
const loginOfGated = gated.mode === "ingress_login" ? gated.login : null;

describe("a new domain", () => {
  it.each([
    ["stays behind the login on a gated Service", [open, gated], [], true, { mode: "ingress_login", login: loginOfGated }],
    ["is public when the person turned the login off", [gated], [], false, { mode: "ingress" }],
    ["requires a login on every path when turned on", [open], [], true, { mode: "ingress_login", login: {} }],
    ["requires every path when the gated domains differ", [adminOnly, gated], [], true, { mode: "ingress_login", login: {} }],
    ["keeps the login of a gated domain removed to re-add it", [], [gated], true, { mode: "ingress_login", login: loginOfGated }],
    ["ignores a running login staged off", [withLogin({ ...open, hostname: gated.hostname }, null)], [gated], true, { mode: "ingress_login", login: {} }],
  ] as const)("%s", (_, staged, running, choice, expected) => {
    const added = newDomain(staged, running, "new.example.com", 8080, choice);
    expect(added).toEqual({ hostname: "new.example.com", load_balancer_port: 443, container_port: 8080, http_protocol: "https", ...expected });
  });
});

describe("login options", () => {
  it("keep a path with a comma in it when only the header changes", () => {
    const draft = loginDraft({ only: ["/reports/a,/b"] });
    expect(loginOf({ ...draft, header: "X-USER" })).toEqual({ only: ["/reports/a,/b"], user_header: "X-USER" });
  });

  it("take one path per line", () => {
    expect(loginOf({ ...loginDraft({}), kind: "open", paths: "/a,/b\n /c \n\n" })).toEqual({ open: ["/a,/b", "/c"] });
  });
});

describe("a domain edit", () => {
  const id = "a".repeat(32) as ServiceId;
  const service = { id, name: "web", spec: { ports: [open] } };

  it("lands on what is staged when it's sent, keeping a login staged elsewhere since", () => {
    const elsewhere = withLogin({ ...open }, { only: ["/admin"] });
    const latest: Patch = { namespace: "ns", services: { [id]: { edit: { name: "web", edits: [{ ports: { from: [open], to: [elsewhere] } }] } } } };
    const added = newDomain([open], [open], "new.example.com", 80, false);
    expect(portsAction(latest, service, (ports) => withDomain(ports, added.hostname, added))).toEqual({
      stage: { service_id: id, name: "web", edit: { ports: { from: [open], to: [elsewhere, added] } } },
    });
  });

  it("refuses a Service staged for removal since", () => {
    const latest: Patch = { namespace: "ns", services: { [id]: { remove: { name: "web" } } } };
    expect(() => portsAction(latest, service, (ports) => [...ports])).toThrow("web changed elsewhere");
  });
});
