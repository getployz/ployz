import type { ProjectListing } from "@ployz/sdk";
import { Schema } from "effect";

export const PROJECT_SORTS = ["activity", "created", "name"] as const;
export const ProjectSort = Schema.Literals(PROJECT_SORTS);
export type ProjectSort = typeof ProjectSort.Type;

type Sortable = Pick<ProjectListing, "name" | "created_at" | "active_at">;

const byName = (a: Sortable, b: Sortable) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);

/** Newest first by `at`, a Project with no time last, and ties by name. */
const newestFirst = (at: (project: Sortable) => number | null) => (a: Sortable, b: Sortable) =>
  (at(b) ?? -Infinity) - (at(a) ?? -Infinity) || byName(a, b);

/** Projects in `sort`'s order; `activity` puts the newest Save, Deployment or creation first. */
export function sortProjects<P extends Sortable>(projects: readonly P[], sort: ProjectSort): P[] {
  const compare = sort === "name" ? byName : newestFirst(sort === "created" ? (project) => project.created_at : (project) => project.active_at);
  return [...projects].sort(compare);
}
