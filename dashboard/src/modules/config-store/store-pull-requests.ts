import type { PrPlansQuery } from "@ployz/sdk";

/** A Project's PR plans: one per repository its Services deploy from through the GitHub App. */
export function prPlansQuery(project: string): { query: "pr_plans" } & PrPlansQuery {
  return { query: "pr_plans", project };
}

/** The check Ployz posts, only to carry the preview link where the App can't comment. Never failing, so it never blocks a merge. */
export const PR_CHECK_NAME = "Ployz · preview";
