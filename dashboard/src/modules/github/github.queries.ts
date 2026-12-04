/** @data-source remote: access fresh on mount because installs change in GitHub; install URL never changes; branches and file search cached briefly; build workflow readiness cached 30s, refetched on focus and polled while a workflow commit is awaited; a branch's recent commits cached 30s, read when the version picker opens; a repository's owner cached a minute, read when the automatic deploys dialog opens */
import { queryOptions, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { awaitsWorkflowCommit, githubBuildRepositoryKey } from "#/modules/github/github-build-workflow";
import {
  listGithubBuildRepositoriesServerFn,
  getGithubRepoAccessStateServerFn,
  listGithubBranchesServerFn,
  getGithubWebServerFn,
  searchGithubFilesServerFn,
  githubRepositoryOwnerServerFn,
  listGithubCommitsServerFn,
} from "#/modules/github/github.functions";

/** A repository as one Organization reads it: through its linked installation, or publicly. */
export type GithubRepositorySelector = {
  organizationSlug: string;
  repositoryId: number;
  installationId: number | null;
};

export function githubFileSearchQueryOptions(input: GithubRepositorySelector & {
  ref: string;
  pattern: string;
}) {
  return queryOptions({
    queryKey: [...githubKeys.all, "files", input],
    queryFn: () => searchGithubFilesServerFn({ data: input }),
    staleTime: 60_000,
  });
}

export const githubKeys = {
  all: ["github"] as const,
  access: (organizationSlug: string) => [...githubKeys.all, "access", organizationSlug] as const,
  branches: (input: GithubRepositorySelector) =>
    [
      ...githubKeys.all,
      "branches",
      input.organizationSlug,
      input.installationId,
      input.repositoryId,
    ] as const,
  web: () => [...githubKeys.all, "web"] as const,
  accounts: (organizationSlug: string) => [...githubKeys.all, "accounts", organizationSlug] as const,
  offer: (organizationSlug: string, offer: string) => [...githubKeys.all, "offer", organizationSlug, offer] as const,
};

export function githubRepoAccessQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: githubKeys.access(organizationSlug),
    // Installation access changes in GitHub; recheck whenever a picker mounts.
    staleTime: 0,
    queryFn: () => getGithubRepoAccessStateServerFn({ data: { organizationSlug } }),
  });
}

export function githubWebQueryOptions() {
  return queryOptions({
    queryKey: githubKeys.web(),
    queryFn: () => getGithubWebServerFn(),
    staleTime: Infinity,
  });
}

/** GitHub's web origin for browser links; every Organization page's loader reads it first. */
export function useGithubWebOrigin() {
  return useSuspenseQuery(githubWebQueryOptions()).data.origin;
}

export function githubBranchesQueryOptions(input: GithubRepositorySelector) {
  return queryOptions({
    queryKey: githubKeys.branches(input),
    staleTime: 60_000,
    queryFn: () => listGithubBranchesServerFn({ data: input }),
  });
}

export function githubCommitsQueryOptions(input: GithubRepositorySelector & { branch: string }) {
  return queryOptions({
    queryKey: [...githubKeys.all, "commits", input] as const,
    staleTime: 30_000,
    queryFn: () => listGithubCommitsServerFn({ data: input }),
  });
}

/** Who owns `repository` on GitHub, which an automatic deploy rule names: read when its dialog opens. */
export function githubRepositoryOwnerQueryOptions(organizationSlug: string, repository: string) {
  return queryOptions({
    queryKey: [...githubKeys.all, "repository-owner", organizationSlug, repository] as const,
    staleTime: 60_000,
    queryFn: () => githubRepositoryOwnerServerFn({ data: { organizationSlug, repository } }),
  });
}

export function githubBuildRepositoriesQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: [...githubKeys.all, "build-repositories", organizationSlug] as const,
    queryFn: () => listGithubBuildRepositoriesServerFn({ data: { organizationSlug } }),
    // Each read calls GitHub per repository: focus refetches only once stale; an awaited workflow polls instead.
    staleTime: 30_000,
  });
}

/** Repositories the organization builds from, polled every 10s while one in `opened` still needs its workflow. */
export function useGithubBuildRepositories(organizationSlug: string, opened: ReadonlySet<string> = new Set()) {
  // Not suspense: a GitHub failure must not take Organization › Builds down with it.
  return useQuery({
    ...githubBuildRepositoriesQueryOptions(organizationSlug),
    refetchInterval: (query) =>
      query.state.data?.some((repository) => awaitsWorkflowCommit(repository) && opened.has(githubBuildRepositoryKey(repository)))
        ? 10_000
        : false,
  });
}
