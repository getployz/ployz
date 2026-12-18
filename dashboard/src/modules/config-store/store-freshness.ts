import type { JsonValue } from "@ployz/sdk";
import { shortDigest, shortSha } from "#/lib/short-sha";
import { Option, Schema } from "effect";
import { plural } from "#/lib/plural";
import { useCachedStoreView } from "./store-view.queries";
import { type EnvironmentRef, type ImageFreshness, type SourceState, type SourcesQuery } from "#/modules/config-store/store-view-types";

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

export function newImage(image: ImageFreshness): boolean {
  return image.latest !== undefined && image.running !== undefined && image.latest.digest !== image.running;
}

export function commitsBehind(state: SourceState): number | null {
  return state.behind?.state === "commits" && state.behind.count > 0 ? state.behind.count : null;
}

export function offLatest(state: SourceState): boolean {
  return state.latest !== null && state.running !== null && state.latest.sha !== state.running.sha;
}

export type Available = { from: string; to: string; words: string | null; update: { to: string; from: string } };

export function availableUpdate(state: SourceState | undefined, image: ImageFreshness | undefined): Available | null {
  if (state) {
    if (state.auto_deploy || !state.running || !state.latest || !offLatest(state)) return null;
    const count = commitsBehind(state);
    return {
      from: shortSha(state.running.sha), to: shortSha(state.latest.sha), words: count === null ? null : plural(count, "commit"),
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

export function stagedUpdate(after: JsonValue | undefined): string | undefined {
  const staged = Option.getOrUndefined(Schema.decodeUnknownOption(stagedSchema)(after));
  return staged === undefined ? undefined : shortDigest(staged.to);
}
