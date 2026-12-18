import type { Staged, StagedBy } from "@ployz/sdk";
import type { ChangeGroup } from "#/modules/config-store/store-deployments";
import { type Asker, stagedAs } from "#/modules/deploy-asks/deploy-ask";

export type AuthorGroups = {
  readonly key: string;
  readonly by: StagedBy | null;
  readonly at: number | null;
  readonly groups: ChangeGroup[];
  readonly discardPaths: string[];
};

const keyOf = (by: StagedBy | null) => by === null ? "" : `${by.user}\u0000${by.agent?.client ?? ""}\u0000${by.agent?.via ?? ""}`;

export function byAuthor(groups: readonly ChangeGroup[], staged: readonly Staged[]): AuthorGroups[] {
  const byPath = new Map(staged.flatMap((row) => row.path === undefined ? [] : [[row.path, row] as const]));
  const authors = new Map<string, { by: StagedBy | null; at: number | null; groups: ChangeGroup[]; discardPaths: string[] }>();
  const add = (row: Staged | undefined, group: ChangeGroup, paths: string[]) => {
    const by = group.owner === "store" ? row?.by ?? null : null;
    const key = keyOf(by);
    const author = authors.get(key) ?? { by, at: null, groups: [], discardPaths: [] };
    author.at = row === undefined || by === null ? author.at : Math.max(author.at ?? 0, row.at);
    author.groups.push(group);
    author.discardPaths.push(...paths);
    authors.set(key, author);
  };
  for (const group of groups) {
    if (group.lifecycle !== "update" || group.rows.length === 0) {
      add(byPath.get(group.discardPath), group, group.canDiscard ? [group.discardPath] : []);
      continue;
    }
    const split = new Map<string, { row: Staged | undefined; rows: ChangeGroup["rows"] }>();
    for (const line of group.rows) {
      const row = byPath.get(line.path);
      const key = keyOf(group.owner === "store" ? row?.by ?? null : null);
      const part = split.get(key) ?? { row, rows: [] };
      if (row !== undefined && (part.row === undefined || row.at > part.row.at)) part.row = row;
      part.rows.push(line);
      split.set(key, part);
    }
    for (const { row, rows } of split.values()) {
      add(row, { ...group, rows, changeCount: rows.length }, rows.flatMap((line) => line.canDiscard ? [line.path] : []));
    }
  }
  return [...authors.entries()]
    .map(([key, author]) => ({ key, ...author }))
    .sort((left, right) => left.by === null ? 1 : right.by === null ? -1 : (right.at ?? 0) - (left.at ?? 0));
}

export const namesAuthors = (authors: readonly AuthorGroups[], viewer: string) =>
  authors.some(({ by }) => by !== null && (by.agent !== undefined || by.user !== viewer));

export const askOf = <A extends { readonly asker: Asker }>(asks: readonly A[], by: StagedBy | null) =>
  by === null ? undefined : asks.find((ask) => stagedAs(by, ask.asker));
