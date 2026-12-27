import "@tanstack/react-start/server-only";

import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect } from "effect";
import {
  githubInstallation as schemaGithubInstallation,
  githubRepositoryCache as schemaGithubRepositoryCache,
  organizationGithubInstallation as schemaLink,
} from "#/modules/github/tables";
import type { GithubRepository } from "#/modules/github/github";
import { user as schemaUser } from "#/modules/identity/tables";
import { ADVISORY_LOCK } from "#/server/advisory-locks";
import { Database } from "#/server/database.server";

/** What GitHub told us about an installation. Recording it grants nothing; only a link row does. */
export const upsertGithubInstallation = Effect.fn(
  "Github.upsertInstallation",
)(function* (data: {
  readonly installationId: number;
  readonly accountLogin: string;
  readonly accountType: string;
  readonly accountAvatarUrl: string | null;
}) {
  const database = yield* Database;
  yield* database.drizzle
    .insert(schemaGithubInstallation)
    .values(data)
    .onConflictDoUpdate({
      target: schemaGithubInstallation.installationId,
      set: {
        accountLogin: data.accountLogin,
        accountType: data.accountType,
        accountAvatarUrl: data.accountAvatarUrl,
        suspendedAt: null,
      },
    });
});

/** GitHub suspended the installation: no token for it, Cloud's or an Organization's, until it unsuspends. */
export const suspendGithubInstallation = Effect.fn("Github.suspendInstallation")(function* (installationId: number) {
  const database = yield* Database;
  yield* database.drizzle.update(schemaGithubInstallation).set({ suspendedAt: sql`now()` })
    .where(eq(schemaGithubInstallation.installationId, installationId));
});

const linkedInstallation = {
  installationId: schemaGithubInstallation.installationId,
  accountLogin: schemaGithubInstallation.accountLogin,
  accountType: schemaGithubInstallation.accountType,
  accountAvatarUrl: schemaGithubInstallation.accountAvatarUrl,
  repositoriesSyncedAt: schemaGithubInstallation.repositoriesSyncedAt,
  connectedGithubLogin: schemaLink.connectedGithubLogin,
  connectedByName: schemaUser.name,
  connectedAt: schemaLink.connectedAt,
};

export const listGithubInstallationsForOrganization = Effect.fn(
  "Github.listInstallationsForOrganization",
)(function* (organizationId: string) {
  const database = yield* Database;
  return yield* database.drizzle
    .select(linkedInstallation)
    .from(schemaLink)
    .innerJoin(schemaGithubInstallation, eq(schemaGithubInstallation.installationId, schemaLink.installationId))
    .leftJoin(schemaUser, eq(schemaUser.id, schemaLink.connectedByUserId))
    .where(eq(schemaLink.organizationId, organizationId))
    .orderBy(schemaGithubInstallation.accountLogin, schemaGithubInstallation.installationId);
});

/** Every Organization linked to the installation, in a fixed order so fan-out reads GitHub once under the first. */
export const listLinkedOrganizationIds = Effect.fn("Github.listLinkedOrganizationIds")(
  function* (installationId: number) {
    const database = yield* Database;
    const rows = yield* database.drizzle.select({ organizationId: schemaLink.organizationId })
      .from(schemaLink)
      .where(eq(schemaLink.installationId, installationId))
      .orderBy(schemaLink.connectedAt, schemaLink.organizationId);
    return rows.map((row) => row.organizationId);
  },
);

/** Link the installation to the Organization, or put who connects it now in place of who connected it. */
export const linkGithubInstallation = Effect.fn("Github.linkInstallation")(
  function* (data: {
    readonly organizationId: string;
    readonly installationId: number;
    readonly connectedByUserId: string | null;
    readonly connectedGithubLogin: string;
  }) {
    const database = yield* Database;
    yield* database.drizzle.insert(schemaLink).values(data).onConflictDoUpdate({
      target: [schemaLink.organizationId, schemaLink.installationId],
      set: { connectedByUserId: data.connectedByUserId, connectedGithubLogin: data.connectedGithubLogin, connectedAt: sql`now()` },
    });
  },
);

export const unlinkGithubInstallation = Effect.fn("Github.unlinkInstallation")(
  function* (input: { readonly organizationId: string; readonly installationId: number }) {
    const database = yield* Database;
    const removed = yield* database.drizzle.delete(schemaLink)
      .where(and(eq(schemaLink.organizationId, input.organizationId), eq(schemaLink.installationId, input.installationId)))
      .returning({ installationId: schemaLink.installationId });
    return removed.length > 0;
  },
);

export const listGithubInstallationsById = Effect.fn("Github.listInstallationsById")(
  function* (installationIds: ReadonlyArray<number>) {
    if (installationIds.length === 0) return [];
    const database = yield* Database;
    return yield* database.drizzle.select({
      installationId: schemaGithubInstallation.installationId,
      accountLogin: schemaGithubInstallation.accountLogin,
      accountAvatarUrl: schemaGithubInstallation.accountAvatarUrl,
    }).from(schemaGithubInstallation).where(inArray(schemaGithubInstallation.installationId, [...installationIds]));
  },
);

export const listAllGithubInstallationIds = Effect.fn(
  "Github.listAllInstallationIds",
)(function* () {
  const database = yield* Database;
  const records = yield* database.drizzle
    .select({ installationId: schemaGithubInstallation.installationId })
    .from(schemaGithubInstallation);
  return records.map((record) => record.installationId);
});

/** Forget the installation. Its repository cache and every Organization's link cascade with it, under the cache lock. */
export const deleteGithubInstallation = Effect.fn(
  "Github.deleteInstallation",
)(function* (installationId: number) {
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    yield* lockGithubRepositoryCache(installationId);
    yield* database.drizzle
      .delete(schemaGithubInstallation)
      .where(eq(schemaGithubInstallation.installationId, installationId));
  }));
});

/**
 * Serializes the writers of one installation's cached repositories until their transaction ends: a sync's write, the
 * installation webhooks and forgetting the installation. It takes the advisory lock, then the installation's row, so
 * every writer locks the installation before its cached rows. Returns the cache's version, or null once the
 * installation is forgotten. Nothing that holds it waits on GitHub.
 */
export const lockGithubRepositoryCache = Effect.fn("Github.lockRepositoryCache")(function* (installationId: number) {
  const { drizzle } = yield* Database;
  yield* drizzle.execute(sql`select pg_advisory_xact_lock(${ADVISORY_LOCK.githubRepositoryCache}, ${installationId})`);
  const rows = yield* drizzle.select({ version: schemaGithubInstallation.repositoriesVersion }).from(schemaGithubInstallation)
    .where(eq(schemaGithubInstallation.installationId, installationId)).for("no key update");
  return rows[0]?.version ?? null;
});

export const readGithubRepositoryCacheVersion = Effect.fn("Github.readRepositoryCacheVersion")(function* (installationId: number) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ version: schemaGithubInstallation.repositoriesVersion }).from(schemaGithubInstallation)
    .where(eq(schemaGithubInstallation.installationId, installationId)).limit(1);
  return rows[0]?.version ?? null;
});

const nextRepositoriesVersion = sql`${schemaGithubInstallation.repositoriesVersion} + 1`;

/** Records a write to the installation's cached repositories, so a sync that listed GitHub before it lists again. */
export const bumpGithubRepositoryCacheVersion = Effect.fn("Github.bumpRepositoryCacheVersion")(function* (installationId: number) {
  const database = yield* Database;
  yield* database.drizzle.update(schemaGithubInstallation).set({ repositoriesVersion: nextRepositoriesVersion })
    .where(eq(schemaGithubInstallation.installationId, installationId));
});

/** Records a sync's write to the installation's cached repositories, as {@link bumpGithubRepositoryCacheVersion} does. */
export const markGithubRepositoriesSynced = Effect.fn("Github.markRepositoriesSynced")(
  function* (installationId: number, syncedAt: Date) {
    const database = yield* Database;
    yield* database.drizzle.update(schemaGithubInstallation)
      .set({ repositoriesSyncedAt: syncedAt, repositoriesVersion: nextRepositoriesVersion })
      .where(eq(schemaGithubInstallation.installationId, installationId));
  },
);

export const deleteCachedGithubRepositoriesForInstallation = Effect.fn(
  "Github.deleteCachedRepositoriesForInstallation",
)(function* (installationId: number) {
  const database = yield* Database;
  yield* database.drizzle
    .delete(schemaGithubRepositoryCache)
    .where(eq(schemaGithubRepositoryCache.installationId, installationId));
});

/** One bind parameter however many ids, where a list binds one each and Postgres takes at most 65,535. */
const repositoryIdArray = (repositoryIds: readonly number[]) => sql`${sql.param([...repositoryIds])}::bigint[]`;

/** Rows per insert: each binds 9 parameters, so a whole listing in one statement could pass Postgres's 65,535. */
const UPSERT_CHUNK_ROWS = 1000;

export const deleteCachedGithubRepositoriesById = Effect.fn(
  "Github.deleteCachedRepositoriesById",
)(function* (installationId: number, repositoryIds: readonly number[]) {
  if (repositoryIds.length === 0) return;
  const database = yield* Database;
  yield* database.drizzle
    .delete(schemaGithubRepositoryCache)
    .where(
      and(
        eq(schemaGithubRepositoryCache.installationId, installationId),
        sql`${schemaGithubRepositoryCache.repositoryId} = any(${repositoryIdArray(repositoryIds)})`,
      ),
    );
});

export const upsertCachedGithubRepositories = Effect.fn(
  "Github.upsertCachedRepositories",
)(function* (data: {
  readonly installationId: number;
  readonly repositories: readonly GithubRepository[];
  readonly syncedAt: Date;
}) {
  const database = yield* Database;
  for (let start = 0; start < data.repositories.length; start += UPSERT_CHUNK_ROWS) {
    yield* database.drizzle
      .insert(schemaGithubRepositoryCache)
      .values(
        data.repositories.slice(start, start + UPSERT_CHUNK_ROWS).map((repository) => ({
          installationId: data.installationId,
          repositoryId: repository.id,
          name: repository.name,
          fullName: repository.full_name,
          defaultBranch: repository.default_branch,
          private: repository.private,
          htmlUrl: repository.html_url,
          repoUpdatedAt: new Date(repository.repo_updated_at),
          syncedAt: data.syncedAt,
        })),
      )
      .onConflictDoUpdate({
        target: [
          schemaGithubRepositoryCache.installationId,
          schemaGithubRepositoryCache.repositoryId,
        ],
        set: {
          name: sql`excluded.name`,
          fullName: sql`excluded.full_name`,
          defaultBranch: sql`excluded.default_branch`,
          private: sql`excluded.private`,
          htmlUrl: sql`excluded.html_url`,
          repoUpdatedAt: sql`excluded.repo_updated_at`,
          syncedAt: sql`excluded.synced_at`,
        },
      });
  }
});

/** Deletes the installation's cached repositories that a full listing left out. */
export const pruneCachedGithubRepositories = Effect.fn(
  "Github.pruneCachedRepositories",
)(function* (installationId: number, listedRepositoryIds: readonly number[]) {
  const database = yield* Database;
  const deleted = yield* database.drizzle
    .delete(schemaGithubRepositoryCache)
    .where(
      and(
        eq(schemaGithubRepositoryCache.installationId, installationId),
        sql`${schemaGithubRepositoryCache.repositoryId} <> all(${repositoryIdArray(listedRepositoryIds)})`,
      ),
    )
    .returning({ repositoryId: schemaGithubRepositoryCache.repositoryId });
  return deleted.length;
});

const cachedRepository = {
  installationId: schemaGithubRepositoryCache.installationId,
  repositoryId: schemaGithubRepositoryCache.repositoryId,
  name: schemaGithubRepositoryCache.name,
  fullName: schemaGithubRepositoryCache.fullName,
  defaultBranch: schemaGithubRepositoryCache.defaultBranch,
  private: schemaGithubRepositoryCache.private,
  htmlUrl: schemaGithubRepositoryCache.htmlUrl,
  repoUpdatedAt: schemaGithubRepositoryCache.repoUpdatedAt,
  syncedAt: schemaGithubRepositoryCache.syncedAt,
};

const linkedCache = (organizationId: string) =>
  and(
    eq(schemaLink.organizationId, organizationId),
    eq(schemaLink.installationId, schemaGithubRepositoryCache.installationId),
  );

export const listCachedGithubRepositoriesForOrganization = Effect.fn(
  "Github.listCachedRepositoriesForOrganization",
)(function* (organizationId: string) {
  const database = yield* Database;
  return yield* database.drizzle.select(cachedRepository)
    .from(schemaGithubRepositoryCache)
    .innerJoin(schemaLink, linkedCache(organizationId))
    .orderBy(schemaGithubRepositoryCache.fullName, schemaGithubRepositoryCache.installationId);
});

export const getCachedGithubRepositoryForOrganization = Effect.fn("Github.getCachedRepositoryForOrganization")(
  function* (input: { organizationId: string; installationId: number; repositoryId: number }) {
    const database = yield* Database;
    const rows = yield* database.drizzle.select({ fullName: schemaGithubRepositoryCache.fullName })
      .from(schemaGithubRepositoryCache)
      .innerJoin(schemaLink, linkedCache(input.organizationId))
      .where(and(
        eq(schemaGithubRepositoryCache.installationId, input.installationId),
        eq(schemaGithubRepositoryCache.repositoryId, input.repositoryId),
      ))
      .limit(1);
    return rows[0] ?? null;
  },
);

/** A repository the Organization reads through a linked installation, by its GitHub ID. */
export const findGithubRepositoryByIdForOrganization = Effect.fn("Github.findRepositoryByIdForOrganization")(
  function* (organizationId: string, repositoryId: number) {
    const database = yield* Database;
    const rows = yield* database.drizzle.select({
      fullName: schemaGithubRepositoryCache.fullName,
      installationId: schemaGithubRepositoryCache.installationId,
    })
      .from(schemaGithubRepositoryCache)
      .innerJoin(schemaLink, linkedCache(organizationId))
      .where(eq(schemaGithubRepositoryCache.repositoryId, repositoryId))
      .orderBy(schemaGithubRepositoryCache.installationId)
      .limit(1);
    return rows[0] ?? null;
  },
);

/** A repository the Organization reads through a linked installation, by `owner/name` in any case. */
export const findGithubRepositoryByNameForOrganization = Effect.fn("Github.findRepositoryByNameForOrganization")(
  function* (input: { organizationId: string; fullName: string }) {
    const database = yield* Database;
    const rows = yield* database.drizzle.select({
      fullName: schemaGithubRepositoryCache.fullName,
      repositoryId: schemaGithubRepositoryCache.repositoryId,
      installationId: schemaGithubRepositoryCache.installationId,
      defaultBranch: schemaGithubRepositoryCache.defaultBranch,
    })
      .from(schemaGithubRepositoryCache)
      .innerJoin(schemaLink, linkedCache(input.organizationId))
      .where(sql`lower(${schemaGithubRepositoryCache.fullName}) = lower(${input.fullName})`)
      .orderBy(schemaGithubRepositoryCache.installationId)
      .limit(1);
    return rows[0] ?? null;
  },
);

export const listGithubRepositoryNamesForOrganization = Effect.fn("Github.listRepositoryNamesForOrganization")(
  function* (input: { organizationId: string; limit: number }) {
    const database = yield* Database;
    const rows = yield* database.drizzle.selectDistinct({ fullName: schemaGithubRepositoryCache.fullName })
      .from(schemaGithubRepositoryCache)
      .innerJoin(schemaLink, linkedCache(input.organizationId))
      .orderBy(schemaGithubRepositoryCache.fullName)
      .limit(input.limit);
    return rows.map((row) => row.fullName);
  },
);

export const repositoryCountOf = (repositories: ReadonlyArray<{ readonly installationId: number }>, installationId: number) =>
  repositories.filter((repository) => repository.installationId === installationId).length;

/** What Cloud knows of an installation for one Organization: whether it links it, and whether GitHub suspended it. */
export const findInstallationLink = Effect.fn("Github.findInstallationLink")(function* (organizationId: string, installationId: number) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle
    .select({
      accountLogin: schemaGithubInstallation.accountLogin,
      suspendedAt: schemaGithubInstallation.suspendedAt,
      linked: schemaLink.organizationId,
    })
    .from(schemaGithubInstallation)
    .leftJoin(schemaLink, and(
      eq(schemaLink.installationId, schemaGithubInstallation.installationId),
      eq(schemaLink.organizationId, organizationId),
    ))
    .where(eq(schemaGithubInstallation.installationId, installationId))
    .limit(1);
  const row = rows[0];
  return {
    installed: row !== undefined,
    linked: row?.linked !== undefined && row.linked !== null,
    suspended: row?.suspendedAt !== undefined && row.suspendedAt !== null,
    accountLogin: row?.accountLogin ?? `installation ${installationId}`,
  };
});

/** The GitHub login that linked the installation to the Organization, or null when it isn't linked. */
export const findLinkedGithubLogin = Effect.fn("Github.findLinkedGithubLogin")(function* (organizationId: string, installationId: number) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ login: schemaLink.connectedGithubLogin }).from(schemaLink)
    .where(and(eq(schemaLink.organizationId, organizationId), eq(schemaLink.installationId, installationId)))
    .limit(1);
  return rows[0]?.login ?? null;
});

export const installationUsable = Effect.fn("Github.installationUsable")(function* (installationId: number) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ suspendedAt: schemaGithubInstallation.suspendedAt }).from(schemaGithubInstallation)
    .where(eq(schemaGithubInstallation.installationId, installationId)).limit(1);
  return rows[0] !== undefined && rows[0].suspendedAt === null;
});
