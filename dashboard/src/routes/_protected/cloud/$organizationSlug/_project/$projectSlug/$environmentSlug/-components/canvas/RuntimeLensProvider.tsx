import { createContext, useLayoutEffect, useRef, type ReactNode } from "react";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import type { RuntimeLens } from "./node-status";

/**
 * What the Runtime Watch says of the Servers, read once for the canvas. Its cards and bottom bar read it here, so a
 * runtime frame re-renders only them, never the canvas around them. Without a provider it is still connecting.
 */
export const RuntimeLensContext = createContext<RuntimeLens>({ status: "connecting", incomplete: false, observedAt: null, noServers: false, offline: new Set(), unconfirmed: new Set() });

export function RuntimeLensProvider({ organizationSlug, children }: { organizationSlug: string; children: ReactNode }) {
  const { status, incomplete, observedAt, noServers, offline, unconfirmed } = useRuntimeLens(organizationSlug);
  const next: RuntimeLens = { status, incomplete, observedAt: status === "unavailable" ? observedAt : null, noServers, offline, unconfirmed };
  const last = useRef(next);
  const lens = sameLens(last.current, next) ? last.current : next;
  useLayoutEffect(() => {
    last.current = lens;
  });
  return <RuntimeLensContext value={lens}>{children}</RuntimeLensContext>;
}

const sameSet = (a: ReadonlySet<string>, b: ReadonlySet<string>) => a.size === b.size && [...a].every((id) => b.has(id));

const sameLens = (a: RuntimeLens, b: RuntimeLens) => a.status === b.status && a.incomplete === b.incomplete
  && a.observedAt === b.observedAt && a.noServers === b.noServers && sameSet(a.offline, b.offline) && sameSet(a.unconfirmed, b.unconfirmed);
