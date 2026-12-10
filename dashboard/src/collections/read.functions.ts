import { setResponseHeader } from "@tanstack/react-start/server";
import { createServerFn } from "@tanstack/react-start";
import { collectionReadInput, orgStoreBatchReadInput } from "./read.contract";
import { readCollection, readOrgStoreBatch } from "./read.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const readCollectionServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(collectionReadInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readCollection(context.actor, data));
  });

export const readOrgStoreBatchServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(orgStoreBatchReadInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readOrgStoreBatch(context.actor, data));
  });
