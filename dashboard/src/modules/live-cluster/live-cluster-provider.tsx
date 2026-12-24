/**
 * The Organization's Servers as this browser reaches them for one visit. Nothing connects until the person approves
 * this visit's key with their passkey, which every visit asks again: the key lives in this page's memory only.
 */
import type { Patch } from "@ployz/sdk";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { stageDraftEditServerFn, stageGithubServiceServerFn } from "#/modules/drafts/drafts.functions";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { browserTermsServerFn, trustBrowserKeyServerFn } from "./live-cluster.functions";
import { liveNamespaceQuery, liveNamespacesQuery } from "./live-cluster.queries";
import { stagingQueryOptions } from "./staging.queries";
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

const Context = createContext<LiveCluster | null>(null);

export function LiveClusterProvider({ organizationSlug, children }: { organizationSlug: string; children: ReactNode }) {
  const [state, setState] = useState<FleetState>({ kind: "locked" });
  const opened = useRef<Fleet | null>(null);
  // Digests of the Sealed values this visit sealed, which the signed lines mark as sealed here.
  const sealed = useRef(new Set<string>()).current;

  const connect = useCallback(() => {
    setState({ kind: "approving" });
    void (async () => {
      try {
        const terms = await browserTermsServerFn({ data: { organizationSlug } });
        if (terms.kind === "no_servers") return setState({ kind: "no_servers" });
        if (terms.kind === "unreachable") return setState({ kind: "failed", problem: { message: "Ployz Cloud couldn't reach your servers to ask them. Try again." } });
        const { step, until } = await approveVisit(terms);
        const answers = await trustBrowserKeyServerFn({ data: { organizationSlug, step: JSON.stringify(step) } });
        const refused = answers.find((answer) => !answer.trusted);
        if (answers.length > 0 && answers.every((answer) => !answer.trusted)) {
          return setState({ kind: "failed", problem: { message: refused?.reason ?? "Your servers didn't trust this browser.", passkey: "untrusted" } });
        }
        const fleet = await openFleet(terms);
        if (fleet.reached.length === 0) {
          const first = fleet.servers.find((server) => server.problem !== null);
          return setState({ kind: "failed", problem: { message: `Couldn't reach your servers${first?.problem ? `: ${first.problem}` : "."}` } });
        }
        await opened.current?.close();
        opened.current = fleet;
        setState({ kind: "open", fleet, until });
      } catch (error) {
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

  useEffect(() => () => void opened.current?.close(), []);

  const value = useMemo(() => ({ organizationSlug, state, connect, sealed }), [organizationSlug, state, connect, sealed]);
  return <Context.Provider value={value}>{children}</Context.Provider>;
}

export function useLiveCluster(): LiveCluster {
  const value = useContext(Context);
  if (value === null) throw new Error("useLiveCluster needs a LiveClusterProvider.");
  return value;
}

/** The fleet, when this visit is connected. */
export function useFleet(): Fleet | null {
  const { state } = useLiveCluster();
  return state.kind === "open" ? state.fleet : null;
}

/** What the Servers run in `namespace`, read by this browser from each one. */
export function useLiveNamespace(namespace: string) {
  return useQuery(liveNamespaceQuery(useFleet(), namespace));
}

/** Every Namespace the Servers run a Service in, which Projects are derived from. */
export function useLiveNamespaces() {
  return useQuery(liveNamespacesQuery(useFleet()));
}

/** A new Service as a person picks it from GitHub. */
export type GithubPick = Omit<Parameters<typeof stageGithubServiceServerFn>[0]["data"], "organizationSlug" | "namespace">;

/** The Environment's staged changes in Cloud's inbox, the ones `ployz diff` reads, and a way to stage another edit. */
export function useStaging(namespace: string) {
  const { organizationSlug } = useLiveCluster();
  const queryClient = useQueryClient();
  const options = stagingQueryOptions(organizationSlug, namespace);
  const staging = useQuery(options);
  const stage = useMutation({
    /** Actions, or how to make them from the staging that stands when the edit is sent. */
    mutationFn: async (actions: ReadonlyArray<StageAction> | { fromLatest: (latest: Patch) => ReadonlyArray<StageAction> }) => {
      const sent = "fromLatest" in actions ? actions.fromLatest((await queryClient.fetchQuery({ ...options, staleTime: 0 })).patch) : actions;
      return stageDraftEditServerFn({ data: { organizationSlug, namespace, actions: JSON.stringify(sent) } });
    },
    onSuccess: (saved) => queryClient.setQueryData(options.queryKey, saved),
  });
  const stageFromGithub = useMutation({
    mutationFn: (pick: GithubPick) => stageGithubServiceServerFn({ data: { organizationSlug, namespace, ...pick } }),
    onSuccess: (saved) => queryClient.setQueryData(options.queryKey, saved),
  });
  const patch: Patch = staging.data?.patch ?? { namespace };
  return { staging, patch, sources: staging.data?.sources, problem: staging.data?.problem ?? null, stage, stageFromGithub };
}
