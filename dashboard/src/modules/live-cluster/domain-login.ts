/**
 * Who can open a Service's domains, one setting every domain follows, and back to the ports a Deploy signs. The
 * Servers' own parser checks paths and the header when the change is staged, so nothing here repeats their rules.
 */
import type { Patch, PortPublication } from "@ployz/sdk";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { type CanvasService, stagedValue } from "./environment-model";

export type Ingress = Extract<PortPublication, { mode: "ingress" | "ingress_login" }>;
export type Login = Extract<PortPublication, { mode: "ingress_login" }>["login"];

export const isIngress = (port: PortPublication): port is Ingress => port.mode === "ingress" || port.mode === "ingress_login";

/** Who can open a Service's domains: anyone, the organization behind one login, or a mix of public domains and logins. */
export type Access = { kind: "anyone" } | { kind: "organization"; login: Login } | { kind: "mixed" };

/** A login as the Servers apply it: the order of its paths doesn't matter. */
const loginKey = (login: Login) => JSON.stringify([[...login.open ?? []].sort(), [...login.only ?? []].sort(), login.user_header ?? null]);

const logins = (ports: ReadonlyArray<PortPublication>) => ports.flatMap((port) => port.mode === "ingress_login" ? [port.login] : []);

/**
 * The one login for every domain in `ports`: the login every gated domain shares, or else one on every path that keeps
 * the header when they all send the same one. It's never looser than any gated domain's login.
 */
export function unified(ports: ReadonlyArray<PortPublication>): Login {
  const gated = logins(ports);
  const [first] = gated;
  if (first === undefined) return {};
  if (gated.every((login) => loginKey(login) === loginKey(first))) return first;
  const headers = new Set(gated.map((login) => login.user_header));
  const [header] = headers;
  return headers.size === 1 && header !== undefined ? { user_header: header } : {};
}

/** Who can open a Service whose domains are `ports`. */
export function access(ports: ReadonlyArray<PortPublication>): Access {
  const ingress = ports.filter(isIngress);
  const gated = logins(ingress);
  const [first] = gated;
  if (first === undefined) return { kind: "anyone" };
  const one = gated.length === ingress.length && gated.every((login) => loginKey(login) === loginKey(first));
  return one ? { kind: "organization", login: first } : { kind: "mixed" };
}

/** `entry` with `login` in front of it, or with none. */
export function withLogin(entry: Ingress, login: Login | null): Ingress {
  const { hostname, load_balancer_port, container_port, http_protocol } = entry;
  const base = { hostname, load_balancer_port, container_port, http_protocol };
  return login === null ? { mode: "ingress", ...base } : { mode: "ingress_login", ...base, login };
}

/** The domains a new one takes its login from: those `staged`, and those `running` that are staged away from it. */
function inherited(staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>): Ingress[] {
  const ingress = staged.filter(isIngress);
  const hosts = new Set(ingress.map((port) => port.hostname));
  return [...ingress, ...running.filter((port): port is Ingress => isIngress(port) && !hosts.has(port.hostname))];
}

/**
 * A new domain on a Service whose ports are `staged` and `running`, public only when none of them has a login, so a
 * private domain removed to add it again stays private.
 */
export function newDomain(
  staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>, hostname: string, containerPort: number,
): Ingress {
  const from = inherited(staged, running);
  const login = logins(from).length > 0 ? unified(from) : null;
  return withLogin({ mode: "ingress", hostname, load_balancer_port: 443, container_port: containerPort, http_protocol: "https" }, login);
}

export type LoginChange = (login: Login | null) => Login | null;

/** `ports` with each domain's login set to what `change` makes of it, null being none. Other ports stay. */
export function withAccess(ports: ReadonlyArray<PortPublication>, change: LoginChange): PortPublication[] {
  return ports.map((port) => isIngress(port) ? withLogin(port, change(port.mode === "ingress_login" ? port.login : null)) : port);
}

/** `ports` with every domain behind the one login `unified` makes of them. */
export const makePrivate = (ports: ReadonlyArray<PortPublication>): PortPublication[] => withAccess(ports, () => unified(ports));

/** A login with `path` open to anyone. A login asked for only on some paths stays as it is: the Servers refuse both. */
export const openPath = (path: string): LoginChange => (login) =>
  login === null || (login.only?.length ?? 0) > 0 ? login : { ...login, open: [...new Set([...(login.open ?? []), path])] };

/** A login with `path` behind it again. */
export const closePath = (path: string): LoginChange => (login) => {
  if (login === null) return null;
  const { open, ...rest } = login;
  const left = (open ?? []).filter((one) => one !== path);
  return left.length > 0 ? { ...rest, open: left } : rest;
};

/** A login that sends who signed in as `header`, or nothing when it's empty. */
export const userHeader = (header: string): LoginChange => (login) => {
  if (login === null) return null;
  const { user_header: _, ...rest } = login;
  return header === "" ? rest : { ...rest, user_header: header };
};

/** A copy of the login `was`, edited to these open paths and header. */
export type LoginDraft = { was: Login; open: ReadonlyArray<string>; header: string };

export const loginDraft = (login: Login): LoginDraft => ({ was: login, open: login.open ?? [], header: login.user_header ?? "" });

/**
 * The change that takes the login a draft copied to the draft, or null when they're the same. It holds only what the
 * person changed, so whatever changed elsewhere since the copy stays.
 */
export function loginEdits(draft: LoginDraft): LoginChange | null {
  const was = draft.was.open ?? [];
  const header = draft.header.trim();
  const changes = [
    ...draft.open.filter((path) => !was.includes(path)).map(openPath),
    ...was.filter((path) => !draft.open.includes(path)).map(closePath),
    ...(header === (draft.was.user_header ?? "") ? [] : [userHeader(header)]),
  ];
  return changes.length === 0 ? null : (login) => changes.reduce((next, change) => change(next), login);
}

/** `ports` with the domain `hostname` set to `entry`, added when it's new, or taken out when `entry` is null. */
export function withDomain(ports: ReadonlyArray<PortPublication>, hostname: string, entry: Ingress | null): PortPublication[] {
  const at = ports.findIndex((port) => isIngress(port) && port.hostname === hostname);
  if (at === -1) return entry === null ? [...ports] : [...ports, entry];
  return ports.flatMap((port, index) => index !== at ? [port] : entry === null ? [] : [entry]);
}

/**
 * The staging that applies `change` to the ports `latest` stages for `service` now, rather than to what a view showed,
 * so an edit made elsewhere since stays. Ports staged when shown and not now went live since. Refuses a Service that left staging since.
 */
export function portsAction(
  latest: Patch, service: Pick<CanvasService, "id" | "name" | "edits"> & { spec: { ports: PortPublication[] } }, change: (ports: ReadonlyArray<PortPublication>) => PortPublication[],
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
  const from = was?.from ?? stagedValue(service.edits, "ports")?.to ?? service.spec.ports;
  return { stage: { service_id: service.id, name: service.name, edit: { ports: { from, to: change(was?.to ?? from) } } } };
}
