import "@tanstack/react-start/server-only";
import type { Behind, ConfigView, SourceState } from "@ployz/sdk";
import { Effect, Option } from "effect";
import { accessFor } from "#/modules/github/github-access";
import { compareGithubCommitsBehind, resolveGithubBranchHead, type GithubCommitLine } from "#/modules/github/github-observation.api";
import type { GithubResolvedRepository } from "#/modules/github/github-ingestion.contracts";
import { authorizeRepository } from "#/modules/github/github-source.server";

type SourcesView = Extract<ConfigView, { view: "sources" }>;

const GITHUB_HEAD_TTL_MS = 60_000;
const CACHE_LIMIT = 512;
const GITHUB_READ_CONCURRENCY = 4;

type Head = { at: number; sha: string; repository: GithubResolvedRepository };
type Compared = { behind: Behind; running: GithubCommitLine; latest: GithubCommitLine | null };

const heads = new Map<string, Head>();
const compares = new Map<string, Compared>();

function keep<V>(cache: Map<string, V>, key: string, value: V) {
  cache.delete(key);
  cache.set(key, value);
  if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value ?? key);
}

const installationOf = (source: SourceState) => source.access.type === "public" ? null : source.access.installationId;

export const withGithub = Effect.fn("ConfigStore.sourcesWithGithub")(function* (organizationId: string, view: SourcesView) {
  const now = Date.now();
  const sources = yield* Effect.forEach(view.sources, (source) => Effect.gen(function* () {
    const installationId = installationOf(source);
    const access = accessFor(organizationId, installationId);
    const headKey = `${organizationId}:${installationId}:${source.repository_id}:${source.branch}`;
    const cached = heads.get(headKey);
    let head = cached !== undefined && now - cached.at < GITHUB_HEAD_TTL_MS ? cached : undefined;
    if (head === undefined) {
      const repository = yield* authorizeRepository({ organizationId, installationId, repositoryId: source.repository_id });
      const read = yield* resolveGithubBranchHead(access, repository, `refs/heads/${source.branch}`);
      if (read.state === "absent") return source;
      head = { at: now, sha: read.headSha, repository };
      keep(heads, headKey, head);
    }
    const { sha, repository } = head;
    const running = source.running?.sha;
    if (running === undefined) return { ...source, latest: { sha, title: null, at: null } };
    const compareKey = `${organizationId}:${source.repository_id}:${running}:${sha}`;
    let compared = compares.get(compareKey);
    if (compared === undefined) {
      const answered = yield* Effect.option(compareGithubCommitsBehind(access, repository, running, sha));
      if (Option.isNone(answered)) return { ...source, latest: { sha, title: null, at: null }, behind: running === sha ? { state: "up_to_date" } : null } satisfies SourceState;
      const answer = answered.value;
      compared = {
        behind: answer.status === "identical" ? { state: "up_to_date" }
          : answer.status === "ahead" ? { state: "commits", count: answer.aheadBy }
          : answer.status === "behind" ? { state: "older", count: answer.behindBy }
          : { state: "changed" },
        running: answer.base,
        latest: answer.head,
      };
      keep(compares, compareKey, compared);
    }
    return {
      ...source,
      running: { sha: running, title: compared.running.title, at: compared.running.at },
      latest: { sha, title: compared.latest?.title ?? null, at: compared.latest?.at ?? null },
      behind: compared.behind,
    } satisfies SourceState;
  }).pipe(
    Effect.option,
    Effect.map((answered) => Option.getOrElse(answered, () => source)),
  ), { concurrency: GITHUB_READ_CONCURRENCY });
  return { ...view, sources };
});
