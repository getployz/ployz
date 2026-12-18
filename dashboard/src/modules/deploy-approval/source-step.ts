import type { AutoDeployRule, RuleDraft, RuleView, SavedRule, VersionsDraft } from "@ployz/sdk";
import type { PushBranch, PushImages, SourceAsked, versionSteps } from "@ployz/sdk/authority";
import type { QueryClient } from "@tanstack/react-query";
import { githubRepositoryOwnerQueryOptions } from "#/modules/github/github.queries";

/** The repository owner's GitHub ID, or a reason the rule can't name it. */
export type OwnerOf = (repository: string, repositoryId: number) => Promise<{ ownerId: number } | { problem: string }>;

const DRAFT = "This browser couldn't draft the rule.";

const parsed = (body: string): AutoDeployRule => {
  // SAFETY: ployz-core drafted or the Store kept this body as an `AutoDeployRule`.
  return JSON.parse(body) as AutoDeployRule;
};

/** What a Source step turns the rule on for: one branch's pushes, or every image pushed to one repository. */
export type SourceOn = PushBranch | PushImages;

/** What the rule `source` deploys, as a sheet names it: a branch, or a registry repository. */
export const sourceName = (source: AutoDeployRule["source"]) =>
  "branch" in source ? source.branch : `${source.host}/${source.repository}`;

/** What a tap asks `versionSteps` for, besides the Source step. */
export type Asked = Omit<Parameters<typeof versionSteps>[0], "source">;

export type VersionsAsked = Parameters<typeof versionSteps>[0];

export type SourceDrafted =
  | { readonly kind: "drafted"; readonly draft: VersionsDraft | null; readonly asked: VersionsAsked }
  | { readonly kind: "held"; readonly reason: string; readonly drafted: boolean };

/**
 * `asked`'s bundle with the Source step `view` needs for the Cluster's `members`, drafted once to learn the repository
 * and again with its owner's GitHub ID, which every GitHub token the rule takes must name. A registry rule names no
 * owner. `on` turns the rule on for that branch or repository.
 */
export async function draftSource(asked: Asked, view: RuleView, members: readonly string[], ownerOf: OwnerOf, on?: SourceOn): Promise<SourceDrafted> {
  const { versionSteps } = await import("@ployz/sdk/authority");
  const asking = (ownerId: number): VersionsAsked => {
    const source: SourceAsked = {
      rules: view.rules ?? [], sources: view.sources, images: view.images ?? [], target: view.target, machines: [...members], owner_id: ownerId,
    };
    if (on !== undefined) source.on = on;
    return { ...asked, source };
  };
  let unowned: VersionsDraft | null;
  try {
    unowned = versionSteps(asking(0));
  } catch (error) {
    return { kind: "held", reason: error instanceof Error && error.message !== "" ? error.message : DRAFT, drafted: false };
  }
  if (unowned?.source === undefined) return { kind: "drafted", draft: unowned, asked: asking(0) };
  try {
    const drafted = parsed(unowned.source.body).source;
    if (!("repository_id" in drafted)) return { kind: "drafted", draft: unowned, asked: asking(0) };
    const { repository, repository_id } = drafted;
    const owner = await ownerOf(repository, repository_id);
    if ("problem" in owner) return { kind: "held", reason: owner.problem, drafted: true };
    return { kind: "drafted", draft: versionSteps(asking(owner.ownerId)), asked: asking(owner.ownerId) };
  } catch (error) {
    return { kind: "held", reason: error instanceof Error && error.message !== "" ? error.message : DRAFT, drafted: true };
  }
}

export function keptRules(view: Pick<RuleView, "rules">): AutoDeployRule[] {
  return (view.rules ?? []).flatMap((rule) => {
    try {
      return [parsed(rule.body)];
    } catch {
      return [];
    }
  });
}

export const sameSource = (a: AutoDeployRule["source"], b: SourceOn | AutoDeployRule["source"]) => {
  const other = "registry" in b ? b.registry : b;
  return "branch" in a && "branch" in other ? a.repository_id === other.repository_id && a.branch === other.branch
    : !("branch" in a) && !("branch" in other) && a.host === other.host && a.repository === other.repository;
};

export function priorOf(view: Pick<RuleView, "rules">, source: SourceOn | AutoDeployRule["source"]): SavedRule["prior"] {
  const kept = keptRules(view).find((rule) => sameSource(rule.source, source));
  return kept === undefined ? null : { rule: kept.rule, generation: kept.generation };
}

export const priorFor = (view: Pick<RuleView, "rules">, drafted: RuleDraft) => priorOf(view, parsed(drafted.body).source);

export const withdrawnFrom = (draft: Pick<VersionsDraft, "source" | "withdrawals">) =>
  [...(draft.source === undefined ? [] : [draft.source]), ...(draft.withdrawals ?? [])].filter((withdrawal) => (withdrawal.summary.withdrawn ?? []).length > 0)
    .map((withdrawal) => sourceName(parsed(withdrawal.body).source));

export const withdrawalsOf = (draft: Pick<VersionsDraft, "withdrawals">, proposal: SavedRule["rule"]["proposal"]) =>
  (draft.withdrawals ?? []).map((withdrawal) => ({ body: withdrawal.body, signatures: [], proposal }));

/** The repository owner's GitHub ID as this organization's GitHub connection reads it. */
export const ownerLookup = (queryClient: QueryClient, organizationSlug: string): OwnerOf => async (repository, repositoryId) => {
  try {
    const owner = await queryClient.fetchQuery(githubRepositoryOwnerQueryOptions(organizationSlug, repository));
    return owner.repositoryId === repositoryId ? { ownerId: owner.ownerId }
      : { problem: `${repository} now names another repository. Connect your services to it again.` };
  } catch {
    return { problem: `Couldn't read ${repository} on GitHub.` };
  }
};
