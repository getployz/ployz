import type { Patch, PortPublication, ServiceId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { type Login, loginDraft, newDomain, portsAction, withDomain, withLogin, withLoginOptions } from "./domain-login";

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
    ["follows a login staged since when the person left the switch alone", [open, gated], [], null, { mode: "ingress_login", login: loginOfGated }],
    ["is public when the person left the switch alone on a public Service", [open], [], null, { mode: "ingress" }],
  ] as const)("%s", (_, staged, running, choice, expected) => {
    const added = newDomain(staged, running, "new.example.com", 8080, choice);
    expect(added).toEqual({ hostname: "new.example.com", load_balancer_port: 443, container_port: 8080, http_protocol: "https", ...expected });
  });
});

describe("login options", () => {
  const saved = (login: PortPublication, draft: ReturnType<typeof loginDraft>) => withLoginOptions([login], "ops.example.com", draft)[0];
  const ops = (login: Login) => withLogin({ ...open, hostname: "ops.example.com" }, login);

  it("keep a path with a comma in it when only the header changes", () => {
    const draft = loginDraft({ only: ["/reports/a,/b"] });
    expect(saved(ops({ only: ["/reports/a,/b"] }), { ...draft, header: "X-USER" })).toEqual(ops({ only: ["/reports/a,/b"], user_header: "X-USER" }));
  });

  it("take one path per line", () => {
    expect(saved(ops({}), { ...loginDraft({}), kind: "open", paths: "/a,/b\n /c \n\n" })).toEqual(ops({ open: ["/a,/b", "/c"] }));
  });

  it("keep paths widened elsewhere since the form opened when only the header changes", () => {
    const draft = loginDraft({ only: ["/admin"] });
    expect(saved(ops({}), { ...draft, header: "X-USER" })).toEqual(ops({ user_header: "X-USER" }));
  });

  it("keep a header set elsewhere since the form opened when only the paths change", () => {
    const draft = loginDraft({});
    expect(saved(ops({ user_header: "X-ELSE" }), { ...draft, kind: "open", paths: "/health" })).toEqual(ops({ open: ["/health"], user_header: "X-ELSE" }));
  });

  it("refuse a domain removed since the form opened", () => {
    expect(() => withLoginOptions([open], "ops.example.com", loginDraft({}))).toThrow("ops.example.com changed elsewhere");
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
