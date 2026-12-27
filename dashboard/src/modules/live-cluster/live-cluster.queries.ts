/** @data-source runtime: read by this browser straight from each Server over the relay once the visit connects, never from Cloud; an open canvas reads its Namespace again every 5 seconds and the Projects page every 15, which branches deploy on push every 15, a Service's kept versions and deploy history are read when its inspector or the History page opens, and what a silent Server last held and which rules a Deploy signs again when a person reaches for Deploy */
import { type QueryClient, queryOptions, skipToken } from "@tanstack/react-query";
import type { ResolvedServiceSpec, RowOp, RuntimeChange, Signed } from "@ployz/sdk";
import { listGithubRepositoriesServerFn } from "#/modules/github/github.functions";
import { type BranchRules, readBranchRules } from "./deploy-on-push";
import { ANSWER_MS, ask, type Fleet, type LiveNamespace, readNamespace, readNamespaces, within } from "./live-cluster";
import { readHeldRules, type RepositoryName } from "./push-rules";

const READ_EVERY_MS = 5_000;

/** Keeps what this visit's page shows while a Server joins and the Fleet it makes is read. */
const shownUntilRead = (fleet: Fleet | null) => <Read extends { readonly fleet: Fleet }>(read: Read | undefined) =>
  read?.fleet.visit === fleet?.visit ? read : undefined;

export const liveNamespaceQuery = (fleet: Fleet | null, namespace: string) => queryOptions({
  queryKey: ["live-namespace", namespace, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readNamespace(fleet, namespace),
  placeholderData: (read: LiveNamespace | undefined) => read?.namespace === namespace ? shownUntilRead(fleet)(read) : undefined,
  staleTime: READ_EVERY_MS,
  refetchInterval: READ_EVERY_MS,
});

export const liveNamespacesQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-namespaces", fleet] as const,
  queryFn: fleet === null ? skipToken : () => readNamespaces(fleet),
  placeholderData: shownUntilRead(fleet),
  staleTime: READ_EVERY_MS * 3,
  refetchInterval: READ_EVERY_MS * 3,
  structuralSharing: false,
});

/** What this visit's earlier reads found: a Server that held a rule then and is silent now hasn't turned it off. */
const rulesReadBefore = (client: QueryClient, fleet: Fleet, namespace: string) => client
  .getQueriesData<BranchRules>({ queryKey: ["live-branch-rules", namespace] })
  .flatMap(([, read]) => read?.fleet.visit === fleet.visit ? read.rules : []);

export const branchRulesQuery = (fleet: Fleet | null, namespace: string) => queryOptions({
  queryKey: ["live-branch-rules", namespace, fleet] as const,
  queryFn: fleet === null ? skipToken : ({ client }: { client: QueryClient }) => readBranchRules(fleet, namespace, rulesReadBefore(client, fleet, namespace)),
  placeholderData: (read: BranchRules | undefined) => read?.namespace === namespace ? shownUntilRead(fleet)(read) : undefined,
  staleTime: READ_EVERY_MS * 3,
  refetchInterval: READ_EVERY_MS * 3,
  structuralSharing: false,
});

export type KeptVersion = { digest: string; spec: ResolvedServiceSpec; signed: Signed[] };
type KeptVersions = { versions: KeptVersion[] };

/** The signed versions the first Server that keeps any keeps of `serviceId`, newest first. */
async function readVersions(fleet: Fleet, serviceId: string) {
  for (const server of fleet.reached) {
    try {
      const kept = await ask<KeptVersions>(server.machine, "list_service_versions", { service_id: serviceId });
      if (kept.versions.length > 0) return kept.versions;
    } catch {
      continue;
    }
  }
  return [];
}

export const serviceVersionsQuery = (fleet: Fleet | null, serviceId: string) => queryOptions({
  queryKey: ["live-versions", serviceId, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readVersions(fleet, serviceId),
  staleTime: 30_000,
});

/** One creation of a Service's copy a Server admitted, and how it ended, by the Server's name. */
export type DeployRecord = {
  readonly server: string;
  readonly at: number;
  readonly digest?: string;
  readonly outcome: { outcome: "started" | "unhealthy"; container_id: string } | { outcome: "refused"; reason: unknown } | { outcome: "failed"; message: string };
};

/** Every Server's record of the copies of `serviceId` it made, newest first. */
async function readHistory(fleet: Fleet, serviceId: string): Promise<DeployRecord[]> {
  const answers = await Promise.allSettled(fleet.reached.map(async (server) => {
    const { deploys } = await ask<{ deploys: Array<Omit<DeployRecord, "server">> }>(server.machine, "list_deploy_history", { service_id: serviceId });
    return deploys.map((deploy) => ({ ...deploy, server: server.name }));
  }));
  return answers.flatMap((answer) => answer.status === "fulfilled" ? answer.value : []).sort((left, right) => right.at - left.at);
}

export const deployHistoryQuery = (fleet: Fleet | null, serviceId: string) => queryOptions({
  queryKey: ["live-history", serviceId, fleet] as const,
  queryFn: fleet === null ? skipToken : () => readHistory(fleet, serviceId),
  staleTime: 10_000,
});

/** The Cluster's name as the first Server that answers says it, or null while it has none. */
async function readClusterName(fleet: Fleet): Promise<string | null> {
  for (const server of fleet.reached) {
    try {
      return (await ask<{ name?: string | null }>(server.machine, "read_cluster_name", {})).name ?? null;
    } catch {
      continue;
    }
  }
  return null;
}

export const clusterNameQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-cluster-name", fleet] as const,
  queryFn: fleet === null ? skipToken : () => readClusterName(fleet),
  staleTime: READ_EVERY_MS * 3,
});

/** The rows `server` keeps of every Server, a silent one's as it last reported them, or null when it can't say. */
async function readRows(server: Fleet["reached"][number]) {
  const done = new AbortController();
  const read = async () => {
    const rows: RowOp[] = [];
    // SAFETY: the daemon answers `runtime_changes` with this frame, as its catalog entry names.
    for await (const frame of server.machine.stream("runtime_changes", {}, { signal: done.signal }) as AsyncIterable<RuntimeChange>) {
      if (frame.t === "ready") return rows;
      if (frame.t === "rows") rows.push(...frame.ops);
    }
    return null;
  };
  try {
    return await within(read(), ANSWER_MS);
  } catch {
    return null;
  } finally {
    done.abort();
  }
}

export const lastKnownQuery = (fleet: Fleet | null, silent: ReadonlyArray<string>) => queryOptions({
  queryKey: ["live-last-known", silent, fleet] as const,
  queryFn: fleet === null || silent.length === 0 ? skipToken : async () => {
    const [{ lastKnown }, records] = await Promise.all([import("./deploy-summary"), Promise.all(fleet.reached.map(readRows))]);
    return lastKnown(records.filter((rows) => rows !== null), fleet.servers.filter(({ name }) => silent.includes(name)));
  },
  staleTime: READ_EVERY_MS,
});

export const heldRulesQuery = (fleet: Fleet | null) => queryOptions({
  queryKey: ["live-held-rules", fleet] as const,
  queryFn: fleet === null ? skipToken : () => readHeldRules(fleet),
  staleTime: READ_EVERY_MS,
  structuralSharing: false,
});

/** What GitHub calls each repository now, as Cloud last read it, or none when Cloud can't say: a rule then keeps the name it has. */
export const repositoryNamesQuery = (organizationSlug: string) => queryOptions({
  queryKey: ["live-repository-names", organizationSlug] as const,
  queryFn: async ({ signal }): Promise<RepositoryName[]> => {
    const listed = await listGithubRepositoriesServerFn({ data: { organizationSlug }, signal }).catch(() => []);
    return listed.map(({ repositoryId, fullName }) => ({ repository_id: repositoryId, repository: fullName }));
  },
  staleTime: 60_000,
});
