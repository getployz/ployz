import "@tanstack/react-start/server-only";
import type { ConfigStore, ImageFreshness } from "@ployz/sdk";
import { Effect } from "effect";
import { storeTry } from "#/modules/config-store/store-sdk.server";
import { pinImageDigests } from "#/modules/runtime/ployz.server";

/**
 * `view` with each stale tag asked of its registry again first, then read again through `reread`. A registry that
 * doesn't answer leaves its tag as Cloud last saw it.
 */
export const freshImages = Effect.fn("ConfigStore.freshImages")(function* <V extends { readonly images: readonly ImageFreshness[] }, E, R>(
  store: ConfigStore, organizationId: string, view: V, reread: Effect.Effect<V, E, R>,
) {
  const stale = [...new Set(view.images.filter((image) => image.stale && image.running !== undefined).map((image) => image.tag))];
  if (stale.length === 0) return view;
  const found = yield* Effect.forEach(stale, (tag) => pinImageDigests([tag]).pipe(
    Effect.map((pinned) => pinned.flatMap(({ tag, image }) => {
      const digest = image.slice(image.lastIndexOf("@") + 1);
      return digest.startsWith("sha256:") ? [[tag, digest] as const] : [];
    })),
    Effect.orElseSucceed(() => []),
  ), { concurrency: 4 });
  const observed = Object.fromEntries(found.flat());
  if (Object.keys(observed).length === 0) return view;
  yield* storeTry(() => store.observeImages(organizationId, observed));
  return yield* reread;
});
