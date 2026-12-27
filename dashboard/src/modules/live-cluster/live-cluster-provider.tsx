/**
 * The Organization's Servers as this browser reaches them for one visit. Nothing connects until the person approves
 * this visit's key with their passkey, which every visit asks again: the key lives in this page's memory only.
 */
import { useQuery } from "@tanstack/react-query";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { browserTermsServerFn, trustBrowserKeyServerFn } from "./live-cluster.functions";
import { liveNamespaceQuery, liveNamespacesQuery } from "./live-cluster.queries";
import { approveVisit, type Fleet, openFleet } from "./live-cluster";
import { toErrorMessage } from "#/lib/error-message";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";

export type FleetState =
  | { readonly kind: "locked" }
  | { readonly kind: "approving" }
  | { readonly kind: "open"; readonly fleet: Fleet; readonly until: number }
  | { readonly kind: "no_servers" }
  | { readonly kind: "failed"; readonly problem: Problem };

type LiveCluster = { readonly organizationSlug: string; readonly state: FleetState; readonly connect: () => void; readonly sealed: Set<string> };

export const LiveClusterContext = createContext<LiveCluster | null>(null);

export function LiveClusterProvider({ organizationSlug, children }: { organizationSlug: string; children: ReactNode }) {
  const [state, setState] = useState<FleetState>({ kind: "locked" });
  const connections = useRef<AbortController | null>(null);
  // Digests of the Sealed values this visit sealed, which the signed lines mark as sealed here.
  const sealed = useRef(new Set<string>()).current;

  const connect = useCallback(() => {
    setState({ kind: "approving" });
    connections.current?.abort();
    const { signal } = connections.current = new AbortController();
    void (async () => {
      try {
        const terms = await browserTermsServerFn({ data: { organizationSlug } });
        signal.throwIfAborted();
        if (terms.kind === "no_servers") return setState({ kind: "no_servers" });
        if (terms.kind === "unreachable") return setState({ kind: "failed", problem: { message: "Ployz Cloud couldn't reach your servers to ask them. Try again." } });
        const { step, until } = await approveVisit(terms);
        signal.throwIfAborted();
        const answers = await trustBrowserKeyServerFn({ data: { organizationSlug, step: JSON.stringify(step) } });
        signal.throwIfAborted();
        const refused = answers.find((answer) => !answer.trusted);
        if (answers.length > 0 && answers.every((answer) => !answer.trusted)) {
          return setState({ kind: "failed", problem: { message: refused?.reason ?? "Your servers didn't trust this browser.", passkey: "untrusted" } });
        }
        const show = (fleet: Fleet) => setState({ kind: "open", fleet, until });
        const fleet = await openFleet(terms, show, signal);
        if (fleet.reached.length === 0) {
          const first = fleet.servers.find((server) => server.problem !== null);
          return setState({ kind: "failed", problem: { message: `Couldn't reach your servers${first?.problem ? `: ${first.problem}` : "."}` } });
        }
        show(fleet);
      } catch (error) {
        if (signal.aborted) return;
        const problem = problemOf(error, (other) => toErrorMessage(other, "Couldn't connect to your servers."));
        setState(problem.cancelled === true ? { kind: "locked" } : { kind: "failed", problem });
      }
    })();
  }, [organizationSlug]);

  useEffect(() => {
    if (state.kind !== "open") return;
    const timer = setTimeout(() => setState({ kind: "locked" }), Math.max(0, state.until - Date.now()));
    return () => clearTimeout(timer);
  }, [state]);

  useEffect(() => () => connections.current?.abort(), []);

  const value = useMemo(() => ({ organizationSlug, state, connect, sealed }), [organizationSlug, state, connect, sealed]);
  return <LiveClusterContext.Provider value={value}>{children}</LiveClusterContext.Provider>;
}

export function useLiveCluster(): LiveCluster {
  const value = useContext(LiveClusterContext);
  if (value === null) throw new Error("useLiveCluster needs a LiveClusterProvider.");
  return value;
}

/** The fleet, when this visit is connected. */
export function useFleet(): Fleet | null {
  const { state } = useLiveCluster();
  return state.kind === "open" ? state.fleet : null;
}

/** A Server's name as the Servers list it, by its Machine ID. */
export function useServerName() {
  const fleet = useFleet();
  return useCallback((id: string) => fleet?.servers.find((server) => server.id === id)?.name ?? id.slice(0, 12), [fleet]);
}

/** What the Servers run in `namespace`, read by this browser from each one. */
export function useLiveNamespace(namespace: string) {
  return useQuery(liveNamespaceQuery(useFleet(), namespace));
}

/** Every Namespace the Servers run a Service in, which Projects are derived from. */
export function useLiveNamespaces() {
  return useQuery(liveNamespacesQuery(useFleet()));
}
