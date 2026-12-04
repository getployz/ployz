import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";
import { storeSystem } from "#/modules/config-store/config-store.server";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { collect, type StoreOutcome } from "#/modules/config-store/store-pull-request.server";
import { pinImageDigests } from "#/modules/runtime/ployz.server";

export const followStoreTags = Effect.fn("StoreTagFollow.follow")(function* (now: Date) {
  const { drizzle } = yield* Database;
  const store = yield* cloudStore;
  const organizations = yield* drizzle.select({ id: organization.id }).from(organization);
  const seconds = Math.floor(now.getTime() / 1000);
  const done: StoreOutcome = { deployments: [], closing: [] };
  for (const { id } of organizations) {
    yield* Effect.gen(function* () {
      for (const tag of yield* storeTry(() => store.followedTags(id, seconds))) {
        const image = yield* pinImageDigests([tag]).pipe(
          Effect.map(([pinned]) => pinned?.image ?? null),
          Effect.catch(() => Effect.succeed(null)),
        );
        yield* collect(id, yield* storeSystem(id, { event: "tag_observed", tag, image }), done, "user");
      }
    }).pipe(
      Effect.catch((error) => Effect.logWarning("Cloud couldn't follow an Organization's image tags.", { organizationId: id, error })),
    );
  }
  return done;
});
