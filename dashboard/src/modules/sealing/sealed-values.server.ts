import "@tanstack/react-start/server-only";
import type { ConfigStore } from "@ployz/sdk";
import { Effect } from "effect";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";

export type SealedVariable = Awaited<ReturnType<ConfigStore["sealedValues"]>>[number];

export const readSealedValues = Effect.fn("SealedValues.read")(function* (organizationId: string) {
  const store = yield* cloudStore;
  return yield* storeTry(() => store.sealedValues(organizationId));
});
