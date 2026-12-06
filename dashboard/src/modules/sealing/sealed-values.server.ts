import "@tanstack/react-start/server-only";
import type { ConfigStore } from "@ployz/sdk";
import { Effect } from "effect";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";

/** One variable whose Working State value is Sealed, by its Project's, Environment's and Service's names. */
export type SealedVariable = Awaited<ReturnType<ConfigStore["sealedValues"]>>[number];

/** Every Sealed value the Organization holds, ordered by Project, Environment, Service and key. */
export const readSealedValues = Effect.fn("SealedValues.read")(function* (organizationId: string) {
  const store = yield* cloudStore;
  return yield* storeTry(() => store.sealedValues(organizationId));
});
