import type { Patch, ServiceBuildConfig } from "@ployz/sdk";
import type { GithubServiceSource } from "@ployz/sdk/authority";

/**
 * The GitHub branch and folder a staged new Service builds from. It is kept beside the Patch, never in it: a CLI
 * refuses a Patch with a field it doesn't know. Cloud's word only, until a person signs a rule that names it.
 */
export type StagedSource = {
  /** `owner/name`, as GitHub named it when it was picked. */
  readonly repository: string;
  readonly repositoryId: number;
  /** GitHub's ID of the repository's owner, which a rule names. A Service staged before it was kept is added again. */
  readonly ownerId?: number;
  readonly installationId: number;
  readonly branch: string;
  /** From the top of the repository, which is `/`. */
  readonly rootDir: string;
  readonly build: ServiceBuildConfig;
};

/** Each staged source, by its new Service's name. */
export type StagedSources = Readonly<Record<string, StagedSource>>;

/**
 * The new Services staged in an Environment. `staging` is the whole inbox: a Service whose first build waits or runs is
 * still in it, though there is nothing left to deploy of it.
 */
export const stagedServices = (staging: Pick<Patch, "new">) => (staging.new ?? []).map(({ name }) => name);

/** Where the new Service `name` builds from, or null. A Service may be named `constructor`. */
export const sourceOf = (sources: StagedSources, name: string) =>
  Object.hasOwn(sources, name) ? sources[name] ?? null : null;

/** The image of a Service no build has run for yet, as `ployz_core::pending_image` names it. No client signs it. */
export const pendingImage = (service: string) => `ployz-build/${service}:pending`;

/** Whether a Server built `image`, as `ployz_core::is_built_image` reads it. */
export const isBuiltImage = (image: string) => image.startsWith("ployz-build/");

/** The sources `patch` still builds from: one goes with its Service's draft, or once the draft runs another image. */
export const sourcesIn = (patch: Patch, sources: StagedSources): StagedSources =>
  Object.fromEntries((patch.new ?? []).flatMap(({ name, container }) => {
    const source = sourceOf(sources, name);
    return source !== null && container.image === pendingImage(name) ? [[name, source]] : [];
  }));

/** A folder as {@link StagedSource} keeps it, from what a person typed. */
export const rootDirOf = (typed: string) => `/${typed.trim().replace(/^\/+|\/+$/gu, "")}`;

/** Each source of `sources` a rule can name, as the Engine reads it. */
export const engineSources = (sources: StagedSources): Record<string, GithubServiceSource> =>
  Object.fromEntries(Object.entries(sources).flatMap(([name, { repository, repositoryId, ownerId, branch, rootDir, build }]) =>
    ownerId === undefined ? [] : [[name, { repository, repository_id: repositoryId, owner_id: ownerId, branch, root_dir: rootDir, build }]]));

/** A source on one line. */
export const sourceLine = ({ repository, branch, rootDir }: StagedSource) =>
  [repository, branch, ...(rootDir === "/" ? [] : [rootDir])].join(" · ");
