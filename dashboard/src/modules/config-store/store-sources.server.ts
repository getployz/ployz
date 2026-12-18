import "@tanstack/react-start/server-only";
import type { ConfigStore, GitSource } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { Data, Effect } from "effect";
import { GithubDisconnected } from "#/modules/github/github-access";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import type { GithubObservationError } from "#/modules/github/github-observation.api";
import { GithubSourceError, resolveGithubSourceSha } from "#/modules/github/github-source.server";
import { account } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";
import { refusedWith, storeTry } from "#/modules/config-store/store-sdk.server";
import { Database } from "#/server/database.server";

/** Cloud could not read a Git Service's source; users read the message. */
export class SourceUnreadable extends Data.TaggedError("SourceUnreadable")<{ readonly message: string }> {}

export const fromGithub = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.mapError((error) => new SourceUnreadable({
  message: error instanceof GithubSourceError || error instanceof GithubDisconnected
    ? error.message
    : "GitHub didn't answer while reading the source. Deploy again.",
})));

export const sourceIdentity = (organizationId: string, source: GitSource) => ({
  organizationId,
  installationId: source.access.type === "public" ? null : source.access.installationId,
  repositoryId: source.repository_id,
});

export const githubReaders = Effect.fn("StoreDeployment.githubReaders")(function* (sources: ReadonlyArray<GitSource>) {
  const installations = new Map<number, GitSource[]>();
  for (const source of sources) {
    if (source.access.type === "public") continue;
    installations.set(source.access.installationId, [...installations.get(source.access.installationId) ?? [], source]);
  }
  const authority = yield* GithubAuthority;
  const readers = yield* Effect.forEach(installations, ([installationId, group]) => authority.readToken(installationId, {
    repositoryIds: [...new Set(group.map((source) => source.repository_id))],
    permissions: { contents: "read", pull_requests: "read" },
  }).pipe(
    Effect.map((token) => group.map((source) => [source.service, token] as const)),
    Effect.mapError((error) => unreadableBy(group, error)),
  ), { concurrency: "unbounded" });
  return Object.fromEntries(readers.flat());
});

const unreadableBy = (sources: ReadonlyArray<GitSource>, error: GithubObservationError) => {
  if (error.code !== "not_found" && error.status !== 422) {
    return new SourceUnreadable({ message: "GitHub didn't answer while reading the source. Deploy again." });
  }
  const repositories = [...new Set(sources.map((source) => source.repository))];
  const account = repositories[0]?.split("/")[0];
  return new SourceUnreadable({
    message: `The GitHub App on ${account} can't read ${repositories.join(", ")}. Grant access under Organization → GitHub.`,
  });
};

/**
 * The GitHub user ids of the Organization's members who signed in with GitHub: whose pull requests deploy on their own.
 * The Store re-checks a trusted pull request's author against them each time it would deploy its head.
 */
export const githubMembers = Effect.fn("ConfigStore.githubMembers")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ accountId: account.accountId }).from(member)
    .innerJoin(account, and(eq(account.userId, member.userId), eq(account.providerId, "github")))
    .where(eq(member.organizationId, organizationId));
  return rows.map((row) => Number(row.accountId)).filter((id) => Number.isSafeInteger(id) && id > 0);
});

/**
 * Pin each Git Service of the Deployment to its branch's head, unless it is pinned already (a pin never moves, so a
 * retried run reads the same commit), for worker attempt `runner`: the Store refuses a pin from an attempt that no
 * longer owns the Deployment as `newer`, so only the newest attempt chooses the commit. Resolves to every source with
 * its pin. A trusted pull request's head pins only while its author is still among the members sent with it, unless a
 * bot opened it from the repository itself.
 */
export const pinStoreSources = Effect.fn("StoreDeployment.pinSources")(function* (
  store: ConfigStore, organizationId: string, deploymentId: string, runner: string,
) {
  const sources = yield* storeTry(() => store.deploymentSources(deploymentId));
  const heads: Record<string, string> = {};
  const resolved = new Map<string, string>();
  for (const source of sources) {
    if (source.commit !== null) continue;
    if (source.branch === null) {
      return yield* new SourceUnreadable({ message: `Reconnect ${source.service}'s branch before deploying.` });
    }
    const branch = { ...sourceIdentity(organizationId, source), branch: source.branch };
    const key = `${branch.installationId}:${branch.repositoryId}:${branch.branch}`;
    const head = resolved.get(key) ?? (yield* fromGithub(resolveGithubSourceSha(branch)));
    resolved.set(key, head);
    heads[source.service] = head;
  }
  if (Object.keys(heads).length === 0) return sources;
  const members = yield* githubMembers(organizationId);
  // A head it can never build, such as one its pull request hasn't approved, is why it failed.
  return yield* storeTry(() => store.pinSources(deploymentId, heads, runner, { members })).pipe(
    Effect.catchIf(refusedWith("invalid_argument"), (refused) => new SourceUnreadable({ message: refused.message })),
  );
});
