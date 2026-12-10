import "@tanstack/react-start/server-only";
import { chmod, mkdir, mkdtemp, open, readdir, realpath, rm, stat, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { Readable, Transform, addAbortSignal, compose } from "node:stream";
import { finished } from "node:stream/promises";
import { createGunzip } from "node:zlib";
import { Data, Effect } from "effect";
import * as tar from "tar";
import { accessFor } from "./github-access";
import { resolveGithubBranchHead, resolveGithubRepository } from "./github-observation.api";
import { getCachedGithubRepositoryForOrganization } from "./github.repository";

/** A repository or uploaded source Cloud can't read or refuses; users read the message. */
export class GithubSourceError extends Data.TaggedError("GithubSourceError")<{
  readonly message: string;
}> { readonly publicErrorCategory = "validation" as const; }

export type SourceIdentity = { organizationId: string; installationId: number | null; repositoryId: number };
export const authorizeRepository = Effect.fn("Github.authorizeSourceRepository")(function* (input: SourceIdentity) {
  if (input.installationId !== null && !(yield* getCachedGithubRepositoryForOrganization({ ...input, installationId: input.installationId }))) {
    return yield* new GithubSourceError({ message: "Repository is not connected to this Organization." });
  }
  return yield* resolveGithubRepository(accessFor(input.organizationId, input.installationId), input.repositoryId);
});

export const resolveGithubSourceSha = Effect.fn("Github.resolveSourceSha")(function* (input: SourceIdentity & { branch: string }) {
  const repository = yield* authorizeRepository(input);
  const result = yield* resolveGithubBranchHead(accessFor(input.organizationId, input.installationId), repository, `refs/heads/${input.branch}`);
  if (result.state === "absent") return yield* new GithubSourceError({ message: "The source branch no longer exists." });
  return result.headSha;
});

const SOURCE_LIMITS = { downloadBytes: 256 * 1024 * 1024, expandedBytes: 2 * 1024 * 1024 * 1024, entries: 100_000 };
function byteLimit(max: number) {
  let total = 0;
  return new Transform({ transform(chunk: Buffer, _encoding, done) {
    total += chunk.length;
    done(total > max ? new GithubSourceError({ message: "Source archive exceeds the source size limit." }) : null, chunk);
  } });
}
function safePath(value: string) {
  if (!value || value.includes("\\") || value.includes("\0") || path.posix.isAbsolute(value) || value.split("/").includes("..")) {
    throw new GithubSourceError({ message: "Source archive contains an unsafe path." });
  }
  return path.posix.normalize(value).replace(/\/$/, "");
}
function contained(root: string, candidate: string) {
  const relative = path.relative(root, candidate);
  return relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

export async function extractGithubSource(response: Response, directory: string, signal: AbortSignal,
  limits = SOURCE_LIMITS) {
  if (!response.body) throw new GithubSourceError({ message: "Source archive is empty." });
  const reader = response.body.getReader();
  const cancel = () => { void reader.cancel().catch(() => {}); };
  signal.addEventListener("abort", cancel, { once: true });
  async function* chunks() {
    try {
      while (true) {
        signal.throwIfAborted();
        const next = await reader.read();
        if (next.done) return;
        yield next.value;
      }
    } finally { signal.removeEventListener("abort", cancel); await reader.cancel(); reader.releaseLock(); }
  }
  return extractSourceArchive(chunks(), directory, signal, { limits, uploaded: false });
}

/**
 * An uploaded source's gzipped tar, `chunks`, extracted into a directory that lasts until the scope closes, under the
 * same limits and checks as a repository's, keeping each entry's permission bits, which its content digest covers.
 * Resolves to its root; a malformed upload fails as `GithubSourceError`.
 */
export const extractUploadedSource = Effect.fn("Github.extractUploadedSource")(function* (chunks: AsyncIterable<Uint8Array>) {
  const directory = yield* Effect.acquireRelease(
    Effect.tryPromise({ try: () => mkdtemp(path.join(tmpdir(), "ployz-upload-")), catch: () => new GithubSourceError({ message: "Could not create the upload's workspace." }) }),
    (directory) => Effect.promise(() => removeExtractedSource(directory)),
  );
  return yield* Effect.tryPromise({
    try: (signal) => extractSourceArchive(chunks, directory, signal, { limits: SOURCE_LIMITS, uploaded: true }),
    catch: (error) => error instanceof GithubSourceError ? error : new GithubSourceError({ message: "Cloud couldn't read this Deployment's upload. Upload it again." }),
  });
});

/** git-lfs never reads a blob of this size or larger as a pointer, so only smaller files are opened to look for one. */
const LFS_POINTER_MAX_BYTES = 1024;

// One pass: the download streams through the limits into tar, which writes each entry it vets and skips links.
// What needs the whole archive (one root, links, submodules) is checked after; a failure leaves only the workspace,
// which its owner removes.
async function extractSourceArchive(chunks: AsyncIterable<Uint8Array>, directory: string, signal: AbortSignal,
  { limits, uploaded }: { limits: typeof SOURCE_LIMITS; uploaded: boolean }) {
  const entries = new Map<string, { type: string; link: string; mode: number }>();
  const lfsCandidates: string[] = [];
  const refused = new AbortController();
  let invalid: GithubSourceError | undefined;
  const refuse = (error: GithubSourceError) => { invalid ??= error; refused.abort(error); };
  const unpack = path.join(directory, "checkout");
  await mkdir(unpack, { mode: 0o700 });
  const vet = (_name: string, entry: tar.ReadEntry) => {
    if (invalid) return false;
    try {
      const name = safePath(entry.path);
      if (entries.size >= limits.entries || entries.has(name)) throw new GithubSourceError({ message: "Source archive has too many or duplicate entries." });
      if (!["File", "Directory", "SymbolicLink"].includes(entry.type)) throw new GithubSourceError({ message: "Source archive contains an unsupported entry." });
      const link = entry.type === "SymbolicLink" ? (entry.linkpath ?? "") : "";
      if (link && (path.posix.isAbsolute(link) || link.includes("\\") || link.includes("\0"))) throw new GithubSourceError({ message: "Source archive contains an unsafe link." });
      entries.set(name, { type: entry.type, link, mode: (entry.mode ?? 0) & 0o777 });
      if (!uploaded && entry.type === "File" && (entry.size ?? 0) < LFS_POINTER_MAX_BYTES) lfsCandidates.push(name);
    } catch (error) {
      refuse(error instanceof GithubSourceError ? error : new GithubSourceError({ message: "Source acquisition cancelled." }));
      return false;
    }
    // An upload's own modes come last; until then its owner may read and write everything.
    if (uploaded && entry.mode !== undefined) entry.mode |= entry.type === "Directory" ? 0o700 : 0o600;
    return entry.type !== "SymbolicLink";
  };
  const input = addAbortSignal(AbortSignal.any([signal, refused.signal]),
    compose(Readable.from(chunks), byteLimit(limits.downloadBytes), createGunzip(), byteLimit(limits.expandedBytes)));
  try {
    await tar.extract({ input: input.iterator({ destroyOnReturn: false }), cwd: unpack, strict: true, noMtime: true, filter: vet });
    await finished(input.resume());
  } catch (error) {
    throw invalid ?? error;
  } finally {
    input.destroy();
  }
  if (invalid) throw invalid;
  const roots = new Set([...entries.keys()].map((name) => name.split("/")[0]));
  if (roots.size !== 1) throw new GithubSourceError({ message: "Source archive must have one root." });
  const root = [...roots][0];
  if (!root) throw new GithubSourceError({ message: "Source archive is empty." });
  for (const [name, entry] of entries) {
    const ancestors = name.split("/");
    ancestors.pop();
    while (ancestors.length) {
      if (entries.get(ancestors.join("/"))?.type === "SymbolicLink") throw new GithubSourceError({ message: "Source archive writes through a symbolic link." });
      ancestors.pop();
    }
    if (entry.type === "SymbolicLink") {
      // Resolve links before processing '..', exactly as the filesystem does.
      // Lexical normalization would miss escapes through another symlink.
      const remaining = name.split("/");
      const resolved: string[] = [];
      let links = 0;
      while (remaining.length) {
        const component = remaining.shift();
        if (!component || component === ".") continue;
        if (component === "..") {
          if (resolved.length <= 1) throw new GithubSourceError({ message: "A symbolic link escapes the source root." });
          resolved.pop();
          continue;
        }
        resolved.push(component);
        const target = entries.get(resolved.join("/"));
        if (target?.type === "SymbolicLink") {
          if (++links > 40) throw new GithubSourceError({ message: "The source contains cyclic or excessively nested symbolic links." });
          resolved.pop();
          remaining.unshift(...target.link.split("/"));
        }
      }
    }
    if (!uploaded && path.posix.basename(name) === ".gitmodules") throw new GithubSourceError({ message: "Git submodules are not supported for Cloud builds." });
  }
  for (const name of lfsCandidates) {
    signal.throwIfAborted();
    const file = await open(path.join(unpack, name), "r");
    try {
      const prefix = Buffer.alloc(128);
      const { bytesRead } = await file.read(prefix, 0, prefix.length, 0);
      if (prefix.subarray(0, bytesRead).toString().startsWith("version https://git-lfs.github.com/spec/v1")) {
        throw new GithubSourceError({ message: "Git LFS content is not supported for Cloud builds." });
      }
    } finally { await file.close(); }
  }
  // Install validated links last; tar intentionally refuses even safe chained links.
  for (const [name, entry] of entries) {
    signal.throwIfAborted();
    if (entry.type !== "SymbolicLink") continue;
    const destination = path.join(unpack, name);
    await mkdir(path.dirname(destination), { recursive: true, mode: 0o700 });
    await symlink(entry.link, destination);
  }
  if (uploaded) {
    // The umask narrowed what tar created. Children first: a parent's final mode may forbid reaching them.
    const deepestFirst = [...entries].filter(([, entry]) => entry.type !== "SymbolicLink")
      .sort(([a], [b]) => b.split("/").length - a.split("/").length);
    for (const [name, entry] of deepestFirst) {
      signal.throwIfAborted();
      // ponytail: setuid, setgid and sticky bits are dropped, so an upload holding them fails its digest check.
      await chmod(path.join(unpack, name), entry.mode);
    }
  }
  return path.join(unpack, root);
}

/** Remove an extracted upload, whose directories' own modes may forbid removing what they hold. */
export async function removeExtractedSource(directory: string) {
  const writable = async (dir: string) => {
    await chmod(dir, 0o700);
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      if (entry.isDirectory()) await writable(path.join(dir, entry.name));
    }
  };
  await writable(directory).catch(() => {});
  await rm(directory, { recursive: true, force: true });
}

export async function resolveSourcePaths(repositoryDirectory: string, rootDir: string, dockerfilePath?: string) {
  const repository = await realpath(repositoryDirectory);
  const rootDirectory = await realpath(path.resolve(repository, rootDir.replace(/^\/+/, "") || "."));
  if (!contained(repository, rootDirectory) || !(await stat(rootDirectory)).isDirectory()) throw new GithubSourceError({ message: "Build root must be a directory inside the repository." });
  if (dockerfilePath === undefined) return { repositoryDirectory: repository, rootDirectory };
  const dockerfile = await realpath(path.resolve(rootDirectory, dockerfilePath.replace(/^\/+/, "")));
  if (!contained(repository, dockerfile) || !(await stat(dockerfile)).isFile()) throw new GithubSourceError({ message: "Dockerfile must be a file inside the repository." });
  return { repositoryDirectory: repository, rootDirectory, dockerfilePath: dockerfile };
}

/** A fresh directory for a repository's checkout. */
export const makeSourceWorkspace = Effect.tryPromise({
  try: () => mkdtemp(path.join(tmpdir(), "ployz-source-")),
  catch: () => new GithubSourceError({ message: "Could not create source workspace." }),
});

/** Remove a checkout's directory; one already gone, or one that can't be removed now, is left alone. */
export const removeSourceWorkspace = (directory: string) =>
  Effect.tryPromise(() => rm(directory, { recursive: true, force: true })).pipe(
    Effect.catchCause((cause) => Effect.logWarning("Could not remove a source checkout.", cause)),
  );

/** `response`'s repository archive, extracted into `directory`: its root. */
export const extractGithubArchive = (response: Response, directory: string) => Effect.tryPromise({
  try: (signal) => extractGithubSource(response, directory, signal),
  catch: (error) => error instanceof GithubSourceError ? error : new GithubSourceError({ message: "Could not acquire the pinned repository source." }),
});

/** {@link resolveSourcePaths} as an Effect. */
export const sourcePaths = (repositoryDirectory: string, rootDir: string, dockerfilePath?: string) => Effect.tryPromise({
  try: () => resolveSourcePaths(repositoryDirectory, rootDir, dockerfilePath),
  catch: (error) => error instanceof GithubSourceError ? error : new GithubSourceError({ message: "Could not acquire the pinned repository source." }),
});
