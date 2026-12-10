import { setResponseHeader } from "@tanstack/react-start/server";
import { createServerFn } from "@tanstack/react-start";
import { callStoreAsMember, readStoreBatchAsMember, writeStoreAsMember } from "./config-store.server";
import { storeReadBatchInput, storeReadInput, storeWriteInput } from "./store.contract";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

/** One bounded Store view. Read it through `store-view.queries.ts`, never directly. */
export const readStoreViewServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(storeReadInput))
  .handler(async ({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return await runActor(context, callStoreAsMember(context.actor, data.organizationSlug, { operation: "read", query: data.query }));
  });

/** Several bounded Store views in one request. Read through `store-view.queries.ts`, never directly. */
export const readStoreViewsBatchServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(storeReadBatchInput))
  .handler(async ({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return await runActor(context, readStoreBatchAsMember(context.actor, data.organizationSlug, data.queries));
  });

export const writeStoreServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(storeWriteInput))
  .handler(async ({ context, data }) => await runActor(context, writeStoreAsMember(context.actor, data.organizationSlug, data.command, data.shows)));
