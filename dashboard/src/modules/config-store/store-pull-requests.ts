import { type PrPlansQuery, type PullRequestQuery, type PullRequestRef } from "#/modules/config-store/store-view-types";

/** A Project's PR plans: one per repository its Services deploy from through the GitHub App. */
export function prPlansQuery(project: string): { query: "pr_plans" } & PrPlansQuery {
  return { query: "pr_plans", project };
}

/** A pull request's PR Environments and previews. */
export function pullRequestQuery(pullRequest: PullRequestRef): { query: "pull_request" } & PullRequestQuery {
  return { query: "pull_request", repository_id: pullRequest.repository_id, number: pullRequest.number };
}

/** The check Ployz posts, only to carry the preview link where the App can't comment. Never failing, so it never blocks a merge. */
export const PR_CHECK_NAME = "Ployz · preview";
