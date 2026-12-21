/**
 * A domain's Ployz login as a person edits it, and back to the port a Deploy signs. The Servers' own parser checks
 * paths and the header when the change is staged, so nothing here repeats their rules.
 */
import type { Patch, PortPublication } from "@ployz/sdk";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { type CanvasService, stagedValue } from "./environment-model";

export type Ingress = Extract<PortPublication, { mode: "ingress" | "ingress_login" }>;
export type Login = Extract<PortPublication, { mode: "ingress_login" }>["login"];

export const isIngress = (port: PortPublication): port is Ingress => port.mode === "ingress" || port.mode === "ingress_login";

const sameLogin = (left: Login, right: Login) =>
  JSON.stringify([left.open ?? [], left.only ?? [], left.user_header ?? null])
    === JSON.stringify([right.open ?? [], right.only ?? [], right.user_header ?? null]);

/**
 * The login a domain added to a Service starts with, or null when none of its domains has one. Its gated domains are
 * the staged ones and the running ones not staged away from it, so a gated domain removed to re-add it still counts.
 * Gated domains that differ give every path, so the new one is never less protected than any of them.
 */
export function inheritedLogin(staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>): Login | null {
  const stagedHosts = new Set(staged.filter(isIngress).map((port) => port.hostname));
  const logins = [...staged, ...running.filter((port) => isIngress(port) && !stagedHosts.has(port.hostname))]
    .flatMap((port) => port.mode === "ingress_login" ? [port.login] : []);
  const [first] = logins;
  if (first === undefined) return null;
  return logins.every((login) => sameLogin(login, first)) ? first : {};
}

/** `entry` with `login` in front of it, or with none. */
export function withLogin(entry: Ingress, login: Login | null): Ingress {
  const { hostname, load_balancer_port, container_port, http_protocol } = entry;
  const base = { hostname, load_balancer_port, container_port, http_protocol };
  return login === null ? { mode: "ingress", ...base } : { mode: "ingress_login", ...base, login };
}

/**
 * A new domain on a Service whose ports are `staged` and `running`. With `gated` on it takes the Service's login, or
 * every path when it has none, so adding a domain never exposes the app by accident. With `gated` null it follows the
 * Service: behind the login when any of its domains is.
 */
export function newDomain(
  staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>, hostname: string, containerPort: number, gated: boolean | null,
): Ingress {
  const inherited = inheritedLogin(staged, running);
  const login = (gated ?? inherited !== null) ? inherited ?? {} : null;
  return withLogin({ mode: "ingress", hostname, load_balancer_port: 443, container_port: containerPort, http_protocol: "https" }, login);
}

/** `ports` with the domain `hostname` set to `entry`, added when it's new, or taken out when `entry` is null. */
export function withDomain(ports: ReadonlyArray<PortPublication>, hostname: string, entry: Ingress | null): PortPublication[] {
  const at = ports.findIndex((port) => isIngress(port) && port.hostname === hostname);
  if (at === -1) return entry === null ? [...ports] : [...ports, entry];
  return ports.flatMap((port, index) => index !== at ? [port] : entry === null ? [] : [entry]);
}

/**
 * The staging that applies `change` to the ports `latest` stages for `service` now, rather than to what a view showed,
 * so an edit made elsewhere since stays. Refuses a Service that left staging since.
 */
export function portsAction(
  latest: Patch, service: Pick<CanvasService, "id" | "name"> & { spec: { ports: PortPublication[] } }, change: (ports: ReadonlyArray<PortPublication>) => PortPublication[],
): StageAction {
  const gone = new Error(`${service.name} changed elsewhere. Check its domains and try again.`);
  if (service.id === null) {
    const draft = (latest.new ?? []).find((spec) => spec.name === service.name);
    if (draft === undefined) throw gone;
    return { put_new: { spec: { ...draft, ports: change(draft.ports) } } };
  }
  const staged = Object.entries(latest.services ?? {}).find(([id]) => id === service.id)?.[1];
  if (staged !== undefined && "remove" in staged) throw gone;
  const was = staged === undefined ? undefined : stagedValue(staged.edit.edits, "ports");
  const from = was?.from ?? service.spec.ports;
  return { stage: { service_id: service.id, name: service.name, edit: { ports: { from, to: change(was?.to ?? from) } } } };
}

export type PathsKind = "all" | "open" | "only";
export type LoginDraft = { kind: PathsKind; paths: string; header: string; was: Login };

export function loginDraft(login: Login): LoginDraft {
  const kind: PathsKind = (login.only?.length ?? 0) > 0 ? "only" : (login.open?.length ?? 0) > 0 ? "open" : "all";
  return { kind, paths: (kind === "only" ? login.only : login.open)?.join("\n") ?? "", header: login.user_header ?? "", was: login };
}

/**
 * `ports` with the login options of the domain `hostname` set from `draft`. Only the fields the person changed in the
 * form apply. The rest come from `ports`, so options changed elsewhere since the form opened stay. A path can hold a
 * comma, so only a line break separates two. Refuses a domain removed since.
 */
export function withLoginOptions(ports: ReadonlyArray<PortPublication>, hostname: string, draft: LoginDraft): PortPublication[] {
  const entry = ports.find((port): port is Ingress => isIngress(port) && port.hostname === hostname);
  if (entry === undefined) throw new Error(`${hostname} changed elsewhere. Check its domains and try again.`);
  const latest = entry.mode === "ingress_login" ? entry.login : {};
  const untouched = loginDraft(draft.was);
  const pathsTouched = draft.kind !== untouched.kind || (draft.kind !== "all" && draft.paths !== untouched.paths);
  const paths = draft.paths.split("\n").map((path) => path.trim()).filter((path) => path !== "");
  const header = draft.header.trim();
  const login: Login = {};
  if (!pathsTouched) {
    if (latest.open !== undefined) login.open = latest.open;
    if (latest.only !== undefined) login.only = latest.only;
  } else if (draft.kind !== "all" && paths.length > 0) login[draft.kind] = paths;
  const user_header = header === (draft.was.user_header ?? "") ? latest.user_header : header === "" ? undefined : header;
  if (user_header !== undefined) login.user_header = user_header;
  return withDomain(ports, hostname, withLogin(entry, login));
}
