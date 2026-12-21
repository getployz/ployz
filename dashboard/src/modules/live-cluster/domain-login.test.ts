import type { PortPublication } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { newDomain } from "./domain-login";

const gated: PortPublication = {
  mode: "ingress_login", hostname: "admin.example.com", load_balancer_port: 443, container_port: 80, http_protocol: "http",
  login: { open: ["/health"], user_header: "X-WEBAUTH-USER" },
};
const open: PortPublication = { mode: "ingress", hostname: "www.example.com", load_balancer_port: 443, container_port: 80, http_protocol: "http" };

describe("a new domain", () => {
  it.each([
    ["stays behind the login on a gated Service", [open, gated], null, { mode: "ingress_login", login: gated.mode === "ingress_login" ? gated.login : null }],
    ["is public when the person turned the login off", [gated], false, { mode: "ingress" }],
    ["is public on a Service with no login", [open], null, { mode: "ingress" }],
    ["requires a login on every path when turned on", [open], true, { mode: "ingress_login", login: {} }],
  ] as const)("%s", (_, ports, choice, expected) => {
    const added = newDomain(ports, "new.example.com", 8080, choice);
    expect(added).toEqual({ hostname: "new.example.com", load_balancer_port: 443, container_port: 8080, http_protocol: "http", ...expected });
  });
});
