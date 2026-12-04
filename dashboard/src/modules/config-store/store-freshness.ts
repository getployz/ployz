import type { EnvironmentRef, ImageFreshness, SourceCommit, SourceState, SourcesQuery } from "@ployz/sdk";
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

export function useImageStates(organizationSlug: string, environment: EnvironmentRef): ReadonlyMap<string, ImageFreshness> {
  const result = useCachedStoreView(organizationSlug, sourcesQuery(environment));
  return new Map(result?.ok ? result.value.images.map((image) => [image.id, image]) : []);
}

export const shortSha = (commit: SourceCommit) => commit.sha.slice(0, 7);

export const shortDigest = (digest: string) => digest.replace(/^sha256:/, "").slice(0, 7);

export function newImage(image: ImageFreshness): boolean {
  return image.latest !== undefined && image.running !== undefined && image.latest.digest !== image.running;
}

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

export function withCommitRows(
  groups: readonly ChangeGroup[], sources: ReadonlyMap<string, SourceState>, images: ReadonlyMap<string, ImageFreshness>,
): ChangeGroup[] {
  const sourceChanged = (group: ChangeGroup) => group.rows.some((row) =>
    ["source", "branch", "repository", "image"].some((setting) => row.path === `${group.discardPath}.${setting}`)
    || row.path.startsWith(`${group.discardPath}.source.`));
  const commits = [...sources.values()].filter(offLatest).map((state): Moved => ({
    id: state.id, service: state.service, row: {
      changeKey: `commit:${state.id}`, label: "Commit", name: "Commit", variable: false, kind: "update", path: `${state.service}.commit`,
      row: null, currentValue: state.running ? shortSha(state.running) : "", newValue: state.latest ? shortSha(state.latest) : "",
      canDiscard: false, ...detailOf(moveWords(state)),
    },
  }));
  const tags = [...images.values()].filter(newImage).map((image): Moved => ({
    id: image.id, service: image.service, row: {
      changeKey: `image:${image.id}`, label: "Image", name: "Image", variable: false, kind: "update", path: `${image.service}.image`,
      row: null, currentValue: shortDigest(image.running ?? ""), newValue: shortDigest(image.latest?.digest ?? ""), canDiscard: false,
    },
  }));
  const moved = [...commits, ...tags]
    .filter((state) => !groups.some((group) => group.nodeId === state.id && (group.lifecycle === "delete" || sourceChanged(group))));
  if (moved.length === 0) return [...groups];
  const shown = groups.map((group) => {
    const state = moved.find((candidate) => candidate.id === group.nodeId);
    return state && group.lifecycle === "update" ? { ...group, rows: [state.row, ...group.rows], changeCount: group.changeCount + 1 } : group;
  });
  const alone = moved.filter((state) => !groups.some((group) => group.nodeId === state.id));
  return [...shown, ...alone.map((state): ChangeGroup => ({
    owner: "store", nodeType: "service", nodeId: state.id, nodeName: state.service, discardPath: state.service, row: null,
    lifecycle: "update", rows: [state.row], changeCount: 1, restarts: [], canDiscard: false,
  }))];
}

type Moved = { id: string; service: string; row: ChangeRow };

const detailOf = (words: string | null) => words === null ? {} : { detail: words };
