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

/**
 * Who can open a Service's domains: anyone, the organization behind one login, some domains public beside one shared
 * login, or gated domains whose logins differ, `hostname` being the first of them and `login` its login.
 */
export type Access =
  | { kind: "anyone" }
  | { kind: "organization"; login: Login }
  | { kind: "mixed"; login: Login }
  | { kind: "differing"; hostname: string; login: Login };

const loginKey = (login: Login) => JSON.stringify([login.open ?? [], login.only ?? [], login.user_header ?? null]);

/**
 * Who can open a Service's domains, read from its `staged` ports and the `running` ones staged away from it, so a
 * private domain removed to add it again stays private.
 */
export function access(staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>): Access {
  const stagedIngress = staged.filter(isIngress);
  const hosts = new Set(stagedIngress.map((port) => port.hostname));
  const ingress = [...stagedIngress, ...running.filter((port): port is Ingress => isIngress(port) && !hosts.has(port.hostname))];
  const gated = ingress.flatMap((port) => port.mode === "ingress_login" ? [port] : [])
    .sort((left, right) => left.hostname.localeCompare(right.hostname));
  const [first] = gated;
  if (first === undefined) return { kind: "anyone" };
  if (gated.some((port) => loginKey(port.login) !== loginKey(first.login))) {
    const shown = gated.find((port) => hosts.has(port.hostname)) ?? first;
    return { kind: "differing", hostname: shown.hostname, login: shown.login };
  }
  return { kind: gated.length === ingress.length ? "organization" : "mixed", login: first.login };
}

/** `entry` with `login` in front of it, or with none. */
export function withLogin(entry: Ingress, login: Login | null): Ingress {
  const { hostname, load_balancer_port, container_port, http_protocol } = entry;
  const base = { hostname, load_balancer_port, container_port, http_protocol };
  return login === null ? { mode: "ingress", ...base } : { mode: "ingress_login", ...base, login };
}

/**
 * A new domain on a Service whose ports are `staged` and `running`, public only when the whole Service is. Beside
 * logins that differ it asks for one on every path, so it's never less protected than any of them.
 */
export function newDomain(
  staged: ReadonlyArray<PortPublication>, running: ReadonlyArray<PortPublication>, hostname: string, containerPort: number,
): Ingress {
  const now = access(staged, running);
  const login = now.kind === "anyone" ? null : now.kind === "differing" ? {} : now.login;
  return withLogin({ mode: "ingress", hostname, load_balancer_port: 443, container_port: containerPort, http_protocol: "https" }, login);
}

export type LoginChange = (login: Login | null) => Login | null;

/** `ports` with each domain's login set to what `change` makes of it, null being none. Other ports stay. */
export function withAccess(ports: ReadonlyArray<PortPublication>, change: LoginChange): PortPublication[] {
  return ports.map((port) => isIngress(port) ? withLogin(port, change(port.mode === "ingress_login" ? port.login : null)) : port);
}

/** Every domain behind the login `now` names, or one on every path when no domain has one. */
export const makePrivate = (now: Access): LoginChange => () => now.kind === "anyone" ? {} : now.login;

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
