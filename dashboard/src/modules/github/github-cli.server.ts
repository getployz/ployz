import "@tanstack/react-start/server-only";
import type { GithubFileQuery, GithubFileView, GithubTreeQuery, GithubTreeView } from "#/modules/github/github-read";
import { Context, Effect, Layer } from "effect";
import { StoreRefused } from "#/lib/refusal";
import { accessFor } from "#/modules/github/github-access";
import {
  GithubApi, isGithubObservationNotFound, listGithubBranchCommits, listGithubRepositoryBranches, PICKER_COMMITS, readGithubRepositoryContents,
  resolveGithubCommit,
} from "#/modules/github/github-observation.api";
import {
  listCachedGithubRepositoriesForOrganization,
  listGithubInstallationsForOrganization,
  listGithubRepositoryNamesForOrganization,
  repositoryCountOf,
} from "#/modules/github/github.repository";
import { githubConnectHref } from "#/modules/github/github-connect";
import { repositoryOwnerId, repositoryPaths, resolvedRepository, resolveReadableRepository, type ReadableRepository } from "#/modules/github/readable-repository.server";
import type { Caller } from "#/modules/identity/actor";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { bytesText } from "#/lib/size";

/**
 * `ployz github` (`GET /api/cli/github`): where to connect GitHub, and the Organization's GitHub accounts and the
 * repositories they grant. Ready once an account grants a repository.
 */
export const githubConnection = Effect.fn("GithubCli.connection")(function* (caller: Caller) {
  const config = yield* AppConfig;
  const installations = yield* listGithubInstallationsForOrganization(caller.organization.id);
  const repositories = yield* listCachedGithubRepositoriesForOrganization(caller.organization.id);
  return {
    connect_url: new URL(githubConnectHref(caller.organization.slug, false), config.app.url).href,
    ready: repositories.length > 0,
    installations: installations.map((installation) => ({
      id: installation.installationId,
      account: installation.accountLogin,
      account_type: installation.accountType,
      connected_by: installation.connectedByName,
      connected_at: installation.connectedAt.toISOString(),
      repositories: repositoryCountOf(repositories, installation.installationId),
    })),
    repositories: repositories
      .map((repository) => ({
        repository: repository.fullName,
        repository_id: repository.repositoryId,
        private: repository.private,
        default_branch: repository.defaultBranch,
        installation: repository.installationId,
      }))
      .sort((left, right) => left.repository.localeCompare(right.repository)),
  };
});

/** How many repositories a not-found refusal names, as the ones the Organization can read. */
const READABLE_NAMED = 10;

/**
 * A repository the caller's Organization may read; a private one it can't is as missing as one that doesn't exist.
 * The refusal names up to `READABLE_NAMED` repositories it can read.
 */
const readableBy = Effect.fn("GithubCli.readableBy")(function* (caller: Caller, repository: string) {
  const readable = yield* resolveReadableRepository(caller.organization.id, repository);
  if (readable === null) {
    const names = yield* listGithubRepositoryNamesForOrganization({ organizationId: caller.organization.id, limit: READABLE_NAMED });
    return yield* new StoreRefused({
      code: "not_found",
      message: "No repository by that name that this Organization can read.",
      details: { valid_children: names },
    });
  }
  return readable;
});

/** `ployz github ls OWNER/REPO`: a repository the Organization may read, and its branches. */
export const githubBranches = Effect.fn("GithubCli.branches")(function* (caller: Caller, repository: string) {
  const readable = yield* readableBy(caller, repository);
  const access = accessFor(readable.organizationId, readable.installationId);
  const branches = yield* listGithubRepositoryBranches(access, resolvedRepository(readable));
  return {
    repository: readable.fullName,
    // The IDs an automatic deploy rule names, which renames and transfers keep.
    repository_id: readable.repositoryId,
    owner_id: yield* repositoryOwnerId(readable),
    access: readable.installationId === null ? "public" : "connected",
    default_branch: readable.defaultBranch,
    branches: branches.map((branch) => branch.name),
  };
});

export const githubCommits = Effect.fn("GithubCli.commits")(function* (caller: Caller, repository: string, branch: string | null) {
  const readable = yield* readableBy(caller, repository);
  const at = branch ?? readable.defaultBranch;
  const commits = yield* listGithubBranchCommits(accessFor(readable.organizationId, readable.installationId), resolvedRepository(readable), at, PICKER_COMMITS).pipe(
    Effect.catchIf(isGithubObservationNotFound, () => Effect.fail(new StoreRefused({
      code: "not_found", message: `No branch ${at} in ${readable.fullName}.`, details: null,
    }))));
  return { commits };
});

export const githubCommit = Effect.fn("GithubCli.commit")(function* (caller: Caller, repository: string, ref: string) {
  const readable = yield* readableBy(caller, repository);
  const commit = yield* resolveGithubCommit(accessFor(readable.organizationId, readable.installationId), resolvedRepository(readable), ref).pipe(
    Effect.catchIf(isGithubObservationNotFound, () => Effect.fail(new StoreRefused({
      code: "not_found", message: `No commit ${ref} in ${readable.fullName}.`, details: null,
    }))));
  return { sha: commit.sha };
});

/** The most paths `github tree` lists; name a directory or a narrower glob for the rest. */
export const TREE_PATHS = 500;
/** The largest file `github cat` returns the text of. */
export const FILE_BYTES = 64 * 1024;

const directoryOf = (path: string | undefined) => (path ?? "").replace(/^(\.?\/)+|\/+$/g, "");

/** The files of `repository` that `query` selects, at most `TREE_PATHS`: the named file itself, or those under the named directory. */
export const repositoryTree = Effect.fn("GithubCli.repositoryTree")(function* (
  repository: ReadableRepository, query: Omit<GithubTreeQuery, "repository">,
) {
  const at = query.ref ?? repository.defaultBranch;
  const listed = yield* repositoryPaths(accessFor(repository.organizationId, repository.installationId), resolvedRepository(repository), at, {
    cap: TREE_PATHS, directory: directoryOf(query.path), match: query.match,
  }).pipe(
    Effect.catchIf(isGithubObservationNotFound, () => new NotFound({ message: `No ref ${at} in ${repository.fullName}.` })));
  return {
    repository: repository.fullName,
    ref: at,
    paths: listed.paths,
    truncated: listed.truncated,
  } satisfies GithubTreeView;
});

const text = new TextDecoder("utf-8", { fatal: true });

/** One file of `repository` at its `ref`, the default branch if absent: its text, or a note past `FILE_BYTES` or for binary. */
export const repositoryFile = Effect.fn("GithubCli.repositoryFile")(function* (
  repository: ReadableRepository, query: Omit<GithubFileQuery, "repository">,
) {
  const at = query.ref ?? repository.defaultBranch;
  const file = directoryOf(query.path);
  if (file === "") return yield* new Validation({ message: "Name a file; list the repository with github tree.", userFacing: true });
  const contents = yield* readGithubRepositoryContents(accessFor(repository.organizationId, repository.installationId), resolvedRepository(repository), file, at).pipe(
    Effect.catchIf(isGithubObservationNotFound,
      () => new NotFound({ message: `No file ${file} at ${at} in ${repository.fullName}.` })));
  if (!("type" in contents)) {
    return yield* new Validation({ message: `${file} is a directory: list it with github tree.`, userFacing: true });
  }
  const read = { repository: repository.fullName, ref: at, path: file, size: contents.size };
  const withheld = (note: string): GithubFileView => ({ ...read, note });
  if (contents.type !== "file") return withheld(`${file} is a ${contents.type}, not a file.`);
  if (contents.size > FILE_BYTES || contents.encoding !== "base64" || contents.content === undefined) {
    return withheld(`${file} is over the ${bytesText(FILE_BYTES)} github cat reads.`);
  }
  const bytes = Buffer.from(contents.content, "base64");
  const decoded = bytes.includes(0) ? null : decode(bytes);
  return decoded === null ? withheld(`${file} is binary; github cat reads text only.`) : { ...read, content: decoded } satisfies GithubFileView;
});

function decode(bytes: Uint8Array) {
  try {
    return text.decode(bytes);
  } catch {
    return null;
  }
}

/** A refusal in the RPC vocabulary the CLI and the agent read, for what GitHub or the request got wrong. */
const missing = ({ message }: NotFound) => Effect.fail(new StoreRefused({ code: "not_found", message, details: null }));
const invalid = ({ message }: Validation) => Effect.fail(new StoreRefused({ code: "invalid_argument", message, details: null }));

/** `ployz github tree OWNER/REPO`: a readable repository's files. */
const githubTree = Effect.fn("GithubCli.tree")(function* (caller: Caller, query: GithubTreeQuery) {
  return yield* repositoryTree(yield* readableBy(caller, query.repository), query);
}, Effect.catchTag("NotFound", missing));

/** `ployz github cat OWNER/REPO PATH`: one file of a readable repository. */
const githubFile = Effect.fn("GithubCli.file")(function* (caller: Caller, query: GithubFileQuery) {
  return yield* repositoryFile(yield* readableBy(caller, query.repository), query);
}, Effect.catchTags({ NotFound: missing, Validation: invalid }));

/** What a tree or file read fails with: a refusal, or the database or GitHub failing. */
type GithubRepositoryReadError = Effect.Error<ReturnType<typeof githubFile>>;

/** Reads of a repository's files, the Organization's to read; a refusal names what was wrong. */
export class GithubRepositories extends Context.Service<GithubRepositories, {
  readonly tree: (caller: Caller, query: GithubTreeQuery) => Effect.Effect<GithubTreeView, GithubRepositoryReadError>;
  readonly file: (caller: Caller, query: GithubFileQuery) => Effect.Effect<GithubFileView, GithubRepositoryReadError>;
}>()("ployz/GithubRepositories") {}

/** GitHub itself, through the App's installations or as a public repository. */
export const GithubRepositoriesLive = Layer.effect(GithubRepositories, Effect.gen(function* () {
  const database = yield* Database;
  const api = yield* GithubApi;
  const provided = <A, E>(effect: Effect.Effect<A, E, Database | GithubApi>) =>
    effect.pipe(Effect.provideService(Database, database), Effect.provideService(GithubApi, api));
  return {
    tree: (caller, query) => provided(githubTree(caller, query)),
    file: (caller, query) => provided(githubFile(caller, query)),
  };
}));
