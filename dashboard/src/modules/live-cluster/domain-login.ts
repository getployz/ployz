/**
 * A domain's Ployz login as a person edits it, and back to the port a Deploy signs. The Servers' own parser checks
 * paths and the header when the change is staged, so nothing here repeats their rules.
 */
import type { PortPublication } from "@ployz/sdk";

export type Ingress = Extract<PortPublication, { mode: "ingress" | "ingress_login" }>;
export type Login = Extract<PortPublication, { mode: "ingress_login" }>["login"];

export const isIngress = (port: PortPublication): port is Ingress => port.mode === "ingress" || port.mode === "ingress_login";

/** The login on the Service's first gated domain, which a domain added to it starts with. */
export function inheritedLogin(ports: ReadonlyArray<PortPublication>): Login | null {
  const gated = ports.find((port) => port.mode === "ingress_login");
  return gated?.mode === "ingress_login" ? gated.login : null;
}

/** `entry` with `login` in front of it, or with none. */
export function withLogin(entry: Ingress, login: Login | null): Ingress {
  const { hostname, load_balancer_port, container_port, http_protocol } = entry;
  const base = { hostname, load_balancer_port, container_port, http_protocol };
  return login === null ? { mode: "ingress", ...base } : { mode: "ingress_login", ...base, login };
}

/**
 * A new domain on a Service with `ports`. `gated` is what the person chose; left alone (null), a Service that already
 * has a gated domain gates the new one the same way, so adding a domain never exposes the app by accident.
 */
export function newDomain(ports: ReadonlyArray<PortPublication>, hostname: string, containerPort: number, gated: boolean | null): Ingress {
  const inherited = inheritedLogin(ports);
  const login = gated === false ? null : inherited ?? (gated === true ? {} : null);
  return withLogin({ mode: "ingress", hostname, load_balancer_port: 443, container_port: containerPort, http_protocol: "http" }, login);
}

export type PathsKind = "all" | "open" | "only";
export type LoginDraft = { kind: PathsKind; paths: string; header: string };

export function loginDraft(login: Login): LoginDraft {
  const kind: PathsKind = (login.only?.length ?? 0) > 0 ? "only" : (login.open?.length ?? 0) > 0 ? "open" : "all";
  return { kind, paths: (kind === "only" ? login.only : login.open)?.join("\n") ?? "", header: login.user_header ?? "" };
}

export function loginOf(draft: LoginDraft): Login {
  const paths = draft.paths.split(/[\s,]+/u).filter((path) => path !== "");
  const header = draft.header.trim();
  const login: Login = {};
  if (draft.kind !== "all" && paths.length > 0) login[draft.kind] = paths;
  if (header !== "") login.user_header = header;
  return login;
}
