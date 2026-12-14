import type { EnvironmentRef, ImageFreshness, JsonValue, SourceCommit, SourceState, SourcesQuery } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { plural } from "#/lib/plural";
import { useCachedStoreView } from "./store-view.queries";

export function sourcesQuery(environment: EnvironmentRef): { query: "sources" } & SourcesQuery {
  return { query: "sources", environment };
}

export function useSourceStates(organizationSlug: string, environment: EnvironmentRef): ReadonlyMap<string, SourceState> {
  const result = useCachedStoreView(organizationSlug, sourcesQuery(environment));
  return new Map(result?.ok ? result.value.sources.map((state) => [state.id, state]) : []);
}

export function useImageStates(organizationSlug: string, environment: EnvironmentRef): ReadonlyMap<string, ImageFreshness> {
  const result = useCachedStoreView(organizationSlug, sourcesQuery(environment));
  return new Map(result?.ok ? result.value.images.map((image) => [image.id, image]) : []);
}

export const shortSha = (commit: SourceCommit) => commit.sha.slice(0, 7);

export const shortDigest = (digest: string) => digest.replace(/^sha256:/, "").slice(0, 7);

export function newImage(image: ImageFreshness): boolean {
  return image.latest !== undefined && image.running !== undefined && image.latest.digest !== image.running;
}

export function commitsBehind(state: SourceState): number | null {
  return state.behind?.state === "commits" && state.behind.count > 0 ? state.behind.count : null;
}

export function offLatest(state: SourceState): boolean {
  return state.latest !== null && state.running !== null && state.latest.sha !== state.running.sha;
}

/** A newer version than what runs, while nothing follows it on its own: information until a person stages it. */
export type Available = { from: string; to: string; words: string | null; update: { to: string; from: string } };

export function availableUpdate(state: SourceState | undefined, image: ImageFreshness | undefined): Available | null {
  if (state) {
    if (state.auto_deploy || !state.running || !state.latest || !offLatest(state)) return null;
    const count = commitsBehind(state);
    return {
      from: shortSha(state.running), to: shortSha(state.latest), words: count === null ? null : plural(count, "commit"),
      update: { to: state.latest.sha, from: state.running.sha },
    };
  }
  if (!image?.latest || !image.running || image.auto_update || !newImage(image)) return null;
  return {
    from: shortDigest(image.running), to: shortDigest(image.latest.digest), words: null,
    update: { to: image.latest.digest, from: image.running },
  };
}

const stagedSchema = Schema.Struct({ to: Schema.String });

/** The short digest or commit a staged `update` moves a Service to. */
export function stagedUpdate(after: JsonValue | undefined): string | undefined {
  const staged = Option.getOrUndefined(Schema.decodeUnknownOption(stagedSchema)(after));
  return staged === undefined ? undefined : staged.to.replace(/^sha256:/, "").slice(0, 7);
}
