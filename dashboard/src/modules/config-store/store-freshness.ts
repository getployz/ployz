import type { EnvironmentRef, SourceCommit, SourceState, SourcesQuery } from "@ployz/sdk";
import { plural } from "#/lib/plural";
import type { ChangeGroup, ChangeRow } from "./store-deployments";
import { useCachedStoreView } from "./store-view.queries";

export function sourcesQuery(environment: EnvironmentRef): { query: "sources" } & SourcesQuery {
  return { query: "sources", environment };
}

export function useSourceStates(organizationSlug: string, environment: EnvironmentRef): ReadonlyMap<string, SourceState> {
  const result = useCachedStoreView(organizationSlug, sourcesQuery(environment));
  return new Map(result?.ok ? result.value.sources.map((state) => [state.id, state]) : []);
}

export const shortSha = (commit: SourceCommit) => commit.sha.slice(0, 7);

export function commitsBehind(state: SourceState): number | null {
  return state.behind?.state === "commits" && state.behind.count > 0 ? state.behind.count : null;
}

export function offLatest(state: SourceState): boolean {
  return state.latest !== null && state.running !== null && state.latest.sha !== state.running.sha;
}

function moveWords(state: SourceState): string | null {
  const behind = state.behind;
  if (behind?.state === "commits") return plural(behind.count, "commit");
  if (behind?.state === "older") return [plural(behind.count, "commit"), ...state.auto_deploy ? ["Next push replaces it"] : []].join(" · ");
  return behind?.state === "changed" ? "Branch changed" : null;
}

export function withCommitRows(groups: readonly ChangeGroup[], sources: ReadonlyMap<string, SourceState>): ChangeGroup[] {
  const sourceChanged = (group: ChangeGroup) => group.rows.some((row) =>
    ["source", "branch", "repository", "image"].some((setting) => row.path === `${group.discardPath}.${setting}`)
    || row.path.startsWith(`${group.discardPath}.source.`));
  const moved = [...sources.values()].filter((state) => offLatest(state)
    && !groups.some((group) => group.nodeId === state.id && (group.lifecycle === "delete" || sourceChanged(group))));
  if (moved.length === 0) return [...groups];
  const rowOf = (state: SourceState): ChangeRow => ({
    changeKey: `commit:${state.id}`, label: "Commit", name: "Commit", variable: false, kind: "update", path: `${state.service}.commit`,
    row: null, currentValue: state.running ? shortSha(state.running) : "", newValue: state.latest ? shortSha(state.latest) : "",
    canDiscard: false, ...detailOf(moveWords(state)),
  });
  const shown = groups.map((group) => {
    const state = moved.find((candidate) => candidate.id === group.nodeId);
    return state && group.lifecycle === "update" ? { ...group, rows: [rowOf(state), ...group.rows] } : group;
  });
  const alone = moved.filter((state) => !groups.some((group) => group.nodeId === state.id));
  return [...shown, ...alone.map((state): ChangeGroup => ({
    owner: "store", nodeType: "service", nodeId: state.id, nodeName: state.service, discardPath: state.service, row: null,
    lifecycle: "update", rows: [rowOf(state)], changeCount: 0, restarts: [], canDiscard: false,
  }))];
}

const detailOf = (words: string | null) => words === null ? {} : { detail: words };
